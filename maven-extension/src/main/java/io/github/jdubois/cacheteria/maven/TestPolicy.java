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

    static boolean failsafeEnabled(MavenSession session) {
        return Boolean.parseBoolean(setting(
                session, "cacheteria.failsafe", CacheteriaClient.prop(session, "cacheteria.extended", "false")));
    }

    private static String containerMode(MavenSession session, MojoExecution mojo) {
        String plugin = Rule.of(mojo) == Rule.FAILSAFE ? "failsafe" : "surefire";
        return CacheSetting.containerMode(
                        session, session.getCurrentProject(), String.valueOf(mojo.getExecutionId()), plugin)
                .value();
    }

    static String freshReason(MavenSession session, MojoExecution mojo) {
        if (!Boolean.parseBoolean(setting(session, "cacheteria.tests", "true"))) {
            return "Test result caching disabled by cacheteria.tests";
        }
        String key = "cacheteria.tests." + mojo.getExecutionId();
        if (!Boolean.parseBoolean(setting(session, key, "true"))) {
            return "Test result caching disabled by " + key;
        }
        return null;
    }

    /** Returns whether the test reports must pass the auto-mode checks. */
    static boolean appendInputs(StringBuilder components, MavenSession session, MojoExecution mojo)
            throws NoSuchAlgorithmException {
        var project = session.getCurrentProject();
        String mode = containerMode(session, mojo);
        if (!CacheSetting.CONTAINER_MODES.contains(mode)) {
            throw new IllegalStateException("Unknown cacheteria.testcontainers mode");
        }
        boolean auto = false;
        if (project.getArtifacts().stream().anyMatch(a -> "org.testcontainers".equals(a.getGroupId()))) {
            if ("strict".equals(mode)) {
                throw new IllegalStateException("Testcontainers strict mode requires fresh tests");
            }
            auto = "auto".equals(mode);
            if (auto) {
                components
                        .append(',')
                        .append(text("testcontainers-docker-v1", DockerProbe.fingerprint(session.getRequest())));
            }
            // getActiveProfiles alone omits profiles inherited from a parent POM.
            List<String> profiles = new ArrayList<>();
            profiles.add(strings(session.getRequest().getActiveProfiles()));
            project.getInjectedProfileIds().entrySet().stream()
                    .sorted(Map.Entry.comparingByKey())
                    .forEach(entry -> {
                        profiles.add(entry.getKey());
                        profiles.add(strings(entry.getValue()));
                    });
            components.append(',').append(text("testcontainers-profiles-v1", strings(profiles)));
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
        return auto;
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
            components.append(',').append(text("test-env-v1" + scope, digest(pairs)));
        }
    }

    static String digest(List<String> inputs) throws NoSuchAlgorithmException {
        byte[] digest =
                MessageDigest.getInstance("SHA-256").digest(strings(inputs).getBytes(StandardCharsets.UTF_8));
        return HexFormat.of().formatHex(digest);
    }
}
