package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.FileVisitResult;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.SimpleFileVisitor;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.BasicFileAttributes;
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
        var publication = publication(base, outputs, expected, archive);
        validate(List.of(publication));
        publication.publish();
    }

    Publication publication(Path base, List<File> outputs, int expected, boolean archive) {
        Path module = base.toAbsolutePath().normalize();
        List<Path> roots = outputs.stream()
                .map(file -> file.toPath().toAbsolutePath().normalize())
                .toList();
        return new Publication(directory, module, roots, new ArrayList<>(), expected, archive);
    }

    void validate(List<Publication> publications) throws IOException {
        Path module = publications.get(0).module;
        Files.walkFileTree(directory, new SimpleFileVisitor<>() {
            @Override
            public FileVisitResult visitFile(Path file, BasicFileAttributes attrs) throws IOException {
                Path dest = module.resolve(directory.relativize(file));
                Publication owner = null;
                for (Publication publication : publications) {
                    if (publication.contains(dest)) {
                        if (owner != null) {
                            throw new IOException("overlapping staged output " + file);
                        }
                        owner = publication;
                    }
                }
                if (!attrs.isRegularFile() || owner == null) {
                    throw new IOException("unexpected staged output " + file);
                }
                owner.files.add(dest);
                return FileVisitResult.CONTINUE;
            }
        });
        for (Publication publication : publications) {
            publication.check();
        }
    }

    record Publication(Path directory, Path module, List<Path> roots, List<Path> files, int expected, boolean archive) {
        boolean contains(Path dest) {
            if (archive) {
                return roots.contains(dest);
            }
            for (Path root : roots) {
                if (dest.startsWith(root)) {
                    return true;
                }
            }
            return false;
        }

        void check() throws IOException {
            if (files.size() != expected || (archive && expected != roots.size())) {
                throw new IOException("incomplete staged restore");
            }
            if (archive && roots.size() == 2) {
                // Publish the backup first so a failure still leaves Maven its plain input.
                files.sort(Comparator.comparing(path -> path.equals(roots.get(0))));
            }
        }

        void publish() throws IOException {
            List<Path> created = new ArrayList<>();
            Path prepared = null;
            Path moved = null;
            try {
                for (Path dest : files) {
                    // The walk is depth-first: a renamed subtree's remaining files are contiguous.
                    if (moved != null && dest.startsWith(moved)) {
                        created.add(dest);
                        continue;
                    }
                    Path parent = dest.getParent();
                    Path file = directory.resolve(module.relativize(dest));
                    if (!parent.equals(prepared)) {
                        if (!archive
                                && roots.stream().anyMatch(parent::startsWith)
                                && publishNewDirectory(file.getParent(), parent)) {
                            moved = parent;
                            created.add(dest);
                            continue;
                        }
                        Files.createDirectories(parent);
                        prepared = parent;
                    }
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
    }

    private static boolean publishNewDirectory(Path source, Path dest) throws IOException {
        if (!Files.notExists(dest, LinkOption.NOFOLLOW_LINKS)) {
            return false;
        }
        Files.createDirectories(dest.getParent());
        try {
            Files.move(source, dest, StandardCopyOption.ATOMIC_MOVE);
            return true;
        } catch (AtomicMoveNotSupportedException e) {
            // Different filesystems: publish individual files via sibling temporaries.
            return false;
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
