package io.github.jdubois.cacheteria.maven;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Talks to one long-lived {@code cacheteria serve} process over a JSON-lines protocol. */
@Named
@Singleton
public class CacheteriaClient {

    private static final Logger LOG = LoggerFactory.getLogger(CacheteriaClient.class);

    final AtomicInteger hits = new AtomicInteger();
    final AtomicInteger misses = new AtomicInteger();
    final AtomicInteger restoredFiles = new AtomicInteger();

    private Process process;
    private Writer in;
    private BufferedReader out;
    private Boolean enabled;

    /** Starts the engine on first use; returns false (and disables caching) if it cannot. */
    public synchronized boolean enabled(MavenSession session) {
        if (enabled != null) {
            return enabled;
        }
        enabled = false;
        if (!Boolean.parseBoolean(prop(session, "cacheteria.enabled", "true"))) {
            return false;
        }
        String bin = prop(session, "cacheteria.bin", System.getenv().getOrDefault("CACHETERIA_BIN", "cacheteria"));
        List<String> cmd = new ArrayList<>(List.of(bin));
        String dir = prop(session, "cacheteria.dir", null);
        if (dir != null) {
            cmd.add("--dir");
            cmd.add(dir);
        }
        cmd.add("serve");
        try {
            process = new ProcessBuilder(cmd)
                    .redirectError(ProcessBuilder.Redirect.INHERIT)
                    .start();
            in = new OutputStreamWriter(process.getOutputStream(), StandardCharsets.UTF_8);
            out = new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8));
            enabled = true;
        } catch (IOException e) {
            LOG.warn(
                    "[cacheteria] cache disabled: cannot start '{}' ({}). Set -Dcacheteria.bin or CACHETERIA_BIN.",
                    bin,
                    e.getMessage());
        }
        return enabled;
    }

    static String prop(MavenSession s, String key, String def) {
        String v = s.getUserProperties().getProperty(key);
        if (v == null) {
            v = s.getSystemProperties().getProperty(key);
        }
        return v != null ? v : def;
    }

    public synchronized Response call(String json) throws IOException {
        in.write(json);
        in.write('\n');
        in.flush();
        String line = out.readLine();
        if (line == null) {
            throw new IOException("cacheteria engine exited");
        }
        Response r = new Response(line);
        if (r.error != null) {
            throw new IOException("cacheteria: " + r.error);
        }
        return r;
    }

    public synchronized void close() {
        if (process != null) {
            try {
                in.close();
                process.waitFor();
            } catch (IOException | InterruptedException e) {
                process.destroy();
            }
            process = null;
        }
    }

    /** Minimal parser for the flat JSON objects returned by the engine. */
    public static final class Response {
        final boolean hit;
        final boolean first;
        final String key;
        final String error;
        final int files;
        final int stored;
        final List<String> changed = new ArrayList<>();
        final long snapshot;

        Response(String json) {
            hit = json.contains("\"hit\":true");
            first = json.contains("\"first\":true");
            key = str(json, "key");
            error = str(json, "error");
            files = (int) num(json, "files");
            stored = (int) num(json, "stored");
            snapshot = num(json, "snapshot");
            Matcher m = Pattern.compile("\"changed\":\\[([^]]*)]").matcher(json);
            if (m.find()) {
                Matcher s = Pattern.compile("\"([^\"]*)\"").matcher(m.group(1));
                while (s.find()) {
                    changed.add(s.group(1));
                }
            }
        }

        private static String str(String json, String field) {
            Matcher m = Pattern.compile("\"" + field + "\":\"((?:[^\"\\\\]|\\\\.)*)\"")
                    .matcher(json);
            return m.find() ? m.group(1) : null;
        }

        private static long num(String json, String field) {
            Matcher m = Pattern.compile("\"" + field + "\":(\\d+)").matcher(json);
            return m.find() ? Long.parseLong(m.group(1)) : 0;
        }
    }

    /** Tiny JSON writer, to keep the extension dependency-free. */
    static String q(String s) {
        StringBuilder sb = new StringBuilder("\"");
        for (char c : s.toCharArray()) {
            switch (c) {
                case '"' -> sb.append("\\\"");
                case '\\' -> sb.append("\\\\");
                case '\n' -> sb.append("\\n");
                case '\r' -> sb.append("\\r");
                case '\t' -> sb.append("\\t");
                default -> {
                    if (c < 0x20) {
                        sb.append(String.format("\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                }
            }
        }
        return sb.append('"').toString();
    }

    static String paths(List<File> files) {
        StringBuilder sb = new StringBuilder("[");
        for (File f : files) {
            if (sb.length() > 1) {
                sb.append(',');
            }
            sb.append(q(f.getAbsolutePath()));
        }
        return sb.append(']').toString();
    }
}
