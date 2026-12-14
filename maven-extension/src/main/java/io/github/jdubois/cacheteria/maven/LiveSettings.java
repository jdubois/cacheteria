package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.Map;
import java.util.Properties;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import org.apache.maven.execution.MavenExecutionRequest;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Request-local policy, never Maven properties that plugins or forked JVMs could inherit. */
record LiveSettings(String checkout, Map<String, String> overrides) {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    static final LiveSettings NONE = new LiveSettings(null, Map.of());

    static LiveSettings from(MavenExecutionRequest request) {
        return request.getData().get(LiveSettings.class.getName()) instanceof LiveSettings live ? live : NONE;
    }

    String prop(Properties user, Properties sys, String key, String fallback) {
        return CacheteriaClient.prop(user, sys, key, overrides.getOrDefault(key, fallback));
    }

    static void open(MavenExecutionRequest request, File root) {
        request.getData().remove(LiveSettings.class.getName());
        var user = request.getUserProperties();
        var sys = request.getSystemProperties();
        if (!Boolean.parseBoolean(CacheteriaClient.prop(user, sys, "cacheteria.enabled", "true"))
                || !Boolean.parseBoolean(CacheteriaClient.prop(user, sys, "cacheteria.daemon", "true"))) {
            return;
        }
        Path socket = CacheteriaClient.runDirectory(user, sys).resolve("edit.sock");
        if (!Files.exists(socket)) {
            return;
        }
        try {
            byte[] path = root.getCanonicalPath().getBytes(StandardCharsets.UTF_8);
            String checkout = HexFormat.of()
                    .formatHex(MessageDigest.getInstance("SHA-256").digest(path));
            var task = new FutureTask<>(() -> claim(socket, checkout));
            var worker = new Thread(task, "cacheteria-settings");
            worker.setDaemon(true);
            worker.start();
            Map<String, String> overrides;
            try {
                overrides = task.get(500, TimeUnit.MILLISECONDS);
            } finally {
                task.cancel(true);
            }
            request.getData().put(LiveSettings.class.getName(), new LiveSettings(checkout, overrides));
            if (!overrides.isEmpty()) {
                LOG.info(
                        "[cacheteria] dashboard settings for this build (Maven and JVM properties take priority): {}",
                        overrides);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            LOG.warn("[cacheteria] dashboard settings interrupted; using normal configuration");
        } catch (IOException | NoSuchAlgorithmException | ExecutionException | TimeoutException e) {
            LOG.warn("[cacheteria] dashboard settings unavailable ({}); using normal configuration", e.toString());
        }
    }

    private static Map<String, String> claim(Path socket, String checkout) throws IOException {
        try (var channel = SocketChannel.open(StandardProtocolFamily.UNIX)) {
            channel.connect(UnixDomainSocketAddress.of(socket));
            Channels.newOutputStream(channel)
                    .write(("{\"claim\":\"" + checkout + "\"}\n").getBytes(StandardCharsets.UTF_8));
            byte[] bytes = Channels.newInputStream(channel).readNBytes(513);
            if (bytes.length == 0 || bytes.length > 512 || bytes[bytes.length - 1] != '\n') {
                throw new IOException("Incomplete or oversized dashboard settings");
            }
            return parse(new String(bytes, StandardCharsets.UTF_8));
        }
    }

    static Map<String, String> parse(String json) throws IOException {
        var reader = new ResponseReader(json);
        String[] flags = reader.take("overrides", String[].class);
        reader.finish();
        Map<String, String> result = new HashMap<>();
        for (String flag : flags) {
            String[] pair = flag.split("=", 2);
            boolean valid = pair.length == 2
                    && switch (pair[0]) {
                        case "enabled", "tests", "checks", "analyze", "repo", "daemon", "extended", "failsafe" ->
                            pair[1].equals("true") || pair[1].equals("false");
                        case "testcontainers" -> pair[1].equals("strict") || pair[1].equals("off");
                        default -> false;
                    };
            if (!valid || result.put("cacheteria." + pair[0], pair[1]) != null) {
                throw new IOException("Invalid dashboard settings");
            }
        }
        return Map.copyOf(result);
    }
}
