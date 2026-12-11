package io.github.jdubois.cacheteria.maven;

import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.AbstractMavenLifecycleParticipant;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Prints a cache summary and stops the engine at the end of the build. */
@Named("cacheteria")
@Singleton
public class CacheteriaLifecycleParticipant extends AbstractMavenLifecycleParticipant {

    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private final CacheteriaClient client;

    @Inject
    public CacheteriaLifecycleParticipant(CacheteriaClient client) {
        this.client = client;
    }

    @Override
    public void afterSessionEnd(MavenSession session) {
        int hits = client.hits.get();
        int misses = client.misses.get();
        if (hits + misses > 0) {
            LOG.info(
                    "[cacheteria] {} hits, {} misses ({}% hit rate), {} files restored",
                    hits, misses, 100 * hits / (hits + misses), client.restoredFiles.get());
        }
        client.close();
    }
}
