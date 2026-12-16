package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import java.io.IOException;
import java.net.ConnectException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Queue;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.atomic.AtomicInteger;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** A session can stream to the local dashboard, record a file, or both. */
final class BuildAnalysis implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final long start = System.nanoTime();
    private final Queue<String> rows;
    private final AtomicInteger sequence = new AtomicInteger();
    private final boolean capture;
    private SocketChannel live;

    private BuildAnalysis(boolean record) {
        rows = record ? new ConcurrentLinkedQueue<>() : null;
        capture = record && "1".equals(System.getenv("CACHETERIA_CAPTURE_INPUTS"));
    }

    static BuildAnalysis open(MavenSession session, MavenProject project, boolean isolated) {
        boolean record = Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.analyze", "false"));
        if (Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.enabled", "true"))
                && Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.daemon", "true"))) {
            String checkout = LiveSettings.from(session.getRequest()).checkout();
            Path socket = CacheteriaClient.runDirectory(session.getUserProperties(), session.getSystemProperties())
                    .resolve(checkout == null ? "live.sock" : "edit.sock");
            if (Files.exists(socket)) {
                BuildAnalysis analysis = new BuildAnalysis(record);
                try {
                    analysis.live = SocketChannel.open(StandardProtocolFamily.UNIX);
                    analysis.live.configureBlocking(false);
                    if (!analysis.live.connect(UnixDomainSocketAddress.of(socket))) {
                        throw new IOException("dashboard busy");
                    }
                    var root = session.getRequest().getMultiModuleProjectDirectory();
                    String worktree = (root == null ? project.getBasedir() : root).getName();
                    analysis.send("{\"project\":" + q(project.getArtifactId()) + ",\"worktree\":" + q(worktree)
                            + (checkout == null ? "" : ",\"checkout\":" + q(checkout))
                            + ",\"settings\":" + CacheSetting.build(session, project, isolated) + "}");
                    return analysis;
                } catch (IOException | UnsupportedOperationException e) {
                    analysis.close();
                    if (e instanceof ConnectException) {
                        LOG.info(
                                "[cacheteria] Live dashboard offline. Caching can still work. "
                                        + "Run 'cacheteria start --daemon' on the machine running Maven before the next build.");
                    } else {
                        LOG.warn("[cacheteria] dashboard unavailable: {}", e.getMessage());
                    }
                }
            }
        }
        return record ? new BuildAnalysis(true) : null;
    }

    // Never wait for a dashboard reader or mix partial events with cache requests.
    private synchronized void send(String event) {
        if (live == null) {
            return;
        }
        try {
            var bytes = StandardCharsets.UTF_8.encode(event + "\n");
            live.write(bytes);
            if (bytes.hasRemaining()) {
                throw new IOException("dashboard reader fell behind");
            }
        } catch (IOException e) {
            close();
            LOG.warn("[cacheteria] live updates stopped: {}", e.getMessage());
        }
    }

    @Override
    public synchronized void close() {
        if (live != null) {
            try {
                live.close();
            } catch (IOException e) {
                LOG.debug("[cacheteria] closing dashboard connection failed", e);
            }
            live = null;
        }
    }

    static final class Goal {
        private final long start = System.nanoTime();
        private final String identity;
        private final int id;
        private String outcome = "failed";
        private String reason = "Maven execution failed";
        private long execution;
        private long original;
        private Path output;
        private Map<String, String> before;
        private String lookup = "";
        private String coordinates = "";

        Goal(int id, String identity) {
            this.id = id;
            this.identity = identity;
        }

        void result(String outcome, String reason) {
            this.outcome = outcome;
            this.reason = reason;
        }

        void stored(String why, long execution) {
            result("miss", why);
            this.execution = execution;
        }

        void restored(int files, long original) {
            result("hit", files + (files == 1 ? " file restored" : " files restored"));
            this.original = original;
        }

        boolean captureInputs() {
            return before != null;
        }

        void lookup(CacheteriaClient.Response response) {
            lookup = ",\"lookup_ms\":" + System.currentTimeMillis() + ",\"key\":" + q(response.key) + ",\"inputs\":"
                    + CacheteriaClient.strings(response.fingerprints);
        }

        private String evidence() {
            if (!captureInputs()) {
                return "";
            }
            var after = resources(output);
            var changed = before.keySet().stream()
                    .filter(k -> !before.get(k).equals(after.get(k)))
                    .toList();
            StringBuilder files = new StringBuilder();
            after.forEach((key, value) -> {
                if (!files.isEmpty()) {
                    files.append(',');
                }
                files.append(q(key)).append(':').append(q(value));
            });
            return lookup + ",\"finished_ms\":" + System.currentTimeMillis() + ",\"resources\":{" + files
                    + "},\"modified\":" + CacheteriaClient.strings(changed);
        }
    }

    // A bounded observation of shared generated resources, not proof of ownership or a cache input.
    private static Map<String, String> resources(Path output) {
        var result = new LinkedHashMap<String, String>();
        for (String name : List.of("META-INF/MANIFEST.MF", "git.properties", "META-INF/build-info.properties")) {
            Path file = output.resolve(name);
            if (Files.notExists(file)) {
                result.put(name, "absent");
            } else if (!Files.isRegularFile(file) || Files.isSymbolicLink(file)) {
                result.put(name, "unknown");
            } else {
                try (var in = Files.newInputStream(file)) {
                    byte[] bytes = in.readNBytes(65537);
                    result.put(
                            name,
                            bytes.length > 65536
                                    ? "unknown"
                                    : HexFormat.of()
                                            .formatHex(MessageDigest.getInstance("SHA-256")
                                                    .digest(bytes)));
                } catch (IOException | NoSuchAlgorithmException e) {
                    LOG.warn("[cacheteria] cannot fingerprint generated resource {}: {}", name, e.getMessage());
                    result.put(name, "unknown");
                }
            }
        }
        return result;
    }

    Goal begin(MavenSession session, MojoExecution mojo, Rule rule) {
        MavenProject project = session.getCurrentProject();
        String name = mojo.getArtifactId().replace("maven-", "").replace("-plugin", "") + ":" + mojo.getGoal();
        Goal goal = new Goal(
                sequence.incrementAndGet(),
                "\"module\":" + q(project.getArtifactId()) + ",\"goal\":" + q(name) + ",\"execution\":"
                        + q(String.valueOf(mojo.getExecutionId())));
        if (rows != null) {
            String root = ConfigNormalizer.rootDir(session);
            Path base = project.getBasedir().toPath().toAbsolutePath().normalize();
            String modulePath = root != null && base.startsWith(Path.of(root).normalize())
                    ? Path.of(root).normalize().relativize(base).toString().replace('\\', '/')
                    : project.getGroupId() + ":" + project.getArtifactId();
            goal.coordinates = ",\"module_path\":" + q(modulePath) + ",\"plugin\":"
                    + q(mojo.getGroupId() + ":" + mojo.getArtifactId()) + ",\"plugin_version\":"
                    + q(String.valueOf(mojo.getVersion()));
        }
        if (capture && project.getBuild().getOutputDirectory() != null) {
            goal.output = Path.of(project.getBuild().getOutputDirectory());
            goal.before = resources(goal.output);
        }
        String settings = "";
        if (live != null && rule != null && rule.isTestExecution()) {
            String plugin = rule == Rule.FAILSAFE ? "failsafe" : "surefire";
            settings = ",\"settings\":{"
                    + CacheSetting.testSettings(session, project, String.valueOf(mojo.getExecutionId()), plugin) + "}";
        }
        send("{\"id\":" + goal.id + ",\"start_ns\":" + (goal.start - start) + "," + goal.identity + settings + "}");
        return goal;
    }

    void record(Goal goal) {
        String result = ",\"outcome\":" + q(goal.outcome) + ",\"reason\":" + q(goal.reason) + ",\"duration_ns\":"
                + (System.nanoTime() - goal.start) + ",\"stored_execution_ns\":" + goal.execution
                + (goal.original == 0 ? "" : ",\"original_execution_ns\":" + goal.original) + "}";
        send("{\"id\":" + goal.id + result);
        if (rows != null) {
            rows.add("{" + goal.identity + goal.coordinates + goal.evidence() + result);
        }
    }

    void finish(Path directory, boolean failed) {
        long elapsed = System.nanoTime() - start;
        send("{\"elapsed_ns\":" + elapsed + ",\"failed\":" + failed + "}");
        close();
        if (rows == null) {
            return;
        }
        Path file = directory.resolve("cacheteria-analysis.json");
        try {
            Files.createDirectories(directory);
            Path tmp = Files.createTempFile(directory, ".cacheteria-analysis-", ".tmp");
            try {
                Files.writeString(
                        tmp,
                        "{\"version\":1,\"elapsed_ns\":" + elapsed + ",\"failed\":" + failed + ",\"goals\":["
                                + String.join(",\n", rows) + "]}\n");
                Files.move(tmp, file, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
                LOG.info("[cacheteria] {} goals recorded. Run: cacheteria analyze \"{}\"", rows.size(), file);
            } finally {
                Files.deleteIfExists(tmp);
            }
        } catch (IOException e) {
            LOG.warn("[cacheteria] could not write analysis to {}: {}", file, e.getMessage());
        }
    }
}
