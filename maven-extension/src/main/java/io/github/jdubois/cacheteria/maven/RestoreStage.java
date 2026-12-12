package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Only Maven publishes restored files. An engine that outlives a timeout cannot write to target/. */
final class RestoreStage implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    final Path directory;

    RestoreStage() throws IOException {
        directory = Files.createTempDirectory("cacheteria-restore-");
    }

    void publish(Path base, List<File> outputs, int expected, boolean archive) throws IOException {
        base = base.toAbsolutePath().normalize();
        List<Path> files;
        try (var paths = Files.walk(directory)) {
            files = paths.filter(path -> !Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS))
                    .toList();
        }
        if (files.size() != expected || (archive && expected != 1)) {
            throw new IOException("incomplete staged restore");
        }
        List<Path> roots = outputs.stream()
                .map(file -> file.toPath().toAbsolutePath().normalize())
                .toList();
        for (Path file : files) {
            Path dest = base.resolve(directory.relativize(file));
            if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)
                    || (archive ? !dest.equals(roots.get(0)) : roots.stream().noneMatch(dest::startsWith))) {
                throw new IOException("unexpected staged output " + file);
            }
        }
        List<Path> created = new ArrayList<>();
        try {
            for (Path file : files) {
                Path dest = base.resolve(directory.relativize(file));
                Files.createDirectories(dest.getParent());
                boolean fresh = Files.notExists(dest, LinkOption.NOFOLLOW_LINKS);
                publishFile(file, dest);
                if (fresh) {
                    created.add(dest);
                }
            }
        } catch (IOException e) {
            for (Path file : created) {
                Files.deleteIfExists(file);
            }
            throw e;
        }
    }

    private static void publishFile(Path file, Path dest) throws IOException {
        try {
            Files.move(file, dest, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (AtomicMoveNotSupportedException e) {
            // java.io.tmpdir may be on a different filesystem from the checkout.
            Path sibling = Files.createTempFile(dest.getParent(), ".cacheteria-", ".tmp");
            try {
                Files.copy(file, sibling, StandardCopyOption.COPY_ATTRIBUTES, StandardCopyOption.REPLACE_EXISTING);
                Files.move(sibling, dest, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } finally {
                Files.deleteIfExists(sibling);
            }
        }
    }

    @Override
    public void close() {
        try (var paths = Files.walk(directory)) {
            for (Path path : paths.sorted(Comparator.reverseOrder()).toList()) {
                Files.deleteIfExists(path);
            }
        } catch (IOException e) {
            LOG.warn("[cacheteria] could not remove restore staging directory {}: {}", directory, e.getMessage());
        }
    }
}
