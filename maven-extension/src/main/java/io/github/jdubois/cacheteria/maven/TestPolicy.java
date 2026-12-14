package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.paths;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.strings;
import static io.github.jdubois.cacheteria.maven.CacheteriaMojosExecutionStrategy.text;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;

final class TestPolicy {
    private TestPolicy() {}

    private static String setting(MavenSession session, String key, String fallback) {
        return CacheteriaClient.prop(
                session, key, session.getCurrentProject().getProperties().getProperty(key, fallback));
    }

    static String freshReason(MavenSession session, MojoExecution mojo) {
        if (!Boolean.parseBoolean(setting(session, "cacheteria.tests", "true"))) {
            return "Test result caching disabled by cacheteria.tests";
        }
        String key = "cacheteria.tests." + mojo.getExecutionId();
        String execution = setting(session, key, null);
        if (execution != null && !Boolean.parseBoolean(execution)) {
            return "Test result caching disabled by " + key;
        }
        if (execution == null && usesFixtures(session)) {
            return "Fresh tests for Cacheteria database fixtures";
        }

        return null;
    }

    static boolean usesFixtures(MavenSession session) {
        return Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.fixtures", "false"))
                || session.getCurrentProject().getDependencies().stream()
                        .anyMatch(d -> "io.github.jdubois.cacheteria".equals(d.getGroupId())
                                && "cacheteria-testcontainers".equals(d.getArtifactId()));
    }

    static void appendInputs(StringBuilder components, MavenSession session, MojoExecution mojo)
            throws NoSuchAlgorithmException {
        var project = session.getCurrentProject();
        String mode = setting(session, "cacheteria.testcontainers", "off");
        if ("strict".equals(mode)) {
            if (project.getArtifacts().stream().anyMatch(a -> "org.testcontainers".equals(a.getGroupId()))) {
                throw new IllegalStateException("Testcontainers strict mode requires fresh tests");
            }
        } else if (!"off".equals(mode)) {
            throw new IllegalStateException("Unknown cacheteria.testcontainers mode");
        }
        String suffix = "." + mojo.getExecutionId();
        for (String scope : List.of("", suffix)) {
            appendInputs(
                    components,
                    project.getBasedir().toPath(),
                    scope,
                    setting(session, "cacheteria.testInputs" + scope, null),
                    setting(session, "cacheteria.testEnv" + scope, null),
                    System.getenv());
        }
    }

    static void appendInputs(
            StringBuilder components,
            Path base,
            String scope,
            String files,
            String env,
            Map<String, String> environment)
            throws NoSuchAlgorithmException {
        if (files != null) {
            List<File> inputs = new ArrayList<>();
            List<String> names = new ArrayList<>();
            for (String entry : files.split(",", -1)) {
                String name = entry.trim();
                Path input = base.resolve(name);
                if (name.isEmpty()
                        || !(Files.isRegularFile(input) || Files.isDirectory(input))
                        || !Files.isReadable(input)) {
                    throw new IllegalStateException("Missing or unreadable declared test input");
                }
                names.add(name);
                inputs.add(input.toFile());
            }
            components
                    .append(',')
                    .append(text("test-input-names-v1" + scope, strings(names)))
                    .append(",{\"kind\":\"ordered\",\"name\":")
                    .append(CacheteriaClient.q("test-inputs-v1" + scope))
                    .append(",\"paths\":")
                    .append(paths(inputs))
                    .append('}');
        }
        if (env != null) {
            List<String> pairs = new ArrayList<>();
            for (String entry : env.split(",", -1)) {
                String name = entry.trim();
                if (name.isEmpty() || !environment.containsKey(name)) {
                    throw new IllegalStateException("Missing declared test environment variable");
                }
                pairs.add(name);
                pairs.add(environment.get(name));
            }
            byte[] digest =
                    MessageDigest.getInstance("SHA-256").digest(strings(pairs).getBytes(StandardCharsets.UTF_8));
            components
                    .append(',')
                    .append(text("test-env-v1" + scope, HexFormat.of().formatHex(digest)));
        }
    }
}
