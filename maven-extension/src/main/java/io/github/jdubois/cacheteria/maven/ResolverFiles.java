package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.nio.file.Path;
import org.eclipse.aether.artifact.Artifact;
import org.eclipse.aether.repository.LocalRepository;

/** Maven 3.9 supplies Resolver 1, which predates the Resolver 2 Path accessors. */
final class ResolverFiles {
    private static final boolean HAS_PATH_API = hasPathApi();

    private ResolverFiles() {}

    private static boolean hasPathApi() {
        try {
            Artifact.class.getMethod("getPath");
            LocalRepository.class.getMethod("getBasePath");
            return true;
        } catch (NoSuchMethodException e) {
            return false;
        }
    }

    @SuppressWarnings("deprecation")
    static File artifactFile(Artifact artifact) {
        if (!HAS_PATH_API) {
            return artifact.getFile();
        }
        return toFile(artifact.getPath());
    }

    @SuppressWarnings("deprecation")
    static File baseDir(LocalRepository repository) {
        return HAS_PATH_API ? toFile(repository.getBasePath()) : repository.getBasedir();
    }

    private static File toFile(Path path) {
        return path == null ? null : path.toFile();
    }
}
