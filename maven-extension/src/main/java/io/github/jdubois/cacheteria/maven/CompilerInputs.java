package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/** Sibling sources are inputs only. Never resolve output paths against the reactor root. */
record CompilerInputs(Path reactor, Path module, List<Path> siblings) {
    static CompilerInputs resolve(Path reactor, Path module, List<File> sources, StringBuilder components)
            throws IOException {
        Path root = reactor.toRealPath();
        Path base = module.toRealPath();
        List<Path> siblings = new ArrayList<>();
        List<String> names = new ArrayList<>();
        for (File source : sources) {
            if (!source.isDirectory()) {
                continue;
            }
            Path path = source.toPath().toRealPath();
            if (!path.startsWith(base)) {
                if (!base.startsWith(root) || !path.startsWith(root) || base.startsWith(path)) {
                    throw new IllegalStateException("Compiler source root outside the Maven checkout");
                }
                Path declared = source.toPath().toAbsolutePath();
                if (!declared.normalize().equals(path)) {
                    throw new IllegalStateException("Compiler sibling source root contains a symbolic link");
                }
                siblings.add(declared);
                names.add(root.relativize(path).toString().replace('\\', '/'));
            }
        }
        if (!siblings.isEmpty()) {
            components
                    .append(',')
                    .append(CacheteriaMojosExecutionStrategy.text(
                            "compiler-siblings-v1", CacheteriaClient.strings(names)));
        }
        // Maven writes module-local inputs using its literal basedir, even through a symlink.
        return new CompilerInputs(root, module.toAbsolutePath().normalize(), siblings);
    }

    String capture(Path input) throws IOException {
        Path path = input.toAbsolutePath().normalize();
        if (path.startsWith(module)) {
            return "compiler_input:" + module.relativize(path).toString().replace('\\', '/');
        }
        if (!requireSibling(path).equals(input.toAbsolutePath())) {
            throw new IllegalStateException("Ambiguous compiler sibling source path");
        }
        return "compiler_sibling:" + reactor.relativize(path).toString().replace('\\', '/');
    }

    String replay(String relative) throws IOException {
        return requireSibling(reactor.resolve(relative)).toString();
    }

    private Path requireSibling(Path path) throws IOException {
        for (Path declared : siblings) {
            Path root = declared.normalize();
            if (path.startsWith(root)
                    && Files.isRegularFile(path)
                    && path.equals(path.toRealPath())
                    && !path.toString().contains("\n")
                    && !path.toString().contains("\r")) {
                // Maven compares literal filenames, including ../ in build-helper source roots.
                return declared.resolve(root.relativize(path));
            }
        }
        throw new IllegalStateException("Compiler input outside declared sibling sources");
    }
}
