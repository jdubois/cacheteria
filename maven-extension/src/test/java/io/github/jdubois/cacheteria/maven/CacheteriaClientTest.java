package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import org.junit.jupiter.api.Test;

class CacheteriaClientTest {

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
