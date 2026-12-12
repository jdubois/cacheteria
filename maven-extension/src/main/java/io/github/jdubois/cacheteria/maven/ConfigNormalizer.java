package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.PluginParameterExpressionEvaluator;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.util.xml.Xpp3Dom;

/**
 * Renders a mojo's effective configuration as stable text: expressions are evaluated (so {@code
 * -DskipTests} or {@code -Dtest=Foo} change the key) and machine/worktree-specific absolute paths
 * are replaced by placeholders (so other worktrees get cache hits).
 */
final class ConfigNormalizer {

    private ConfigNormalizer() {}

    static String normalize(MojoExecution m, MavenSession session, MavenProject p, CacheteriaClient client) {
        Xpp3Dom dom = m.getConfiguration();
        if (dom == null) {
            return "";
        }
        PluginParameterExpressionEvaluator ev = new PluginParameterExpressionEvaluator(session, m);
        List<String> lines = new ArrayList<>();
        for (Xpp3Dom child : dom.getChildren()) {
            walk(child, "", ev, lines);
        }
        lines.sort(Comparator.naturalOrder());
        return relativize(String.join("\n", lines), session, p, client);
    }

    private static void walk(Xpp3Dom node, String prefix, PluginParameterExpressionEvaluator ev, List<String> out) {
        String path = prefix + node.getName();
        if (node.getChildCount() > 0) {
            Xpp3Dom[] children = node.getChildren();
            for (int i = 0; i < children.length; i++) {
                walk(children[i], path + "[" + i + "]/", ev, out);
            }
            return;
        }
        String raw = node.getValue() != null ? node.getValue() : node.getAttribute("default-value");
        if (raw == null) {
            return;
        }
        Object value;
        try {
            value = ev.evaluate(raw);
        } catch (Exception e) {
            value = "<unevaluable:" + raw + ">";
        }
        out.add(path + "=" + render(value));
    }

    /** Only value-like objects are rendered; framework objects become their type name. */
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
        if (v instanceof Collection<?> c) {
            List<String> items = new ArrayList<>();
            for (Object o : c) {
                items.add(render(o));
            }
            return items.toString();
        }
        if (v instanceof Object[] a) {
            return render(List.of(a));
        }
        if (v instanceof Map<?, ?>) {
            return "<map>";
        }
        return "<" + v.getClass().getName() + ">";
    }

    static String relativize(String s, MavenSession session, MavenProject p, CacheteriaClient client) {
        File localRepo = session.getRepositorySession().getLocalRepository().getBasedir();
        String[][] repl = {
            {canonical(p.getBasedir()), "$BASEDIR"},
            {p.getBasedir().getAbsolutePath(), "$BASEDIR"},
            {canonical(new File(rootDir(session))), "$ROOT"},
            {rootDir(session), "$ROOT"},
            {canonical(localRepo), "$M2"},
            {localRepo.getAbsolutePath(), "$M2"},
            {client != null && client.overlayDir != null ? canonical(new File(client.overlayDir)) : null, "$M2"},
            {client != null ? client.overlayDir : null, "$M2"},
            {client != null && client.poolDir != null ? canonical(new File(client.poolDir)) : null, "$M2"},
            {client != null ? client.poolDir : null, "$M2"},
            {System.getProperty("user.home"), "$HOME"},
        };
        for (String[] r : repl) {
            if (r[0] != null && r[0].length() > 1) {
                s = s.replace(r[0], r[1]);
            }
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

    static String rootDir(MavenSession session) {
        File root = session.getRequest().getMultiModuleProjectDirectory();
        return root != null ? root.getAbsolutePath() : session.getExecutionRootDirectory();
    }
}
