package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashSet;
import java.util.List;
import java.util.Objects;
import java.util.Set;
import org.apache.maven.artifact.Artifact;
import org.apache.maven.artifact.DependencyResolutionRequiredException;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.model.Dependency;
import org.apache.maven.model.Organization;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.PluginParameterExpressionEvaluator;
import org.apache.maven.project.MavenProject;
import org.apache.maven.project.MavenProjectHelper;
import org.codehaus.plexus.util.xml.Xpp3Dom;

/**
 * Allow-list of cacheable mojos. Maven mojos do not declare their inputs and outputs, so each
 * supported goal is described explicitly here; everything else always runs.
 */
enum Rule {
    COMPILE("maven-compiler-plugin", "compile"),
    TEST_COMPILE("maven-compiler-plugin", "testCompile"),
    SUREFIRE("maven-surefire-plugin", "test"),
    JAR("maven-jar-plugin", "jar"),
    TEST_JAR("maven-jar-plugin", "test-jar");

    private final String artifactId;
    private final String goal;

    Rule(String artifactId, String goal) {
        this.artifactId = artifactId;
        this.goal = goal;
    }

    static Rule of(MojoExecution m) {
        if (!"org.apache.maven.plugins".equals(m.getGroupId())) {
            return null;
        }
        for (Rule r : values()) {
            if (r.artifactId.equals(m.getArtifactId()) && r.goal.equals(m.getGoal())) {
                return r;
            }
        }
        return null;
    }

    boolean isJar() {
        return this == JAR || this == TEST_JAR;
    }

    /** Per-invocation resolved paths and metadata for a rule execution. */
    record Plan(List<File> sources, List<File> outputs, String extraConfig, String classifier, boolean attach) {}

    Plan plan(MojoExecution m, MavenSession session, MavenProject p) {
        if (p.getBuildPlugins() != null
                && p.getBuildPlugins().stream().anyMatch(pl -> "maven-toolchains-plugin".equals(pl.getArtifactId()))) {
            throw new IllegalStateException("maven-toolchains-plugin is active");
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, m);
        Xpp3Dom dom = m.getConfiguration();
        if (dom != null
                && dom.getChild("jdkToolchain") != null
                && dom.getChild("jdkToolchain").getChildCount() > 0) {
            throw new IllegalStateException("mojo jdkToolchain is configured");
        }

        if (!isJar()) {
            if (this == COMPILE
                    && Boolean.parseBoolean(evalParam(ev, dom, "skipMain", "${maven.main.skip}", "false"))) {
                throw new IllegalStateException("compiler skipMain is set");
            }
            if (this == TEST_COMPILE
                    && Boolean.parseBoolean(evalParam(ev, dom, "skip", "${maven.test.skip}", "false"))) {
                throw new IllegalStateException("compiler test skip is set");
            }
            List<String> roots =
                    switch (this) {
                        case COMPILE -> p.getCompileSourceRoots();
                        case TEST_COMPILE -> p.getTestCompileSourceRoots();
                        default -> List.of();
                    };
            File target = new File(p.getBuild().getDirectory());
            List<File> outs =
                    switch (this) {
                        case COMPILE ->
                            List.of(
                                    new File(p.getBuild().getOutputDirectory()),
                                    new File(target, "generated-sources/annotations"));
                        case TEST_COMPILE ->
                            List.of(
                                    new File(p.getBuild().getTestOutputDirectory()),
                                    new File(target, "generated-test-sources/test-annotations"));
                        default -> List.of(new File(target, "surefire-reports"));
                    };
            return new Plan(roots.stream().map(File::new).toList(), outs, "", "", false);
        }

        if ("pom".equals(p.getPackaging())) {
            throw new IllegalStateException("pom packaging skipped for jar cache");
        }
        if (Boolean.parseBoolean(evalParam(ev, dom, "useDefaultManifestFile", null, "false"))) {
            throw new IllegalStateException("deprecated useDefaultManifestFile set");
        }
        if (Boolean.parseBoolean(evalParam(ev, dom, "skipIfEmpty", null, "false"))) {
            throw new IllegalStateException("skipIfEmpty jar configuration runs uncached");
        }
        if (this == TEST_JAR && Boolean.parseBoolean(evalParam(ev, dom, "skip", "${maven.test.skip}", "false"))) {
            throw new IllegalStateException("test-jar skipped");
        }

        Xpp3Dom archive = dom != null ? dom.getChild("archive") : null;
        if (archive != null && archive.getChild("pomPropertiesFile") != null) {
            throw new IllegalStateException("custom archive.pomPropertiesFile runs uncached");
        }

        File outDir = evalFile(ev, dom, "outputDirectory", p.getBuild().getDirectory());
        // `finalName` is readonly in maven-jar-plugin (`<editable>false</editable>`): always use build finalName.
        String finalName = p.getBuild().getFinalName();
        String defaultClassifier = this == TEST_JAR ? "tests" : "";
        String classifier = evalParam(ev, dom, "classifier", null, defaultClassifier);
        String trimmedClassifier = classifier == null ? "" : classifier.trim();
        boolean hasAttachParam = m.getMojoDescriptor() != null
                && m.getMojoDescriptor().getParameterMap() != null
                && m.getMojoDescriptor().getParameterMap().containsKey("attach");
        boolean attach =
                !hasAttachParam || Boolean.parseBoolean(evalParam(ev, dom, "attach", "${maven.jar.attach}", "true"));

        if (attach
                && trimmedClassifier.isEmpty()
                && p.getArtifact() != null
                && p.getArtifact().getFile() != null
                && p.getArtifact().getFile().isFile()) {
            throw new IllegalStateException("project main artifact file is already set");
        }

        File classesDir = this == TEST_JAR
                ? evalFile(ev, dom, "testClassesDirectory", p.getBuild().getTestOutputDirectory())
                : evalFile(ev, dom, "classesDirectory", p.getBuild().getOutputDirectory());
        if (!classesDir.isDirectory()) {
            throw new IllegalStateException("classes directory does not exist: " + classesDir);
        }

        String suffix = trimmedClassifier.isEmpty() ? "" : "-" + trimmedClassifier;
        File jarFile = new File(outDir, finalName + suffix + ".jar");
        Path baseNorm = Path.of(ConfigNormalizer.canonical(p.getBasedir()));
        Path jarNorm = Path.of(ConfigNormalizer.canonical(jarFile));
        if (!jarNorm.startsWith(baseNorm)) {
            throw new IllegalStateException("jar output outside project basedir: " + jarFile);
        }

        List<File> srcs = new ArrayList<>();
        srcs.add(classesDir);
        if (p.getFile() != null) {
            srcs.add(p.getFile());
        }
        Xpp3Dom manifestFileNode = archive != null ? archive.getChild("manifestFile") : null;
        if (manifestFileNode != null) {
            File mf = evalDomFile(ev, manifestFileNode);
            if (mf == null || !mf.isFile()) {
                throw new IllegalStateException("configured manifestFile does not exist");
            }
            srcs.add(mf);
        }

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
        String extra = "\n@project="
                + p.getGroupId()
                + ":"
                + p.getArtifactId()
                + ":"
                + p.getVersion()
                + ":"
                + Objects.toString(p.getName(), "")
                + ":"
                + Objects.toString(p.getUrl(), "")
                + "\n@org="
                + orgSpec
                + "\n@mavenVersion="
                + mavenVer
                + "\n@attach="
                + attach
                + "\n@detectMultiReleaseJar="
                + Objects.toString(multiRelease, "")
                + "\n@outputTimestamp="
                + Objects.toString(ts, "")
                + "\n@artifactCoords="
                + renderArtifactCoords(this == TEST_JAR ? p.getTestArtifacts() : p.getRuntimeArtifacts());
        return new Plan(srcs, List.of(jarFile), extra, trimmedClassifier, attach);
    }

    private static String renderArtifactCoords(Collection<Artifact> artifacts) {
        if (artifacts == null || artifacts.isEmpty()) {
            return "";
        }
        List<String> items = new ArrayList<>(artifacts.size());
        for (Artifact a : artifacts) {
            String fn = a.getFile() != null ? a.getFile().getName() : "";
            items.add(a.getGroupId()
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
        return String.join(",", items);
    }

    /** Classpath, excluding the directory this mojo writes to (it is an output, not an input). */
    List<File> classpath(MavenProject p) throws DependencyResolutionRequiredException {
        List<String> cp =
                switch (this) {
                    case COMPILE -> new ArrayList<>(p.getCompileClasspathElements());
                    case JAR -> new ArrayList<>(p.getRuntimeClasspathElements());
                    case TEST_COMPILE, SUREFIRE, TEST_JAR -> new ArrayList<>(p.getTestClasspathElements());
                };
        if (this == COMPILE || this == JAR) {
            cp.remove(p.getBuild().getOutputDirectory());
        } else if (this == TEST_COMPILE || this == TEST_JAR) {
            cp.remove(p.getBuild().getTestOutputDirectory());
        }
        return cp.stream().map(File::new).toList();
    }

    /**
     * Fail-safe against false hits: every declared dependency in scope must be on the resolved
     * artifact list, and when worktree repository isolation is active no reactor artifact may
     * resolve from outside the current worktree or its overlay.
     */
    void checkDependenciesResolved(MavenSession session, MavenProject p, CacheteriaClient client) {
        Set<String> scopes =
                switch (this) {
                    case COMPILE -> Set.of("compile", "provided", "system");
                    case JAR -> Set.of("compile", "provided", "system", "runtime");
                    case TEST_COMPILE, SUREFIRE, TEST_JAR -> Set.of("compile", "provided", "system", "runtime", "test");
                };
        Set<String> resolved = new HashSet<>();
        Path rootNorm = Path.of(ConfigNormalizer.canonical(new File(ConfigNormalizer.rootDir(session))));
        Path overlayNorm =
                client.overlayDir != null ? Path.of(ConfigNormalizer.canonical(new File(client.overlayDir))) : null;
        for (Artifact a : p.getArtifacts()) {
            resolved.add(a.getGroupId() + ":" + a.getArtifactId());
            if (overlayNorm != null
                    && client.reactorGAs.contains(a.getGroupId() + ":" + a.getArtifactId())
                    && a.getFile() != null) {
                Path af = Path.of(ConfigNormalizer.canonical(a.getFile()));
                boolean inReactor = af.startsWith(rootNorm)
                        || client.reactorBasedirs.stream().anyMatch(af::startsWith);
                if (!inReactor && !af.startsWith(overlayNorm)) {
                    throw new IllegalStateException("reactor dependency resolved outside worktree: " + a.getId());
                }
            }
        }
        for (Dependency d : p.getDependencies()) {
            String scope = d.getScope() == null ? "compile" : d.getScope();
            if (scopes.contains(scope) && !resolved.contains(d.getGroupId() + ":" + d.getArtifactId())) {
                throw new IllegalStateException("dependency not resolved: " + d.getManagementKey());
            }
        }
    }

    boolean validHit(Plan plan, int restoredFiles) {
        if (!isJar()) {
            return true;
        }
        return restoredFiles == 1 && plan.outputs().get(0).isFile();
    }

    /** Replay Maven project state mutations that skipped mojos normally perform. */
    void onHit(MavenProject p, Plan plan, MavenProjectHelper projectHelper) {
        if (this == COMPILE) {
            if (p.getArtifact() != null) {
                File outDir = new File(p.getBuild().getOutputDirectory());
                if (outDir.isDirectory()) {
                    p.getArtifact().setFile(outDir);
                }
            }
            File genSrc = plan.outputs().get(1);
            if (genSrc.isDirectory() && !p.getCompileSourceRoots().contains(genSrc.getAbsolutePath())) {
                p.addCompileSourceRoot(genSrc.getAbsolutePath());
            }
        } else if (this == TEST_COMPILE) {
            File genTestSrc = plan.outputs().get(1);
            if (genTestSrc.isDirectory() && !p.getTestCompileSourceRoots().contains(genTestSrc.getAbsolutePath())) {
                p.addTestCompileSourceRoot(genTestSrc.getAbsolutePath());
            }
        } else if (isJar() && plan.attach()) {
            File jarFile = plan.outputs().get(0);
            if (plan.classifier().isEmpty()) {
                p.getArtifact().setFile(jarFile);
            } else {
                String type = this == TEST_JAR ? "test-jar" : "jar";
                projectHelper.attachArtifact(p, type, plan.classifier(), jarFile);
            }
        }
    }

    boolean cleanClassesBeforeMiss() {
        return this == COMPILE || this == TEST_COMPILE;
    }

    private static String evalParam(
            PluginParameterExpressionEvaluator ev, Xpp3Dom dom, String name, String fallbackExpr, String defaultVal) {
        Xpp3Dom node = dom != null ? dom.getChild(name) : null;
        String raw = node != null
                ? (node.getValue() != null ? node.getValue() : node.getAttribute("default-value"))
                : fallbackExpr;
        if (raw == null) {
            return defaultVal;
        }
        try {
            Object v = ev.evaluate(raw);
            return v != null ? v.toString() : defaultVal;
        } catch (Exception e) {
            throw new IllegalStateException("cannot evaluate " + name + ": " + raw, e);
        }
    }

    private static File evalFile(PluginParameterExpressionEvaluator ev, Xpp3Dom dom, String name, String fallbackPath) {
        Xpp3Dom node = dom != null ? dom.getChild(name) : null;
        if (node != null) {
            File f = evalDomFile(ev, node);
            if (f != null) {
                return f;
            }
        }
        return ev.alignToBaseDirectory(new File(fallbackPath));
    }

    private static File evalDomFile(PluginParameterExpressionEvaluator ev, Xpp3Dom node) {
        String raw = node.getValue() != null ? node.getValue() : node.getAttribute("default-value");
        if (raw == null) {
            return null;
        }
        try {
            Object v = ev.evaluate(raw);
            if (v == null) {
                return null;
            }
            if (v instanceof File f) {
                return ev.alignToBaseDirectory(f);
            }
            if (v instanceof Path p) {
                return ev.alignToBaseDirectory(p.toFile());
            }
            return ev.alignToBaseDirectory(new File(v.toString()));
        } catch (Exception e) {
            throw new IllegalStateException("cannot evaluate path " + node.getName(), e);
        }
    }
}
