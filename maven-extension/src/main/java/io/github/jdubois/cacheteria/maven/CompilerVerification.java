package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/** A non-clean javac invocation can verify a clean result, never populate or publish one. */
record CompilerVerification(Path base, Path created, Set<Path> classes, List<File> resources) {
    static CompilerVerification prepare(Path base, List<File> outputs) throws IOException {
        Path directory = outputs.get(0).toPath();
        Path generated = outputs.get(1).toPath();
        Path created = outputs.get(2).toPath();
        for (Path path : List.of(directory, generated, created)) {
            if (!path.startsWith(base)
                    || !path.toFile()
                            .getCanonicalFile()
                            .toPath()
                            .equals(base.toRealPath().resolve(base.relativize(path)))) {
                throw new IOException("Ambiguous compiler output path");
            }
        }
        if (!Files.notExists(generated)) {
            try (var files = Files.list(generated)) {
                if (files.findAny().isPresent()) {
                    throw new IllegalStateException("Cannot verify generated compiler outputs");
                }
            }
        }
        // Treat Maven's list as a proposed ownership boundary only. The staged clean result
        // must prove both the list itself and every one of its files before we skip javac.
        Set<Path> classes = new HashSet<>();
        for (String name : Files.readAllLines(created)) {
            Path path = directory.resolve(name);
            if (!name.endsWith(".class")
                    || !path.startsWith(directory)
                    || !path.normalize().equals(path)
                    || !classes.add(path)) {
                throw new IllegalStateException("Ambiguous compiler output list");
            }
        }
        if (classes.isEmpty()) {
            throw new IllegalStateException("Empty compiler output list");
        }
        List<File> resources = new ArrayList<>();
        try (var files = Files.walk(directory)) {
            for (Path path : files.sorted().toList()) {
                if (Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS)) {
                    continue;
                }
                if (!Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS)) {
                    throw new IllegalStateException("Unexpected compiler output type");
                }
                if (!classes.contains(path)) {
                    resources.add(path.toFile());
                }
            }
        }
        return new CompilerVerification(base, created, classes, resources);
    }

    void verify(Path stage, int count, List<String> state, CompilerInputs inputs) throws IOException {
        if (count != classes.size() + 1) {
            throw new IllegalStateException("Compiler output count changed");
        }
        compare(stage, created);
        for (Path file : classes) {
            compare(stage, file);
        }
        List<String> expected = new ArrayList<>();
        for (String entry : state) {
            if (entry.startsWith("compiler_input:")) {
                expected.add(base.resolve(entry.substring("compiler_input:".length()))
                        .toString());
            } else if (entry.startsWith("compiler_sibling:")) {
                expected.add(inputs.replay(entry.substring("compiler_sibling:".length())));
            }
        }
        Path tracked = created.resolveSibling("inputFiles.lst");
        if (expected.isEmpty()
                || !Files.isRegularFile(tracked, LinkOption.NOFOLLOW_LINKS)
                || !expected.equals(Files.readAllLines(tracked))) {
            throw new IllegalStateException("Compiler input tracking changed");
        }
    }

    private void compare(Path stage, Path file) throws IOException {
        Path reference = stage.resolve(base.relativize(file));
        if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)
                || !Files.isRegularFile(reference, LinkOption.NOFOLLOW_LINKS)
                || Files.isExecutable(reference) != Files.isExecutable(file)
                || Files.mismatch(reference, file) != -1) {
            throw new IllegalStateException("Compiler output differs from clean build");
        }
    }
}
