package io.github.jdubois.cacheteria.maven;

import java.io.File;
import java.util.Properties;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.RepositoryUtils;
import org.apache.maven.artifact.repository.MavenArtifactRepository;
import org.apache.maven.eventspy.AbstractEventSpy;
import org.apache.maven.execution.MavenExecutionRequest;
import org.apache.maven.execution.MavenExecutionResult;
import org.eclipse.aether.RepositoryEvent;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Configures a per-worktree local Maven repository overlay backed by Cacheteria's shared read-only
 * release pool before Maven builds its {@code RepositorySystemSession}, and promotes verified
 * remote releases when the build finishes.
 */
@Named("cacheteria")
@Singleton
public class CacheteriaEventSpy extends AbstractEventSpy {

    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");

    private final CacheteriaClient client;

    @Inject
    public CacheteriaEventSpy(CacheteriaClient client) {
        this.client = client;
    }

    @Override
    public void onEvent(Object event) {
        if (event instanceof MavenExecutionRequest request) {
            client.beginSession();
            request.getData().remove(DockerProbe.class.getName());
            configureRepository(request);
        } else if (event instanceof RepositoryEvent transfer
                && transfer.getType() == RepositoryEvent.EventType.ARTIFACT_DOWNLOADED
                && transfer.getException() == null
                && client.overlayDir != null) {
            client.downloaded = true;
        } else if (event instanceof RepositoryEvent resolution
                && resolution.getType() == RepositoryEvent.EventType.ARTIFACT_RESOLVED
                && resolution.getException() == null
                && resolution.getArtifact() != null) {
            var artifact = resolution.getArtifact();
            String gav = artifact.getGroupId() + ":" + artifact.getArtifactId() + ":" + artifact.getVersion();
            if (client.firstPoolCollision(gav, ResolverFiles.artifactFile(artifact))) {
                LOG.warn(
                        "[cacheteria] reactor version {} resolved from the shared release pool, not this checkout. "
                                + "Use -am or install the reactor in this worktree before a partial build.",
                        gav);
            }
        } else if (event instanceof MavenExecutionResult) {
            client.finishSession();
        }
    }

    @Override
    public void close() {
        client.finishSession();
    }

    private void configureRepository(MavenExecutionRequest request) {
        try {
            client.recordRemoteRepos(RepositoryUtils.toRepos(request.getRemoteRepositories()));
            client.recordRemoteRepos(RepositoryUtils.toRepos(request.getPluginArtifactRepositories()));
            File root = request.getMultiModuleProjectDirectory();
            if (root == null) {
                root = request.getBaseDirectory() != null ? new File(request.getBaseDirectory()) : new File(".");
            }
            LiveSettings.open(request, root);
            // Maven populates the local repository before dispatching the request.
            var local = request.getLocalRepository();
            if (local == null) {
                throw new IllegalStateException("Maven has not initialized the local repository");
            }
            CacheteriaClient.Response r = client.openRepo(request, root);
            if (r == null || r.overlay == null || r.pool == null) {
                return;
            }
            File overlay = new File(r.overlay);
            request.setLocalRepository(new MavenArtifactRepository(
                    local.getId(),
                    "file://" + overlay.toURI().getRawPath(),
                    local.getLayout(),
                    local.getSnapshots(),
                    local.getReleases()));
            request.setLocalRepositoryPath(overlay);

            Properties user = request.getUserProperties();
            Properties sys = request.getSystemProperties();
            String existingTail = CacheteriaClient.prop(user, sys, "maven.repo.local.tail", null);
            String tail = (existingTail == null || existingTail.isBlank()) ? r.pool : r.pool + "," + existingTail;

            // User properties are promoted by Surefire/Failsafe into forked test JVMs (e.g. @QuarkusTest).
            user.setProperty("maven.repo.local", r.overlay);
            user.setProperty("maven.repo.local.tail", tail);
            user.setProperty("maven.repo.local.tail.ignoreAvailability", "false");
            if (CacheteriaClient.prop(user, sys, "aether.installer.hardLink", null) == null) {
                user.setProperty("aether.installer.hardLink", "false");
            }
            if (CacheteriaClient.prop(user, sys, "aether.syncContext.named.factory", null) == null) {
                user.setProperty("aether.syncContext.named.factory", "file-lock");
                if (CacheteriaClient.prop(user, sys, "aether.syncContext.named.nameMapper", null) == null) {
                    user.setProperty("aether.syncContext.named.nameMapper", "file-gav");
                }
            }
            LOG.info("[cacheteria] worktree repo {} (shared pool {})", r.overlay, r.pool);
        } catch (Exception e) {
            LOG.warn(
                    "[cacheteria] worktree repository isolation disabled ({}); falling back to Maven default local repository",
                    e.getMessage());
        }
    }
}
