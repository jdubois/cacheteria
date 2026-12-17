package io.github.jdubois.cacheteria.maven;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.net.ConnectException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Properties;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.Callable;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.execution.MavenExecutionRequest;
import org.apache.maven.execution.MavenSession;
import org.eclipse.aether.repository.RemoteRepository;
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
    final AtomicInteger bypassed = new AtomicInteger();
    final AtomicInteger goals = new AtomicInteger();
    final AtomicInteger unsupported = new AtomicInteger();
    final AtomicInteger disabled = new AtomicInteger();
    final AtomicInteger restoredFiles = new AtomicInteger();
    final Set<String> reactorGroups = ConcurrentHashMap.newKeySet();
    final Set<String> reactorGAs = ConcurrentHashMap.newKeySet();
    final Set<String> reactorVersions = ConcurrentHashMap.newKeySet();
    private final Set<String> warnedCollisions = ConcurrentHashMap.newKeySet();
    final Set<Path> reactorBasedirs = ConcurrentHashMap.newKeySet();
    final Set<String> remoteRepos = ConcurrentHashMap.newKeySet();

    volatile String overlayDir;
    volatile String poolDir;
    volatile String projectName;
    volatile boolean downloaded;

    private Process process;
    private Writer in;
    private BufferedReader out;
    private Path daemonSocket;
    private String buildId;
    private Conn initialDaemonConn;
    private Conn repoConn;
    private final AtomicBoolean initialConnClaimed = new AtomicBoolean();
    private final AtomicBoolean finished = new AtomicBoolean();
    private final List<Conn> daemonConns = new CopyOnWriteArrayList<>();
    private final ThreadLocal<Conn> threadConn = new ThreadLocal<>();
    private volatile Boolean enabled;
    volatile BuildAnalysis analysis;
    volatile ImagePrefetch prefetch;
    private ExecutorService io;
    private int timeoutMillis;

    private static final class Conn {
        private final SocketChannel channel;
        private final Writer in;
        private final BufferedReader out;

        Conn(SocketChannel channel) {
            this.channel = channel;
            this.in = new OutputStreamWriter(Channels.newOutputStream(channel), StandardCharsets.UTF_8);
            this.out =
                    new BufferedReader(new InputStreamReader(Channels.newInputStream(channel), StandardCharsets.UTF_8));
        }

        void close() {
            try {
                channel.close();
            } catch (IOException e) {
                LOG.debug("[cacheteria] closing the connection failed", e);
            }
        }
    }

    private <T> T timed(String operation, Callable<T> task) throws IOException {
        Future<T> pending = io.submit(task);
        try {
            return pending.get(timeoutMillis, TimeUnit.MILLISECONDS);
        } catch (TimeoutException | InterruptedException e) {
            enabled = false;
            pending.cancel(true);
            // Interrupt closes a blocked SocketChannel, but not a subprocess pipe.
            if (process != null) {
                process.toHandle().destroyForcibly();
                process = null;
            }
            if (e instanceof InterruptedException) {
                Thread.currentThread().interrupt();
                throw new IOException("interrupted during " + operation, e);
            }
            throw new IOException(operation + " timed out after " + timeoutMillis + " ms; cache disabled", e);
        } catch (ExecutionException e) {
            throw new IOException(
                    "engine " + operation + " failed: " + e.getCause().getMessage(), e.getCause());
        }
    }

    private Response exchange(String operation, String json, Writer writer, BufferedReader reader) throws IOException {
        String line = timed(operation, () -> {
            writer.write(json);
            writer.write('\n');
            writer.flush();
            return reader.readLine();
        });
        if (line == null) {
            enabled = false;
            throw new IOException("cacheteria engine closed the connection");
        }
        return new Response(operation, line);
    }

    private Conn openConnection(Path socket) throws IOException {
        SocketChannel channel = SocketChannel.open(StandardProtocolFamily.UNIX);
        try {
            timed("connect", () -> channel.connect(UnixDomainSocketAddress.of(socket)));
            Conn connection = new Conn(channel);
            String project = projectName;
            exchange(
                    "hello",
                    "{\"op\":\"hello\",\"build\":" + q(buildId) + ",\"project\":"
                            + q(project == null || project.isBlank() ? "Maven" : project) + "}",
                    connection.in,
                    connection.out);
            daemonConns.add(connection);
            return connection;
        } catch (IOException | RuntimeException e) {
            channel.close();
            throw e;
        }
    }

    /** mvnd can reuse this singleton after a cancelled build or a build with no eligible goals. */
    synchronized void beginSession() {
        close();
        hits.set(0);
        misses.set(0);
        bypassed.set(0);
        goals.set(0);
        unsupported.set(0);
        disabled.set(0);
        restoredFiles.set(0);
        finished.set(false);
    }

    /** Starts the engine on first use; returns false (and disables caching) if it cannot. */
    public boolean enabled(MavenSession session) {
        return enabled(
                session.getUserProperties(), session.getSystemProperties(), LiveSettings.from(session.getRequest()));
    }

    public boolean enabled(Properties user, Properties sys) {
        return enabled(user, sys, LiveSettings.NONE);
    }

    private boolean enabled(Properties user, Properties sys, LiveSettings live) {
        Boolean current = enabled;
        if (current != null) {
            return current;
        }
        synchronized (this) {
            if (enabled != null) {
                return enabled;
            }
            finished.set(false);
            if (!configured(user, sys, live)) {
                enabled = false;
                return false;
            }
            try {
                timeoutMillis = Integer.parseInt(prop(user, sys, "cacheteria.timeoutMillis", "30000"));
                if (timeoutMillis < 1) {
                    throw new NumberFormatException();
                }
            } catch (NumberFormatException e) {
                LOG.warn("[cacheteria] cache disabled: cacheteria.timeoutMillis must be a positive integer");
                enabled = false;
                return false;
            }
            io = Executors.newCachedThreadPool(task -> {
                Thread thread = new Thread(task, "cacheteria-io");
                thread.setDaemon(true);
                return thread;
            });
            if (Boolean.parseBoolean(live.prop(user, sys, "cacheteria.daemon", "true")) && connect(user, sys)) {
                enabled = true;
                return true;
            }
            if (Boolean.FALSE.equals(enabled)) {
                return false;
            }
            String bin =
                    prop(user, sys, "cacheteria.bin", System.getenv().getOrDefault("CACHETERIA_BIN", "cacheteria"));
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
                enabled = false;
                LOG.warn(
                        "[cacheteria] cache disabled: cannot start '{}' ({}). Set -Dcacheteria.bin or CACHETERIA_BIN.",
                        bin,
                        e.getMessage());
            }
            return enabled;
        }
    }

    private static boolean configured(Properties user, Properties sys, LiveSettings live) {
        return Boolean.parseBoolean(live.prop(user, sys, "cacheteria.enabled", "true"));
    }

    /**
     * Opens the per-worktree Maven repository overlay and shared release pool when enabled and no
     * explicit {@code -Dmaven.repo.local} or custom {@code settings.xml} repository override was supplied.
     */
    public synchronized Response openRepo(MavenExecutionRequest request, File worktreeRoot) throws IOException {
        Properties user = request.getUserProperties();
        Properties sys = request.getSystemProperties();
        LiveSettings live = LiveSettings.from(request);
        // A plan with no eligible goals may never call enabled() to initialize the session.
        if (!configured(user, sys, live)) {
            enabled = false;
            return null;
        }
        String explicit = live.prop(user, sys, "cacheteria.repo", System.getenv("CACHETERIA_REPO"));
        boolean onCi = System.getenv("GITHUB_ACTIONS") != null || System.getenv("CI") != null;
        boolean wantRepo = explicit != null ? Boolean.parseBoolean(explicit) : !onCi && !request.isOffline();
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
        projectName = worktreeRoot.getName();
        if (!enabled(user, sys, live)) {
            return null;
        }
        String reqJson = "{\"op\":\"repo_open\",\"worktree\":" + q(worktreeRoot.getAbsolutePath()) + "}";
        Response r;
        if (daemonSocket != null) {
            // Keep the overlay lease on its own connection until promotion at session end.
            initialConnClaimed.set(true);
            repoConn = initialDaemonConn;
            r = exchange("repo_open", reqJson, repoConn.in, repoConn.out);
        } else {
            r = call("repo_open", reqJson);
        }
        overlayDir = r.overlay;
        poolDir = r.pool;
        return r;
    }

    static Path runDirectory(Properties user, Properties sys) {
        String dir = prop(user, sys, "cacheteria.dir", System.getenv("CACHETERIA_DIR"));
        Path root = dir != null ? Path.of(dir) : Path.of(System.getProperty("user.home"), ".cache", "cacheteria");
        return root.toAbsolutePath().resolve("run");
    }

    /** Connects to the running shared instance, if any; the caller falls back to {@code serve}. */
    private boolean connect(Properties user, Properties sys) {
        Path socket = runDirectory(user, sys).resolve("daemon.sock");
        if (!Files.exists(socket)) {
            return false;
        }
        try {
            buildId = UUID.randomUUID().toString();
            initialDaemonConn = openConnection(socket);
            daemonSocket = socket;
            LOG.info("[cacheteria] using the running instance at {}", socket);
            return true;
        } catch (IOException | UnsupportedOperationException e) {
            LOG.debug("[cacheteria] shared engine connection failed", e);
            if (Boolean.FALSE.equals(enabled)) {
                LOG.warn("[cacheteria] {}", e.getMessage());
            } else if (e.getCause() instanceof ConnectException) {
                LOG.info("[cacheteria] Shared engine offline; starting a private engine for this build.");
            } else {
                LOG.info(
                        "[cacheteria] no running instance reachable at {} ({}); starting a private engine",
                        socket,
                        e.getMessage());
            }
            return false;
        }
    }

    static String prop(MavenSession s, String key, String def) {
        return LiveSettings.from(s.getRequest()).prop(s.getUserProperties(), s.getSystemProperties(), key, def);
    }

    void recordRemoteRepos(List<RemoteRepository> repos) {
        if (repos == null) {
            return;
        }
        for (RemoteRepository repo : repos) {
            if (repo != null && repo.getId() != null && repo.getUrl() != null) {
                remoteRepos.add(repo.getId() + "=" + repo.getUrl());
            }
        }
    }

    boolean firstPoolCollision(String gav, File file) {
        String pool = poolDir;
        return pool != null
                && file != null
                && reactorVersions.contains(gav)
                && Path.of(ConfigNormalizer.canonical(file))
                        .startsWith(Path.of(ConfigNormalizer.canonical(new File(pool))))
                && warnedCollisions.add(gav);
    }

    static String prop(Properties user, Properties sys, String key, String def) {
        String v = user != null ? user.getProperty(key) : null;
        if (v == null && sys != null) {
            v = sys.getProperty(key);
        }
        return v != null ? v : def;
    }

    /** Prints the session summary, promotes verified remote releases, and closes connections. */
    public synchronized void finishSession() {
        if (!finished.compareAndSet(false, true)) {
            return;
        }
        int h = hits.getAndSet(0);
        int m = misses.getAndSet(0);
        int b = bypassed.getAndSet(0);
        int total = goals.getAndSet(0);
        int u = unsupported.getAndSet(0);
        int d = disabled.getAndSet(0);
        int rf = restoredFiles.getAndSet(0);
        if (h + m + b > 0 || (total > 0 && !Boolean.FALSE.equals(enabled))) {
            String summary = "[cacheteria] " + h + " hits, " + m + " misses";
            if (b > 0) {
                summary += ", " + b + " bypassed";
            }
            if (h + m > 0) {
                summary += " (" + 100L * h / (h + m) + "% hit rate), " + rf + " files restored";
            }
            if (u > 0) {
                summary += ", " + u + " unsupported";
            }
            if (d > 0) {
                summary += ", " + d + " disabled";
            }
            SUMMARY_LOG.info("{}, {} of {} goals reused", summary, h, total);
        }
        if (downloaded && overlayDir != null && Boolean.TRUE.equals(enabled)) {
            String reqJson = "{\"op\":\"repo_promote\",\"reactor_groups\":"
                    + strings(reactorGroups)
                    + ",\"remote_repos\":"
                    + strings(remoteRepos)
                    + "}";
            try {
                Response r = repoConn != null
                        ? exchange("repo_promote", reqJson, repoConn.in, repoConn.out)
                        : call("repo_promote", reqJson);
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

    public Response call(String operation, String json) throws IOException {
        if (!Boolean.TRUE.equals(enabled)) {
            throw new IOException("cacheteria engine is not running");
        }
        Path socket = daemonSocket;
        if (socket != null) {
            Conn conn = threadConn.get();
            if (conn == null || !conn.channel.isOpen()) {
                if (initialConnClaimed.compareAndSet(false, true) && initialDaemonConn != null) {
                    conn = initialDaemonConn;
                } else {
                    conn = openConnection(socket);
                }
                threadConn.set(conn);
            }
            try {
                return exchange(operation, json, conn.in, conn.out);
            } catch (IOException e) {
                if (!conn.channel.isOpen()) {
                    threadConn.remove();
                }
                throw e;
            }
        }
        synchronized (this) {
            if (process == null || !Boolean.TRUE.equals(enabled)) {
                throw new IOException("cacheteria engine is not running");
            }
            try {
                return exchange(operation, json, in, out);
            } catch (IOException e) {
                if (process != null && !process.isAlive()) {
                    enabled = false;
                }
                throw e;
            }
        }
    }

    public synchronized void close() {
        if (prefetch != null) {
            prefetch.close();
            prefetch = null;
        }
        if (analysis != null) {
            analysis.close();
            analysis = null;
        }
        if (io != null) {
            io.shutdownNow();
            io = null;
        }
        threadConn.remove();
        for (Conn c : daemonConns) {
            c.close();
        }
        daemonConns.clear();
        initialDaemonConn = null;
        repoConn = null;
        initialConnClaimed.set(false);
        daemonSocket = null;
        buildId = null;
        projectName = null;
        if (process != null) {
            try {
                in.close();
                if (!process.waitFor(5, TimeUnit.SECONDS)) {
                    process.destroyForcibly();
                }
            } catch (IOException e) {
                process.destroyForcibly();
            } catch (InterruptedException e) {
                process.destroyForcibly();
                Thread.currentThread().interrupt();
            }
            process = null;
            in = null;
            out = null;
        }
        overlayDir = null;
        poolDir = null;
        downloaded = false;
        reactorGroups.clear();
        reactorGAs.clear();
        reactorVersions.clear();
        warnedCollisions.clear();
        reactorBasedirs.clear();
        remoteRepos.clear();
        enabled = null;
    }

    /** Accept only the complete response schema for the outstanding request. */
    public static final class Response {
        final boolean hit;
        final boolean first;
        final String key;
        final String overlay;
        final String pool;
        final int files;
        final int stored;
        final int promoted;
        final int conflicts;
        final List<String> changed;
        final List<String> fingerprints;
        final List<String> state;
        final List<Response> results;
        final long snapshot;
        final long executionNanos;

        Response(String operation, String json) throws IOException {
            ResponseReader reader = new ResponseReader(json);
            if (operation.equals("hello") && !reader.take("ok", Boolean.class)) {
                throw new IOException("engine rejected build handshake");
            }
            boolean module = operation.equals("lookup_module");
            boolean verify = operation.equals("verify_outputs");
            boolean lookup = verify || operation.equals("lookup");
            boolean repo = operation.equals("repo_open");
            boolean promotion = operation.equals("repo_promote");
            hit = lookup && reader.take("hit", Boolean.class);
            first = lookup && !hit && reader.take("first", Boolean.class);
            key = lookup || module ? reader.take("key", String.class) : null;
            if (key != null && !key.matches("[0-9a-f]{64}")) {
                throw new IOException("invalid cache key");
            }
            files = hit || module ? reader.count(verify ? "verified" : "files") : 0;
            results = module ? moduleHits(reader.take("results", String[].class), files) : List.of();
            executionNanos = hit ? reader.optionalTiming() : 0;
            state = hit ? List.of(reader.take("state", String[].class)) : List.of();
            changed = lookup && !hit ? List.of(reader.take("changed", String[].class)) : List.of();
            fingerprints = lookup ? reader.fingerprints() : List.of();
            overlay = repo ? reader.take("overlay", String.class) : null;
            pool = repo ? reader.take("pool", String.class) : null;
            if (repo
                    && (reader.take("worktree_id", String.class).isBlank()
                            || !Path.of(overlay).isAbsolute()
                            || !Path.of(pool).isAbsolute())) {
                throw new IOException("invalid repository paths");
            }
            promoted = promotion ? reader.count("promoted") : 0;
            conflicts = promotion ? reader.count("conflicts") : 0;
            if (promotion) {
                reader.take("promoted_bytes", Long.class);
                reader.take("reclaimed", Long.class);
            }
            stored = operation.equals("save") || operation.equals("save_module") ? reader.count("stored") : 0;
            snapshot = operation.equals("snapshot") ? reader.take("snapshot", Long.class) : 0;
            if (operation.equals("snapshot") && snapshot == 0) {
                throw new IOException("invalid snapshot handle");
            }
            reader.finish();
        }

        private static List<Response> moduleHits(String[] encoded, int files) throws IOException {
            List<Response> hits = new ArrayList<>(encoded.length);
            long total = 0;
            for (String json : encoded) {
                Response member = new Response("lookup", json);
                if (!member.hit) {
                    throw new IOException("incomplete module hit");
                }
                total += member.files;
                hits.add(member);
            }
            if (total != files) {
                throw new IOException("incorrect module file count");
            }
            return hits;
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

    static String strings(Collection<String> values) {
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
