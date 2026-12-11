package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import org.apache.maven.artifact.Artifact;
import org.apache.maven.artifact.DependencyResolutionRequiredException;
import org.apache.maven.model.Dependency;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;

/**
 * Allow-list of cacheable mojos. Maven mojos do not declare their inputs and outputs, so each
 * supported goal is described explicitly here; everything else always runs.
 */
enum Rule {
    COMPILE("maven-compiler-plugin", "compile"),
    TEST_COMPILE("maven-compiler-plugin", "testCompile"),
    SUREFIRE("maven-surefire-plugin", "test");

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

    List<File> sources(MavenProject p) {
        List<String> roots =
                switch (this) {
                    case COMPILE -> p.getCompileSourceRoots();
                    case TEST_COMPILE -> p.getTestCompileSourceRoots();
                    case SUREFIRE -> List.of();
                };
        return roots.stream().map(File::new).toList();
    }

    /** Classpath, excluding the directory this mojo writes to (it is an output, not an input). */
    List<File> classpath(MavenProject p) throws DependencyResolutionRequiredException {
        List<String> cp =
                switch (this) {
                    case COMPILE -> new ArrayList<>(p.getCompileClasspathElements());
                    case TEST_COMPILE, SUREFIRE -> new ArrayList<>(p.getTestClasspathElements());
                };
        if (this == COMPILE) {
            cp.remove(p.getBuild().getOutputDirectory());
        } else if (this == TEST_COMPILE) {
            cp.remove(p.getBuild().getTestOutputDirectory());
        }
        return cp.stream().map(File::new).toList();
    }

    /**
     * Fail-safe against false hits: every declared dependency in scope must be on the resolved
     * artifact list, otherwise the classpath part of the key would silently miss it.
     */
    void checkDependenciesResolved(MavenProject p) {
        Set<String> scopes = this == COMPILE
                ? Set.of("compile", "provided", "system")
                : Set.of("compile", "provided", "system", "runtime", "test");
        Set<String> resolved = new HashSet<>();
        for (Artifact a : p.getArtifacts()) {
            resolved.add(a.getGroupId() + ":" + a.getArtifactId());
        }
        for (Dependency d : p.getDependencies()) {
            String scope = d.getScope() == null ? "compile" : d.getScope();
            if (scopes.contains(scope) && !resolved.contains(d.getGroupId() + ":" + d.getArtifactId())) {
                throw new IllegalStateException("dependency not resolved: " + d.getManagementKey());
            }
        }
    }

    List<File> outputs(MavenProject p) {
        File target = new File(p.getBuild().getDirectory());
        return switch (this) {
            case COMPILE ->
                List.of(new File(p.getBuild().getOutputDirectory()), new File(target, "generated-sources/annotations"));
            case TEST_COMPILE ->
                List.of(
                        new File(p.getBuild().getTestOutputDirectory()),
                        new File(target, "generated-test-sources/test-annotations"));
            case SUREFIRE -> List.of(new File(target, "surefire-reports"));
        };
    }

    /**
     * On a miss, remove the compiler's previous class files so it does a full compilation: otherwise
     * an up-to-date incremental build produces no files and would store an empty entry.
     */
    boolean cleanClassesBeforeMiss() {
        return this != SUREFIRE;
    }
}
