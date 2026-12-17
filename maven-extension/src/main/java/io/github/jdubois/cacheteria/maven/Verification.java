package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.codehaus.plexus.util.xml.Xpp3Dom;

/** Bounded verification profiles. Checkstyle and PMD also produce reports. */
final class Verification {
    private Verification() {}

    static List<File> outputs(Rule rule, File target) {
        List<String> names =
                switch (rule) {
                    case CHECKSTYLE ->
                        List.of(
                                "checkstyle-result.xml",
                                "checkstyle-cachefile",
                                "checkstyle-checker.xml",
                                "checkstyle-header.txt",
                                "checkstyle-rules.xml");
                    case PMD -> List.of("pmd.xml", "pmd", "reports");
                    case SPOTLESS -> List.of("spotless-index");
                    case ENFORCER -> List.of();
                    default -> throw new IllegalArgumentException(rule.name());
                };
        return names.stream().map(name -> new File(target, name)).toList();
    }

    static List<File> inputs(Rule rule, MavenProject p) {
        List<File> files = new ArrayList<>();
        for (MavenProject parent = p; parent != null; parent = parent.getParent()) {
            if (parent.getFile() != null) {
                files.add(parent.getFile());
            }
        }
        if (rule != Rule.ENFORCER) {
            // Checkstyle scans the declared roots below, not arbitrary siblings under src.
            if (rule != Rule.CHECKSTYLE) {
                files.add(new File(p.getBasedir(), "src"));
            }
            p.getCompileSourceRoots().forEach(path -> files.add(new File(path)));
            p.getTestCompileSourceRoots().forEach(path -> files.add(new File(path)));
            p.getResources().forEach(r -> files.add(new File(r.getDirectory())));
            p.getTestResources().forEach(r -> files.add(new File(r.getDirectory())));
        }
        if (rule == Rule.CHECKSTYLE) {
            files.add(new File(p.getBasedir(), "LICENSE.txt"));
        }
        return files;
    }

    static String metadata(
            Rule rule,
            MojoExecution m,
            MavenSession session,
            MavenProject p,
            CacheteriaClient client,
            List<File> inputs)
            throws ExpressionEvaluationException {
        String extra = rule == Rule.PMD ? ConfigNormalizer.normalize(pmdFork(m), session, p, client) : "";
        String version = rule == Rule.CHECKSTYLE ? "checkstyle-v2" : "checks-v1";
        return version + "\n" + session.getSystemProperties().getProperty("maven.version") + "\n" + p.getId() + "\n"
                + ConfigNormalizer.relativize(inputs.toString(), session, p, client) + "\n" + extra;
    }

    static void check(Rule rule, MojoExecution m, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        require(!ConfigNormalizer.evalBoolean(m, session, "skip", false), "check skipped");
        require(rule == Rule.CHECKSTYLE || m.getPlugin().getDependencies().isEmpty(), "custom check dependencies");
        File target = new File(p.getBuild().getDirectory());
        for (File output : outputs(rule, target)) {
            require(!output.exists(), "pre-existing check output: " + output);
        }
        switch (rule) {
            case ENFORCER -> {
                Xpp3Dom rules = m.getConfiguration().getChild("rules");
                require(
                        rules != null
                                && rules.getChildCount() > 0
                                && ConfigNormalizer.evalBoolean(m, session, "fail", true)
                                && session.getSystemProperties().getProperty("maven.version") != null,
                        "unmodeled Enforcer execution");
                for (Xpp3Dom child : rules.getChildren()) {
                    require(
                            Set.of("requireJavaVersion", "requireMavenVersion").contains(child.getName())
                                    && child.getAttribute("implementation") == null,
                            "non-version Enforcer rule");
                }
                absent(m, session, "commandLineRules", "rulesToExecute", "rulesToSkip");
            }
            case SPOTLESS -> {
                absent(m, session, "filePatterns", "setLicenseHeaderYearsFromGitHistory");
                require(
                        !ConfigNormalizer.evalBoolean(m, session, "checkSkip", false)
                                && "UNIX".equals(ConfigNormalizer.evalString(m, session, "lineEndings"))
                                && p.getBasedir()
                                        .equals(ConfigNormalizer.evalFile(m, session, p, "baseDir", p.getBasedir()))
                                && target.equals(ConfigNormalizer.evalFile(m, session, p, "buildDir", target)),
                        "requires local UNIX Spotless Java profile");
                Xpp3Dom java = m.getConfiguration().getChild("java");
                require(java != null && java.getChildCount() > 0, "missing Spotless Java steps");
                for (Xpp3Dom child : m.getConfiguration().getChildren()) {
                    require(
                            Set.of(
                                            "java",
                                            "encoding",
                                            "baseDir",
                                            "buildDir",
                                            "checkSkip",
                                            "filePatterns",
                                            "setLicenseHeaderYearsFromGitHistory",
                                            "goal",
                                            "lineEndings",
                                            "m2eEnableForIncrementalBuild",
                                            "m2eIncrementalBuildMessageSeverity",
                                            "mavenSession",
                                            "project",
                                            "repositories",
                                            "repositorySystemSession",
                                            "skip")
                                    .contains(child.getName()),
                            "unsupported Spotless option: " + child.getName());
                }
                for (Xpp3Dom step : java.getChildren()) {
                    require(
                            Set.of("trimTrailingWhitespace", "endWithNewline").contains(step.getName()),
                            "external or custom Spotless step");
                }
            }
            case CHECKSTYLE -> {
                require(
                        "LICENSE.txt".equals(ConfigNormalizer.evalString(m, session, "headerLocation"))
                                && !ConfigNormalizer.evalBoolean(m, session, "skipExec", false)
                                && ConfigNormalizer.evalBoolean(m, session, "failOnViolation", true),
                        "requires default Checkstyle header and strict execution");
                absent(
                        m,
                        session,
                        "checkstyleRules",
                        "propertiesLocation",
                        "suppressionsLocation",
                        "sourceDirectories",
                        "sourceDirectory",
                        "testSourceDirectories",
                        "testSourceDirectory",
                        "propertyExpansion");
                var destinations = java.util.Map.of(
                        "cacheFile",
                        "checkstyle-cachefile",
                        "outputFile",
                        "checkstyle-result.xml",
                        "rulesFiles",
                        "checkstyle-rules.xml");
                for (String param : destinations.keySet()) {
                    File file = ConfigNormalizer.evalFile(m, session, p, param, null);
                    require(new File(target, destinations.get(param)).equals(file), "custom Checkstyle output");
                }
            }
            case PMD -> {
                MojoExecution fork = pmdFork(m);
                require(
                        "3.28.0".equals(m.getVersion())
                                && ConfigNormalizer.evalBoolean(m, session, "failOnViolation", true)
                                && !ConfigNormalizer.evalBoolean(m, session, "aggregate", false)
                                && !ConfigNormalizer.evalBoolean(fork, session, "skipPmdError", true)
                                && !ConfigNormalizer.evalBoolean(fork, session, "skip", false)
                                && !ConfigNormalizer.evalBoolean(fork, session, "analysisCache", false)
                                && !ConfigNormalizer.evalBoolean(fork, session, "includeTests", false)
                                && !ConfigNormalizer.evalBoolean(fork, session, "benchmark", false)
                                && "xml".equals(ConfigNormalizer.evalString(fork, session, "format"))
                                && new File(target, "reports")
                                        .equals(ConfigNormalizer.evalFile(fork, session, p, "outputDirectory", null))
                                && new File(target, "pmd/rulesets")
                                        .equals(ConfigNormalizer.evalFile(
                                                fork, session, p, "rulesetsTargetDirectory", null)),
                        "requires default local PMD reports and strict errors");
                require(
                        target.equals(ConfigNormalizer.evalFile(m, session, p, "targetDirectory", null))
                                && target.equals(ConfigNormalizer.evalFile(fork, session, p, "targetDirectory", null)),
                        "custom PMD target");
                absent(m, session, "excludeFromFailureFile");
                absent(fork, session, "rulesets", "excludeFromFailureFile", "jdkToolchain");
            }
            default -> throw new IllegalArgumentException(rule.name());
        }
    }

    private static MojoExecution pmdFork(MojoExecution m) {
        var forks =
                m.getForkedExecutions().values().stream().flatMap(List::stream).toList();
        require(forks.size() == 1 && "pmd".equals(forks.get(0).getGoal()), "unmodeled PMD fork");
        return forks.get(0);
    }

    private static void absent(MojoExecution m, MavenSession session, String... names)
            throws ExpressionEvaluationException {
        for (String name : names) {
            require(!ConfigNormalizer.hasValue(m, session, name), "unmodeled check option: " + name);
        }
    }

    private static void require(boolean condition, String reason) {
        if (!condition) {
            throw new IllegalStateException(reason);
        }
    }
}
