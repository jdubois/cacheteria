package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import java.util.jar.Manifest;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.codehaus.plexus.util.xml.Xpp3Dom;

/** Felix's manifest-only goal can also inherit Bnd directives and JAR archiver settings. */
final class BundleManifest {
    private BundleManifest() {}

    static void check(MojoExecution m, MavenSession session, MavenProject p, File manifest)
            throws ExpressionEvaluationException {
        File classes = new File(p.getBuild().getOutputDirectory());
        if (!"jar".equals(p.getPackaging())
                || !classes.isDirectory()
                || !classes.equals(ConfigNormalizer.evalFile(m, session, p, "outputDirectory", null))
                || !manifest.getParentFile().equals(ConfigNormalizer.evalFile(m, session, p, "manifestLocation", null))
                || !Files.notExists(manifest.toPath(), LinkOption.NOFOLLOW_LINKS)
                || Files.isSymbolicLink(manifest.getParentFile().toPath())
                || !p.getFilters().isEmpty()) {
            throw new IllegalStateException("requires fresh standard bundle manifest without filters");
        }
        for (var properties : List.of(p.getProperties(), session.getUserProperties(), session.getSystemProperties())) {
            for (String key : properties.stringPropertyNames()) {
                if (key.startsWith("-")
                        || key.startsWith("BNDExtension-")
                        || key.startsWith("BNDPrependExtension-")
                        || (properties == p.getProperties()
                                && !key.isEmpty()
                                && Character.isUpperCase(key.charAt(0)))) {
                    throw new IllegalStateException("custom Bnd properties");
                }
            }
        }
        Xpp3Dom jar = p.getGoalConfiguration("org.apache.maven.plugins", "maven-jar-plugin", null, null);
        Xpp3Dom archive = jar == null ? null : jar.getChild("archive");
        if (archive != null) {
            Xpp3Dom file = archive.getChild("manifestFile");
            if (archive.getChildCount() != 1
                    || file == null
                    || file.getValue() == null
                    || !manifest.equals(ConfigNormalizer.alignToBase(new File(file.getValue()), p.getBasedir()))) {
                throw new IllegalStateException("custom JAR archive settings for bundle manifest");
            }
        }
    }

    static String metadata(MavenProject p) {
        List<String> fields = new ArrayList<>();
        fields.add(Objects.toString(p.getName(), ""));
        fields.add(Objects.toString(p.getDescription(), ""));
        if (p.getOrganization() != null) {
            fields.add(Objects.toString(p.getOrganization().getName(), ""));
            fields.add(Objects.toString(p.getOrganization().getUrl(), ""));
        }
        for (var license : p.getLicenses()) {
            fields.add(Objects.toString(license.getName(), ""));
            fields.add(Objects.toString(license.getUrl(), ""));
            fields.add(Objects.toString(license.getComments(), ""));
        }
        if (fields.stream().anyMatch(v -> v.contains("$"))) {
            throw new IllegalStateException("dynamic bundle headers");
        }
        return CacheteriaClient.strings(fields);
    }

    static void validate(Path file) throws IOException {
        try (var stream = Files.newInputStream(file)) {
            var headers = new Manifest(stream).getMainAttributes();
            if (headers.getValue("Bundle-SymbolicName") == null || headers.getValue("Bundle-Version") == null) {
                throw new IOException("incomplete bundle manifest");
            }
        }
    }
}
