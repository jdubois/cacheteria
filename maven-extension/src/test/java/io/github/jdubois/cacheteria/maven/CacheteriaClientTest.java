package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.ServerSocketChannel;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Properties;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.condition.EnabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.io.TempDir;

class CacheteriaClientTest {
    @Test
    @Timeout(10)
    @EnabledOnOs({OS.LINUX, OS.MAC})
    void stopsUsingAnUnresponsiveSharedInstance() throws IOException {
        Path root = Files.createTempDirectory(Path.of("/tmp"), "ct-");
        Path socket = root.resolve("run/daemon.sock");
        Files.createDirectory(socket.getParent());
        CacheteriaClient client = new CacheteriaClient();
        Properties user = new Properties();
        user.setProperty("cacheteria.dir", root.toString());
        user.setProperty("cacheteria.timeoutMillis", "500");
        try (var listener = ServerSocketChannel.open(StandardProtocolFamily.UNIX)) {
            listener.bind(UnixDomainSocketAddress.of(socket));
            assertTrue(client.enabled(user, null));
            try (var peer = listener.accept()) {
                IOException timeout = assertThrows(IOException.class, () -> client.call("lookup", "{}"));
                assertTrue(timeout.getMessage().contains("timed out"));
                assertFalse(client.enabled(user, null));
            }
        } finally {
            client.close();
            Files.deleteIfExists(socket);
            Files.delete(socket.getParent());
            Files.delete(root);
        }
    }

    @Test
    void rejectsPartialRestoresBeforeReplacingAnyFiles(@TempDir Path base) throws IOException {
        Path classes = Files.createDirectory(base.resolve("classes"));
        Path output = Files.writeString(classes.resolve("A.class"), "Maven");
        try (var stage = new RestoreStage()) {
            Files.createDirectory(stage.directory.resolve("classes"));
            Files.writeString(stage.directory.resolve("classes/A.class"), "cached");
            assertThrows(IOException.class, () -> stage.publish(base, List.of(classes.toFile()), 2, false));
            assertEquals("Maven", Files.readString(output));
        }
    }

    @Test
    void requiresAbsoluteRepositoryLocations(@TempDir Path temp) throws IOException {
        String prefix = "{\"worktree_id\":\"abc\",\"pool\":" + CacheteriaClient.q(temp.toString()) + ",\"overlay\":";
        String overlay = temp.resolve("overlay").toString();
        assertEquals(
                overlay,
                new CacheteriaClient.Response("repo_open", prefix + CacheteriaClient.q(overlay) + "}").overlay);
        assertThrows(IOException.class, () -> new CacheteriaClient.Response("repo_open", prefix + "\"relative\"}"));
    }

    @Test
    void rejectsInvalidReplayStateBeforeApplyingIt() {
        for (String entry : List.of("artifact:../x", "artifact:/abs", "bogus:x", "compiler_input:file", "artifact:")) {
            assertThrows(
                    IOException.class,
                    () -> CacheteriaMojosExecutionStrategy.validateState(Rule.SUREFIRE, List.of(entry)));
        }
    }

    @Test
    void parsesEscapedWindowsPathsAndCounters() throws IOException {
        ResponseReader paths = new ResponseReader(
                "{\"overlay\":\"C:\\\\Users\\\\dev\\\\.cache\\\\cacheteria\\\\worktrees\\\\abc123\\\\m2\"}");
        assertEquals("C:\\Users\\dev\\.cache\\cacheteria\\worktrees\\abc123\\m2", paths.take("overlay", String.class));
        CacheteriaClient.Response r = new CacheteriaClient.Response(
                "repo_promote", "{\"promoted\":14,\"conflicts\":2,\"promoted_bytes\":5000000000,\"reclaimed\":0}");
        assertEquals(14, r.promoted);
        assertEquals(2, r.conflicts);
    }

    @Test
    void roundTripsQuotedStringsAndChangedArrays() throws IOException {
        String encoded = CacheteriaClient.q("path\\with\"quote\nand\u0007bell");
        String json = "{\"hit\":false,\"first\":false,\"key\":\"" + "a".repeat(64) + "\",\"changed\":["
                + encoded
                + ",\"sources > C:\\\\mod\\\\src\",\"config\"]}";
        CacheteriaClient.Response r = new CacheteriaClient.Response("lookup", json);
        assertEquals(List.of("path\\with\"quote\nand\u0007bell", "sources > C:\\mod\\src", "config"), r.changed);
        assertTrue(!r.hit);
    }

    @Test
    void requiresCompleteUnambiguousHits() throws IOException {
        String hit = "{\"hit\":true,\"key\":\"" + "a".repeat(64) + "\",\"files\":0,\"state\":[]}";
        assertTrue(new CacheteriaClient.Response("lookup", hit).hit);
        for (String invalid : List.of(
                "{\"hit\":true}",
                hit.replace(",\"state\":[]", ""),
                hit.replace("[]", "[1]"),
                hit.replace("0,", "-1,"),
                hit.replace("true", "false,\"hit\":true"),
                hit.substring(0, hit.length() - 1),
                hit + "garbage",
                hit.replace("true", "\"true\""))) {
            assertThrows(IOException.class, () -> new CacheteriaClient.Response("lookup", invalid), invalid);
        }
        assertThrows(IOException.class, () -> new CacheteriaClient.Response("snapshot", hit));
    }
}
