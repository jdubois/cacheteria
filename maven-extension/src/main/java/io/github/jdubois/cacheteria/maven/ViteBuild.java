package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;

/** A project explicitly promises that this npm script is a deterministic, build-only Vite execution. */
record ViteBuild(Path base, Path work, List<File> outputs, List<File> inputs, String metadata) {
    private static String setting(MojoExecution mojo, MavenSession session, String name) {
        MavenProject project = session.getCurrentProject();
        String key = "cacheteria." + name + "." + project.getArtifactId() + "." + mojo.getExecutionId();
        return CacheteriaClient.prop(session, key, project.getProperties().getProperty(key));
    }

    static String declaration(MojoExecution mojo, MavenSession session) {
        return setting(mojo, session, "viteOutputs");
    }

    static List<File> outputs(MojoExecution mojo, MavenSession session, MavenProject project)
            throws ExpressionEvaluationException {
        File work = ConfigNormalizer.evalFile(mojo, session, project, "workingDirectory", project.getBasedir());
        return switch (declaration(mojo, session)) {
            case "dist" -> List.of(new File(work, "dist"));
            case "dist,src/generated" -> List.of(new File(work, "dist"), new File(work, "src/generated"));
            default -> throw new IllegalStateException("Vite outputs must be dist or dist,src/generated");
        };
    }

    static ViteBuild prepare(MojoExecution mojo, MavenSession session, MavenProject project, List<File> outputs)
            throws IOException, ExpressionEvaluationException, NoSuchAlgorithmException {
        if (!"run build".equals(ConfigNormalizer.evalString(mojo, session, "arguments"))
                || ConfigNormalizer.evalBoolean(mojo, session, "skip", false)
                || ConfigNormalizer.evalBoolean(mojo, session, "testFailureIgnore", false)
                || ConfigNormalizer.hasValue(mojo, session, "environmentVariables")
                || !mojo.getPlugin().getDependencies().isEmpty()
                || !mojo.getForkedExecutions().isEmpty()) {
            throw new IllegalStateException("Requires a standalone npm run build execution");
        }
        Path base = project.getBasedir().toPath();
        Path work = outputs.get(0).toPath().getParent();
        Path target = Path.of(project.getBuild().getDirectory());
        Path tools = ConfigNormalizer.evalFile(mojo, session, project, "installDirectory", project.getBasedir())
                .toPath()
                .resolve("node");
        if (work.equals(base)
                || !work.startsWith(base)
                || !work.equals(work.normalize())
                || !tools.equals(tools.normalize())
                || !target.startsWith(base)
                || !tools.startsWith(target)
                || work.startsWith(target)
                || target.startsWith(work)
                || !work.toRealPath().equals(base.toRealPath().resolve(base.relativize(work)))
                || !tools.toRealPath().equals(base.toRealPath().resolve(base.relativize(tools)))
                || !Files.isExecutable(tools.resolve("node"))
                || !Files.isRegularFile(tools.resolve("node_modules/npm/bin/npm-cli.js"))
                || !Files.isDirectory(work.resolve("node_modules"), LinkOption.NOFOLLOW_LINKS)
                || !Files.isDirectory(work.resolve("src"), LinkOption.NOFOLLOW_LINKS)
                || !Files.isExecutable(work.resolve("node_modules/.bin/vite"))
                || !Files.isRegularFile(work.resolve("package-lock.json"))
                || !Files.isRegularFile(work.resolve("package.json"))) {
            throw new IllegalStateException("Requires separate module-local frontend, Node, npm and installed Vite");
        }
        for (File output : outputs) {
            if (!Files.notExists(output.toPath(), LinkOption.NOFOLLOW_LINKS)) {
                throw new IllegalStateException("Vite requires fresh output directories");
            }
        }
        String metadata = CacheteriaClient.strings(List.of(
                declaration(mojo, session),
                base.relativize(work).toString(),
                base.relativize(tools).toString(),
                environment(System.getenv(), setting(mojo, session, "viteEnv"))));
        return new ViteBuild(base, work, outputs, List.of(work.toFile(), tools.toFile()), metadata);
    }

    static String environment(Map<String, String> env, String extra) throws NoSuchAlgorithmException {
        var selected = new TreeMap<String, String>();
        env.forEach((name, value) -> {
            if (name.startsWith("VITE_")
                    || name.startsWith("NODE_")
                    || name.startsWith("LC_")
                    || name.toLowerCase(Locale.ROOT).startsWith("npm_config_")
                    || List.of("CI", "LANG", "TZ").contains(name)) {
                selected.put(name, value);
            }
        });
        if (extra != null) {
            for (String name : extra.split(",", -1)) {
                if (name.isBlank() || !env.containsKey(name)) {
                    throw new IllegalStateException("Missing declared Vite environment variable");
                }
                selected.put(name, env.get(name));
            }
        }
        List<String> pairs = new ArrayList<>();
        selected.forEach((name, value) -> {
            pairs.add(name);
            pairs.add(value);
        });
        return TestPolicy.digest(pairs);
    }

    void validate(Path root, List<String> state) throws IOException {
        if (!state.isEmpty()) {
            throw new IllegalStateException("Unexpected Maven state for Vite build");
        }
        for (File output : outputs) {
            if (!root.equals(base) && !Files.notExists(output.toPath(), LinkOption.NOFOLLOW_LINKS)) {
                throw new IllegalStateException("Vite output appeared during lookup");
            }
            Path directory = root.resolve(base.relativize(output.toPath()));
            if (!Files.isDirectory(directory, LinkOption.NOFOLLOW_LINKS)) {
                throw new IllegalStateException("Missing Vite output directory");
            }
            try (var paths = Files.walk(directory)) {
                if (paths.noneMatch(path -> Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS))) {
                    throw new IllegalStateException("Empty Vite output directory");
                }
            }
        }
        if (!Files.isRegularFile(
                root.resolve(base.relativize(work)).resolve("dist/index.html"), LinkOption.NOFOLLOW_LINKS)) {
            throw new IllegalStateException("Missing Vite dist/index.html");
        }
    }
}
