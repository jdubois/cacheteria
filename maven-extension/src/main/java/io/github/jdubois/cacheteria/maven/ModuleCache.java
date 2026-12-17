package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import io.github.jdubois.cacheteria.maven.CacheteriaMojosExecutionStrategy.Prepared;
import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.StringJoiner;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** One speculative restore for a fresh Java module. Maven still runs both resource goals in order. */
final class ModuleCache implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final MavenSession session;
    private final CacheteriaClient client;
    private final List<MojoExecution> members;
    private final Map<MojoExecution, Hit> hits = new IdentityHashMap<>();
    private final Path base;
    private RestoreStage stage;
    private String pending;
    private int completed;

    record Hit(Prepared request, CacheteriaClient.Response response, RestoreStage.Publication publication) {}

    private ModuleCache(MavenSession session, CacheteriaClient client, List<MojoExecution> members) {
        this.session = session;
        this.client = client;
        this.members = members;
        base = session.getCurrentProject().getBasedir().toPath();
    }

    static ModuleCache plan(List<MojoExecution> plan, MavenSession session, CacheteriaClient client) {
        if (plan.size() < 5
                || plan.size() > 9
                || !"jar".equals(session.getCurrentProject().getPackaging())
                || !Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.module", "true"))
                || "1".equals(System.getenv("CACHETERIA_BENCH_READ_ONLY"))
                || "1".equals(System.getenv("CACHETERIA_CAPTURE_INPUTS"))) {
            return null;
        }
        int start = isDefault(plan.get(0), "clean", "clean", "clean") ? 1 : 0;
        int end = plan.size();
        // Only group a complete Java segment. Checkstyle has checkout-local reports
        // and ModiTect must see the exact plain JAR, so keep both outside the group.
        if (Rule.of(plan.get(start)) == Rule.CHECKSTYLE
                && "validate".equals(plan.get(start).getLifecyclePhase())) {
            start++;
        }
        if (Rule.of(plan.get(end - 1)) == Rule.MODITECT && isDefault(plan.get(end - 2), "jar", "jar", "package")) {
            end--;
        }
        List<MojoExecution> build = plan.subList(start, end);
        if (build.size() < 5
                || build.size() > 6
                || !isResource(build.get(0), "resources", "resources")
                || !isDefault(build.get(1), "compiler", "compile", "compile")
                || !isResource(build.get(2), "testResources", "test-resources")
                || !isDefault(build.get(3), "compiler", "testCompile", "test-compile")
                || !isDefault(build.get(4), "surefire", "test", "test")
                || (build.size() == 6 && !isDefault(build.get(5), "jar", "jar", "package"))
                || TestPolicy.freshReason(session, build.get(4)) != null
                || TestLease.waitMillis(session) != 0) {
            return null;
        }
        var p = session.getCurrentProject();
        try {
            if (p.getTestResources().stream()
                    .anyMatch(r -> r.getDirectory() == null || !missing(Path.of(r.getDirectory())))) {
                return null;
            }
            File tests = new File(p.getBuild().getTestOutputDirectory());
            MojoExecution copy = build.get(2);
            var resources = copy.getConfiguration() == null
                    ? null
                    : copy.getConfiguration().getChild("resources");
            if (copy.getVersion() == null
                    || !copy.getVersion().startsWith("3.")
                    || resources == null
                    || resources.getChildCount() != 0
                    || resources.getValue() != null
                    || !"${project.testResources}".equals(resources.getAttribute("default-value"))
                    || !tests.equals(ConfigNormalizer.evalFile(copy, session, p, "outputDirectory", tests))
                    || !copy.getPlugin().getDependencies().isEmpty()) {
                return null;
            }
        } catch (ExpressionEvaluationException | IllegalArgumentException e) {
            LOG.debug("[cacheteria] Cannot determine test resource output", e);
            return null;
        }
        return new ModuleCache(
                session, client, build.stream().filter(m -> Rule.of(m) != null).toList());
    }

    private static boolean isResource(MojoExecution m, String goal, String phase) {
        // Maven 4 maps the legacy process-* phases to after:*.
        return isDefault(m, "resources", goal, "process-" + phase) || isDefault(m, "resources", goal, "after:" + phase);
    }

    private static boolean isDefault(MojoExecution m, String plugin, String goal, String phase) {
        return m.getSource() == MojoExecution.Source.LIFECYCLE
                && phase.equals(m.getLifecyclePhase())
                && "org.apache.maven.plugins".equals(m.getGroupId())
                && ("maven-" + plugin + "-plugin").equals(m.getArtifactId())
                && goal.equals(m.getGoal())
                && ("default-" + goal).equals(m.getExecutionId());
    }

    private static boolean missing(Path path) {
        return Files.notExists(path, LinkOption.NOFOLLOW_LINKS);
    }

    static void checkInputs(MojoExecution m, Rule rule, MavenSession session, MavenProject p, List<File> outputs)
            throws ExpressionEvaluationException {
        var build = p.getBuild();
        File target = new File(p.getBasedir(), "target");
        if (!target.equals(new File(build.getDirectory()))
                || !new File(target, "classes").equals(new File(build.getOutputDirectory()))
                || !new File(target, "test-classes").equals(new File(build.getTestOutputDirectory()))
                || Files.isSymbolicLink(target.toPath())
                || Files.isSymbolicLink(Path.of(build.getOutputDirectory()))
                || Files.isSymbolicLink(Path.of(build.getTestOutputDirectory()))
                || outputs.stream().skip(rule == Rule.COMPILE ? 1 : 0).anyMatch(f -> !missing(f.toPath()))) {
            throw new IllegalStateException("requires fresh standard outputs");
        }
        boolean standard =
                switch (rule) {
                    case COMPILE ->
                        outputs.get(0).equals(new File(build.getOutputDirectory()))
                                && outputs.get(1).equals(new File(target, "generated-sources/annotations"))
                                && (missing(outputs.get(0).toPath())
                                        || !"none".equalsIgnoreCase(ConfigNormalizer.evalString(m, session, "proc")));
                    case TEST_COMPILE ->
                        outputs.get(0).equals(new File(build.getTestOutputDirectory()))
                                && outputs.get(1).equals(new File(target, "generated-test-sources/test-annotations"));
                    case SUREFIRE ->
                        outputs.get(0).equals(new File(target, "surefire-reports"))
                                && p.getArtifacts().stream()
                                        .noneMatch(a -> "org.testcontainers".equals(a.getGroupId()));
                    case JAR ->
                        outputs.get(0).getParentFile().equals(target)
                                && !Rule.usesRuntimeManifest(m.getConfiguration())
                                && !ConfigNormalizer.hasValue(m, session, "classifier");
                    default -> false;
                };
        if (!standard) {
            throw new IllegalStateException("requires standard Java lifecycle inputs");
        }
    }

    List<MojoExecution> members() {
        return members;
    }

    void lookup(List<Prepared> goals) throws IOException {
        stage = new RestoreStage();
        StringJoiner json = new StringJoiner(",");
        for (int i = 0; i < members.size(); i++) {
            // Each edge names the producer of a leading classpath or JAR input.
            String inputs =
                    switch (Rule.of(members.get(i))) {
                        case COMPILE -> "\"input\":\"classpath\"";
                        case TEST_COMPILE -> "\"input\":\"classpath\",\"edges\":[0]";
                        case SUREFIRE -> "\"input\":\"classpath\",\"edges\":[1,0]";
                        case JAR -> "\"input\":\"sources\",\"edges\":[0]";
                        default -> throw new IllegalStateException("unexpected module member");
                    };
            json.add("{" + inputs + ",\"lookup\":{" + goals.get(i).json() + "}}");
        }
        var response = client.call(
                "lookup_module",
                "{\"op\":\"lookup_module\",\"base\":" + q(base.toString()) + ",\"stage\":"
                        + q(stage.directory.toString()) + ",\"id\":"
                        + q(goals.get(0).id() + ":module:" + goals.size())
                        + ",\"goals\":[" + json + "]}");
        if (response.results.isEmpty()) {
            pending = response.key;
            return;
        }
        if (response.results.size() != goals.size()) {
            throw new IOException("incomplete module hit");
        }
        for (int i = 0; i < goals.size(); i++) {
            Prepared goal = goals.get(i);
            MojoExecution m = members.get(i);
            Rule rule = Rule.of(m);
            var result = response.results.get(i);
            CacheteriaMojosExecutionStrategy.validateState(rule, result.state, goal.compilerInputs());
            var files = stage.publication(base, goal.outputs(), result.files, rule.isJar());
            hits.put(m, new Hit(goal, result, files));
        }
        stage.validate(hits.values().stream().map(Hit::publication).toList());
    }

    boolean hasHit() {
        return !hits.isEmpty();
    }

    Hit publish(MojoExecution m) throws IOException {
        Hit hit = hits.get(m);
        Rule rule = Rule.of(m);
        if (rule == Rule.TEST_COMPILE && !missing(hit.request.outputs().get(0).toPath())) {
            throw new IOException("test resources appeared");
        }
        if (rule == Rule.JAR && !Files.isDirectory(base.resolve("target/classes"))) {
            throw new IOException("missing classes directory for JAR");
        }
        hit.publication.publish();
        return hit;
    }

    void completed() {
        completed++;
    }

    void fallback(Exception e) {
        if (e instanceof IOException) {
            LOG.warn("[cacheteria] {} falling back to individual goals: {}", base, e.getMessage());
        }
        LOG.debug("[cacheteria] {} module lookup unavailable: {}", base, e.getMessage(), e);
        discard();
    }

    void discard() {
        hits.clear();
        pending = null;
    }

    void finish() {
        if (hasHit()) {
            LOG.info(
                    "[cacheteria] MODULE HIT {} ({} goals)",
                    session.getCurrentProject().getArtifactId(),
                    hits.size());
        } else if (pending != null && completed == members.size()) {
            try {
                var saved = client.call(
                        "save_module",
                        "{\"op\":\"save_module\",\"base\":" + q(base.toString()) + ",\"key\":" + q(pending) + "}");
                if (saved.stored != members.size()) {
                    throw new IOException("incomplete module index");
                }
            } catch (IOException e) {
                LOG.warn("[cacheteria] could not index module {}: {}", base, e.getMessage());
            }
        }
    }

    @Override
    public void close() {
        if (stage != null) {
            stage.close();
        }
    }
}
