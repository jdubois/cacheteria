package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.paths;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.stream.Stream;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.execution.ExecutionEvent;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.lifecycle.LifecycleExecutionException;
import org.apache.maven.lifecycle.internal.DependencyContext;
import org.apache.maven.lifecycle.internal.ExecutionEventCatapult;
import org.apache.maven.lifecycle.internal.MojoExecutor;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.MojoExecutionRunner;
import org.apache.maven.plugin.MojosExecutionStrategy;
import org.apache.maven.project.MavenProject;
import org.apache.maven.project.MavenProjectHelper;
import org.eclipse.sisu.Priority;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Replaces Maven's default mojo execution loop: allow-listed mojos are looked up in the cacheteria
 * engine and skipped on a hit (their outputs are restored); on a miss they run and their new output
 * files are stored.
 */
@Named
@Singleton
@Priority(10)
public class CacheteriaMojosExecutionStrategy implements MojosExecutionStrategy {

    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private static final boolean TRACE = System.getenv("CACHETERIA_TRACE") != null;

    private final CacheteriaClient client;
    private final MojoExecutor executor;
    private final MavenProjectHelper projectHelper;
    private final ExecutionEventCatapult catapult;

    @Inject
    public CacheteriaMojosExecutionStrategy(
            CacheteriaClient client,
            MojoExecutor executor,
            MavenProjectHelper projectHelper,
            ExecutionEventCatapult catapult) {
        this.client = client;
        this.executor = executor;
        this.projectHelper = projectHelper;
        this.catapult = catapult;
    }

    @Override
    public void execute(List<MojoExecution> mojos, MavenSession session, MojoExecutionRunner runner)
            throws LifecycleExecutionException {
        DependencyContext context = null;
        for (MojoExecution m : mojos) {
            Rule rule = Rule.of(m);
            if (rule == null || !client.enabled(session)) {
                runner.run(m);
                context = null;
            } else {
                context = executeCached(m, rule, session, runner, mojos, context);
            }
        }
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
        Rule.Plan rulePlan;
        CacheteriaClient.Response lookup;
        long snapshot;
        try {
            long start = TRACE ? System.nanoTime() : 0;
            if (context == null) {
                context = executor.newDependencyContext(session, plan);
            }
            executor.ensureDependenciesAreResolved(m.getMojoDescriptor(), session, context);
            rule.checkDependenciesResolved(session, p, client);
            rulePlan = rule.plan(m, session, p);
            long resolved = TRACE ? System.nanoTime() : 0;
            String jvm = System.getProperty("java.vendor")
                    + " "
                    + System.getProperty("java.version")
                    + " "
                    + System.getProperty("os.name")
                    + " "
                    + System.getProperty("os.arch");
            String plugin = m.getGroupId() + ":" + m.getArtifactId() + ":" + m.getVersion() + ":" + m.getGoal();
            String config = ConfigNormalizer.normalize(m, session, p, client) + rulePlan.extraConfig();
            String json = "{\"op\":\"lookup\",\"id\":"
                    + q(id)
                    + ",\"base\":"
                    + q(base)
                    + ",\"components\":["
                    + text("resolution", "maven-plan-v1")
                    + ","
                    + text("plugin", plugin)
                    + ","
                    + text("jvm", jvm)
                    + ","
                    + text("config", config)
                    + ","
                    + "{\"kind\":\"files\",\"name\":\"sources\",\"paths\":"
                    + paths(rulePlan.sources())
                    + "},"
                    + "{\"kind\":\"classpath\",\"name\":\"classpath\",\"entries\":"
                    + paths(rule.classpath(p))
                    + "}]}";
            if (TRACE) {
                LOG.info(
                        "[cacheteria-trace] {}: dependency preparation {} us, lookup inputs {} us",
                        label,
                        (resolved - start) / 1000,
                        (System.nanoTime() - resolved) / 1000);
            }
            lookup = client.call(json);
            if (lookup.hit) {
                if (!rule.validHit(rulePlan, lookup.files)) {
                    throw new IllegalStateException("restored output missing or incomplete");
                }
                catapult.fire(ExecutionEvent.Type.MojoStarted, session, m);
                rule.onHit(p, rulePlan, projectHelper);
                if (m.getLifecyclePhase() != null) {
                    p.addLifecyclePhase(m.getLifecyclePhase());
                }
                catapult.fire(ExecutionEvent.Type.MojoSucceeded, session, m);
                client.hits.incrementAndGet();
                client.restoredFiles.addAndGet(lookup.files);
                LOG.info("[cacheteria] HIT  {} ({} files restored)", label, lookup.files);
                return context;
            }
            if (rule.cleanClassesBeforeMiss()) {
                deleteClassFiles(rulePlan.outputs().get(0).toPath());
            } else if (rule.isJar()) {
                Files.deleteIfExists(rulePlan.outputs().get(0).toPath());
            }
            snapshot = client.call("{\"op\":\"snapshot\",\"dirs\":" + paths(rulePlan.outputs()) + "}").snapshot;
        } catch (Exception e) {
            LOG.warn("[cacheteria] cache bypassed for {}: {}", label, e.getMessage());
            runner.run(m);
            return null;
        }

        runner.run(m); // a failing mojo throws here, so failures are never cached
        client.misses.incrementAndGet();
        if (rule.isJar() && !rulePlan.outputs().get(0).isFile()) {
            LOG.warn("[cacheteria] could not store {}: expected archive was not created", label);
            return null;
        }
        try {
            CacheteriaClient.Response saved = client.call("{\"op\":\"save\",\"id\":"
                    + q(id)
                    + ",\"key\":"
                    + q(lookup.key)
                    + ",\"base\":"
                    + q(base)
                    + ",\"snapshot\":"
                    + snapshot
                    + "}");
            String why = lookup.first ? "first build" : "changed: " + describe(lookup.changed);
            LOG.info("[cacheteria] MISS {} ({}) -> stored {} files", label, why, saved.stored);
        } catch (IOException e) {
            LOG.warn("[cacheteria] could not store {}: {}", label, e.getMessage());
        }
        return null;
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

    private static void deleteClassFiles(Path dir) throws IOException {
        if (!Files.isDirectory(dir)) {
            return;
        }
        try (Stream<Path> s = Files.walk(dir)) {
            for (Path f : (Iterable<Path>) s.filter(x -> x.toString().endsWith(".class"))::iterator) {
                Files.deleteIfExists(f);
            }
        }
    }
}
