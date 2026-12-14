package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Queue;
import java.util.concurrent.ConcurrentLinkedQueue;
import org.apache.maven.plugin.MojoExecution;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Opt-in, per-reactor observations. Parallel Maven workers own their rows until the goal finishes. */
final class BuildAnalysis {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final long start = System.nanoTime();
    private final Queue<String> rows = new ConcurrentLinkedQueue<>();

    static final class Goal {
        private final long start = System.nanoTime();
        private String outcome = "failed";
        private String reason = "Maven execution failed";
        private long execution;

        void result(String outcome, String reason) {
            this.outcome = outcome;
            this.reason = reason;
        }

        void stored(String why, long execution) {
            result("miss", why);
            this.execution = execution;
        }
    }

    void record(String module, MojoExecution mojo, Goal goal) {
        long duration = System.nanoTime() - goal.start;
        String name = mojo.getArtifactId().replace("maven-", "").replace("-plugin", "") + ":" + mojo.getGoal();
        rows.add("{\"module\":" + q(module) + ",\"goal\":" + q(name)
                + ",\"execution\":" + q(String.valueOf(mojo.getExecutionId()))
                + ",\"outcome\":" + q(goal.outcome) + ",\"reason\":" + q(goal.reason)
                + ",\"duration_ns\":" + duration + ",\"stored_execution_ns\":" + goal.execution + "}");
    }

    void write(Path directory, boolean failed) {
        long elapsed = System.nanoTime() - start;
        Path file = directory.resolve("cacheteria-analysis.json");
        try {
            Files.createDirectories(directory);
            Path tmp = Files.createTempFile(directory, ".cacheteria-analysis-", ".tmp");
            try {
                Files.writeString(
                        tmp,
                        "{\"version\":1,\"elapsed_ns\":" + elapsed + ",\"failed\":" + failed + ",\"goals\":["
                                + String.join(",\n", rows) + "]}\n");
                Files.move(tmp, file, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
                LOG.info("[cacheteria] {} goals recorded. Run: cacheteria analyze \"{}\"", rows.size(), file);
            } finally {
                Files.deleteIfExists(tmp);
            }
        } catch (IOException e) {
            LOG.warn("[cacheteria] could not write analysis to {}: {}", file, e.getMessage());
        }
    }
}
