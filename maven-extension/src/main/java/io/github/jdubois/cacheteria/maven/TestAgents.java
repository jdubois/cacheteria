package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.jar.JarFile;
import java.util.regex.Pattern;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;

/** Agents in the effective test JVM command. Coverage is relative to the module, including in staging. */
record TestAgents(List<File> jars, Path coverage, String options, int forks, int slots) {
    private static final Pattern ARGUMENT_FILE = Pattern.compile("(?:^|\\s)[\"']?@");
    private static final String FORK_FILE = "jacoco-${surefire.forkNumber}.exec";

    static TestAgents resolve(MojoExecution mojo, MavenSession session, MavenProject project, List<MojoExecution> plan)
            throws ExpressionEvaluationException, IOException {
        String line = ConfigNormalizer.interpolateSurefireArgLine(
                ConfigNormalizer.evalString(mojo, session, "argLine"), session, project);
        var environment = ConfigNormalizer.evalStringMap(mojo, session, "environmentVariables");
        for (String name : List.of("JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS")) {
            String options = environment.getOrDefault(name, System.getenv(name));
            if (options != null
                    && (options.contains("-javaagent:")
                            || options.contains("jacoco-agent.")
                            || ARGUMENT_FILE.matcher(options).find())) {
                throw new IllegalStateException("unmodeled test agent or argument file in " + name);
            }
        }
        int forks = 0;
        int slots = 0;
        if (line.contains(FORK_FILE)
                && Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.forkCoverage", "false"))) {
            if (Rule.of(mojo) != Rule.SUREFIRE
                    || plan.stream()
                                    .map(Rule::of)
                                    .filter(r -> r != null && r.isTestExecution())
                                    .count()
                            != 1) {
                throw new IllegalStateException("Fork coverage requires a single Surefire execution");
            }
            String count = ConfigNormalizer.evalString(mojo, session, "forkCount");
            if (count != null && !count.matches("[1-9][0-9]?")) {
                throw new IllegalStateException("Fork coverage requires a fixed positive forkCount");
            }
            forks = count == null ? 1 : Integer.parseInt(count);
            // Surefire allocates numbers across concurrent reactor workers, not per module.
            slots = Math.multiplyExact(forks, Math.max(1, session.getRequest().getDegreeOfConcurrency()));
            if (slots > 256) {
                throw new IllegalStateException("Too many possible JaCoCo fork destinations");
            }
        }
        TestAgents agents =
                parse(line, project.getBasedir(), new File(project.getBuild().getDirectory()), forks, slots);
        if (agents.coverage() != null) {
            String count = ConfigNormalizer.evalString(mojo, session, "forkCount");
            if ((!agents.numbered() && count != null && !"1".equals(count))
                    || !ConfigNormalizer.evalBoolean(mojo, session, "reuseForks", true)
                    || ConfigNormalizer.hasValue(mojo, session, "forkMode")) {
                throw new IllegalStateException("JaCoCo needs reusable forks with separate destinations");
            }
            if (ConfigNormalizer.hasValue(mojo, session, "systemPropertiesFile")
                    || ConfigNormalizer.hasValue(mojo, session, "systemProperties")
                    || ConfigNormalizer.evalStringMap(mojo, session, "systemPropertyVariables").keySet().stream()
                            .anyMatch(k -> k.startsWith("jacoco-agent."))
                    || session.getUserProperties().stringPropertyNames().stream()
                            .anyMatch(k -> k.startsWith("jacoco-agent."))
                    || session.getSystemProperties().stringPropertyNames().stream()
                            .anyMatch(k -> k.startsWith("jacoco-agent."))) {
                throw new IllegalStateException("JaCoCo agent property overrides are not modeled");
            }
        }
        return agents;
    }

    static TestAgents parse(String line, File base, File target) throws IOException {
        return parse(line, base, target, 0, 0);
    }

    static TestAgents parse(String line, File base, File target, int forks, int slots) throws IOException {
        List<File> jars = new ArrayList<>();
        Path coverage = null;
        List<String> options = new ArrayList<>();
        if (ARGUMENT_FILE.matcher(line).find()) {
            throw new IllegalStateException("test JVM argument files are not fingerprinted");
        }
        for (String token : line.split("\\s+")) {
            if (token.length() > 1
                    && ((token.startsWith("\"") && token.endsWith("\""))
                            || (token.startsWith("'") && token.endsWith("'")))) {
                token = token.substring(1, token.length() - 1);
            }
            if (!token.startsWith("-javaagent:")) {
                String lower = token.toLowerCase(Locale.ROOT);
                if (lower.contains("jacoco") || lower.contains("destfile=") || token.contains("-javaagent:")) {
                    throw new IllegalStateException("ambiguous test agent or JaCoCo property override");
                }
                continue;
            }
            String[] spec = token.substring("-javaagent:".length()).split("=", 2);
            File jar = ConfigNormalizer.alignToBase(new File(spec[0]), base);
            if (!jar.isFile()) {
                throw new IllegalStateException("test agent file not found: " + jar);
            }
            jars.add(jar);
            if (!jar.getName().matches("org\\.jacoco\\.agent-0\\.8\\.\\d+-runtime\\.jar")) {
                if (spec.length != 1 || spec[0].toLowerCase(Locale.ROOT).contains("jacoco")) {
                    throw new IllegalStateException("unsupported test agent or agent options");
                }
                continue;
            }
            try (JarFile agent = new JarFile(jar)) {
                if (agent.getManifest() == null
                        || !String.valueOf(
                                        agent.getManifest().getMainAttributes().getValue("Premain-Class"))
                                .matches("org\\.jacoco\\.agent\\.rt\\.internal_[a-zA-Z0-9]+\\.PreMain")) {
                    throw new IllegalStateException("unrecognized JaCoCo runtime");
                }
            }
            if (spec.length != 2) {
                throw new IllegalStateException("missing JaCoCo destination");
            }
            coverage = destination(spec[1], base.toPath(), target.toPath(), options, forks > 0);
        }
        if (forks > 0
                && !target.toPath()
                        .resolve(FORK_FILE)
                        .equals(coverage == null ? null : base.toPath().resolve(coverage))) {
            throw new IllegalStateException("Unsupported JaCoCo fork destination");
        }
        if (coverage != null && jars.size() != 1) {
            if (forks == 0
                    || jars.size() != 2
                    || !jars.get(1).getName().matches("mockito-core-5\\.[0-9]+\\.[0-9]+\\.jar")) {
                throw new IllegalStateException("JaCoCo with multiple agents");
            }
            try (JarFile agent = new JarFile(jars.get(1))) {
                if (agent.getManifest() == null
                        || !"org.mockito.internal.PremainAttach"
                                .equals(agent.getManifest().getMainAttributes().getValue("Premain-Class"))) {
                    throw new IllegalStateException("Unrecognized Mockito agent");
                }
            }
        }
        TestAgents agents = new TestAgents(jars, coverage, String.join(",", options), forks, slots);
        if (agents.numbered() && !agents.files(base.toPath()).isEmpty()) {
            throw new IllegalStateException("JaCoCo needs fresh fork outputs");
        }
        return agents;
    }

    private static Path destination(String spec, Path base, Path target, List<String> options, boolean numbered)
            throws IOException {
        Path dest = null;
        Set<String> seen = new HashSet<>();
        for (String option : spec.split(",", -1)) {
            String[] pair = option.split("=", 2);
            if (pair.length != 2
                    || pair[1].isBlank()
                    || !seen.add(pair[0])
                    || (option.contains("{")
                            && !(numbered && option.equals("destfile=" + target.resolve(FORK_FILE))))) {
                throw new IllegalStateException("ambiguous JaCoCo options");
            }
            if ("destfile".equals(pair[0])) {
                dest = Path.of(pair[1]);
                continue;
            }
            boolean supported =
                    switch (pair[0]) {
                        case "append" -> "false".equals(pair[1]) || (numbered && "true".equals(pair[1]));
                        case "jmx" -> "false".equals(pair[1]);
                        case "dumponexit" -> "true".equals(pair[1]);
                        case "output" -> "file".equals(pair[1]);
                        case "includes",
                                "excludes",
                                "exclclassloader",
                                "sessionid",
                                "inclbootstrapclasses",
                                "inclnolocationclasses" -> true;
                        default -> false;
                    };
            if (!supported) {
                throw new IllegalStateException("unsupported JaCoCo option (" + pair[0] + ")");
            }
            options.add(option);
        }
        // prepare-agent normally omits append. With one fork and no prior file there is nothing to append to.
        if (dest == null
                || !dest.isAbsolute()
                || !dest.equals(dest.normalize())
                || !target.startsWith(base)
                || target.equals(base)
                || !dest.startsWith(target)
                || dest.equals(target)
                || !dest.toString().endsWith(".exec")
                || !dest.toFile()
                        .getCanonicalFile()
                        .toPath()
                        .equals(base.toRealPath().resolve(base.relativize(dest)))
                || !Files.notExists(dest, LinkOption.NOFOLLOW_LINKS)) {
            throw new IllegalStateException("JaCoCo needs a fresh .exec file under the module build directory");
        }
        return base.relativize(dest);
    }

    boolean numbered() {
        return forks > 0;
    }

    List<File> outputs(Path base, File reports) throws IOException {
        Path directory = reports.toPath().normalize();
        if (!Files.notExists(directory, LinkOption.NOFOLLOW_LINKS)) {
            throw new IllegalStateException("JaCoCo requires a separate, fresh reports directory");
        }
        List<File> outputs = new ArrayList<>();
        outputs.add(reports);
        for (int i = 1; i <= Math.max(1, slots); i++) {
            Path file = base.resolve(numbered() ? coverage.resolveSibling("jacoco-" + i + ".exec") : coverage);
            if (file.startsWith(directory)
                    || directory.startsWith(file)
                    || !Files.notExists(file, LinkOption.NOFOLLOW_LINKS)) {
                throw new IllegalStateException("JaCoCo requires separate, fresh coverage files");
            }
            outputs.add(file.toFile());
        }
        return outputs;
    }

    private List<Path> files(Path root) throws IOException {
        Path directory = root.resolve(coverage).getParent();
        if (Files.notExists(directory)) {
            return List.of();
        }
        try (var paths = Files.newDirectoryStream(directory, "jacoco-*.exec")) {
            List<Path> files = new ArrayList<>();
            for (Path path : paths) {
                String name = path.getFileName().toString();
                if (!name.matches("jacoco-[1-9][0-9]{0,2}\\.exec")
                        || Integer.parseInt(name.substring(7, name.length() - 5)) > slots) {
                    throw new IOException("Unexpected JaCoCo fork destination");
                }
                files.add(path);
            }
            return files;
        }
    }

    void validate(Path root) throws IOException {
        List<Path> outputs = numbered() ? files(root) : List.of(root.resolve(coverage));
        if (numbered() && outputs.size() != forks) {
            throw new IOException("Incomplete JaCoCo fork data");
        }
        for (Path file : outputs) {
            validateFile(file);
        }
    }

    private static void validateFile(Path file) throws IOException {
        if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS) || Files.size(file) <= 5) {
            throw new IOException("missing or empty JaCoCo execution data");
        }
        try (var input = Files.newInputStream(file)) {
            if (input.read() != 1 || input.read() != 0xc0 || input.read() != 0xc0) {
                throw new IOException("invalid JaCoCo execution data header");
            }
        }
    }
}
