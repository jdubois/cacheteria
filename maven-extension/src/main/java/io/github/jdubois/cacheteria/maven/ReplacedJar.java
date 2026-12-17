package io.github.jdubois.cacheteria.maven;

import java.io.File;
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

/** In-place packagers must key the original bytes and publish the main artifact last. */
record ReplacedJar(Rule rule, Path relative, String digest) {
    static ReplacedJar prepare(Rule rule, Path base, Path jar) throws IOException, NoSuchAlgorithmException {
        if (rule == Rule.MODITECT) {
            if (!Files.isRegularFile(jar, LinkOption.NOFOLLOW_LINKS) || modular(jar)) {
                throw new IllegalStateException("ModiTect needs a plain main JAR");
            }
            return new ReplacedJar(rule, base.relativize(jar), hash(jar));
        }
        Path backup = Path.of(jar + ".original");
        if (!Files.isRegularFile(jar, LinkOption.NOFOLLOW_LINKS)
                || (!Files.notExists(backup, LinkOption.NOFOLLOW_LINKS)
                        && !Files.isRegularFile(backup, LinkOption.NOFOLLOW_LINKS))
                || isBootJar(jar)) {
            throw new IllegalStateException("Spring Boot needs a plain main JAR and a regular backup destination");
        }
        return new ReplacedJar(rule, base.relativize(jar), hash(jar));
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

    private static boolean modular(Path path) throws IOException {
        try (var jar = new JarFile(path.toFile())) {
            return jar.stream()
                    .map(e -> e.getName())
                    .filter(name -> name.endsWith("module-info.class"))
                    .anyMatch(name -> name.equals("module-info.class")
                            || name.matches("META-INF/versions/[0-9]+/module-info\\.class"));
        }
    }

    String artifactState() {
        return "artifact_file:" + relative.toString().replace('\\', '/');
    }

    void validate(Path base) throws IOException, NoSuchAlgorithmException {
        Path jar = base.resolve(relative);
        if (rule == Rule.MODITECT) {
            Path target = jar.getParent();
            Path copy = target.resolve("modules").resolve(jar.getFileName());
            if (!modular(jar) || Files.mismatch(jar, copy) != -1) {
                throw new IOException("inconsistent ModiTect JARs");
            }
            try (var files = Files.walk(target.resolve("moditect/generated-sources"))) {
                if (files.noneMatch(f -> f.endsWith("module-info.java") && Files.isRegularFile(f))) {
                    throw new IOException("missing generated module descriptor");
                }
            }
            return;
        }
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
        if ((rule == Rule.REPACKAGE && lookup.files != 2)
                || !lookup.state.equals(List.of(artifactState()))
                || !digest.equals(hash(base.resolve(relative)))) {
            throw new IllegalStateException("Inconsistent replacement main artifact");
        }
        validate(stage.directory);
    }

    void publish(Path base, RestoreStage stage, List<File> outputs, int files) throws IOException {
        if (rule == Rule.MODITECT) {
            var generated = stage.publication(base, outputs.subList(2, 3), files - 2, false);
            var jars = stage.publication(base, outputs.subList(0, 2), 2, true);
            stage.validate(List.of(generated, jars));
            generated.publish();
            jars.publish();
        } else {
            stage.publish(base, outputs, files, true);
        }
    }
}
