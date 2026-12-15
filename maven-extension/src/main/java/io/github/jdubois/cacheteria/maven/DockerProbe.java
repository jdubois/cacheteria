package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.regex.Pattern;
import org.apache.maven.execution.MavenExecutionRequest;

/** One lazy result, including failures, shared by the reactor's parallel workers. */
record DockerProbe(String info, String problem) {
    private static final String FORMAT = "{{.ID}}|{{.ServerVersion}}|{{.OSType}}|{{.Architecture}}|{{.KernelVersion}}";
    private static final String IMAGE_FORMAT = "{{.Repository}}|{{.Tag}}|{{.Digest}}|{{.ID}}";
    private static final Pattern IMAGE =
            Pattern.compile("[^|\\s]+\\|[^|\\s]+\\|(?:<none>|sha256:[0-9a-f]{64})\\|sha256:[0-9a-f]{64}");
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
        DockerProbe response = run(4096, "info", "--format", FORMAT);
        if (response.problem != null) {
            return response;
        }
        String info = response.info.strip();
        String[] fields = info.split("\\|", -1);
        if (fields.length != 5
                || info.contains("<no value>")
                || info.chars().anyMatch(Character::isISOControl)
                || Arrays.stream(fields).anyMatch(String::isBlank)) {
            return new DockerProbe(null, "incomplete Docker info");
        }
        return new DockerProbe(info, null);
    }

    static String images() throws NoSuchAlgorithmException {
        DockerProbe response =
                run(8 << 20, "image", "ls", "--all", "--no-trunc", "--digests", "--format", IMAGE_FORMAT);
        if (response.problem != null) {
            throw new IllegalStateException(
                    "Testcontainers auto mode - image inventory unavailable (" + response.problem + ")");
        }
        return imageDigest(response.info);
    }

    static String imageDigest(String inventory) throws NoSuchAlgorithmException {
        var rows = inventory.lines().sorted().toList();
        if (rows.stream().anyMatch(line -> !IMAGE.matcher(line).matches())) {
            throw new IllegalStateException("Testcontainers auto mode - incomplete Docker image inventory");
        }
        return TestPolicy.digest(rows);
    }

    private static DockerProbe run(int limit, String... arguments) {
        try {
            List<String> command = new ArrayList<>(List.of("docker"));
            command.addAll(List.of(arguments));
            Process process = new ProcessBuilder(command)
                    .redirectError(ProcessBuilder.Redirect.DISCARD)
                    .start();
            try {
                process.getOutputStream().close();
                // Drain while the CLI runs: an image list can exceed the OS pipe capacity.
                var read = new FutureTask<>(() -> {
                    try (var output = process.getInputStream()) {
                        return output.readNBytes(limit + 1);
                    }
                });
                Thread reader = new Thread(read, "cacheteria-docker");
                reader.setDaemon(true);
                reader.start();
                long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(2);
                byte[] bytes = read.get(2, TimeUnit.SECONDS);
                if (bytes.length > limit) {
                    return new DockerProbe(null, "Docker response too large");
                }
                if (!process.waitFor(deadline - System.nanoTime(), TimeUnit.NANOSECONDS)) {
                    return new DockerProbe(null, "Docker check timed out");
                }
                if (process.exitValue() != 0) {
                    return new DockerProbe(null, "Docker unavailable");
                }
                return new DockerProbe(new String(bytes, StandardCharsets.UTF_8), null);
            } finally {
                if (process.isAlive()) {
                    process.destroyForcibly();
                }
            }
        } catch (TimeoutException e) {
            return new DockerProbe(null, "Docker check timed out");
        } catch (IOException | SecurityException | ExecutionException e) {
            return new DockerProbe(null, "Docker CLI unavailable");
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return new DockerProbe(null, "Docker check interrupted");
        }
    }
}
