package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Path;
import java.util.List;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class CacheteriaClientTest {

    @Test
    void newDaemonRequestDropsAbandonedStateAndFinishesEvenWithoutGoals() {
        CacheteriaClient client = new CacheteriaClient();
        client.overlayDir = "old";
        client.poolDir = "pool";
        client.downloaded = true;
        client.reactorGAs.add("previous:module");
        client.hits.incrementAndGet();
        client.beginSession();
        assertFalse(client.downloaded);
        assertNull(client.overlayDir);
        assertNull(client.poolDir);
        assertTrue(client.reactorGAs.isEmpty());
        assertEquals(0, client.hits.get());
        client.finishSession();
        client.beginSession();
        client.remoteRepos.add("another");
        client.finishSession();
        assertTrue(client.remoteRepos.isEmpty());
    }

    @Test
    void warnsOncePerMatchingReactorVersionResolvedFromPool(@TempDir Path store) {
        CacheteriaClient client = new CacheteriaClient();
        String gav = "demo:core:2.7.0";
        client.poolDir = store.resolve("m2").toString();
        client.reactorVersions.add(gav);
        var jar = store.resolve("m2/demo/core/2.7.0/core-2.7.0.jar").toFile();
        assertFalse(client.firstPoolCollision("demo:core:2.6.0", jar));
        assertFalse(client.firstPoolCollision(
                gav, store.resolve("m2-overlay/core.jar").toFile()));
        assertTrue(client.firstPoolCollision(gav, jar));
        assertFalse(client.firstPoolCollision(gav, jar));
    }

    @Test
    void parsesEscapedWindowsPathsAndCounters() {
        String json = "{\"worktree_id\":\"abc123\","
                + "\"overlay\":\"C:\\\\Users\\\\dev\\\\.cache\\\\cacheteria\\\\worktrees\\\\abc123\\\\m2\","
                + "\"pool\":\"C:\\\\Users\\\\dev\\\\.cache\\\\cacheteria\\\\m2\","
                + "\"promoted\":14,\"conflicts\":2}";
        CacheteriaClient.Response r = new CacheteriaClient.Response(json);
        assertEquals("C:\\Users\\dev\\.cache\\cacheteria\\worktrees\\abc123\\m2", r.overlay);
        assertEquals("C:\\Users\\dev\\.cache\\cacheteria\\m2", r.pool);
        assertEquals(14, r.promoted);
        assertEquals(2, r.conflicts);
    }

    @Test
    void roundTripsQuotedStringsAndChangedArrays() {
        String encoded = CacheteriaClient.q("path\\with\"quote\nand\u0007bell");
        String json = "{\"hit\":false,\"first\":false,\"key\":"
                + encoded
                + ",\"changed\":[\"sources > C:\\\\mod\\\\src\",\"config\"]}";
        CacheteriaClient.Response r = new CacheteriaClient.Response(json);
        assertEquals("path\\with\"quote\nand\u0007bell", r.key);
        assertEquals(List.of("sources > C:\\mod\\src", "config"), r.changed);
        assertTrue(!r.hit);
    }
}
