package io.github.jdubois.cacheteria.testcontainers;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/** One private engine session: lookup, snapshot and save must share the same process. */
final class FixtureStore implements AutoCloseable {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final String ID = "testcontainers:database:v1";
    private final Process engine;
    private final ExecutorService io = Executors.newSingleThreadExecutor();
    private final BufferedReader responses;
    private final Path base;
    final Path dump;
    private String key;
    private long snapshot;

    FixtureStore() throws IOException {
        String binary =
                System.getProperty("cacheteria.bin", System.getenv().getOrDefault("CACHETERIA_BIN", "cacheteria"));
        String root = System.getProperty("cacheteria.dir", System.getenv("CACHETERIA_DIR"));
        Path directory =
                root == null ? Path.of(System.getProperty("user.home"), ".cache", "cacheteria") : Path.of(root);
        ProcessBuilder command = new ProcessBuilder(
                binary, "--dir", directory.resolve("fixtures").toString(), "serve");
        command.environment().remove("CACHETERIA_REMOTE");
        command.environment().remove("CACHETERIA_REMOTE_SHA256");
        base = Files.createTempDirectory("cacheteria-fixture-").toAbsolutePath();
        dump = base.resolve("database.dump");
        try {
            engine = command.redirectError(ProcessBuilder.Redirect.INHERIT).start();
        } catch (IOException e) {
            Files.delete(base);
            throw e;
        }
        responses = new BufferedReader(new InputStreamReader(engine.getInputStream(), StandardCharsets.UTF_8));
    }

    boolean hit() {
        return snapshot == 0;
    }

    void lookup(List<String> settings, List<String> inputs) throws IOException, InterruptedException {
        var components = List.of(
                Map.of("kind", "text", "name", "settings", "value", JSON.writeValueAsString(settings)),
                Map.of("kind", "ordered", "name", "migrations-and-tools", "paths", inputs));
        var outputs = List.of(dump.toString());
        var response = request(Map.of(
                "op", "lookup", "id", ID, "base", base.toString(), "outputs", outputs, "components", components));
        key = response.path("key").asText();
        if (!response.path("hit").isBoolean() || !key.matches("[a-f0-9]{64}")) {
            throw new IOException("Invalid fixture lookup");
        }
        if (response.get("hit").booleanValue()) {
            if (response.path("files").asInt() != 1 || Files.size(dump) == 0) {
                throw new IOException("Invalid database fixture");
            }
            return;
        }
        snapshot = request(Map.of("op", "snapshot", "dirs", outputs))
                .path("snapshot")
                .asLong();
        if (snapshot <= 0) {
            throw new IOException("Invalid fixture snapshot");
        }
    }

    void save() throws IOException, InterruptedException {
        if (Files.size(dump) == 0
                || request(Map.of("op", "save", "id", ID, "key", key, "base", base.toString(), "snapshot", snapshot))
                                .path("stored")
                                .asInt()
                        != 1) {
            throw new IOException("Engine did not save the database fixture");
        }
    }

    private JsonNode request(Map<String, ?> request) throws IOException, InterruptedException {
        try {
            String line = io.submit(() -> {
                        var out = engine.getOutputStream();
                        out.write(JSON.writeValueAsBytes(request));
                        out.write('\n');
                        out.flush();
                        return responses.readLine();
                    })
                    .get(30, TimeUnit.SECONDS);
            if (line == null) {
                throw new IOException("Fixture engine disconnected");
            }
            JsonNode response = JSON.readTree(line);
            if (!response.isObject() || response.has("error")) {
                throw new IOException("Fixture engine rejected " + request.get("op"));
            }
            return response;
        } catch (ExecutionException | TimeoutException e) {
            throw new IOException("Fixture request failed", e);
        }
    }

    @Override
    public void close() {
        io.shutdownNow();
        engine.destroyForcibly();
        try {
            responses.close();
            Files.deleteIfExists(dump);
            Files.deleteIfExists(base);
        } catch (IOException e) {
            System.err.println("[cacheteria] fixture cleanup failed: " + e.getMessage());
        }
    }
}
