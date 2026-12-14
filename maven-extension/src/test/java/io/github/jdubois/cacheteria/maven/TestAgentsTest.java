package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.jar.JarOutputStream;
import java.util.jar.Manifest;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class TestAgentsTest {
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
    void requiresAnUnambiguousPrivateCoverageOutput(@TempDir Path base) throws IOException {
        Path jar = base.resolve("org.jacoco.agent-0.8.16-runtime.jar");
        Manifest manifest = new Manifest();
        manifest.getMainAttributes().putValue("Manifest-Version", "1.0");
        manifest.getMainAttributes().putValue("Premain-Class", "org.jacoco.agent.rt.internal_abc.PreMain");
        try (var out = new JarOutputStream(Files.newOutputStream(jar), manifest)) {
            out.finish();
        }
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
