package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import org.apache.maven.artifact.Artifact;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.PluginParameterExpressionEvaluator;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.component.configurator.expression.ExpressionEvaluationException;
import org.codehaus.plexus.util.xml.Xpp3Dom;

/**
 * Renders a mojo's effective configuration as stable text: expressions are evaluated (so {@code
 * -DskipTests} or {@code -Dtest=Foo} change the key) and machine/worktree-specific absolute paths
 * are replaced by placeholders (so other worktrees get cache hits).
 */
final class ConfigNormalizer {

    private ConfigNormalizer() {}

    static String normalize(MojoExecution m, MavenSession session, MavenProject p, CacheteriaClient client)
            throws ExpressionEvaluationException {
        Xpp3Dom dom = m.getConfiguration();
        if (dom == null) {
            return "";
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, m);
        boolean surefire =
                "maven-surefire-plugin".equals(m.getArtifactId()) || "maven-failsafe-plugin".equals(m.getArtifactId());
        List<String> lines = new ArrayList<>();
        for (Xpp3Dom child : dom.getChildren()) {
            int start = lines.size();
            walk(child, "", ev, session, p, surefire, lines);
            if ("maven-jar-plugin".equals(m.getArtifactId()) && "archive".equals(child.getName())) {
                // manifestFile locates a separately fingerprinted input; other settings can be literal output.
                String archive = String.join(
                        "\n",
                        lines.subList(start, lines.size()).stream()
                                .filter(line -> !line.matches("archive\\[\\d+]/manifestFile[=@].*"))
                                .toList());
                if (!archive.equals(relativize(archive, session, p, client))) {
                    throw new IllegalStateException("archive configuration contains a machine-specific path");
                }
            }
        }
        lines.sort(Comparator.naturalOrder());
        return relativize(String.join("\n", lines), session, p, client);
    }

    static String normalizeUserProperties(MavenSession session, MavenProject p, CacheteriaClient client) {
        Properties user = session.getUserProperties();
        if (user == null || user.isEmpty()) {
            return "[]";
        }
        List<String> pairs = new ArrayList<>();
        for (String name : user.stringPropertyNames().stream().sorted().toList()) {
            if (name.startsWith("cacheteria.")) {
                continue;
            }
            String value = user.getProperty(name, "");
            if (name.equals("maven.repo.local") || name.equals("maven.repo.local.tail")) {
                value = relativize(value, session, p, client);
            } else if (name.equals("session.rootDirectory") || name.equals("session.topDirectory")) {
                // Maven 4 injects these paths. Keep literal overrides distinct from the root marker.
                String root = rootDir(session);
                value = value.equals(root) || value.equals(canonical(new File(root))) ? "root" : "literal:" + value;
            }
            pairs.add(name);
            pairs.add(value);
        }
        return CacheteriaClient.strings(pairs);
    }

    static boolean hasValue(MojoExecution mojo, MavenSession session, String parameter)
            throws ExpressionEvaluationException {
        Xpp3Dom configuration = mojo.getConfiguration();
        Xpp3Dom node = configuration == null ? null : configuration.getChild(parameter);
        if (node == null) {
            return false;
        }
        if (node.getChildCount() > 0) {
            return true;
        }
        Object value = evaluateLeaf(node, new PluginParameterExpressionEvaluator(session, mojo));
        return value != null
                && (!(value instanceof CharSequence text) || !text.toString().isBlank());
    }

    static Object evalParam(MojoExecution mojo, MavenSession session, String parameter)
            throws ExpressionEvaluationException {
        Xpp3Dom configuration = mojo.getConfiguration();
        Xpp3Dom node = configuration == null ? null : configuration.getChild(parameter);
        if (node == null || node.getChildCount() > 0) {
            return null;
        }
        return evaluateLeaf(node, new PluginParameterExpressionEvaluator(session, mojo));
    }

    static boolean evalBoolean(MojoExecution mojo, MavenSession session, String parameter, boolean fallback)
            throws ExpressionEvaluationException {
        Object v = evalParam(mojo, session, parameter);
        if (v == null) {
            return fallback;
        }
        if (v instanceof Boolean b) {
            return b;
        }
        String s = v.toString().trim();
        return s.isEmpty() ? fallback : Boolean.parseBoolean(s);
    }

    static String evalString(MojoExecution mojo, MavenSession session, String parameter)
            throws ExpressionEvaluationException {
        Object v = evalParam(mojo, session, parameter);
        if (v == null) {
            return null;
        }
        String s = v.toString().trim();
        return s.isEmpty() ? null : s;
    }

    static File evalFile(MojoExecution mojo, MavenSession session, MavenProject p, String parameter, File fallback)
            throws ExpressionEvaluationException {
        Object v = evalParam(mojo, session, parameter);
        if (v == null) {
            return fallback;
        }
        if (v instanceof File f) {
            return alignToBase(f, p.getBasedir());
        }
        if (v instanceof Path path) {
            return alignToBase(path.toFile(), p.getBasedir());
        }
        String s = v.toString().trim();
        return s.isEmpty() ? fallback : alignToBase(new File(s), p.getBasedir());
    }

    static List<String> evalStringList(MojoExecution mojo, MavenSession session, String parameter)
            throws ExpressionEvaluationException {
        Xpp3Dom configuration = mojo.getConfiguration();
        Xpp3Dom node = configuration == null ? null : configuration.getChild(parameter);
        if (node == null) {
            return List.of();
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, mojo);
        List<String> out = new ArrayList<>();
        if (node.getChildCount() > 0) {
            for (Xpp3Dom child : node.getChildren()) {
                Object v = evaluateLeaf(child, ev);
                if (v != null && !v.toString().isBlank()) {
                    out.add(v.toString().trim());
                }
            }
            return out;
        }
        Object v = evaluateLeaf(node, ev);
        if (v == null) {
            return List.of();
        }
        if (v instanceof Collection<?> c) {
            for (Object item : c) {
                if (item != null && !item.toString().isBlank()) {
                    out.add(item.toString().trim());
                }
            }
            return out;
        }
        if (v instanceof Object[] arr) {
            for (Object item : arr) {
                if (item != null && !item.toString().isBlank()) {
                    out.add(item.toString().trim());
                }
            }
            return out;
        }
        String s = v.toString().trim();
        if (s.isEmpty()) {
            return List.of();
        }
        for (String part : s.split(",")) {
            String trimmed = part.trim();
            if (!trimmed.isEmpty()) {
                out.add(trimmed);
            }
        }
        return out;
    }

    static Map<String, String> evalStringMap(MojoExecution mojo, MavenSession session, String parameter)
            throws ExpressionEvaluationException {
        Xpp3Dom configuration = mojo.getConfiguration();
        Xpp3Dom node = configuration == null ? null : configuration.getChild(parameter);
        if (node == null || node.getChildCount() == 0) {
            return Map.of();
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, mojo);
        Map<String, String> out = new LinkedHashMap<>();
        for (Xpp3Dom child : node.getChildren()) {
            Object v = evaluateLeaf(child, ev);
            if (v != null && !v.toString().isBlank()) {
                out.put(child.getName(), v.toString().trim());
            }
        }
        return out;
    }

    /** Matches Surefire's {@code DefaultForkConfiguration.interpolateArgLineWithPropertyExpressions}. */
    static String interpolateSurefireArgLine(String raw, MavenSession session, MavenProject p) {
        if (raw == null || raw.isBlank()) {
            return "";
        }
        Properties merged = new Properties();
        if (p.getProperties() != null) {
            merged.putAll(p.getProperties());
        }
        if (session.getSystemProperties() != null) {
            merged.putAll(session.getSystemProperties());
        }
        if (session.getUserProperties() != null) {
            merged.putAll(session.getUserProperties());
        }
        String result = raw.trim();
        for (String key : merged.stringPropertyNames()) {
            String token = "@{" + key + "}";
            if (result.contains(token)) {
                result = result.replace(token, merged.getProperty(key, ""));
            }
        }
        return result;
    }

    static File alignToBase(File f, File basedir) {
        return f.isAbsolute() ? f : new File(basedir, f.getPath());
    }

    private static Object evaluateLeaf(Xpp3Dom node, PluginParameterExpressionEvaluator ev)
            throws ExpressionEvaluationException {
        Object value = null;
        if (node.getValue() != null) {
            value = evaluateExpr(node.getValue(), ev, false);
        }
        if (value == null) {
            String def = node.getAttribute("default-value");
            if (def != null) {
                value = evaluateExpr(def, ev, true);
            }
        }
        return value;
    }

    private static Object evaluateExpr(String expr, PluginParameterExpressionEvaluator ev, boolean fromDefault)
            throws ExpressionEvaluationException {
        try {
            return ev.evaluate(expr);
        } catch (Exception e) {
            if (isOutOfScopeLookup(e)) {
                return fromDefault ? null : "<scoped:" + expr + ">";
            }
            if (e instanceof ExpressionEvaluationException eee) {
                throw eee;
            }
            throw new ExpressionEvaluationException(expr, e);
        }
    }

    private static boolean isOutOfScopeLookup(Throwable t) {
        for (Throwable cur = t; cur != null; cur = cur.getCause()) {
            String msg = cur.getMessage();
            if (msg != null && msg.contains("outside of a scoping block")) {
                return true;
            }
        }
        return false;
    }

    private static void walk(
            Xpp3Dom node,
            String prefix,
            PluginParameterExpressionEvaluator ev,
            MavenSession session,
            MavenProject p,
            boolean surefire,
            List<String> out)
            throws ExpressionEvaluationException {
        String path = prefix + node.getName();
        String[] attrNames = node.getAttributeNames();
        if (attrNames != null && attrNames.length > 0) {
            Arrays.sort(attrNames);
            for (String attr : attrNames) {
                if (!"default-value".equals(attr)) {
                    out.add(path + "@" + attr + "=" + node.getAttribute(attr));
                }
            }
        }
        if (node.getChildCount() > 0) {
            Xpp3Dom[] children = node.getChildren();
            for (int i = 0; i < children.length; i++) {
                walk(children[i], path + "[" + i + "]/", ev, session, p, surefire, out);
            }
            return;
        }
        if (node.getValue() == null && node.getAttribute("default-value") == null) {
            out.add(path + "=<empty>");
            return;
        }
        Object value = evaluateLeaf(node, ev);
        if (surefire && prefix.isEmpty() && "argLine".equals(node.getName()) && value instanceof CharSequence cs) {
            value = interpolateSurefireArgLine(cs.toString(), session, p);
        }
        out.add(path + "=" + render(value));
    }

    /** Renders value-like objects deterministically; rejects opaque unknown objects to bypass safely. */
    private static String render(Object v) {
        if (v == null) {
            return "null";
        }
        if (v instanceof CharSequence
                || v instanceof Number
                || v instanceof Boolean
                || v instanceof Character
                || v instanceof Enum<?>) {
            return v.toString();
        }
        if (v instanceof File f) {
            return f.getAbsolutePath();
        }
        if (v instanceof Path p) {
            return p.toAbsolutePath().toString();
        }
        if (v instanceof Artifact a) {
            return a.getId();
        }
        if (v instanceof Collection<?> c) {
            List<String> items = new ArrayList<>(c.size());
            for (Object o : c) {
                items.add(render(o));
            }
            return items.toString();
        }
        if (v instanceof Object[] a) {
            return render(Arrays.asList(a));
        }
        if (v instanceof Properties props) {
            List<String> entries = new ArrayList<>();
            for (String k : props.stringPropertyNames()) {
                entries.add(k + "=" + props.getProperty(k, ""));
            }
            entries.sort(Comparator.naturalOrder());
            return "{" + String.join(", ", entries) + "}";
        }
        if (v instanceof Map<?, ?>) {
            return "<map>";
        }
        return "<" + v.getClass().getName() + ">";
    }

    static String relativize(String s, MavenSession session, MavenProject p, CacheteriaClient client) {
        File localRepo = ResolverFiles.baseDir(session.getRepositorySession().getLocalRepository());
        List<String[]> repl = new ArrayList<>();
        addRoot(repl, canonical(p.getBasedir()), "$BASEDIR");
        addRoot(repl, p.getBasedir().getAbsolutePath(), "$BASEDIR");
        addRoot(repl, canonical(new File(rootDir(session))), "$ROOT");
        addRoot(repl, rootDir(session), "$ROOT");
        addRoot(repl, canonical(localRepo), "$M2");
        addRoot(repl, localRepo.getAbsolutePath(), "$M2");
        if (client != null && client.overlayDir != null) {
            addRoot(repl, canonical(new File(client.overlayDir)), "$M2");
            addRoot(repl, client.overlayDir, "$M2");
        }
        if (client != null && client.poolDir != null) {
            addRoot(repl, canonical(new File(client.poolDir)), "$M2");
            addRoot(repl, client.poolDir, "$M2");
        }
        addRoot(repl, System.getProperty("user.home"), "$HOME");
        // Longest path first so nested roots (e.g. $BASEDIR inside $ROOT, or $M2 inside $ROOT) win.
        repl.sort((a, b) -> Integer.compare(b[0].length(), a[0].length()));
        for (String[] r : repl) {
            s = replaceAtPathBoundaries(s, r[0], r[1]);
        }
        return s;
    }

    static String canonical(File f) {
        try {
            return f.getCanonicalPath();
        } catch (Exception e) {
            return f.getAbsolutePath();
        }
    }

    private static void addRoot(List<String[]> out, String rawPath, String placeholder) {
        if (rawPath == null) {
            return;
        }
        String clean = rawPath;
        while (clean.length() > 1 && (clean.endsWith("/") || clean.endsWith("\\"))) {
            clean = clean.substring(0, clean.length() - 1);
        }
        if (clean.length() > 1) {
            out.add(new String[] {clean, placeholder});
        }
    }

    private static String replaceAtPathBoundaries(String s, String target, String replacement) {
        int idx = s.indexOf(target);
        if (idx < 0) {
            return s;
        }
        StringBuilder out = new StringBuilder(s.length());
        int pos = 0;
        while (idx >= 0) {
            int end = idx + target.length();
            boolean boundary = end == s.length() || isPathBoundary(s.charAt(end));
            if (boundary) {
                out.append(s, pos, idx).append(replacement);
                pos = end;
            } else {
                out.append(s, pos, end);
                pos = end;
            }
            idx = s.indexOf(target, pos);
        }
        return out.append(s, pos, s.length()).toString();
    }

    private static boolean isPathBoundary(char c) {
        return c == '/'
                || c == '\\'
                || c == ':'
                || c == ';'
                || c == ','
                || c == ']'
                || c == '}'
                || c == '"'
                || c == '\''
                || c == '='
                || Character.isWhitespace(c);
    }

    static String rootDir(MavenSession session) {
        File root = session.getRequest().getMultiModuleProjectDirectory();
        return root != null ? root.getAbsolutePath() : session.getExecutionRootDirectory();
    }
}
