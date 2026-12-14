package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.slf4j.LoggerFactory;

/** A hit cannot replay the test plugin's in-memory record of already executed configurations. */
final class TestPlan {
    private TestPlan() {}

    private record Output(MojoExecution mojo, Path path) {
        Output(MojoExecution mojo, File file) throws IOException {
            this(mojo, file.getCanonicalFile().toPath());
            if (path.toString().contains("${") || path.toString().contains("<scoped:")) {
                throw new IllegalStateException("Unresolved test output");
            }
        }
    }

    static Map<MojoExecution, String> conflicts(List<MojoExecution> plan, MavenSession session) {
        var tests = plan.stream()
                .filter(m -> {
                    Rule rule = Rule.of(m);
                    return rule != null && rule.isTestExecution();
                })
                .toList();
        if (tests.size() < 2) {
            return Map.of();
        }
        var reasons = new IdentityHashMap<MojoExecution, String>();
        var outputs = new ArrayList<Output>();
        var project = session.getCurrentProject();
        var agents = new HashMap<String, File>();
        try {
            File target = new File(project.getBuild().getDirectory());
            boolean cacheFailsafe = TestPolicy.failsafeEnabled(session);
            for (MojoExecution m : plan) {
                if ("org.jacoco".equals(m.getGroupId())
                        && "jacoco-maven-plugin".equals(m.getArtifactId())
                        && ("prepare-agent".equals(m.getGoal()) || "prepare-agent-integration".equals(m.getGoal()))
                        && !ConfigNormalizer.evalBoolean(m, session, "skip", false)) {
                    String property = ConfigNormalizer.evalString(m, session, "propertyName");
                    String file = "prepare-agent".equals(m.getGoal()) ? "jacoco.exec" : "jacoco-it.exec";
                    agents.put(
                            property == null ? "argLine" : property,
                            ConfigNormalizer.evalFile(m, session, project, "destFile", new File(target, file)));
                }
                if (!tests.contains(m)) {
                    continue;
                }
                boolean failsafe = Rule.of(m) == Rule.FAILSAFE;
                if (failsafe && ConfigNormalizer.evalBoolean(m, session, "skipITs", false)) {
                    continue;
                }
                File reports = ConfigNormalizer.evalFile(
                        m,
                        session,
                        project,
                        "reportsDirectory",
                        new File(target, failsafe ? "failsafe-reports" : "surefire-reports"));
                outputs.add(new Output(m, reports));
                if (failsafe) {
                    File summary = ConfigNormalizer.evalFile(
                            m,
                            session,
                            project,
                            "summaryFile",
                            new File(target, "failsafe-reports/failsafe-summary.xml"));
                    outputs.add(new Output(m, summary));
                    // Uncached Failsafe can append to Surefire's restored data just as it
                    // would after a fresh unit run. It never restores a second session.
                    if (!cacheFailsafe) {
                        continue;
                    }
                }
                File coverage = coverage(m, session, agents, target);
                if (coverage != null) {
                    outputs.add(new Output(m, coverage));
                }
            }
        } catch (IOException | ExpressionEvaluationException | RuntimeException e) {
            LoggerFactory.getLogger("cacheteria")
                    .warn("[cacheteria] Cannot determine test output separation: {}", e.getMessage());
            tests.forEach(m ->
                    reasons.put(m, "Cannot establish separate test outputs; check reports and JaCoCo destinations"));
            return reasons;
        }
        for (int i = 0; i < outputs.size(); i++) {
            Output a = outputs.get(i);
            for (int j = i + 1; j < outputs.size(); j++) {
                Output b = outputs.get(j);
                if (a.mojo != b.mojo && (a.path.startsWith(b.path) || b.path.startsWith(a.path))) {
                    String reason = "Overlapping test outputs for " + label(a.mojo) + " and " + label(b.mojo) + " ("
                            + a.path.getFileName() + ")";
                    reasons.putIfAbsent(a.mojo, reason);
                    reasons.putIfAbsent(b.mojo, reason);
                }
            }
        }
        return reasons;
    }

    private static String label(MojoExecution m) {
        return (Rule.of(m) == Rule.FAILSAFE ? "failsafe" : "surefire") + " (" + m.getExecutionId() + ")";
    }

    private static File coverage(MojoExecution m, MavenSession session, Map<String, File> agents, File target)
            throws ExpressionEvaluationException, IOException {
        // A later prepare-agent-integration may replace the current argLine before Failsafe runs.
        var arg = m.getConfiguration() == null ? null : m.getConfiguration().getChild("argLine");
        String raw = arg == null ? null : arg.getValue();
        if (raw == null && arg != null) {
            raw = arg.getAttribute("default-value");
        }
        File projected = null;
        if (raw != null) {
            for (var entry : agents.entrySet()) {
                String token = "{" + entry.getKey() + "}";
                if (raw.contains("@" + token) || raw.contains("$" + token)) {
                    if (projected != null || raw.contains("-javaagent:")) {
                        throw new IllegalStateException("Ambiguous planned JaCoCo agents");
                    }
                    projected = entry.getValue();
                }
            }
        }
        if (projected != null) {
            return projected;
        }
        var p = session.getCurrentProject();
        String line = ConfigNormalizer.interpolateSurefireArgLine(
                ConfigNormalizer.evalString(m, session, "argLine"), session, p);
        Path dest = TestAgents.parse(line, p.getBasedir(), target).coverage();
        return dest == null ? null : new File(p.getBasedir(), dest.toString());
    }
}
