package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;
import javax.xml.XMLConstants;
import javax.xml.parsers.DocumentBuilder;
import javax.xml.parsers.DocumentBuilderFactory;
import javax.xml.parsers.ParserConfigurationException;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.w3c.dom.Element;

/** Kotlin compilation, packaging and integration-test rules. */
final class Extended {
    private static final String KOTLIN_OUTPUT = Extended.class.getName() + ".kotlin:";

    private Extended() {}

    static boolean followsKotlin(MavenProject project, Path dir) throws IOException {
        Object expected = project.getContextValue(KOTLIN_OUTPUT + dir.normalize());
        return expected instanceof List<?> files && !files.isEmpty() && files.equals(classes(dir));
    }

    private static List<Path> classes(Path dir) throws IOException {
        try (var files = Files.walk(dir)) {
            return files.filter(path -> path.toString().endsWith(".class"))
                    .sorted()
                    .toList();
        }
    }

    static List<File> outputs(Rule rule, MojoExecution m, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        var build = p.getBuild();
        File target = new File(build.getDirectory());
        return switch (rule) {
            case KOTLIN -> List.of(new File(build.getOutputDirectory()));
            case KOTLIN_TEST -> List.of(new File(build.getTestOutputDirectory()));
            case BUNDLE -> List.of(new File(build.getOutputDirectory(), "META-INF/MANIFEST.MF"));
            case MODITECT -> {
                String name = build.getFinalName() + ".jar";
                yield List.of(
                        new File(target, name), new File(target, "modules/" + name), new File(target, "moditect"));
            }
            case FAILSAFE -> List.of(new File(target, "failsafe-reports"));
            case QUARKUS ->
                List.of(
                        new File(target, "quarkus-app"),
                        new File(target, "quarkus-artifact.properties"),
                        new File(target, "quarkus"));
            case SHADE, REPACKAGE -> {
                String classifier = ConfigNormalizer.evalString(
                        m, session, rule == Rule.SHADE ? "shadedClassifierName" : "classifier");
                if (rule == Rule.REPACKAGE && (classifier == null || classifier.isEmpty())) {
                    String name = build.getFinalName() + ".jar";
                    yield List.of(new File(target, name), new File(target, name + ".original"));
                }
                require(
                        classifier != null && classifier.matches("[a-zA-Z0-9_.-]+"),
                        "requires a separate archive classifier");
                require(
                        p.getAttachedArtifacts().stream().noneMatch(a -> classifier.equals(a.getClassifier())),
                        "classifier already attached");
                yield List.of(new File(target, build.getFinalName() + "-" + classifier + ".jar"));
            }
            default -> throw new IllegalArgumentException(rule.name());
        };
    }

    static void check(Rule rule, MojoExecution m, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException, IOException {
        require(
                !ConfigNormalizer.evalBoolean(m, session, "skip", false)
                        && m.getPlugin().getDependencies().isEmpty(),
                "skipped execution or custom plugin dependencies");
        List<File> outputs = outputs(rule, m, session, p);
        File primary = outputs.get(0);
        if (rule == Rule.BUNDLE) {
            absent(
                    m,
                    session,
                    "instructions",
                    "archive",
                    "classifier",
                    "supportedProjectTypes",
                    "packaging",
                    "excludeDependencies",
                    "dumpClasspath",
                    "dumpInstructions");
            for (String option : List.of(
                    "rebuildBundle",
                    "supportIncrementalBuild",
                    "unpackBundle",
                    "exportScr",
                    "createDependencyReducedPom")) {
                require(
                        !ConfigNormalizer.evalBoolean(m, session, option, false),
                        "unsupported bundle option: " + option);
            }
            BundleManifest.check(m, session, p, primary);
            return;
        }
        if (rule.isKotlin()) {
            boolean test = rule == Rule.KOTLIN_TEST;
            require(
                    primary.equals(ConfigNormalizer.evalFile(m, session, p, test ? "testOutput" : "output", primary))
                            && !ConfigNormalizer.evalBoolean(m, session, "myIncremental", false)
                            && !ConfigNormalizer.evalBoolean(m, session, "generateCompilerRefIndex", false),
                    "requires non-incremental Kotlin with standard output");
            absent(
                    m,
                    session,
                    "jdkHome",
                    "jdkToolchain",
                    "compilerPlugins",
                    "pluginOptions",
                    "scriptTemplates",
                    "args");
            if (primary.exists()) {
                try (var paths = Files.walk(primary.toPath())) {
                    require(
                            paths.noneMatch(path -> path.toString().endsWith(".class")
                                    || path.toString().endsWith(".kotlin_module")
                                    || Files.isSymbolicLink(path)),
                            "non-clean Kotlin output");
                }
            }
            return;
        }
        if (rule != Rule.MODITECT && (rule != Rule.REPACKAGE || outputs.size() == 1)) {
            for (File output : outputs) {
                require(Files.notExists(output.toPath()), "pre-existing output: " + output);
            }
        }
        require(
                "jar".equals(p.getPackaging())
                        && p.getArtifact().getFile() != null
                        && p.getArtifact().getFile().isFile(),
                "requires a packaged main JAR");
        File target = new File(p.getBuild().getDirectory());
        switch (rule) {
            case MODITECT -> {
                absent(m, session, "modules", "exclusions", "jvmVersion");
                var module = m.getConfiguration().getChild("module");
                var args = ConfigNormalizer.evalStringList(m, session, "jdepsExtraArgs");
                require(
                        module != null
                                && module.getChildCount() == 1
                                && module.getChild("moduleInfo") != null
                                && (args.isEmpty()
                                        || (args.size() == 1 && args.get(0).matches("--multi-release=[0-9]+")))
                                && ConfigNormalizer.evalBoolean(m, session, "failOnWarning", true)
                                && primary.equals(p.getArtifact().getFile())
                                && primary.getParentFile().equals(target)
                                && outputs.get(1)
                                        .getParentFile()
                                        .equals(ConfigNormalizer.evalFile(m, session, p, "outputDirectory", null))
                                && outputs.get(2)
                                        .equals(ConfigNormalizer.evalFile(m, session, p, "workingDirectory", null))
                                && Files.notExists(
                                        outputs.get(1).getParentFile().toPath())
                                && Files.notExists(outputs.get(2).toPath()),
                        "requires fresh ModiTect main JAR generation with standard outputs");
                for (var child : module.getChild("moduleInfo").getChildren()) {
                    require(
                            Set.of("exports", "addServiceUses").contains(child.getName()) && child.getChildCount() == 0,
                            "unsupported ModiTect module configuration");
                }
            }
            case FAILSAFE -> {
                File summary = new File(primary, "failsafe-summary.xml");
                require(
                        primary.equals(ConfigNormalizer.evalFile(m, session, p, "reportsDirectory", primary))
                                && summary.equals(ConfigNormalizer.evalFile(m, session, p, "summaryFile", summary))
                                && !ConfigNormalizer.evalBoolean(m, session, "skipITs", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "skipTests", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "skipExec", false),
                        "requires standard Failsafe reports and active tests");
            }
            case SHADE -> {
                require(
                        ConfigNormalizer.evalBoolean(m, session, "shadedArtifactAttached", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "createDependencyReducedPom", true)
                                && !ConfigNormalizer.evalBoolean(m, session, "shadeTestJar", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "createSourcesJar", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "createTestSourcesJar", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "minimizeJar", false)
                                && target.equals(ConfigNormalizer.evalFile(m, session, p, "outputDirectory", target))
                                && p.getArtifactId()
                                        .equals(ConfigNormalizer.evalString(m, session, "shadedArtifactId")),
                        "requires attached Shade output without POM rewriting");
                absent(
                        m,
                        session,
                        "outputFile",
                        "finalName",
                        "extraArtifacts",
                        "extraJars",
                        "transformers",
                        "shaderHint");
            }
            case REPACKAGE -> {
                require(
                        ConfigNormalizer.evalBoolean(m, session, "attach", true)
                                && !ConfigNormalizer.evalBoolean(m, session, "executable", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "includeSystemScope", false)
                                && target.equals(ConfigNormalizer.evalFile(m, session, p, "outputDirectory", target))
                                && p.getBuild()
                                        .getFinalName()
                                        .equals(ConfigNormalizer.evalString(m, session, "finalName")),
                        "requires a standard attached Spring Boot JAR");
                absent(m, session, "layoutFactory", "layers", "embeddedLaunchScript");
                if (outputs.size() == 2) {
                    String layout = ConfigNormalizer.evalString(m, session, "layout");
                    require(
                            primary.equals(p.getArtifact().getFile())
                                    && primary.getParentFile().equals(target)
                                    && (layout == null || "JAR".equals(layout)),
                            "requires standard Spring Boot main JAR replacement");
                }
            }
            case QUARKUS -> {
                require(
                        "fast-jar".equals(CacheteriaClient.prop(session, "quarkus.package.jar.type", null))
                                && System.getenv().keySet().stream().noneMatch(key -> key.startsWith("QUARKUS_"))
                                && !Boolean.parseBoolean(
                                        CacheteriaClient.prop(session, "quarkus.native.enabled", "false"))
                                && !ConfigNormalizer.evalBoolean(m, session, "attachSboms", false)
                                && !ConfigNormalizer.evalBoolean(m, session, "attachRunnerAsMainArtifact", false)
                                && target.equals(ConfigNormalizer.evalFile(m, session, p, "buildDirectory", target)),
                        "requires an explicit Quarkus fast-jar build");
                absent(m, session, "appArtifact", "systemProperties");
            }
            default -> throw new IllegalArgumentException(rule.name());
        }
    }

    static List<File> dependencies(MavenProject p) {
        List<File> files = new ArrayList<>();
        for (var artifact : p.getArtifacts()) {
            File file = artifact.getFile();
            require(file != null && file.isFile(), "unresolved packaging dependency: " + artifact.getId());
            files.add(file);
        }
        return files;
    }

    static List<File> inputs(Rule rule, MojoExecution m, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        List<File> files = new ArrayList<>();
        for (MavenProject parent = p; parent != null; parent = parent.getParent()) {
            if (parent.getFile() != null) {
                files.add(parent.getFile());
            }
        }
        if (rule == Rule.BUNDLE) {
            files.add(new File(p.getBuild().getOutputDirectory()));
            p.getCompileSourceRoots().forEach(r -> files.add(new File(r)));
            p.getResources().forEach(r -> files.add(new File(r.getDirectory())));
        } else if (rule.isKotlin()) {
            boolean test = rule == Rule.KOTLIN_TEST;
            files.add(new File(p.getBasedir(), test ? "src/test/kotlin" : "src/main/kotlin"));
            for (String root : test ? p.getTestCompileSourceRoots() : p.getCompileSourceRoots()) {
                files.add(new File(root));
            }
            for (String root : ConfigNormalizer.evalStringList(m, session, "sourceDirs")) {
                files.add(ConfigNormalizer.alignToBase(new File(root), p.getBasedir()));
            }
        } else if (rule != Rule.MODITECT) {
            // In-place packagers key the original bytes before the main JAR is overwritten.
            if (rule != Rule.REPACKAGE || outputs(rule, m, session, p).size() == 1) {
                files.add(p.getArtifact().getFile());
            }
            files.add(new File(p.getBuild().getOutputDirectory()));
            if (rule == Rule.FAILSAFE) {
                files.add(new File(p.getBuild().getDirectory(), "quarkus-app"));
                for (var attached : p.getAttachedArtifacts()) {
                    require(attached.getFile() != null && attached.getFile().isFile(), "missing attached test input");
                    files.add(attached.getFile());
                }
            }
            if (rule == Rule.QUARKUS) {
                String extra = CacheteriaClient.prop(session, "cacheteria.quarkusInputs", null);
                require(extra != null && !extra.isBlank(), "declare deployment inputs with -Dcacheteria.quarkusInputs");
                File inputs = ConfigNormalizer.alignToBase(new File(extra), p.getBasedir());
                require(inputs.isDirectory(), "missing Quarkus deployment inputs");
                files.add(inputs);
                files.add(new File(p.getBasedir(), "config"));
                files.add(new File(p.getBasedir(), ".env"));
            }
        }
        return files;
    }

    static String metadata(
            Rule rule,
            MavenSession session,
            MavenProject p,
            CacheteriaClient client,
            List<File> inputs,
            List<File> cp) {
        List<String> inputNames = new ArrayList<>();
        inputs.forEach(file -> inputNames.add(file.getPath()));
        if (rule == Rule.FAILSAFE) {
            // Maven 4 attaches a consumer POM with a new temporary name on every run.
            // Its bytes and position remain fingerprinted by the ordered sources component.
            for (var attached : p.getAttachedArtifacts()) {
                if ("consumer".equals(attached.getClassifier())
                        && "pom".equals(attached.getType())
                        && attached.getClass()
                                .getName()
                                .equals("org.apache.maven.internal.transformation.impl.TransformedArtifact")) {
                    File file = attached.getFile();
                    if (file.getName().matches("consumer-[0-9]+\\.pom")) {
                        inputNames.set(inputs.indexOf(file), "maven4-consumer-pom-v1");
                    }
                }
            }
        }
        StringBuilder result = new StringBuilder("extended-v1\n")
                .append(rule)
                .append('\n')
                .append(p.getId())
                .append('\n')
                .append(p.getBuild().getFinalName())
                .append('\n')
                .append(inputNames)
                .append('\n')
                .append(cp);
        for (var a : p.getArtifacts()) {
            result.append('\n')
                    .append(a.getId())
                    .append(':')
                    .append(a.getScope())
                    .append(':')
                    .append(a.isOptional());
        }
        if (rule == Rule.QUARKUS || rule == Rule.REPACKAGE) {
            p.getProperties().stringPropertyNames().stream()
                    .sorted()
                    .forEach(k -> result.append('\n')
                            .append(k)
                            .append('=')
                            .append(p.getProperties().getProperty(k)));
        }
        return ConfigNormalizer.relativize(result.toString(), session, p, client);
    }

    static void validate(Rule rule, MavenProject p, List<File> outputs) throws Exception {
        File primary = outputs.get(0);
        if (rule == Rule.BUNDLE) {
            BundleManifest.validate(primary.toPath());
        } else if (rule.isKotlin()) {
            require(primary.isDirectory(), "no Kotlin output");
            p.setContextValue(KOTLIN_OUTPUT + primary.toPath().normalize(), classes(primary.toPath()));
        } else if (rule == Rule.FAILSAFE) {
            checkSummary(new File(primary, "failsafe-summary.xml"));
        } else if (rule == Rule.QUARKUS) {
            require(
                    new File(primary, "quarkus-run.jar").isFile()
                            && outputs.get(1).isFile(),
                    "missing fast-jar outputs");
        } else {
            require(primary.isFile(), "missing attached JAR");
        }
    }

    static DocumentBuilder reportReader() throws ParserConfigurationException {
        var factory = DocumentBuilderFactory.newDefaultInstance();
        factory.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
        factory.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
        factory.setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "");
        return factory.newDocumentBuilder();
    }

    record TestCounts(int completed, int skipped) {}

    // integration-test defers failure to verify, so runner.run() returning is not evidence of success.
    static TestCounts checkSummary(File file) throws Exception {
        Element root = reportReader().parse(file).getDocumentElement();
        var messages = root.getElementsByTagName("failureMessage");
        int completed = count(root, "completed");
        int skipped = count(root, "skipped");
        require(
                "failsafe-summary".equals(root.getTagName())
                        && (!root.hasAttribute("result") || Set.of("0", "null").contains(root.getAttribute("result")))
                        && "false".equals(root.getAttribute("timeout"))
                        && count(root, "errors") == 0
                        && count(root, "failures") == 0
                        && (root.getElementsByTagName("flakes").getLength() == 0 || count(root, "flakes") == 0)
                        && completed > skipped
                        && (messages.getLength() == 0
                                || (messages.getLength() == 1
                                        && "true".equals(((Element) messages.item(0)).getAttribute("xsi:nil"))
                                        && messages.item(0).getTextContent().isBlank())),
                "Failsafe summary does not establish success");
        return new TestCounts(completed, skipped);
    }

    private static int count(Element root, String field) {
        var nodes = root.getElementsByTagName(field);
        require(nodes.getLength() == 1, "invalid Failsafe summary");
        int count = Integer.parseInt(nodes.item(0).getTextContent().trim());
        require(count >= 0, "negative Failsafe count");
        return count;
    }

    private static void absent(MojoExecution m, MavenSession session, String... names)
            throws ExpressionEvaluationException {
        for (String name : names) {
            require(!ConfigNormalizer.hasValue(m, session, name), "unsupported option: " + name);
        }
    }

    private static void require(boolean condition, String reason) {
        if (!condition) {
            throw new IllegalStateException(reason);
        }
    }
}
