package io.github.jdubois.cacheteria.maven;

import java.nio.file.Path;
import java.util.List;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.AbstractMavenLifecycleParticipant;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.project.MavenProject;

/** Records reactor project coordinates/repositories and finalizes the session at build end. */
@Named("cacheteria")
@Singleton
public class CacheteriaLifecycleParticipant extends AbstractMavenLifecycleParticipant {

    private final CacheteriaClient client;

    @Inject
    public CacheteriaLifecycleParticipant(CacheteriaClient client) {
        this.client = client;
    }

    @Override
    public void afterProjectsRead(MavenSession session) {
        MavenProject root = session.getTopLevelProject();
        if (root != null) {
            client.projectName = root.getArtifactId();
            if (Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.analyze", "false"))) {
                client.analysis = new BuildAnalysis();
            }
        }
        List<MavenProject> all = session.getAllProjects() != null ? session.getAllProjects() : session.getProjects();
        for (MavenProject p : all) {
            client.reactorGroups.add(p.getGroupId());
            client.reactorGAs.add(p.getGroupId() + ":" + p.getArtifactId());
            client.reactorVersions.add(p.getGroupId() + ":" + p.getArtifactId() + ":" + p.getVersion());
            if (p.getBasedir() != null) {
                client.reactorBasedirs.add(Path.of(ConfigNormalizer.canonical(p.getBasedir())));
            }
            client.recordRemoteRepos(p.getRemoteProjectRepositories());
            client.recordRemoteRepos(p.getRemotePluginRepositories());
        }
    }

    @Override
    public void afterSessionEnd(MavenSession session) {
        try {
            if (client.analysis != null) {
                client.analysis.write(
                        Path.of(session.getTopLevelProject().getBuild().getDirectory()),
                        session.getResult().hasExceptions());
            }
        } finally {
            client.analysis = null;
            client.finishSession();
        }
    }
}
