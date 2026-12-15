package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;

import java.util.Properties;
import java.util.Set;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.project.MavenProject;

/** Resolve a switch and its origin without exposing arbitrary property values to the dashboard. */
record CacheSetting(String value, String source) {
    static final Set<String> CONTAINER_MODES = Set.of("auto", "strict", "off");

    private static CacheSetting read(Properties properties, String key, String scoped, String source) {
        if (scoped != null && properties.getProperty(scoped) != null) {
            return new CacheSetting(properties.getProperty(scoped), source + " (execution)");
        }
        String value = key == null ? null : properties.getProperty(key);
        return value == null ? null : new CacheSetting(value, source);
    }

    static CacheSetting resolve(
            MavenSession session, MavenProject project, String key, String scoped, CacheSetting fallback) {
        CacheSetting setting = read(session.getUserProperties(), key, scoped, "Maven -D");
        if (setting == null) {
            setting = read(session.getSystemProperties(), key, scoped, "JVM");
        }
        if (setting == null && key != null) {
            String value = LiveSettings.from(session.getRequest()).overrides().get(key);
            if (value != null) {
                setting = new CacheSetting(value, "Dashboard");
            }
        }
        if (setting == null && project != null) {
            setting = read(project.getProperties(), key, scoped, "POM / profile");
        }
        return setting == null ? fallback : setting;
    }

    private static CacheSetting flag(MavenSession session, String name, boolean fallback) {
        return resolve(
                session, null, "cacheteria." + name, null, new CacheSetting(Boolean.toString(fallback), "Default"));
    }

    private String json(String name) {
        String normalized = Boolean.toString(Boolean.parseBoolean(value));
        if (name.equals("testcontainers")) {
            normalized = CONTAINER_MODES.contains(value) ? value : "invalid";
        }
        return q(name) + ":{\"value\":" + q(normalized) + ",\"source\":" + q(source) + "}";
    }

    static String build(MavenSession session, MavenProject root, boolean isolated) {
        String env = System.getenv("CACHETERIA_REPO");
        CacheSetting repo = resolve(
                session,
                null,
                "cacheteria.repo",
                null,
                new CacheSetting(env, env == null ? "Automatic" : "CACHETERIA_REPO"));
        String source = repo.source;
        if (!isolated && CacheteriaClient.prop(session, "maven.repo.local", null) != null) {
            source = "maven.repo.local";
        } else if (!isolated && Boolean.parseBoolean(repo.value)) {
            source = "Isolation unavailable";
        }
        return "{" + flag(session, "enabled", true).json("enabled") + ","
                + flag(session, "checks", true).json("checks") + ","
                + flag(session, "analyze", false).json("analyze") + ","
                + new CacheSetting(Boolean.toString(isolated), source).json("repo") + ","
                + flag(session, "daemon", true).json("daemon") + ","
                + flag(session, "extended", false).json("extended") + ","
                + testSettings(session, root, null, null) + "}";
    }

    static String testSettings(MavenSession session, MavenProject project, String execution, String plugin) {
        CacheSetting tests = resolve(session, project, "cacheteria.tests", null, new CacheSetting("true", "Default"));
        if (execution != null && Boolean.parseBoolean(tests.value)) {
            tests = resolve(session, project, null, "cacheteria.tests." + execution, tests);
        }
        CacheSetting failsafe = resolve(
                session,
                project,
                "cacheteria.failsafe",
                null,
                new CacheSetting(CacheteriaClient.prop(session, "cacheteria.extended", "false"), "Extended rules"));
        return tests.json("tests") + "," + failsafe.json("failsafe") + ","
                + containerMode(session, project, execution, plugin).json("testcontainers");
    }

    static CacheSetting containerMode(MavenSession session, MavenProject project, String execution, String plugin) {
        String global = "cacheteria.testcontainers";
        String scoped = execution == null ? null : global + "." + plugin + "." + execution;
        return resolve(session, project, global, scoped, new CacheSetting("auto", "Default"));
    }
}
