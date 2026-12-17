package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import org.apache.maven.execution.DefaultMavenExecutionRequest;
import org.apache.maven.execution.DefaultMavenExecutionResult;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.model.Plugin;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class ViteBuildTest {
    @Test
    void optInIsScopedToOneArtifactAndExecution() {
        var session =
                new MavenSession(null, null, new DefaultMavenExecutionRequest(), new DefaultMavenExecutionResult());
        var project = new MavenProject();
        session.setCurrentProject(project);
        project.setArtifactId("ui");
        project.getProperties().setProperty("cacheteria.viteOutputs.ui.build", "dist");
        var build = new MojoExecution(new Plugin(), "npm", "build");
        assertEquals("dist", ViteBuild.declaration(build, session));
        assertNull(ViteBuild.declaration(new MojoExecution(new Plugin(), "npm", "test"), session));
        project.setArtifactId("other");
        assertNull(ViteBuild.declaration(build, session));
    }

    @Test
    void environmentIncludesViteAndExplicitInputs() throws Exception {
        var env = Map.of("VITE_API", "one", "REGION", "east");
        assertNotEquals(ViteBuild.environment(env, null), ViteBuild.environment(Map.of("VITE_API", "two"), null));
        assertNotEquals(
                ViteBuild.environment(env, "REGION"),
                ViteBuild.environment(Map.of("VITE_API", "one", "REGION", "west"), "REGION"));
        assertThrows(IllegalStateException.class, () -> ViteBuild.environment(env, "MISSING"));
    }

    @Test
    void requiresAllDeclaredOutputsAndNoUndeclaredMavenState(@TempDir Path base) throws Exception {
        Path work = base.resolve("ui");
        var build = new ViteBuild(
                base,
                work,
                List.of(
                        work.resolve("dist").toFile(),
                        work.resolve("src/generated").toFile()),
                List.of(),
                "");
        Path stage = base.resolve("stage");
        Files.createDirectories(stage.resolve("ui/dist"));
        Files.writeString(stage.resolve("ui/dist/index.html"), "app");
        assertThrows(IllegalStateException.class, () -> build.validate(stage, List.of()));
        Files.createDirectories(stage.resolve("ui/src/generated"));
        Files.writeString(stage.resolve("ui/src/generated/icons.css"), "icons");
        build.validate(stage, List.of());
        assertThrows(IllegalStateException.class, () -> build.validate(stage, List.of("artifact:dist")));
        Files.createDirectories(work.resolve("dist"));
        assertThrows(IllegalStateException.class, () -> build.validate(stage, List.of()));
    }
}
