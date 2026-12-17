package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.io.IOException;
import java.io.StringReader;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.regex.Pattern;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.w3c.dom.Element;
import org.xml.sax.InputSource;

/** A local ruleset must be self-contained. Checkstyle can otherwise load files, URLs or custom checks. */
final class CheckstyleRules {
    private static final Pattern STANDARD_DTD =
            Pattern.compile("<!DOCTYPE\\s+module\\s+PUBLIC\\s+\"-//Puppy Crawl//DTD Check Configuration 1\\.3//EN\"\\s+"
                    + "\"https?://checkstyle\\.(?:org|sourceforge\\.net)/dtds/configuration_1_3\\.dtd\"\\s*>");
    private static final Set<String> CHECKS = Set.of(
            "Checker",
            "TreeWalker",
            "BeforeExecutionExclusionFileFilter",
            "FileTabCharacter",
            "NewlineAtEndOfFile",
            "RegexpMultiline",
            "RegexpSingleline",
            "RegexpSinglelineJava",
            "LineLength",
            "FileLength",
            "MethodLength",
            "SuppressWarningsHolder",
            "EmptyBlock",
            "EmptyStatement",
            "EmptyForInitializerPad",
            "MethodParamPad",
            "ParenPad",
            "NeedBraces",
            "GenericWhitespace",
            "WhitespaceAfter",
            "NoWhitespaceBefore",
            "SingleSpaceSeparator",
            "UpperEll",
            "DefaultComesLast",
            "ArrayTypeStyle",
            "ModifierOrder",
            "OneStatementPerLine",
            "StringLiteralEquality",
            "MutableException",
            "EqualsHashCode",
            "ExplicitInitialization",
            "OneTopLevelClass",
            "PackageName",
            "ClassTypeParameterName",
            "MethodTypeParameterName",
            "AnnotationUseStyle",
            "RedundantImport",
            "UnusedImports",
            "ImportOrder",
            "WhitespaceAround",
            "NoWhitespaceAfter",
            "AvoidStarImport",
            "AvoidStaticImport",
            "TypeName",
            "MethodName",
            "MemberName",
            "ConstantName",
            "ParameterName",
            "LocalVariableName",
            "LeftCurly",
            "RightCurly");

    private CheckstyleRules() {}

    static Path prepare(MojoExecution mojo, MavenSession session, MavenProject project, List<File> inputs)
            throws Exception {
        var dependencies = mojo.getPlugin().getDependencies();
        if (!dependencies.isEmpty()) {
            var dependency = dependencies.get(0);
            if (dependencies.size() != 1
                    || !"com.puppycrawl.tools".equals(dependency.getGroupId())
                    || !"checkstyle".equals(dependency.getArtifactId())
                    || !"jar".equals(dependency.getType())
                    || dependency.getClassifier() != null) {
                throw new IllegalStateException("custom check dependencies");
            }
        }
        String location = ConfigNormalizer.evalString(mojo, session, "configLocation");
        if (location == null || location.contains(":") || location.contains("${")) {
            throw new IllegalStateException("requires local Checkstyle rules");
        }
        // The plugin searches the module and its parents. Refuse ambiguous shadowing.
        Path root = Path.of(ConfigNormalizer.rootDir(session)).toRealPath();
        Set<Path> candidates = new LinkedHashSet<>();
        for (MavenProject p = project; p != null && p.getFile() != null; p = p.getParent()) {
            Path dir = p.getFile().toPath().getParent();
            candidates.add(dir.resolve(location).normalize());
            if (p != project) {
                inputs.add(dir.resolve("LICENSE.txt").toFile());
            }
        }
        Path rules = null;
        for (Path candidate : candidates) {
            if (Files.notExists(candidate, LinkOption.NOFOLLOW_LINKS)) {
                continue;
            }
            if (rules != null
                    || !Files.isRegularFile(candidate, LinkOption.NOFOLLOW_LINKS)
                    || !candidate.toRealPath().startsWith(root)) {
                throw new IllegalStateException("ambiguous or external Checkstyle rules");
            }
            rules = candidate;
        }
        if (Set.of("sun_checks.xml", "google_checks.xml").contains(location)
                && rules == null
                && dependencies.isEmpty()) {
            return null;
        }
        if (rules == null || !"xml".equals(ConfigNormalizer.evalString(mojo, session, "outputFileFormat"))) {
            throw new IllegalStateException("requires local Checkstyle rules and XML output");
        }
        validateXml(Files.readString(rules));
        inputs.add(rules.toFile());
        return rules;
    }

    static void validateXml(String xml) throws Exception {
        // Strip only the known Checkstyle declaration. The shared parser forbids all other DTDs.
        String content = STANDARD_DTD.matcher(xml).replaceFirst("");
        var root = Extended.reportReader()
                .parse(new InputSource(new StringReader(content)))
                .getDocumentElement();
        if (!"module".equals(root.getTagName()) || !"Checker".equals(root.getAttribute("name"))) {
            throw new IllegalStateException("requires a Checkstyle Checker root");
        }
        var nodes = root.getElementsByTagName("*");
        for (int i = 0; i < nodes.getLength(); i++) {
            Element element = (Element) nodes.item(i);
            String name = element.getAttribute("name");
            if ("module".equals(element.getTagName()) && CHECKS.contains(name)) {
                continue;
            }
            if (!"property".equals(element.getTagName())
                    || "cacheFile".equals(name)
                    || element.getAttribute("value").contains("${")
                    || element.hasAttribute("default")) {
                throw new IllegalStateException("unmodeled Checkstyle rule or property: " + name);
            }
        }
    }

    static void validateOutputs(Path rules, Path target) throws IOException {
        if (Files.mismatch(rules, target.resolve("checkstyle-checker.xml")) != -1
                || !Files.isRegularFile(target.resolve("checkstyle-result.xml"))
                || Files.size(target.resolve("checkstyle-result.xml")) == 0) {
            throw new IOException("inconsistent Checkstyle configuration or missing report");
        }
    }
}
