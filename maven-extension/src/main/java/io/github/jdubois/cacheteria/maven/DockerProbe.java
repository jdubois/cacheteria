package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.TimeUnit;
import org.apache.maven.execution.MavenExecutionRequest;

/** One lazy result, including failures, shared by the reactor's parallel workers. */
record DockerProbe(String info, String problem) {
    private static final String FORMAT = "{{.ID}}|{{.ServerVersion}}|{{.OSType}}|{{.Architecture}}|{{.KernelVersion}}";
    private static final Set<String> ENVIRONMENT =
            Set.of("DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH");

    static String fingerprint(MavenExecutionRequest request) throws NoSuchAlgorithmException {
        var data = request.getData();
        DockerProbe result;
        synchronized (data) {
            result = (DockerProbe) data.computeIfAbsent(DockerProbe.class.getName(), key -> probe());
        }
        if (result.problem != null) {
            throw new IllegalStateException("Testcontainers auto mode - " + result.problem);
        }
        List<String> inputs = new ArrayList<>();
        inputs.add(result.info);
        System.getenv().entrySet().stream()
                .filter(e -> e.getKey().startsWith("TESTCONTAINERS_") || ENVIRONMENT.contains(e.getKey()))
                .sorted(Map.Entry.comparingByKey())
                .forEach(e -> {
                    inputs.add(e.getKey());
                    inputs.add(e.getValue());
                });
        return TestPolicy.digest(inputs);
    }

    private static DockerProbe probe() {
        try {
            Process process = new ProcessBuilder("docker", "info", "--format", FORMAT)
                    .redirectError(ProcessBuilder.Redirect.DISCARD)
                    .start();
            try (var output = process.getInputStream()) {
                process.getOutputStream().close();
                if (!process.waitFor(2, TimeUnit.SECONDS)) {
                    return new DockerProbe(null, "Docker check timed out");
                }
                if (process.exitValue() != 0) {
                    return new DockerProbe(null, "Docker unavailable");
                }
                byte[] bytes = output.readNBytes(4097);
                String info = new String(bytes, StandardCharsets.UTF_8).strip();
                String[] fields = info.split("\\|", -1);
                if (bytes.length > 4096
                        || fields.length != 5
                        || info.contains("<no value>")
                        || info.chars().anyMatch(Character::isISOControl)
                        || Arrays.stream(fields).anyMatch(String::isBlank)) {
                    return new DockerProbe(null, "incomplete Docker info");
                }
                return new DockerProbe(info, null);
            } finally {
                if (process.isAlive()) {
                    process.destroyForcibly();
                }
            }
        } catch (IOException | SecurityException e) {
            return new DockerProbe(null, "Docker CLI unavailable");
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return new DockerProbe(null, "Docker check interrupted");
        }
    }
}
