package io.github.jdubois.cacheteria.maven;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.plugin.MojoExecution;
import org.codehaus.plexus.util.xml.Xpp3Dom;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Collect per-fork timings only for fresh executions, never from restored test reports. */
final class ContainerProfile implements AutoCloseable {
    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private static final int MAX_TIMINGS = 12;
    private final MojoExecution mojo;
    private final Xpp3Dom original;
    private final BuildAnalysis.Goal goal;
    private final Path directory;

    static ContainerProfile open(MavenSession session, MojoExecution mojo, BuildAnalysis.Goal goal) {
        if (goal == null || mojo.getConfiguration() == null || !TestPolicy.usesFixtures(session)) {
            return null;
        }
        try {
            return new ContainerProfile(mojo, goal, Files.createTempDirectory("cacheteria-timings-"));
        } catch (IOException e) {
            LOG.warn("[cacheteria] cannot collect container timings: {}", e.getMessage());
            return null;
        }
    }

    private ContainerProfile(MojoExecution mojo, BuildAnalysis.Goal goal, Path directory) {
        this.mojo = mojo;
        this.goal = goal;
        this.directory = directory;
        original = mojo.getConfiguration();
        var config = new Xpp3Dom(original);
        var properties = config.getChild("systemPropertyVariables");
        if (properties == null) {
            properties = new Xpp3Dom("systemPropertyVariables");
            config.addChild(properties);
        }
        var property = new Xpp3Dom("cacheteria.timingsDir");
        property.setValue(directory.toString());
        properties.addChild(property);
        mojo.setConfiguration(config);
    }

    @Override
    public void close() {
        mojo.setConfiguration(original);
        try {
            int count = 0;
            try (var files = Files.newDirectoryStream(directory, "*.timing")) {
                for (Path file : files) {
                    if (count == MAX_TIMINGS) {
                        goal.truncatedTimings(MAX_TIMINGS);
                        count++;
                    } else if (count < MAX_TIMINGS && Files.size(file) <= 128) {
                        String timing = Files.readString(file);
                        if (timing.matches(
                                "(PostgreSQL|MySQL) (hit|miss|bypass|failed|unsaved)( (0|[1-9][0-9]{0,17})){5}")) {
                            String[] fields = timing.split(" ");
                            goal.containerTiming("""
                                    {"database":"%s","outcome":"%s","startup_ns":%s,"lookup_ns":%s,"migration_ns":%s,"save_ns":%s,"restore_ns":%s}""".formatted((Object[]) fields));
                            count++;
                        }
                    }
                    Files.delete(file);
                }
            }
            Files.delete(directory);
        } catch (IOException e) {
            LOG.warn("[cacheteria] cannot read container timings: {}", e.getMessage());
        }
    }
}
