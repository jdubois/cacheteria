package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.paths;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Collections;
import java.util.List;
import java.util.stream.Stream;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.artifact.resolver.filter.CumulativeScopeArtifactFilter;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.lifecycle.LifecycleExecutionException;
import org.apache.maven.lifecycle.internal.LifecycleDependencyResolver;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.MojoExecutionRunner;
import org.apache.maven.plugin.MojosExecutionStrategy;
import org.apache.maven.project.MavenProject;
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
    private static final List<String> ALL_SCOPES = List.of("compile", "system", "provided", "runtime", "test");

    private final CacheteriaClient client;
    private final LifecycleDependencyResolver resolver;

    @Inject
    public CacheteriaMojosExecutionStrategy(CacheteriaClient client, LifecycleDependencyResolver resolver) {
        this.client = client;
        this.resolver = resolver;
    }

    @Override
    public void execute(List<MojoExecution> mojos, MavenSession session, MojoExecutionRunner runner)
            throws LifecycleExecutionException {
        for (MojoExecution m : mojos) {
            Rule rule = Rule.of(m);
            if (rule == null || !client.enabled(session)) {
                runner.run(m);
            } else {
                executeCached(m, rule, session, runner);
            }
        }
    }

    private void executeCached(MojoExecution m, Rule rule, MavenSession session, MojoExecutionRunner runner)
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
            // The default loop resolves dependencies lazily inside runner.run(); we need them first.
            resolver.resolveProjectDependencies(p, ALL_SCOPES, ALL_SCOPES, session, false, Collections.emptySet());
            // getArtifacts() is empty until a scope filter is set; Maven resets it before each mojo.
            p.setArtifactFilter(new CumulativeScopeArtifactFilter(ALL_SCOPES));
            rule.checkDependenciesResolved(p);
            String jvm = System.getProperty("java.vendor")
                    + " "
                    + System.getProperty("java.version")
                    + " "
                    + System.getProperty("os.name")
                    + " "
                    + System.getProperty("os.arch");
            String plugin = m.getGroupId() + ":" + m.getArtifactId() + ":" + m.getVersion() + ":" + m.getGoal();
            String json = "{\"op\":\"lookup\",\"id\":"
                    + q(id)
                    + ",\"base\":"
                    + q(base)
                    + ",\"components\":["
                    + text("plugin", plugin)
                    + ","
                    + text("jvm", jvm)
                    + ","
                    + text("config", ConfigNormalizer.normalize(m, session, p))
                    + ","
                    + "{\"kind\":\"files\",\"name\":\"sources\",\"paths\":"
                    + paths(rule.sources(p))
                    + "},"
                    + "{\"kind\":\"classpath\",\"name\":\"classpath\",\"entries\":"
                    + paths(rule.classpath(p))
                    + "}]}";
            lookup = client.call(json);
            if (lookup.hit) {
                client.hits.incrementAndGet();
                client.restoredFiles.addAndGet(lookup.files);
                LOG.info("[cacheteria] HIT  {} ({} files restored)", label, lookup.files);
                return;
            }
            if (rule.cleanClassesBeforeMiss()) {
                deleteClassFiles(rule.outputs(p).get(0).toPath());
            }
            snapshot = client.call("{\"op\":\"snapshot\",\"dirs\":" + paths(rule.outputs(p)) + "}").snapshot;
        } catch (Exception e) {
            LOG.warn("[cacheteria] cache bypassed for {}: {}", label, e.getMessage());
            runner.run(m);
            return;
        }

        runner.run(m); // a failing mojo throws here, so failures are never cached
        client.misses.incrementAndGet();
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
