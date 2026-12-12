package io.github.jdubois.cacheteria.maven;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Properties;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.execution.MavenExecutionRequest;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Talks to the engine over a JSON-lines protocol: to the shared {@code cacheteria start} instance
 * when one is running for the store, otherwise to a private {@code cacheteria serve} process.
 */
@Named
@Singleton
public class CacheteriaClient {

    private static final Logger LOG = LoggerFactory.getLogger(CacheteriaClient.class);
    private static final Logger SUMMARY_LOG = LoggerFactory.getLogger("cacheteria");

    final AtomicInteger hits = new AtomicInteger();
    final AtomicInteger misses = new AtomicInteger();
    final AtomicInteger restoredFiles = new AtomicInteger();
    final Set<String> reactorGroups = ConcurrentHashMap.newKeySet();
    final Set<String> reactorGAs = ConcurrentHashMap.newKeySet();
    final Set<Path> reactorBasedirs = ConcurrentHashMap.newKeySet();
    final Set<String> remoteRepos = ConcurrentHashMap.newKeySet();

    volatile String overlayDir;
    volatile String poolDir;

    private final AtomicBoolean finished = new AtomicBoolean();
    private Process process;
    private SocketChannel channel;
    private Writer in;
    private BufferedReader out;
    private Boolean enabled;

    /** Starts the engine on first use; returns false (and disables caching) if it cannot. */
    public synchronized boolean enabled(MavenSession session) {
        return enabled(session.getUserProperties(), session.getSystemProperties());
    }

    public synchronized boolean enabled(Properties user, Properties sys) {
        if (enabled != null) {
            return enabled;
        }
        finished.set(false);
        enabled = false;
        if (!Boolean.parseBoolean(prop(user, sys, "cacheteria.enabled", "true"))) {
            return false;
        }
        if (Boolean.parseBoolean(prop(user, sys, "cacheteria.daemon", "true")) && connect(user, sys)) {
            enabled = true;
            return true;
        }
        String bin = prop(user, sys, "cacheteria.bin", System.getenv().getOrDefault("CACHETERIA_BIN", "cacheteria"));
        List<String> cmd = new ArrayList<>(List.of(bin));
        String dir = prop(user, sys, "cacheteria.dir", null);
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

    /**
     * Opens the per-worktree Maven repository overlay and shared release pool when enabled and no
     * explicit {@code -Dmaven.repo.local} or custom {@code settings.xml} repository override was supplied.
     */
    public synchronized Response openRepo(MavenExecutionRequest request, File worktreeRoot) throws IOException {
        Properties user = request.getUserProperties();
        Properties sys = request.getSystemProperties();
        String explicit = prop(user, sys, "cacheteria.repo", System.getenv("CACHETERIA_REPO"));
        boolean onCi = System.getenv("GITHUB_ACTIONS") != null || System.getenv("CI") != null;
        boolean wantRepo = explicit != null ? Boolean.parseBoolean(explicit) : !onCi;
        if (!wantRepo) {
            return null;
        }
        if (prop(user, sys, "maven.repo.local", null) != null) {
            return null;
        }
        if (explicit == null && request.getLocalRepositoryPath() != null) {
            File defaultM2 = Path.of(System.getProperty("user.home"), ".m2", "repository")
                    .toFile();
            if (!ConfigNormalizer.canonical(request.getLocalRepositoryPath())
                    .equals(ConfigNormalizer.canonical(defaultM2))) {
                return null;
            }
        }
        if (!enabled(user, sys)) {
            return null;
        }
        Response r = call("{\"op\":\"repo_open\",\"worktree\":" + q(worktreeRoot.getAbsolutePath()) + "}");
        overlayDir = r.overlay;
        poolDir = r.pool;
        return r;
    }

    /** Connects to the running shared instance, if any; the caller falls back to {@code serve}. */
    private boolean connect(Properties user, Properties sys) {
        String dir = prop(user, sys, "cacheteria.dir", System.getenv("CACHETERIA_DIR"));
        Path root = dir != null ? Path.of(dir) : Path.of(System.getProperty("user.home"), ".cache", "cacheteria");
        Path socket = root.toAbsolutePath().resolve("run").resolve("daemon.sock");
        if (!Files.exists(socket)) {
            return false;
        }
        try {
            SocketChannel ch = SocketChannel.open(UnixDomainSocketAddress.of(socket));
            channel = ch;
            in = new OutputStreamWriter(Channels.newOutputStream(ch), StandardCharsets.UTF_8);
            out = new BufferedReader(new InputStreamReader(Channels.newInputStream(ch), StandardCharsets.UTF_8));
            LOG.info("[cacheteria] using the running instance at {}", socket);
            return true;
        } catch (IOException | UnsupportedOperationException e) {
            LOG.info("[cacheteria] no running instance reachable at {} ({}); starting a private engine", socket, e);
            return false;
        }
    }

    static String prop(MavenSession s, String key, String def) {
        return prop(s.getUserProperties(), s.getSystemProperties(), key, def);
    }

    static String prop(Properties user, Properties sys, String key, String def) {
        String v = user != null ? user.getProperty(key) : null;
        if (v == null && sys != null) {
            v = sys.getProperty(key);
        }
        return v != null ? v : def;
    }

    /** Prints the session summary, promotes verified remote releases, and closes the connection. */
    public synchronized void finishSession() {
        if (!finished.compareAndSet(false, true)) {
            return;
        }
        int h = hits.getAndSet(0);
        int m = misses.getAndSet(0);
        int rf = restoredFiles.getAndSet(0);
        if (h + m > 0) {
            SUMMARY_LOG.info(
                    "[cacheteria] {} hits, {} misses ({}% hit rate), {} files restored", h, m, 100 * h / (h + m), rf);
        }
        if (overlayDir != null && (channel != null || process != null)) {
            try {
                Response r = call("{\"op\":\"repo_promote\",\"reactor_groups\":"
                        + strings(reactorGroups)
                        + ",\"remote_repos\":"
                        + strings(remoteRepos)
                        + "}");
                if (r.promoted > 0) {
                    SUMMARY_LOG.info("[cacheteria] promoted {} release files to shared pool", r.promoted);
                }
                if (r.conflicts > 0) {
                    LOG.warn(
                            "[cacheteria] {} downloaded release file(s) differed from existing shared pool entries and stayed worktree-local",
                            r.conflicts);
                }
            } catch (IOException e) {
                LOG.warn("[cacheteria] could not promote worktree downloads: {}", e.getMessage());
            }
        }
        close();
    }

    public synchronized Response call(String json) throws IOException {
        in.write(json);
        in.write('\n');
        in.flush();
        String line = out.readLine();
        if (line == null) {
            throw new IOException("cacheteria engine closed the connection");
        }
        Response r = new Response(line);
        if (r.error != null) {
            throw new IOException("cacheteria: " + r.error);
        }
        return r;
    }

    public synchronized void close() {
        if (channel != null) {
            try {
                channel.close();
            } catch (IOException e) {
                LOG.debug("[cacheteria] closing the connection failed", e);
            }
            channel = null;
        }
        if (process != null) {
            try {
                in.close();
                process.waitFor();
            } catch (IOException | InterruptedException e) {
                process.destroy();
            }
            process = null;
        }
        overlayDir = null;
        poolDir = null;
        reactorGroups.clear();
        reactorGAs.clear();
        reactorBasedirs.clear();
        remoteRepos.clear();
        enabled = null;
    }

    /** Minimal parser for the flat JSON objects returned by the engine. */
    public static final class Response {
        final boolean hit;
        final boolean first;
        final String key;
        final String error;
        final String overlay;
        final String pool;
        final int files;
        final int stored;
        final int promoted;
        final int conflicts;
        final List<String> changed = new ArrayList<>();
        final long snapshot;

        Response(String json) {
            hit = json.contains("\"hit\":true");
            first = json.contains("\"first\":true");
            key = str(json, "key");
            error = str(json, "error");
            overlay = str(json, "overlay");
            pool = str(json, "pool");
            files = (int) num(json, "files");
            stored = (int) num(json, "stored");
            promoted = (int) num(json, "promoted");
            conflicts = (int) num(json, "conflicts");
            snapshot = num(json, "snapshot");
            Matcher m = Pattern.compile("\"changed\":\\[([^]]*)]").matcher(json);
            if (m.find()) {
                Matcher s = Pattern.compile("\"((?:[^\"\\\\]|\\\\.)*)\"").matcher(m.group(1));
                while (s.find()) {
                    changed.add(unescape(s.group(1)));
                }
            }
        }

        private static String str(String json, String field) {
            Matcher m = Pattern.compile("\"" + field + "\":\"((?:[^\"\\\\]|\\\\.)*)\"")
                    .matcher(json);
            return m.find() ? unescape(m.group(1)) : null;
        }

        private static String unescape(String s) {
            StringBuilder out = new StringBuilder(s.length());
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                if (c == '\\' && i + 1 < s.length()) {
                    char next = s.charAt(++i);
                    switch (next) {
                        case '"', '\\', '/' -> out.append(next);
                        case 'b' -> out.append('\b');
                        case 'f' -> out.append('\f');
                        case 'n' -> out.append('\n');
                        case 'r' -> out.append('\r');
                        case 't' -> out.append('\t');
                        case 'u' -> {
                            if (i + 4 < s.length()) {
                                out.append((char) Integer.parseInt(s.substring(i + 1, i + 5), 16));
                                i += 4;
                            }
                        }
                        default -> out.append(next);
                    }
                } else {
                    out.append(c);
                }
            }
            return out.toString();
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

    static String strings(Iterable<String> values) {
        StringBuilder sb = new StringBuilder("[");
        for (String v : values) {
            if (sb.length() > 1) {
                sb.append(',');
            }
            sb.append(q(v));
        }
        return sb.append(']').toString();
    }
}
