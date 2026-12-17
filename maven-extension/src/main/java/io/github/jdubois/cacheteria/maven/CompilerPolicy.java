package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Locale;
import java.util.UUID;
import java.util.concurrent.TimeUnit;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Timing is advisory: a selected execution still needs a complete clean-manifest match. */
record CompilerPolicy(Path history, boolean verify, long mavenNanos) {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private static final long SLOW = TimeUnit.SECONDS.toNanos(1);
    static final CompilerPolicy OFF = new CompilerPolicy(null, false, 0);
    private static final CompilerPolicy ON = new CompilerPolicy(null, true, 0);

    static CompilerPolicy select(String setting, Path run, String identity, boolean readOnly) {
        return switch (setting.toLowerCase(Locale.ROOT)) {
            case "false" -> OFF;
            case "true" -> ON;
            case "auto" -> readOnly ? OFF : load(run, identity);
            default -> {
                LOG.warn("[cacheteria] invalid cacheteria.verifyCompilers; expected auto, true or false. Using Maven");
                yield OFF;
            }
        };
    }

    private static CompilerPolicy load(Path run, String identity) {
        UUID key = UUID.nameUUIDFromBytes(identity.getBytes(StandardCharsets.UTF_8));
        Path file = run.resolve("compiler-timings-v1").resolve(key.toString());
        try {
            if (Files.notExists(file, LinkOption.NOFOLLOW_LINKS)) {
                return new CompilerPolicy(file, false, 0);
            }
            if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS) || Files.size(file) > 32) {
                throw new IOException("unexpected compiler timing file");
            }
            String[] fields = Files.readString(file).split(" ", -1);
            if (fields.length != 2 || !("1".equals(fields[0]) || "2".equals(fields[0]))) {
                throw new IOException("invalid compiler timing sample count");
            }
            long nanos = Long.parseLong(fields[1]);
            if (nanos < SLOW) {
                throw new IOException("invalid compiler timing duration");
            }
            return new CompilerPolicy(file, "2".equals(fields[0]), nanos);
        } catch (IOException | NumberFormatException | SecurityException e) {
            LOG.warn("[cacheteria] cannot read compiler timing {}; using Maven: {}", file, e.getMessage());
            return OFF;
        }
    }

    void ranMaven(long elapsed) {
        if (history == null) {
            return;
        }
        if (elapsed < SLOW) {
            reset();
            return;
        }
        // After learning, refresh the estimate only when Maven actually had to run.
        long baseline = verify || mavenNanos == 0 ? elapsed : Math.min(mavenNanos, elapsed);
        try {
            Files.createDirectories(history.getParent());
            Path tmp = Files.createTempFile(history.getParent(), "timing-", ".tmp");
            try {
                Files.writeString(tmp, (mavenNanos == 0 ? "1 " : "2 ") + baseline);
                Files.move(tmp, history, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } finally {
                Files.deleteIfExists(tmp);
            }
        } catch (IOException | SecurityException e) {
            LOG.warn("[cacheteria] cannot save compiler timing {}: {}", history, e.getMessage());
        }
    }

    void verified(long elapsed) {
        if (history != null && elapsed >= mavenNanos) {
            reset();
        }
    }

    private void reset() {
        if (mavenNanos != 0) {
            try {
                Files.deleteIfExists(history);
            } catch (IOException | SecurityException e) {
                LOG.warn("[cacheteria] cannot reset compiler timing {}: {}", history, e.getMessage());
            }
        }
    }
}
