package dev.rcache.maven;

import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.AbstractMavenLifecycleParticipant;
import org.apache.maven.execution.MavenSession;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Prints a cache summary and stops the engine at the end of the build. */
@Named("rcache")
@Singleton
public class RcacheLifecycleParticipant extends AbstractMavenLifecycleParticipant {

    private static final Logger LOG = LoggerFactory.getLogger("rcache");
    private final RcacheClient client;

    @Inject
    public RcacheLifecycleParticipant(RcacheClient client) {
        this.client = client;
    }

    @Override
    public void afterSessionEnd(MavenSession session) {
        int hits = client.hits.get();
        int misses = client.misses.get();
        if (hits + misses > 0) {
            LOG.info("[rcache] {} hits, {} misses ({}% hit rate), {} files restored", hits, misses,
                    100 * hits / (hits + misses), client.restoredFiles.get());
        }
        client.close();
    }
}
