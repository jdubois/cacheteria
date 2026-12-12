package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.paths;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.strings;

import java.io.File;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.execution.scope.internal.MojoExecutionScope;
import org.apache.maven.lifecycle.LifecycleExecutionException;
import org.apache.maven.lifecycle.internal.DependencyContext;
import org.apache.maven.lifecycle.internal.MojoExecutor;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.MojoExecutionRunner;
import org.apache.maven.plugin.MojosExecutionStrategy;
import org.apache.maven.project.MavenProject;
import org.apache.maven.toolchain.ToolchainManager;
import org.eclipse.aether.RepositorySystem;
import org.eclipse.sisu.Priority;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Replaces Maven's default mojo execution loop: allow-listed mojos are looked up in the cacheteria
 * engine and skipped on a hit (their outputs and Maven project state are restored); on a miss they
 * run and their new output files and state changes are stored.
 */
@Named
@Singleton
@Priority(10)
public class CacheteriaMojosExecutionStrategy implements MojosExecutionStrategy {

    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private static final boolean TRACE = System.getenv("CACHETERIA_TRACE") != null;

    private final CacheteriaClient client;
    private final MojoExecutor executor;
    private final RepositorySystem repoSystem;
    private final ToolchainManager toolchainManager;
    private final MojoExecutionScope mojoScope;

    @Inject
    public CacheteriaMojosExecutionStrategy(
            CacheteriaClient client,
            MojoExecutor executor,
            RepositorySystem repoSystem,
            ToolchainManager toolchainManager,
            MojoExecutionScope mojoScope) {
        this.client = client;
        this.executor = executor;
        this.repoSystem = repoSystem;
        this.toolchainManager = toolchainManager;
        this.mojoScope = mojoScope;
    }

    @Override
    public void execute(List<MojoExecution> mojos, MavenSession session, MojoExecutionRunner runner)
            throws LifecycleExecutionException {
        DependencyContext context = null;
        for (MojoExecution m : mojos) {
            Rule rule = Rule.of(m);
            if (rule == null || !client.enabled(session)) {
                runner.run(m);
                if (!preservesDependencyContext(m)) {
                    context = null;
                }
            } else {
                context = executeCached(m, rule, session, runner, mojos, context);
            }
        }
    }

    private static boolean preservesDependencyContext(MojoExecution m) {
        return "org.apache.maven.plugins".equals(m.getGroupId()) && "maven-resources-plugin".equals(m.getArtifactId());
    }

    private DependencyContext executeCached(
            MojoExecution m,
            Rule rule,
            MavenSession session,
            MojoExecutionRunner runner,
            List<MojoExecution> plan,
            DependencyContext context)
            throws LifecycleExecutionException {
        MavenProject p = session.getCurrentProject();
        String label = p.getArtifactId()
                + " "
                + m.getArtifactId().replace("maven-", "").replace("-plugin", "")
                + ":"
                + m.getGoal();
        String id = p.getGroupId()
                + ":"
                + p.getArtifactId()
                + ":"
                + m.getArtifactId()
                + ":"
                + m.getGoal()
                + ":"
                + m.getExecutionId();
        String base = p.getBasedir().getAbsolutePath();
        CacheteriaClient.Response lookup;
        long snapshot;
        try {
            long start = TRACE ? System.nanoTime() : 0;
            rule.checkCacheable(m, session, p);
            if (context == null) {
                context = executor.newDependencyContext(session, plan);
            }
            executor.ensureDependenciesAreResolved(m.getMojoDescriptor(), session, context);
            rule.checkDependenciesResolved(p);
            long resolved = TRACE ? System.nanoTime() : 0;
            String jvm = rule.jvmDescription(m, session, p, toolchainManager, mojoScope);
            String plugin = m.getGroupId() + ":" + m.getArtifactId() + ":" + m.getVersion() + ":" + m.getGoal();
            List<File> outs = rule.outputs(m, session, p);
            List<File> sources = rule.sources(m, session, p);
            List<File> outputResources = rule.outputResources(m, session, p);
            List<File> processors = rule.processorClasspath(m, session, p, repoSystem);
            List<File> pluginCp = rule.pluginClasspath(m);
            List<File> cp = rule.classpath(m, session, p);
            boolean compileOnlyCp = rule.isCompileOnlyClasspathSafe(m, session);

            StringBuilder components = new StringBuilder("[");
            components.append(text("resolution", "maven-plan-v2"));
            components.append(',').append(text("plugin", plugin));
            if (!pluginCp.isEmpty()) {
                components
                        .append(",{\"kind\":\"classpath\",\"name\":\"plugin-classpath\",\"entries\":")
                        .append(paths(pluginCp))
                        .append('}');
            }
            components.append(',').append(text("jvm", jvm));
            if (rule.hasModuleInfo(sources)) {
                components.append(',').append(text("project-version", String.valueOf(p.getVersion())));
            }
            components.append(',').append(text("config", ConfigNormalizer.normalize(m, session, p)));
            if (rule == Rule.SUREFIRE) {
                components
                        .append(',')
                        .append(text("user-properties", ConfigNormalizer.normalizeUserProperties(session, p)));
            }
            components
                    .append(",{\"kind\":\"files\",\"name\":\"sources\",\"paths\":")
                    .append(paths(sources))
                    .append('}');
            if (!outputResources.isEmpty()) {
                components
                        .append(",{\"kind\":\"files\",\"name\":\"output-resources\",\"paths\":")
                        .append(paths(outputResources))
                        .append('}');
            }
            if (!processors.isEmpty()) {
                components
                        .append(",{\"kind\":\"classpath\",\"name\":\"processors\",\"entries\":")
                        .append(paths(processors))
                        .append('}');
            }
            components
                    .append(",{\"kind\":\"classpath\",\"name\":\"classpath\",\"compile_only\":")
                    .append(compileOnlyCp)
                    .append(",\"entries\":")
                    .append(paths(cp))
                    .append("}]");

            String json = "{\"op\":\"lookup\",\"id\":"
                    + q(id)
                    + ",\"base\":"
                    + q(base)
                    + ",\"outputs\":"
                    + paths(outs)
                    + ",\"components\":"
                    + components
                    + "}";
            if (TRACE) {
                LOG.info(
                        "[cacheteria-trace] {}: dependency preparation {} us, lookup inputs {} us",
                        label,
                        (resolved - start) / 1000,
                        (System.nanoTime() - resolved) / 1000);
            }
            lookup = client.call(json);
            if (lookup.hit) {
                replayProjectState(p, m, lookup.state);
                client.hits.incrementAndGet();
                client.restoredFiles.addAndGet(lookup.files);
                LOG.info("[cacheteria] HIT  {} ({} files restored)", label, lookup.files);
                return context;
            }
            snapshot = client.call("{\"op\":\"snapshot\",\"dirs\":" + paths(outs) + "}").snapshot;
        } catch (Exception e) {
            client.bypassed.incrementAndGet();
            LOG.warn("[cacheteria] cache bypassed for {}: {}", label, e.getMessage());
            LOG.debug("[cacheteria] bypass cause", e);
            runner.run(m);
            return null;
        }

        File artifactBefore = p.getArtifact() != null ? p.getArtifact().getFile() : null;
        Set<String> compileRootsBefore = new LinkedHashSet<>(p.getCompileSourceRoots());
        Set<String> testRootsBefore = new LinkedHashSet<>(p.getTestCompileSourceRoots());

        runner.run(m); // a failing mojo throws here, so failures are never cached
        client.misses.incrementAndGet();
        try {
            List<String> state = captureProjectState(rule, p, artifactBefore, compileRootsBefore, testRootsBefore);
            CacheteriaClient.Response saved = client.call("{\"op\":\"save\",\"id\":"
                    + q(id)
                    + ",\"key\":"
                    + q(lookup.key)
                    + ",\"base\":"
                    + q(base)
                    + ",\"snapshot\":"
                    + snapshot
                    + ",\"state\":"
                    + strings(state)
                    + "}");
            String why = lookup.first ? "first build" : "changed: " + describe(lookup.changed);
            LOG.info("[cacheteria] MISS {} ({}) -> stored {} files", label, why, saved.stored);
        } catch (Exception e) {
            LOG.warn("[cacheteria] could not store {}: {}", label, e.getMessage());
        }
        return null;
    }

    private static List<String> captureProjectState(
            Rule rule,
            MavenProject p,
            File artifactBefore,
            Set<String> compileRootsBefore,
            Set<String> testRootsBefore) {
        Path basedir = p.getBasedir().toPath().toAbsolutePath().normalize();
        List<String> state = new ArrayList<>();
        File artifactAfter = p.getArtifact() != null ? p.getArtifact().getFile() : null;
        if (artifactAfter != null
                && (!artifactAfter.equals(artifactBefore) || (rule == Rule.COMPILE && artifactAfter.isDirectory()))) {
            state.add("artifact:" + toModuleRelative(basedir, artifactAfter.toPath()));
        }
        for (String root : p.getCompileSourceRoots()) {
            if (!compileRootsBefore.contains(root)) {
                state.add("compile_root:" + toModuleRelative(basedir, Path.of(root)));
            }
        }
        for (String root : p.getTestCompileSourceRoots()) {
            if (!testRootsBefore.contains(root)) {
                state.add("test_root:" + toModuleRelative(basedir, Path.of(root)));
            }
        }
        return state;
    }

    private static String toModuleRelative(Path basedir, Path target) {
        Path norm = target.toAbsolutePath().normalize();
        if (!norm.startsWith(basedir) || norm.equals(basedir)) {
            throw new IllegalStateException("project state path outside module basedir: " + norm);
        }
        return basedir.relativize(norm).toString().replace('\\', '/');
    }

    private static void replayProjectState(MavenProject p, MojoExecution m, List<String> state) {
        File basedir = p.getBasedir();
        for (String entry : state) {
            int sep = entry.indexOf(':');
            if (sep <= 0) {
                continue;
            }
            String kind = entry.substring(0, sep);
            File dir = new File(basedir, entry.substring(sep + 1));
            switch (kind) {
                case "artifact" -> {
                    dir.mkdirs();
                    if (p.getArtifact() != null) {
                        p.getArtifact().setFile(dir);
                    }
                }
                case "compile_root" -> {
                    dir.mkdirs();
                    String abs = dir.getAbsolutePath();
                    if (!p.getCompileSourceRoots().contains(abs)) {
                        p.addCompileSourceRoot(abs);
                    }
                }
                case "test_root" -> {
                    dir.mkdirs();
                    String abs = dir.getAbsolutePath();
                    if (!p.getTestCompileSourceRoots().contains(abs)) {
                        p.addTestCompileSourceRoot(abs);
                    }
                }
                default -> {}
            }
        }
        if (m.getLifecyclePhase() != null) {
            p.addLifecyclePhase(m.getLifecyclePhase());
        }
    }

    /** Prefer "classpath > core-1.0.jar" over the less specific "classpath". */
    static String describe(List<String> changed) {
        List<String> specific = changed.stream()
                .filter(c -> c.contains(" > ") || changed.stream().noneMatch(d -> d.startsWith(c + " > ")))
                .toList();
        int max = 4;
        String s = String.join(", ", specific.subList(0, Math.min(max, specific.size())));
        return specific.size() > max ? s + ", +" + (specific.size() - max) + " more" : s;
    }

    private static String text(String name, String value) {
        return "{\"kind\":\"text\",\"name\":" + q(name) + ",\"value\":" + q(value) + "}";
    }
}
