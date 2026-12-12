package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.lang.reflect.Method;
import java.nio.charset.Charset;
import java.nio.file.FileVisitOption;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TimeZone;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;
import org.apache.maven.artifact.Artifact;
import org.apache.maven.artifact.DependencyResolutionRequiredException;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.execution.scope.internal.MojoExecutionScope;
import org.apache.maven.model.Dependency;
import org.apache.maven.model.DependencyManagement;
import org.apache.maven.model.Organization;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.PluginParameterExpressionEvaluator;
import org.apache.maven.project.MavenProject;
import org.apache.maven.toolchain.Toolchain;
import org.apache.maven.toolchain.ToolchainManager;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.codehaus.plexus.util.xml.Xpp3Dom;
import org.eclipse.aether.RepositorySystem;
import org.eclipse.aether.artifact.ArtifactTypeRegistry;
import org.eclipse.aether.artifact.DefaultArtifact;
import org.eclipse.aether.collection.CollectRequest;
import org.eclipse.aether.graph.Exclusion;
import org.eclipse.aether.resolution.ArtifactResult;
import org.eclipse.aether.resolution.DependencyRequest;
import org.eclipse.aether.resolution.DependencyResolutionException;
import org.eclipse.aether.resolution.DependencyResult;

/**
 * Allow-list of cacheable mojos. Maven mojos do not declare their inputs and outputs, so each
 * supported goal is described explicitly here; everything else always runs.
 */
enum Rule {
    COMPILE("maven-compiler-plugin", "compile"),
    TEST_COMPILE("maven-compiler-plugin", "testCompile"),
    SUREFIRE("maven-surefire-plugin", "test"),
    SPOTLESS("com.diffplug.spotless", "spotless-maven-plugin", "check"),
    CHECKSTYLE("maven-checkstyle-plugin", "check"),
    PMD("maven-pmd-plugin", "check"),
    ENFORCER("maven-enforcer-plugin", "enforce"),
    KOTLIN("org.jetbrains.kotlin", "kotlin-maven-plugin", "compile"),
    KOTLIN_TEST("org.jetbrains.kotlin", "kotlin-maven-plugin", "test-compile"),
    SHADE("maven-shade-plugin", "shade"),
    REPACKAGE("org.springframework.boot", "spring-boot-maven-plugin", "repackage"),
    QUARKUS("io.quarkus.platform", "quarkus-maven-plugin", "build"),
    FAILSAFE("maven-failsafe-plugin", "integration-test"),
    JAR("maven-jar-plugin", "jar"),
    TEST_JAR("maven-jar-plugin", "test-jar");

    private static final Set<String> UNSUPPORTED_COMPILER_FLAGS = Set.of(
            "-d",
            "-s",
            "-h",
            "-processorpath",
            "--processor-path",
            "--processor-module-path",
            "--patch-module",
            "--module-source-path",
            "--upgrade-module-path",
            "-bootclasspath",
            "--system",
            "-cp",
            "-classpath",
            "--class-path",
            "--module-path",
            "-p");
    private static final Pattern LATE_PROP_PATTERN = Pattern.compile("@\\{([^}]+)}");

    private final String groupId;
    private final String artifactId;
    private final String goal;

    Rule(String artifactId, String goal) {
        this("org.apache.maven.plugins", artifactId, goal);
    }

    Rule(String groupId, String artifactId, String goal) {
        this.groupId = groupId;
        this.artifactId = artifactId;
        this.goal = goal;
    }

    static Rule of(MojoExecution m) {
        if ("io.quarkus".equals(m.getGroupId())
                && QUARKUS.artifactId.equals(m.getArtifactId())
                && QUARKUS.goal.equals(m.getGoal())) {
            return QUARKUS;
        }
        for (Rule r : values()) {
            if (r.groupId.equals(m.getGroupId())
                    && r.artifactId.equals(m.getArtifactId())
                    && r.goal.equals(m.getGoal())) {
                return r;
            }
        }
        return null;
    }

    boolean isCheck() {
        return this == SPOTLESS || this == CHECKSTYLE || this == PMD || this == ENFORCER;
    }

    boolean isCompiler() {
        return this == COMPILE || this == TEST_COMPILE;
    }

    boolean isKotlin() {
        return this == KOTLIN || this == KOTLIN_TEST;
    }

    boolean extended() {
        return isKotlin() || this == SHADE || this == REPACKAGE || this == QUARKUS || this == FAILSAFE;
    }

    boolean isJar() {
        return this == JAR || this == TEST_JAR;
    }

    static boolean usesRuntimeManifest(Xpp3Dom configuration) {
        Xpp3Dom archive = configuration == null ? null : configuration.getChild("archive");
        if (archive == null) {
            return false;
        }
        Xpp3Dom manifest = archive.getChild("manifest");
        // Expressions and custom implementations must not silently drop dependencies.
        return archive.getValue() != null
                || archive.getAttribute("implementation") != null
                || (manifest != null
                        && (manifest.getValue() != null
                                || manifest.getAttribute("implementation") != null
                                || manifest.getChild("addClasspath") != null
                                || manifest.getChild("addExtensions") != null))
                || archive.getChild("index") != null;
    }

    void checkCacheable(MojoExecution mojo, MavenSession session, MavenProject p)
            throws IOException, ExpressionEvaluationException {
        String version = mojo.getVersion();
        if (version == null
                || !(version.startsWith(isKotlin() ? "2." : "3.") || (this == REPACKAGE && version.startsWith("4.")))) {
            throw new IllegalStateException("unsupported plugin version: " + version);
        }
        Path basedir = Path.of(ConfigNormalizer.canonical(p.getBasedir()));
        for (File outDir : outputs(mojo, session, p)) {
            Path norm = Path.of(ConfigNormalizer.canonical(outDir));
            if (!norm.startsWith(basedir) || norm.equals(basedir)) {
                throw new IllegalStateException("output directory outside module basedir: " + outDir);
            }
        }
        if (isJar()) {
            checkJarCacheable(mojo, session, p);
            return;
        }
        if (isCheck()) {
            Verification.check(this, mojo, session, p);
            return;
        }
        if (extended()) {
            if (this == FAILSAFE) {
                checkSurefireCacheable(mojo, session, p);
            }
            Extended.check(this, mojo, session, p);
            return;
        }
        if (this != SUREFIRE) {
            checkCompilerCacheable(mojo, session, p);
            return;
        }
        checkSurefireCacheable(mojo, session, p);
    }

    private void checkJarCacheable(MojoExecution mojo, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        if ("pom".equals(p.getPackaging())) {
            throw new IllegalStateException("pom packaging skipped for jar cache");
        }
        if (ConfigNormalizer.evalBoolean(mojo, session, "useDefaultManifestFile", false)) {
            throw new IllegalStateException("deprecated useDefaultManifestFile set");
        }
        if (ConfigNormalizer.evalBoolean(mojo, session, "skipIfEmpty", false)) {
            throw new IllegalStateException("skipIfEmpty jar configuration runs uncached");
        }
        if (this == TEST_JAR && ConfigNormalizer.evalBoolean(mojo, session, "skip", false)) {
            throw new IllegalStateException("test-jar skipped");
        }
        Xpp3Dom dom = mojo.getConfiguration();
        Xpp3Dom archive = dom != null ? dom.getChild("archive") : null;
        if (archive != null && archive.getChild("pomPropertiesFile") != null) {
            throw new IllegalStateException("custom archive.pomPropertiesFile runs uncached");
        }
        if (archive != null && archive.getChild("manifestFile") != null) {
            File mf = evalArchiveManifestFile(mojo, session, p, archive.getChild("manifestFile"));
            if (mf == null || !mf.isFile()) {
                throw new IllegalStateException("configured manifestFile does not exist");
            }
        }
        boolean attach = isJarAttached(mojo, session);
        String classifier = effectiveJarClassifier(mojo, session);
        if (attach
                && classifier.isEmpty()
                && p.getArtifact() != null
                && p.getArtifact().getFile() != null
                && p.getArtifact().getFile().isFile()) {
            throw new IllegalStateException("project main artifact file is already set");
        }
        File classesDir = jarClassesDir(mojo, session, p);
        if (!classesDir.isDirectory()) {
            throw new IllegalStateException("classes directory does not exist: " + classesDir);
        }
    }

    private boolean isJarAttached(MojoExecution mojo, MavenSession session) throws ExpressionEvaluationException {
        boolean hasAttachParam = mojo.getMojoDescriptor() != null
                && mojo.getMojoDescriptor().getParameterMap() != null
                && mojo.getMojoDescriptor().getParameterMap().containsKey("attach");
        return !hasAttachParam || ConfigNormalizer.evalBoolean(mojo, session, "attach", true);
    }

    private String effectiveJarClassifier(MojoExecution mojo, MavenSession session)
            throws ExpressionEvaluationException {
        String c = ConfigNormalizer.evalString(mojo, session, "classifier");
        if (c == null) {
            return this == TEST_JAR ? "tests" : "";
        }
        return c.trim();
    }

    private File jarClassesDir(MojoExecution mojo, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        return this == TEST_JAR
                ? ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "testClassesDirectory",
                        new File(p.getBuild().getTestOutputDirectory()))
                : ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "classesDirectory",
                        new File(p.getBuild().getOutputDirectory()));
    }

    private static File evalArchiveManifestFile(
            MojoExecution mojo, MavenSession session, MavenProject p, Xpp3Dom manifestFileNode)
            throws ExpressionEvaluationException {
        String raw = manifestFileNode.getValue() != null
                ? manifestFileNode.getValue()
                : manifestFileNode.getAttribute("default-value");
        if (raw == null || raw.isBlank()) {
            return null;
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, mojo);
        try {
            Object v = ev.evaluate(raw);
            if (v == null) {
                return null;
            }
            if (v instanceof File f) {
                return ConfigNormalizer.alignToBase(f, p.getBasedir());
            }
            if (v instanceof Path path) {
                return ConfigNormalizer.alignToBase(path.toFile(), p.getBasedir());
            }
            return ConfigNormalizer.alignToBase(new File(v.toString().trim()), p.getBasedir());
        } catch (Exception e) {
            throw new ExpressionEvaluationException(raw, e);
        }
    }

    private void checkCompilerCacheable(MojoExecution mojo, MavenSession session, MavenProject p)
            throws IOException, ExpressionEvaluationException {
        if (!ConfigNormalizer.evalBoolean(mojo, session, "failOnError", true)) {
            throw new IllegalStateException("compiler failOnError=false is not cacheable");
        }
        String compilerId = ConfigNormalizer.evalString(mojo, session, "compilerId");
        if (compilerId != null && !"javac".equals(compilerId)) {
            throw new IllegalStateException("non-javac compilerId is not modeled: " + compilerId);
        }
        if (ConfigNormalizer.hasValue(mojo, session, "executable")) {
            throw new IllegalStateException("custom compiler executable is not modeled");
        }
        boolean multiRelease =
                this == COMPILE && ConfigNormalizer.evalBoolean(mojo, session, "multiReleaseOutput", false);
        if (multiRelease && ConfigNormalizer.evalString(mojo, session, "release") == null) {
            throw new IllegalStateException("multiReleaseOutput requires release");
        }
        checkCompilerArgs(ConfigNormalizer.evalStringList(mojo, session, "compilerArgs"), p.getBasedir());
        String singleArg = ConfigNormalizer.evalString(
                mojo, session, this == COMPILE ? "compilerArgument" : "testCompilerArgument");
        if (singleArg != null) {
            checkCompilerArgs(List.of(singleArg.split("\\s+")), p.getBasedir());
        }
        Map<String, String> argMap = ConfigNormalizer.evalStringMap(
                mojo, session, this == COMPILE ? "compilerArguments" : "testCompilerArguments");
        for (Map.Entry<String, String> entry : argMap.entrySet()) {
            String key = entry.getKey();
            String flag = key.startsWith("-") ? key : "-" + key;
            if (UNSUPPORTED_COMPILER_FLAGS.contains(flag)) {
                throw new IllegalStateException("compiler argument " + flag + " is not modeled");
            }
            if (("-sourcepath".equals(flag) || "--source-path".equals(flag))
                    && hasExistingPathEntry(entry.getValue(), p.getBasedir())) {
                throw new IllegalStateException("compiler argument " + flag + " is not modeled");
            }
        }

        List<File> outs = outputs(mojo, session, p);
        if (!Files.notExists(outs.get(2).getParentFile().toPath())) {
            throw new IllegalStateException("compiler execution already has incremental status");
        }
        Path classOut = outs.get(0).toPath();
        if (!Files.notExists(classOut)) {
            try (Stream<Path> files = Files.walk(classOut, FileVisitOption.FOLLOW_LINKS)) {
                if (files.anyMatch(path -> path.toString().endsWith(".class"))
                        && !Extended.followsKotlin(p, classOut)) {
                    throw new IllegalStateException("compiler output already contains class files");
                }
            }
        }
        Path genOut = outs.get(1).toPath();
        if (!Files.notExists(genOut)) {
            try (Stream<Path> files = Files.walk(genOut, FileVisitOption.FOLLOW_LINKS)) {
                if (files.anyMatch(path -> {
                    String s = path.toString();
                    return s.endsWith(".java") || s.endsWith(".class");
                })) {
                    throw new IllegalStateException("generated-sources directory already contains sources or classes");
                }
            }
        }
    }

    private static void checkCompilerArgs(List<String> args, File basedir) {
        List<String> tokens = new ArrayList<>();
        for (String arg : args) {
            String trimmed = arg.trim();
            if (trimmed.isEmpty()) {
                continue;
            }
            if (trimmed.startsWith("@")) {
                throw new IllegalStateException("compiler @argfile is not modeled");
            }
            for (String token : trimmed.split("\\s+")) {
                if (!token.isEmpty()) {
                    tokens.add(token);
                }
            }
        }
        for (int i = 0; i < tokens.size(); i++) {
            String token = tokens.get(i);
            if (UNSUPPORTED_COMPILER_FLAGS.contains(token)) {
                throw new IllegalStateException("compiler argument " + token + " is not modeled");
            }
            int eq = token.indexOf('=');
            if (eq > 0 && UNSUPPORTED_COMPILER_FLAGS.contains(token.substring(0, eq))) {
                throw new IllegalStateException("compiler argument " + token.substring(0, eq) + " is not modeled");
            }
            if ("-sourcepath".equals(token) || "--source-path".equals(token)) {
                String next = i + 1 < tokens.size() ? tokens.get(i + 1) : "";
                if (hasExistingPathEntry(next, basedir)) {
                    throw new IllegalStateException("compiler argument " + token + " is not modeled");
                }
            } else if (token.startsWith("--source-path=")) {
                if (hasExistingPathEntry(token.substring("--source-path=".length()), basedir)) {
                    throw new IllegalStateException("compiler argument --source-path is not modeled");
                }
            }
        }
    }

    private static boolean hasExistingPathEntry(String pathSpec, File basedir) {
        if (pathSpec == null || pathSpec.isBlank()) {
            return false;
        }
        for (String entry : pathSpec.split(Pattern.quote(File.pathSeparator))) {
            String trimmed = entry.trim();
            if (!trimmed.isEmpty()
                    && ConfigNormalizer.alignToBase(new File(trimmed), basedir).exists()) {
                return true;
            }
        }
        return false;
    }

    private void checkSurefireCacheable(MojoExecution mojo, MavenSession session, MavenProject p)
            throws ExpressionEvaluationException {
        if (ConfigNormalizer.evalBoolean(mojo, session, "testFailureIgnore", false)) {
            throw new IllegalStateException("Surefire testFailureIgnore=true is not cacheable");
        }
        if (new File(p.getBuild().getDirectory(), "generated-classes/jacoco").exists()) {
            throw new IllegalStateException("JaCoCo offline instrumentation active");
        }
        if (ConfigNormalizer.hasValue(mojo, session, "jvm")) {
            throw new IllegalStateException("custom Surefire jvm executable is not modeled");
        }
        String forkCount = ConfigNormalizer.evalString(mojo, session, "forkCount");
        if ("0".equals(forkCount) || "0C".equalsIgnoreCase(forkCount)) {
            throw new IllegalStateException("in-process Surefire forkCount=0 is not cacheable");
        }
        for (String parameter :
                List.of("additionalClasspathDependencies", "dependenciesToScan", "classpathDependencyScopeExclude")) {
            if (ConfigNormalizer.hasValue(mojo, session, parameter)) {
                throw new IllegalStateException("Surefire " + parameter + " is not fingerprinted");
            }
        }
        String rawArgLine = ConfigNormalizer.evalString(mojo, session, "argLine");
        String argLine = ConfigNormalizer.interpolateSurefireArgLine(rawArgLine, session, p);
        Matcher unresolved = LATE_PROP_PATTERN.matcher(argLine);
        while (unresolved.find()) {
            String prop = unresolved.group(1);
            if (!"surefire.forkNumber".equals(prop) && !"surefire.threadNumber".equals(prop)) {
                throw new IllegalStateException("unresolved Surefire @{" + prop + "} in argLine");
            }
        }
        String lower = argLine.toLowerCase(Locale.ROOT);
        if (lower.contains("jacoco") || lower.contains("destfile=")) {
            throw new IllegalStateException("JaCoCo agent preparation active in argLine");
        }
        for (String agentJar : extractJavaAgents(argLine, p.getBasedir())) {
            if (!new File(agentJar).isFile()) {
                throw new IllegalStateException("Surefire -javaagent file not found: " + agentJar);
            }
        }
    }

    private static List<String> extractJavaAgents(String argLine, File basedir) {
        if (argLine == null || !argLine.contains("-javaagent:")) {
            return List.of();
        }
        List<String> agents = new ArrayList<>();
        for (String token : argLine.split("\\s+")) {
            String cleaned = token;
            if ((cleaned.startsWith("\"") && cleaned.endsWith("\""))
                    || (cleaned.startsWith("'") && cleaned.endsWith("'"))) {
                cleaned = cleaned.substring(1, cleaned.length() - 1);
            }
            if (!cleaned.startsWith("-javaagent:")) {
                continue;
            }
            String spec = cleaned.substring("-javaagent:".length());
            if (spec.contains("=")) {
                throw new IllegalStateException("Surefire -javaagent with options is not modeled");
            }
            if (spec.isBlank()) {
                throw new IllegalStateException("empty Surefire -javaagent");
            }
            agents.add(ConfigNormalizer.alignToBase(new File(spec), basedir).getAbsolutePath());
        }
        return agents;
    }

    String jvmDescription(
            MojoExecution mojo,
            MavenSession session,
            MavenProject p,
            ToolchainManager toolchainManager,
            MojoExecutionScope mojoScope)
            throws IOException, ExpressionEvaluationException {
        String envSuffix = " "
                + Locale.getDefault()
                + " "
                + TimeZone.getDefault().getID()
                + " "
                + Charset.defaultCharset().name();
        Map<String, String> reqs = ConfigNormalizer.evalStringMap(mojo, session, "jdkToolchain");
        boolean usesToolchainPlugin = p.getBuildPlugins().stream()
                .anyMatch(pl -> pl.getArtifactId() != null && pl.getArtifactId().contains("toolchain"));
        Toolchain tc = null;
        if (!reqs.isEmpty()) {
            List<Toolchain> matched = toolchainManager.getToolchains(session, "jdk", reqs);
            if (matched == null || matched.isEmpty()) {
                throw new IllegalStateException("no matching JDK toolchain for " + reqs);
            }
            tc = matched.get(0);
        } else if (usesToolchainPlugin && toolchainManager != null) {
            tc = lookupBuildContextToolchain(mojo, session, p, toolchainManager, mojoScope);
        }
        if (tc != null) {
            String tool = tc.findTool(this == SUREFIRE || this == FAILSAFE ? "java" : (isJar() ? "jar" : "javac"));
            if (tool == null) {
                throw new IllegalStateException("JDK toolchain missing executable");
            }
            Path realTool = Path.of(tool).toRealPath();
            Path parent = realTool.getParent();
            Path jdkHome = parent == null ? null : parent.getParent();
            Path releaseFile = jdkHome == null ? null : jdkHome.resolve("release");
            if (releaseFile == null || !Files.isRegularFile(releaseFile)) {
                throw new IllegalStateException("cannot fingerprint toolchain JDK at " + realTool);
            }
            return "toolchain:"
                    + System.getProperty("os.name")
                    + " "
                    + System.getProperty("os.arch")
                    + envSuffix
                    + "\n"
                    + Files.readString(releaseFile);
        }
        return System.getProperty("java.vendor")
                + " "
                + System.getProperty("java.version")
                + " "
                + System.getProperty("os.name")
                + " "
                + System.getProperty("os.arch")
                + envSuffix;
    }

    private static Toolchain lookupBuildContextToolchain(
            MojoExecution mojo,
            MavenSession session,
            MavenProject p,
            ToolchainManager toolchainManager,
            MojoExecutionScope mojoScope) {
        if (mojoScope == null) {
            return toolchainManager.getToolchainFromBuildContext("jdk", session);
        }
        mojoScope.enter();
        try {
            mojoScope.seed(MavenProject.class, p);
            mojoScope.seed(MojoExecution.class, mojo);
            seedMaven4ProjectIfPresent(mojoScope, session, p);
            return toolchainManager.getToolchainFromBuildContext("jdk", session);
        } finally {
            try {
                mojoScope.exit();
            } catch (Exception ignored) {
            }
        }
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static void seedMaven4ProjectIfPresent(MojoExecutionScope mojoScope, MavenSession session, MavenProject p) {
        try {
            Method getSession = session.getClass().getMethod("getSession");
            Object apiSession = getSession.invoke(session);
            ClassLoader cl = session.getClass().getClassLoader();
            Class<?> sessionIface = Class.forName("org.apache.maven.api.Session", false, cl);
            Class<?> internalClass = Class.forName("org.apache.maven.internal.impl.InternalMavenSession", false, cl);
            Object internalSession =
                    internalClass.getMethod("from", sessionIface).invoke(null, apiSession);
            Object apiProject =
                    internalClass.getMethod("getProject", MavenProject.class).invoke(internalSession, p);
            Class projectClass = Class.forName("org.apache.maven.api.Project", false, cl);
            mojoScope.seed(projectClass, apiProject);
        } catch (NoSuchMethodException | ClassNotFoundException ignored) {
            // Maven 3.x does not define org.apache.maven.api.Project.
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("could not seed Maven 4 project scope", e);
        }
    }

    List<File> sources(MojoExecution mojo, MavenSession session, MavenProject p) throws ExpressionEvaluationException {
        Set<File> files = new LinkedHashSet<>();
        if (isCheck()) {
            return Verification.inputs(this, p);
        }
        if (extended()) {
            files.addAll(Extended.inputs(this, mojo, session, p));
            if (this != FAILSAFE) {
                return new ArrayList<>(files);
            }
        }
        if (isJar()) {
            files.add(jarClassesDir(mojo, session, p));
            if (p.getFile() != null) {
                files.add(p.getFile());
            }
            Xpp3Dom dom = mojo.getConfiguration();
            Xpp3Dom archive = dom != null ? dom.getChild("archive") : null;
            if (archive != null && archive.getChild("manifestFile") != null) {
                File mf = evalArchiveManifestFile(mojo, session, p, archive.getChild("manifestFile"));
                if (mf != null) {
                    files.add(mf);
                }
            }
            return new ArrayList<>(files);
        }
        if (this == COMPILE || this == TEST_COMPILE) {
            List<String> configured = ConfigNormalizer.evalStringList(mojo, session, "compileSourceRoots");
            List<String> roots = !configured.isEmpty()
                    ? configured
                    : (this == COMPILE ? p.getCompileSourceRoots() : p.getTestCompileSourceRoots());
            for (String r : roots) {
                files.add(ConfigNormalizer.alignToBase(new File(r), p.getBasedir()));
            }
            files.addAll(lombokConfigs(session, p));
        } else {
            for (String param : List.of("systemPropertiesFile", "includesFile", "excludesFile")) {
                File f = ConfigNormalizer.evalFile(mojo, session, p, param, null);
                if (f != null) {
                    files.add(f);
                }
            }
            for (String suite : ConfigNormalizer.evalStringList(mojo, session, "suiteXmlFiles")) {
                files.add(ConfigNormalizer.alignToBase(new File(suite), p.getBasedir()));
            }
        }
        return new ArrayList<>(files);
    }

    boolean hasModuleInfo(List<File> sourceRoots) {
        if (this != COMPILE) {
            return false;
        }
        for (File root : sourceRoots) {
            if (new File(root, "module-info.java").isFile()) {
                return true;
            }
        }
        return false;
    }

    List<File> outputResources(MojoExecution mojo, MavenSession session, MavenProject p)
            throws IOException, ExpressionEvaluationException {
        if (!isCompiler() && !isKotlin()) {
            return List.of();
        }
        Path classOut = outputs(mojo, session, p).get(0).toPath();
        String proc = ConfigNormalizer.evalString(mojo, session, "proc");
        if ("none".equalsIgnoreCase(proc) && !isKotlin() && !Extended.followsKotlin(p, classOut)) {
            return List.of();
        }
        if (Files.notExists(classOut)) {
            return List.of();
        }
        try (Stream<Path> walk = Files.walk(classOut, FileVisitOption.FOLLOW_LINKS)) {
            return walk.filter(Files::isRegularFile).sorted().map(Path::toFile).toList();
        }
    }

    /**
     * True when {@code javac} cannot run an external processor or {@code -Xplugin} that reads
     * arbitrary non-class resources from {@code -classpath}. The Rust engine still verifies that no
     * {@code META-INF/services/javax.annotation.processing.Processor} or {@code Plugin} exists on
     * the classpath before omitting non-javac resources.
     */
    boolean isCompileOnlyClasspathSafe(MojoExecution mojo, MavenSession session) throws ExpressionEvaluationException {
        if (!isCompiler()) {
            return false;
        }
        if (ConfigNormalizer.hasValue(mojo, session, "annotationProcessorPaths")
                || ConfigNormalizer.hasValue(mojo, session, "annotationProcessors")) {
            return false;
        }
        List<String> args = new ArrayList<>(ConfigNormalizer.evalStringList(mojo, session, "compilerArgs"));
        String single = ConfigNormalizer.evalString(
                mojo, session, this == COMPILE ? "compilerArgument" : "testCompilerArgument");
        if (single != null) {
            args.add(single);
        }
        for (String arg : args) {
            for (String token : arg.trim().split("\\s+")) {
                if (token.startsWith("-Xplugin") || "-processor".equals(token) || token.startsWith("--processor")) {
                    return false;
                }
            }
        }
        Map<String, String> argMap = ConfigNormalizer.evalStringMap(
                mojo, session, this == COMPILE ? "compilerArguments" : "testCompilerArguments");
        for (String key : argMap.keySet()) {
            String flag = key.startsWith("-") ? key : "-" + key;
            if (flag.startsWith("-Xplugin") || "-processor".equals(flag) || flag.startsWith("--processor")) {
                return false;
            }
        }
        return true;
    }

    private static List<File> lombokConfigs(MavenSession session, MavenProject p) {
        List<File> configs = new ArrayList<>();
        Path root = Path.of(ConfigNormalizer.rootDir(session)).toAbsolutePath().normalize();
        Path cur = p.getBasedir().toPath().toAbsolutePath().normalize();
        while (cur != null) {
            File candidate = cur.resolve("lombok.config").toFile();
            if (candidate.isFile()) {
                configs.add(candidate);
            }
            if (cur.equals(root)) {
                break;
            }
            Path parent = cur.getParent();
            if (parent == null || !parent.startsWith(root)) {
                break;
            }
            cur = parent;
        }
        return configs;
    }

    /** Classpath, excluding the directory this mojo writes to (it is an output, not an input). */
    List<File> classpath(MojoExecution mojo, MavenSession session, MavenProject p)
            throws DependencyResolutionRequiredException, ExpressionEvaluationException {
        if (isJar() && !usesRuntimeManifest(mojo.getConfiguration())) {
            return List.of();
        }
        if (isCheck()) {
            return this == PMD
                    ? p.getCompileClasspathElements().stream().map(File::new).toList()
                    : List.of();
        }
        if (extended() && !isKotlin() && this != FAILSAFE) {
            return Extended.dependencies(p);
        }
        List<String> cp =
                switch (this) {
                    case COMPILE, KOTLIN -> new ArrayList<>(p.getCompileClasspathElements());
                    case JAR, TEST_JAR -> new ArrayList<>(p.getRuntimeClasspathElements());
                    default -> new ArrayList<>(p.getTestClasspathElements());
                };
        if (isCompiler() || isKotlin()) {
            File effectiveOut = outputs(mojo, session, p).get(0);
            cp.remove(effectiveOut.getAbsolutePath());
            if (effectiveOut.equals(new File(
                    this == COMPILE
                            ? p.getBuild().getOutputDirectory()
                            : p.getBuild().getTestOutputDirectory()))) {
                cp.remove(
                        this == COMPILE
                                ? p.getBuild().getOutputDirectory()
                                : p.getBuild().getTestOutputDirectory());
            }
        } else if (isJar()) {
            cp.remove(p.getBuild().getOutputDirectory());
            if (this == TEST_JAR) {
                cp.remove(p.getBuild().getTestOutputDirectory());
            }
        } else {
            File defaultClasses = new File(p.getBuild().getOutputDirectory());
            File customClasses = ConfigNormalizer.evalFile(mojo, session, p, "classesDirectory", defaultClasses);
            replaceClasspathDir(cp, defaultClasses, customClasses);

            File defaultTestClasses = new File(p.getBuild().getTestOutputDirectory());
            File customTestClasses =
                    ConfigNormalizer.evalFile(mojo, session, p, "testClassesDirectory", defaultTestClasses);
            replaceClasspathDir(cp, defaultTestClasses, customTestClasses);

            for (String extra : ConfigNormalizer.evalStringList(mojo, session, "additionalClasspathElements")) {
                File f = ConfigNormalizer.alignToBase(new File(extra), p.getBasedir());
                cp.add(f.getAbsolutePath());
            }
            String rawArgLine = ConfigNormalizer.evalString(mojo, session, "argLine");
            String argLine = ConfigNormalizer.interpolateSurefireArgLine(rawArgLine, session, p);
            cp.addAll(extractJavaAgents(argLine, p.getBasedir()));
        }
        return cp.stream().map(File::new).toList();
    }

    private static void replaceClasspathDir(List<String> cp, File from, File to) {
        if (from.equals(to)) {
            return;
        }
        int idx = cp.indexOf(from.getAbsolutePath());
        if (idx >= 0) {
            cp.set(idx, to.getAbsolutePath());
        } else {
            cp.add(0, to.getAbsolutePath());
        }
    }

    List<File> pluginClasspath(MojoExecution mojo) {
        List<Artifact> artifacts =
                mojo.getMojoDescriptor().getPluginDescriptor().getArtifacts();
        if (artifacts == null || artifacts.isEmpty()) {
            return List.of();
        }
        List<File> files = new ArrayList<>(artifacts.size());
        for (Artifact a : artifacts) {
            if (a.getFile() != null) {
                files.add(a.getFile());
            }
        }
        return files;
    }

    List<File> processorClasspath(MojoExecution mojo, MavenSession session, MavenProject p, RepositorySystem repoSystem)
            throws ExpressionEvaluationException, DependencyResolutionException {
        if (!isCompiler()) {
            return List.of();
        }
        String proc = ConfigNormalizer.evalString(mojo, session, "proc");
        if ("none".equalsIgnoreCase(proc)) {
            return List.of();
        }
        Xpp3Dom config = mojo.getConfiguration();
        Xpp3Dom pathsNode = config == null ? null : config.getChild("annotationProcessorPaths");
        if (pathsNode == null || pathsNode.getChildCount() == 0) {
            return List.of();
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, mojo);
        ArtifactTypeRegistry types = session.getRepositorySession().getArtifactTypeRegistry();
        List<org.eclipse.aether.graph.Dependency> deps = new ArrayList<>();
        for (Xpp3Dom coord : pathsNode.getChildren()) {
            String groupId = childString(coord, "groupId", ev);
            String artifactId = childString(coord, "artifactId", ev);
            String version = childString(coord, "version", ev);
            String type = childString(coord, "type", ev);
            String classifier = childString(coord, "classifier", ev);
            if (groupId == null || artifactId == null) {
                throw new IllegalStateException("incomplete annotationProcessorPaths coordinate");
            }
            if (type == null) {
                type = "jar";
            }
            if (version == null) {
                version = findManagedVersion(p, groupId, artifactId, type, classifier);
            }
            if (version == null) {
                throw new IllegalStateException(
                        "missing version for annotationProcessorPaths entry " + groupId + ":" + artifactId);
            }
            String ext = types.get(type) != null ? types.get(type).getExtension() : type;
            DefaultArtifact artifact =
                    new DefaultArtifact(groupId, artifactId, classifier == null ? "" : classifier, ext, version);
            Set<Exclusion> exclusions = new HashSet<>();
            Xpp3Dom exclNode = coord.getChild("exclusions");
            if (exclNode != null) {
                for (Xpp3Dom ex : exclNode.getChildren()) {
                    String exG = childString(ex, "groupId", ev);
                    String exA = childString(ex, "artifactId", ev);
                    if (exG != null && exA != null) {
                        exclusions.add(new Exclusion(exG, exA, "*", "*"));
                    }
                }
            }
            deps.add(new org.eclipse.aether.graph.Dependency(artifact, "runtime", false, exclusions));
        }
        List<org.eclipse.aether.graph.Dependency> managed = List.of();
        if (ConfigNormalizer.evalBoolean(mojo, session, "annotationProcessorPathsUseDepMgmt", false)
                && p.getDependencyManagement() != null) {
            List<org.eclipse.aether.graph.Dependency> mList = new ArrayList<>();
            for (Dependency d : p.getDependencyManagement().getDependencies()) {
                String t = d.getType() == null ? "jar" : d.getType();
                String ext = types.get(t) != null ? types.get(t).getExtension() : t;
                DefaultArtifact art = new DefaultArtifact(
                        d.getGroupId(),
                        d.getArtifactId(),
                        d.getClassifier() == null ? "" : d.getClassifier(),
                        ext,
                        d.getVersion());
                Set<Exclusion> excls = new HashSet<>();
                for (org.apache.maven.model.Exclusion ex : d.getExclusions()) {
                    excls.add(new Exclusion(ex.getGroupId(), ex.getArtifactId(), "*", "*"));
                }
                mList.add(new org.eclipse.aether.graph.Dependency(
                        art, d.getScope(), Boolean.valueOf(d.isOptional()), excls));
            }
            managed = mList;
        }
        CollectRequest collect = new CollectRequest(deps, managed, p.getRemoteProjectRepositories());
        DependencyResult res =
                repoSystem.resolveDependencies(session.getRepositorySession(), new DependencyRequest(collect, null));
        List<File> files = new ArrayList<>();
        for (ArtifactResult ar : res.getArtifactResults()) {
            File f = ResolverFiles.artifactFile(ar.getArtifact());
            if (f == null || !f.exists()) {
                throw new IllegalStateException("unresolved processor artifact: " + ar.getArtifact());
            }
            files.add(f);
        }
        return files;
    }

    private static String childString(Xpp3Dom parent, String childName, PluginParameterExpressionEvaluator ev)
            throws ExpressionEvaluationException {
        Xpp3Dom c = parent.getChild(childName);
        if (c == null || c.getValue() == null) {
            return null;
        }
        Object v = ev.evaluate(c.getValue());
        if (v == null) {
            return null;
        }
        String s = v.toString().trim();
        return s.isEmpty() ? null : s;
    }

    private static String findManagedVersion(
            MavenProject p, String groupId, String artifactId, String type, String classifier) {
        DependencyManagement dm = p.getDependencyManagement();
        if (dm == null) {
            return null;
        }
        String wantClassifier = classifier == null ? "" : classifier;
        for (Dependency d : dm.getDependencies()) {
            String dType = d.getType() == null ? "jar" : d.getType();
            String dClassifier = d.getClassifier() == null ? "" : d.getClassifier();
            if (groupId.equals(d.getGroupId())
                    && artifactId.equals(d.getArtifactId())
                    && type.equals(dType)
                    && wantClassifier.equals(dClassifier)) {
                return d.getVersion();
            }
        }
        return null;
    }

    /**
     * Fail-safe against false hits: every declared dependency in scope must be on the resolved
     * artifact list with an existing file, distinguishing classifiers and {@code test-jar}s, and
     * when worktree repository isolation is active no reactor artifact may resolve outside the
     * reactor or current worktree overlay.
     */
    void checkDependenciesResolved(MojoExecution mojo, MavenSession session, MavenProject p, CacheteriaClient client) {
        if ((isCheck() && this != PMD) || (isJar() && !usesRuntimeManifest(mojo.getConfiguration()))) {
            return;
        }
        Set<String> scopes =
                switch (this) {
                    case COMPILE, PMD, KOTLIN -> Set.of("compile", "provided", "system");
                    case JAR, TEST_JAR, SHADE -> Set.of("compile", "runtime");
                    case QUARKUS, REPACKAGE -> Set.of("compile", "provided", "system", "runtime");
                    default -> Set.of("compile", "provided", "system", "runtime", "test");
                };
        Path rootNorm = Path.of(ConfigNormalizer.canonical(new File(ConfigNormalizer.rootDir(session))));
        Path overlayNorm =
                client.overlayDir != null ? Path.of(ConfigNormalizer.canonical(new File(client.overlayDir))) : null;
        Set<String> resolved = new HashSet<>();
        for (Artifact a : p.getArtifacts()) {
            if (a.getFile() != null && a.getFile().exists()) {
                resolved.add(depKey(a.getGroupId(), a.getArtifactId(), a.getType(), a.getClassifier()));
                if (overlayNorm != null && client.reactorGAs.contains(a.getGroupId() + ":" + a.getArtifactId())) {
                    Path af = Path.of(ConfigNormalizer.canonical(a.getFile()));
                    boolean inReactor = af.startsWith(rootNorm)
                            || client.reactorBasedirs.stream().anyMatch(af::startsWith);
                    if (!inReactor && !af.startsWith(overlayNorm)) {
                        throw new IllegalStateException("reactor dependency resolved outside worktree: " + a.getId());
                    }
                }
            }
        }
        for (Dependency d : p.getDependencies()) {
            String scope = d.getScope() == null ? "compile" : d.getScope();
            if ("pom".equals(d.getType())) {
                continue;
            }
            String key = depKey(d.getGroupId(), d.getArtifactId(), d.getType(), d.getClassifier());
            if (scopes.contains(scope) && !resolved.contains(key)) {
                throw new IllegalStateException("dependency not resolved: " + d.getManagementKey());
            }
        }
    }

    private static String depKey(String groupId, String artifactId, String type, String classifier) {
        String normType = type == null || type.isEmpty() ? "jar" : type;
        String normClassifier = classifier == null ? "" : classifier;
        if ("test-jar".equals(normType)) {
            normType = "jar";
            if (normClassifier.isEmpty()) {
                normClassifier = "tests";
            }
        } else if ("bundle".equals(normType) || "maven-plugin".equals(normType) || "ejb".equals(normType)) {
            normType = "jar";
        }
        return groupId + ":" + artifactId + ":" + normType + ":" + normClassifier;
    }

    static Path compilerStatus(MojoExecution mojo, MavenProject p) {
        String execution = mojo.getExecutionId();
        if (execution == null
                || execution.isBlank()
                || execution.equals(".")
                || execution.equals("..")
                || execution.contains("/")
                || execution.contains("\\")) {
            throw new IllegalStateException("unsupported compiler execution ID: " + execution);
        }
        return Path.of(p.getBuild().getDirectory(), "maven-status", mojo.getArtifactId(), mojo.getGoal(), execution);
    }

    List<File> outputs(MojoExecution mojo, MavenSession session, MavenProject p) throws ExpressionEvaluationException {
        File target = new File(p.getBuild().getDirectory());
        return switch (this) {
            case SPOTLESS, CHECKSTYLE, PMD, ENFORCER -> Verification.outputs(this, target);
            case KOTLIN, KOTLIN_TEST, SHADE, REPACKAGE, QUARKUS, FAILSAFE -> Extended.outputs(this, mojo, session, p);
            case COMPILE -> {
                File baseOut = ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "outputDirectory",
                        new File(p.getBuild().getOutputDirectory()));
                boolean multiRelease = ConfigNormalizer.evalBoolean(mojo, session, "multiReleaseOutput", false);
                String release = ConfigNormalizer.evalString(mojo, session, "release");
                File classOut =
                        multiRelease && release != null ? new File(baseOut, "META-INF/versions/" + release) : baseOut;
                File genOut = ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "generatedSourcesDirectory",
                        new File(target, "generated-sources/annotations"));
                yield List.of(
                        classOut,
                        genOut,
                        compilerStatus(mojo, p).resolve("createdFiles.lst").toFile());
            }
            case TEST_COMPILE -> {
                File testOut = ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "outputDirectory",
                        new File(p.getBuild().getTestOutputDirectory()));
                File genTestOut = ConfigNormalizer.evalFile(
                        mojo,
                        session,
                        p,
                        "generatedTestSourcesDirectory",
                        new File(target, "generated-test-sources/test-annotations"));
                yield List.of(
                        testOut,
                        genTestOut,
                        compilerStatus(mojo, p).resolve("createdFiles.lst").toFile());
            }
            case SUREFIRE -> {
                File reportsOut = ConfigNormalizer.evalFile(
                        mojo, session, p, "reportsDirectory", new File(target, "surefire-reports"));
                yield List.of(reportsOut);
            }
            case JAR, TEST_JAR -> {
                File outDir = ConfigNormalizer.evalFile(mojo, session, p, "outputDirectory", target);
                // `finalName` is readonly in maven-jar-plugin (`<editable>false</editable>`).
                String finalName = p.getBuild().getFinalName();
                String classifier = effectiveJarClassifier(mojo, session);
                String suffix = classifier.isEmpty() ? "" : "-" + classifier;
                yield List.of(new File(outDir, finalName + suffix + ".jar"));
            }
        };
    }

    String jarMetadata(MojoExecution mojo, MavenSession session, MavenProject p) throws ExpressionEvaluationException {
        String ts = CacheteriaClient.prop(
                session,
                "project.build.outputTimestamp",
                p.getProperties().getProperty("project.build.outputTimestamp", ""));
        String multiRelease = CacheteriaClient.prop(
                session,
                "maven.jar.detectMultiReleaseJar",
                p.getProperties().getProperty("maven.jar.detectMultiReleaseJar", ""));
        Organization org = p.getOrganization();
        String orgSpec =
                org != null ? Objects.toString(org.getName(), "") + "|" + Objects.toString(org.getUrl(), "") : "";
        String mavenVer = session.getSystemProperties().getProperty("maven.version", "");
        boolean attach = isJarAttached(mojo, session);
        return "jar-v2\nproject="
                + p.getGroupId()
                + ":"
                + p.getArtifactId()
                + ":"
                + p.getVersion()
                + ":"
                + Objects.toString(p.getName(), "")
                + ":"
                + Objects.toString(p.getUrl(), "")
                + "\norg="
                + orgSpec
                + "\nmavenVersion="
                + mavenVer
                + "\nattach="
                + attach
                + "\ndetectMultiReleaseJar="
                + Objects.toString(multiRelease, "")
                + "\noutputTimestamp="
                + Objects.toString(ts, "")
                + "\nartifactCoords="
                + jarArtifactCoordinates(mojo.getConfiguration(), p);
    }

    static String jarArtifactCoordinates(Xpp3Dom configuration, MavenProject project) {
        if (!usesRuntimeManifest(configuration)) {
            return "";
        }
        List<String> coords = new ArrayList<>();
        for (Artifact a : project.getArtifacts()) {
            boolean runtime =
                    Artifact.SCOPE_COMPILE.equals(a.getScope()) || Artifact.SCOPE_RUNTIME.equals(a.getScope());
            if (!runtime || !a.getArtifactHandler().isAddedToClasspath()) {
                continue;
            }
            String fn = a.getFile() != null ? a.getFile().getName() : "";
            coords.add(a.getGroupId()
                    + ":"
                    + a.getArtifactId()
                    + ":"
                    + Objects.toString(a.getBaseVersion(), "")
                    + ":"
                    + Objects.toString(a.getVersion(), "")
                    + ":"
                    + Objects.toString(a.getType(), "")
                    + ":"
                    + Objects.toString(a.getClassifier(), "")
                    + ":"
                    + fn);
        }
        return String.join(",", coords);
    }
}
