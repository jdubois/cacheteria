package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.channels.FileChannel;
import java.nio.channels.OverlappingFileLockException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.concurrent.TimeUnit;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Advisory only: a waiter must still perform a complete lookup in its own worktree. */
final class TestLease implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final FileChannel channel;

    private TestLease(FileChannel channel) {
        this.channel = channel;
    }

    static int waitMillis(MavenSession session) {
        String value = CacheteriaClient.prop(session, "cacheteria.testWaitMillis", "0");
        try {
            int ms = Integer.parseInt(value);
            if (ms >= 0) {
                return ms;
            }
        } catch (NumberFormatException invalid) {
            // Use the same warning for negative and malformed limits.
        }
        LOG.warn("[cacheteria] ignoring invalid cacheteria.testWaitMillis; expected nonnegative milliseconds");
        return 0;
    }

    static TestLease acquire(Path run, String key, int millis) throws IOException, InterruptedException {
        Path dir = Files.createDirectories(run.resolve("tests"));
        // Never unlink a live lock file: another process may already have opened that inode.
        var channel = FileChannel.open(dir.resolve(key + ".lock"), StandardOpenOption.CREATE, StandardOpenOption.WRITE);
        long start = System.nanoTime();
        long limit = TimeUnit.MILLISECONDS.toNanos(millis);
        boolean acquired = false;
        try {
            while (true) {
                if (channel.tryLock() != null) {
                    acquired = true;
                    return new TestLease(channel);
                }
                long remaining = limit - (System.nanoTime() - start);
                if (remaining <= 0) {
                    throw new IOException("test wait limit reached");
                }
                TimeUnit.NANOSECONDS.sleep(Math.min(remaining, TimeUnit.MILLISECONDS.toNanos(100)));
            }
        } catch (OverlappingFileLockException e) {
            throw new IOException("test already running in this JVM", e);
        } finally {
            if (!acquired) {
                channel.close();
            }
        }
    }

    @Override
    public void close() {
        try {
            channel.close();
        } catch (IOException e) {
            LOG.warn("[cacheteria] failed to release test lease", e);
        }
    }
}
