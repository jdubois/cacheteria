package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.jar.JarOutputStream;
import java.util.jar.Manifest;
import org.apache.maven.execution.DefaultMavenExecutionRequest;
import org.apache.maven.execution.DefaultMavenExecutionResult;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.model.Build;
import org.apache.maven.model.Plugin;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.util.xml.Xpp3Dom;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class TestAgentsTest {
    @Test
    void detectsNestedReportsAndSharedCoverageBeforeEitherExecution(@TempDir Path base) {
        var session =
                new MavenSession(null, null, new DefaultMavenExecutionRequest(), new DefaultMavenExecutionResult());
        var project = new MavenProject();
        project.setFile(base.resolve("pom.xml").toFile());
        project.getProperties().setProperty("argLine", "");
        project.setBuild(new Build());
        project.getBuild().setDirectory(base.resolve("target").toString());
        session.setCurrentProject(project);
        var unit = testMojo("surefire", "test", "target/reports");
        var it = testMojo("failsafe", "integration-test", "target/reports/integration");
        var tests = List.of(unit, it);
        assertEquals(2, TestPlan.conflicts(tests, session).size());
        it.getConfiguration().getChild("reportsDirectory").setValue("target/reports-it");
        assertTrue(TestPlan.conflicts(tests, session).isEmpty());
        var jacoco = new Plugin();
        jacoco.setGroupId("org.jacoco");
        jacoco.setArtifactId("jacoco-maven-plugin");
        var prepare = new MojoExecution(jacoco, "prepare-agent", "coverage");
        assertTrue(TestPlan.conflicts(List.of(prepare, unit, it), session).isEmpty());
        project.getProperties().setProperty("cacheteria.failsafe", "true");
        assertEquals(2, TestPlan.conflicts(List.of(prepare, unit, it), session).size());
        var prepareIT = new MojoExecution(jacoco, "prepare-agent-integration", "integration");
        assertTrue(TestPlan.conflicts(List.of(prepare, unit, prepareIT, it), session)
                .isEmpty());
        var skip = new Xpp3Dom("skipITs");
        skip.setValue("true");
        it.getConfiguration().addChild(skip);
        assertTrue(TestPlan.conflicts(List.of(prepare, unit, it), session).isEmpty());
    }

    @Test
    void separateFailsafeReportsCanStillShareASummary(@TempDir Path base) {
        var session =
                new MavenSession(null, null, new DefaultMavenExecutionRequest(), new DefaultMavenExecutionResult());
        var project = new MavenProject();
        project.setFile(base.resolve("pom.xml").toFile());
        project.setBuild(new Build());
        project.getBuild().setDirectory(base.resolve("target").toString());
        project.getProperties().setProperty("cacheteria.failsafe", "true");
        project.getProperties().setProperty("argLine", "");
        session.setCurrentProject(project);
        var first = testMojo("failsafe", "integration-test", "target/first");
        var second = testMojo("failsafe", "integration-test", "target/second");
        var tests = List.of(first, second);
        assertEquals(2, TestPlan.conflicts(tests, session).size());
        var summary = new Xpp3Dom("summaryFile");
        summary.setValue("target/second/summary.xml");
        second.getConfiguration().addChild(summary);
        assertTrue(TestPlan.conflicts(tests, session).isEmpty());
    }

    private static MojoExecution testMojo(String name, String goal, String reports) {
        var plugin = new Plugin();
        plugin.setArtifactId("maven-" + name + "-plugin");
        var mojo = new MojoExecution(plugin, goal, "default");
        var config = new Xpp3Dom("configuration");
        var dir = new Xpp3Dom("reportsDirectory");
        dir.setValue(reports);
        config.addChild(dir);
        var arg = new Xpp3Dom("argLine");
        arg.setValue("@{argLine}");
        config.addChild(arg);
        mojo.setConfiguration(config);
        return mojo;
    }

    @Test
    void bypassesArgumentFilesEvenWithoutCoverage(@TempDir Path base) throws IOException {
        for (String line : List.of("@args", "-ea '@args'", "\"@test options.txt\"", "@\"test options.txt\"")) {
            assertThrows(IllegalStateException.class, () -> TestAgents.parse(line, base.toFile(), base.toFile()), line);
        }
        assertEquals(
                List.of(),
                TestAgents.parse("-Duser=dev@example.com", base.toFile(), base.toFile())
                        .jars());
    }

    @Test
    void validatesTheWholeForkSetBeforePublication(@TempDir Path base) throws IOException {
        Path jar = agentJar(base);
        Path target = Files.createDirectory(base.resolve("target"));
        String arg = "-javaagent:" + jar + "=destfile=" + target.resolve("jacoco-${surefire.forkNumber}.exec")
                + ",append=true";
        assertThrows(IllegalStateException.class, () -> TestAgents.parse(arg, base.toFile(), target.toFile()));
        var agents = TestAgents.parse(arg, base.toFile(), target.toFile(), 2, 4);
        assertThrows(
                IllegalStateException.class,
                () -> agents.outputs(base, target.resolve("jacoco-3.exec").toFile()));
        byte[] data = {1, (byte) 0xc0, (byte) 0xc0, 0, 0, 0};
        Files.write(target.resolve("jacoco-3.exec"), data);
        assertThrows(IOException.class, () -> agents.validate(base));
        Path second = Files.writeString(target.resolve("jacoco-4.exec"), "invalid");
        assertThrows(IOException.class, () -> agents.validate(base));
        Files.write(second, data);
        agents.validate(base);
        assertThrows(IllegalStateException.class, () -> TestAgents.parse(arg, base.toFile(), target.toFile(), 2, 4));
        Files.move(second, target.resolve("jacoco-5.exec"));
        assertThrows(IOException.class, () -> agents.validate(base));
    }

    private static Path agentJar(Path base) throws IOException {
        Path jar = base.resolve("org.jacoco.agent-0.8.16-runtime.jar");
        Manifest manifest = new Manifest();
        manifest.getMainAttributes().putValue("Manifest-Version", "1.0");
        manifest.getMainAttributes().putValue("Premain-Class", "org.jacoco.agent.rt.internal_abc.PreMain");
        try (var out = new JarOutputStream(Files.newOutputStream(jar), manifest)) {
            out.finish();
        }
        return jar;
    }

    @Test
    void requiresAnUnambiguousPrivateCoverageOutput(@TempDir Path base) throws IOException {
        Path jar = agentJar(base);
        Path target = Files.createDirectory(base.resolve("target"));
        Path file = target.resolve("test.exec");
        String agent = "-javaagent:" + jar + "=destfile=";
        String arg = agent + file;
        var valid = TestAgents.parse(arg + ",append=false,output=file", base.toFile(), target.toFile());
        assertEquals(Path.of("target", "test.exec"), valid.coverage());
        assertThrows(IOException.class, () -> valid.validate(base));
        for (String invalid : List.of(
                arg + ",append=true",
                arg + ",output=tcpserver",
                arg + ",classdumpdir=classes",
                arg + ",dumponexit=false",
                arg + ",destfile=" + file,
                arg + " " + arg,
                arg + " @extra-args",
                "\"-javaagent:" + jar + "=destfile=" + target.resolve("with spaces.exec") + "\"",
                arg + " -Djacoco-agent.destfile=other.exec",
                agent + base.resolve("outside.exec"),
                agent + target.resolve("../outside.exec"),
                agent + "relative.exec")) {
            assertThrows(
                    IllegalStateException.class,
                    () -> TestAgents.parse(invalid, base.toFile(), target.toFile()),
                    invalid);
        }
        Files.writeString(file, "not JaCoCo data");
        assertThrows(IOException.class, () -> valid.validate(base));
        assertThrows(IllegalStateException.class, () -> TestAgents.parse(arg, base.toFile(), target.toFile()));
    }
}
