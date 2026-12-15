package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.List;
import java.util.jar.JarFile;

/** Spring Boot replaces the main JAR and renames the exact input to .original. */
record SpringBootJar(Path relative, String digest) {
    static SpringBootJar prepare(Path base, Path jar) throws IOException, NoSuchAlgorithmException {
        Path backup = Path.of(jar + ".original");
        if (!Files.isRegularFile(jar, LinkOption.NOFOLLOW_LINKS)
                || (!Files.notExists(backup, LinkOption.NOFOLLOW_LINKS)
                        && !Files.isRegularFile(backup, LinkOption.NOFOLLOW_LINKS))
                || isBootJar(jar)) {
            throw new IllegalStateException("Spring Boot needs a plain main JAR and a regular backup destination");
        }
        return new SpringBootJar(base.relativize(jar), hash(jar));
    }

    private static String hash(Path jar) throws IOException, NoSuchAlgorithmException {
        var hash = MessageDigest.getInstance("SHA-256");
        try (var input = new DigestInputStream(Files.newInputStream(jar), hash)) {
            input.transferTo(OutputStream.nullOutputStream());
        }
        return HexFormat.of().formatHex(hash.digest());
    }

    private static boolean isBootJar(Path path) throws IOException {
        try (var jar = new JarFile(path.toFile())) {
            var manifest = jar.getManifest();
            return manifest != null && manifest.getMainAttributes().getValue("Spring-Boot-Version") != null;
        }
    }

    String artifactState() {
        return "artifact_file:" + relative.toString().replace('\\', '/');
    }

    void validate(Path base) throws IOException, NoSuchAlgorithmException {
        Path jar = base.resolve(relative);
        Path backup = Path.of(jar + ".original");
        if (!Files.isRegularFile(jar, LinkOption.NOFOLLOW_LINKS)
                || !Files.isRegularFile(backup, LinkOption.NOFOLLOW_LINKS)
                || !digest.equals(hash(backup))
                || !isBootJar(jar)) {
            throw new IllegalStateException("Spring Boot JAR or original backup does not match the input");
        }
    }

    void validateHit(Path base, RestoreStage stage, CacheteriaClient.Response lookup)
            throws IOException, NoSuchAlgorithmException {
        if (lookup.files != 2
                || !lookup.state.equals(List.of(artifactState()))
                || !digest.equals(hash(base.resolve(relative)))) {
            throw new IllegalStateException("Inconsistent Spring Boot main artifact");
        }
        validate(stage.directory);
    }
}
