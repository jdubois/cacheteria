package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.ServerSocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.Set;
import java.util.concurrent.FutureTask;
import org.apache.maven.artifact.DefaultArtifact;
import org.apache.maven.artifact.handler.DefaultArtifactHandler;
import org.apache.maven.artifact.repository.MavenArtifactRepository;
import org.apache.maven.artifact.repository.layout.DefaultRepositoryLayout;
import org.apache.maven.execution.DefaultMavenExecutionRequest;
import org.apache.maven.execution.DefaultMavenExecutionResult;
import org.apache.maven.execution.MavenExecutionRequest;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.model.Plugin;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.project.MavenProject;
import org.codehaus.plexus.util.xml.Xpp3Dom;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.condition.EnabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.io.TempDir;

class CacheteriaClientTest {
    public static class TestOwner {
        public static void main(String[] args) throws Exception {
            try (var lease = TestLease.acquire(Path.of(args[0]), "a".repeat(64), 1000)) {
                System.out.println("ready");
                System.in.read();
            }
        }
    }

    @Test
    @Timeout(30)
    void testLeaseIsBoundedAndReleasedWhenTheOwnerExits(@TempDir Path dir) throws Exception {
        String key = "a".repeat(64);
        String classes = Path.of(TestOwner.class
                        .getProtectionDomain()
                        .getCodeSource()
                        .getLocation()
                        .toURI())
                .toString();
        var owner = new ProcessBuilder(
                        Path.of(System.getProperty("java.home"), "bin", "java").toString(),
                        "-cp",
                        classes + File.pathSeparator + System.getProperty("java.class.path"),
                        TestOwner.class.getName(),
                        dir.toString())
                .redirectError(ProcessBuilder.Redirect.INHERIT)
                .start();
        try {
            assertEquals("ready", owner.inputReader().readLine());
            assertThrows(IOException.class, () -> TestLease.acquire(dir, key, 50));
            try (var unrelated = TestLease.acquire(dir, "b".repeat(64), 50)) {
                assertTrue(owner.isAlive());
            }
        } finally {
            owner.getOutputStream().close();
            assertTrue(owner.waitFor(10, java.util.concurrent.TimeUnit.SECONDS));
        }
        try (var next = TestLease.acquire(dir, key, 50)) {
            assertEquals(0, owner.exitValue());
        }
    }

    @Test
    void dashboardOverridesAreRequestLocalAndRespectExplicitProperties() throws IOException {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        var project = new MavenProject();
        session.setCurrentProject(project);
        assertTrue(CacheSetting.build(session, project, false)
                .contains("\"testcontainers\":{\"value\":\"auto\",\"source\":\"Default\"}"));
        project.getProperties().setProperty("cacheteria.testcontainers", "strict");
        var auto = LiveSettings.parse("{\"overrides\":[\"testcontainers=auto\"]}");
        request.getData().put(LiveSettings.class.getName(), new LiveSettings("checkout", auto));
        assertTrue(CacheSetting.testSettings(session, project, "unit", "surefire")
                .contains("\"testcontainers\":{\"value\":\"auto\",\"source\":\"Dashboard\"}"));
        var overrides = LiveSettings.parse("""
                {"overrides":["tests=false","testcontainers=off","analyze=true","extended=true","repo=false"]}
                """);
        request.getData().put(LiveSettings.class.getName(), new LiveSettings("checkout", overrides));
        var mojo = new MojoExecution(new Plugin(), "test", "unit");
        assertTrue(TestPolicy.freshReason(session, mojo).contains("cacheteria.tests"));
        assertTrue(TestPolicy.failsafeEnabled(session));
        assertTrue(CacheSetting.build(session, project, false)
                .contains("\"repo\":{\"value\":\"false\",\"source\":\"Dashboard\"}"));
        assertNull(request.getUserProperties().getProperty("cacheteria.analyze"));
        assertNull(request.getSystemProperties().getProperty("cacheteria.tests"));
        request.getUserProperties().setProperty("cacheteria.tests", "true");
        request.getSystemProperties().setProperty("cacheteria.testcontainers", "strict");
        assertNull(TestPolicy.freshReason(session, mojo));
        assertEquals(
                "strict",
                CacheSetting.containerMode(session, project, "unit", "surefire").value());
        assertTrue(LiveSettings.from(new DefaultMavenExecutionRequest())
                .overrides()
                .isEmpty());
        for (String flags :
                List.of("\"bin=true\"", "\"tests=true\",\"tests=false\"", "\"testcontainers=true\"", "\"analyze=1\"")) {
            assertThrows(IOException.class, () -> LiveSettings.parse("{\"overrides\":[" + flags + "]}"));
        }
    }

    @Test
    void liveSettingsReportOriginsAndExecutionPolicyWithoutRawProperties() {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        var project = new MavenProject();
        session.setCurrentProject(project);
        request.getSystemProperties().setProperty("cacheteria.checks", "false");
        request.getUserProperties().setProperty("cacheteria.checks", "true");
        request.getUserProperties().setProperty("cacheteria.testEnv", "PRIVATE_NAME");
        request.getUserProperties().setProperty("maven.repo.local", "/private/repository");
        project.getProperties().setProperty("cacheteria.testcontainers", "PRIVATE_MODE");
        project.getProperties().setProperty("cacheteria.tests.unit", "false");
        project.getProperties().setProperty("cacheteria.failsafe", "true");
        String settings = CacheSetting.build(session, project, false);
        assertTrue(settings.contains("\"checks\":{\"value\":\"true\",\"source\":\"Maven -D\"}"));
        assertTrue(settings.contains("\"repo\":{\"value\":\"false\",\"source\":\"maven.repo.local\"}"));
        assertTrue(settings.contains("\"testcontainers\":{\"value\":\"invalid\""));
        assertFalse(settings.contains("PRIVATE"));
        assertFalse(settings.contains("/private"));
        String unit = CacheSetting.testSettings(session, project, "unit", "surefire");
        assertTrue(unit.contains("\"tests\":{\"value\":\"false\",\"source\":\"POM / profile (execution)\"}"));
        assertTrue(unit.contains("\"failsafe\":{\"value\":\"true\",\"source\":\"POM / profile\"}"));
        request.getUserProperties().setProperty("cacheteria.tests", "false");
        project.getProperties().setProperty("cacheteria.tests.unit", "true");
        assertTrue(CacheSetting.testSettings(session, project, "unit", "surefire")
                .contains("\"tests\":{\"value\":\"false\",\"source\":\"Maven -D\"}"));
    }

    @Test
    void explicitExecutionCannotOverrideGlobalDisableOrStrictTestcontainersMode(@TempDir Path base) throws Exception {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        var project = new MavenProject();
        project.setFile(base.resolve("pom.xml").toFile());
        session.setCurrentProject(project);
        var mojo = new MojoExecution(new Plugin(), "test", "unit");
        project.getProperties().setProperty("cacheteria.tests.unit", "true");
        assertNull(TestPolicy.freshReason(session, mojo));
        request.getUserProperties().setProperty("cacheteria.tests", "false");
        assertTrue(TestPolicy.freshReason(session, mojo).contains("cacheteria.tests"));

        request.getUserProperties().remove("cacheteria.tests");
        assertNull(TestPolicy.appendInputs(new StringBuilder(), session, mojo));
        assertFalse(request.getData().containsKey(DockerProbe.class.getName()));
        project.getProperties().setProperty("cacheteria.testcontainers", "strict");
        project.setArtifacts(Set.of(new DefaultArtifact(
                "org.testcontainers", "testcontainers", "2", "test", "jar", null, new DefaultArtifactHandler("jar"))));
        var bypass = assertThrows(
                IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, mojo));
        assertTrue(bypass.getMessage().contains("strict mode"));

        project.getProperties().setProperty("cacheteria.testcontainers", "off");
        TestPolicy.appendInputs(new StringBuilder(), session, mojo);
        request.getUserProperties().setProperty("cacheteria.testcontainers", "strict");
        assertThrows(IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, mojo));
    }

    @Test
    void scopesContainerExceptionsByPluginAndExecutionAndHonorsCommandLineStrict(@TempDir Path base) throws Exception {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        var project = new MavenProject();
        project.setFile(base.resolve("pom.xml").toFile());
        session.setCurrentProject(project);
        project.setArtifacts(Set.of(new DefaultArtifact(
                "org.testcontainers", "testcontainers", "2", "test", "jar", null, new DefaultArtifactHandler("jar"))));
        Plugin unit = new Plugin();
        unit.setArtifactId("maven-surefire-plugin");
        Plugin integration = new Plugin();
        integration.setArtifactId("maven-failsafe-plugin");
        var safe = new MojoExecution(unit, "test", "same");
        String key = "cacheteria.testcontainers.surefire.same";
        project.getProperties().setProperty("cacheteria.testcontainers", "strict");
        project.getProperties().setProperty(key, "off");
        TestPolicy.appendInputs(new StringBuilder(), session, safe);
        for (var other : List.of(
                new MojoExecution(unit, "test", "other"), new MojoExecution(integration, "integration-test", "same"))) {
            assertThrows(
                    IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, other));
        }
        request.getUserProperties().setProperty("cacheteria.testcontainers", "strict");
        assertThrows(IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, safe));
        request.getUserProperties().setProperty(key, "unknown");
        assertThrows(IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, safe));
        request.getUserProperties().setProperty(key, "off");
        TestPolicy.appendInputs(new StringBuilder(), session, safe);
    }

    @Test
    void autoSeparatesDockerEnvironmentsFromEachOtherAndOffWithoutExposingThem(@TempDir Path base) throws Exception {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        var project = new MavenProject();
        project.setFile(base.resolve("pom.xml").toFile());
        session.setCurrentProject(project);
        project.setArtifacts(Set.of(new DefaultArtifact(
                "org.testcontainers", "testcontainers", "2", "test", "jar", null, new DefaultArtifactHandler("jar"))));
        var mojo = new MojoExecution(new Plugin(), "test", "unit");
        String key = DockerProbe.class.getName();
        request.getData().put(key, new DockerProbe("private-daemon-A", null));
        var first = new StringBuilder();
        assertNotNull(TestPolicy.appendInputs(first, session, mojo));
        assertFalse(first.toString().contains("private-daemon"));
        String scoped = "cacheteria.expectedSkips.surefire.unit";
        project.getProperties().setProperty(scoped, "demo.Test#optional=private reason");
        var declared = new StringBuilder();
        assertNotNull(TestPolicy.appendInputs(declared, session, mojo));
        assertFalse(declared.toString().contains("private reason"));
        assertFalse(first.toString().contentEquals(declared));
        project.getProperties().remove(scoped);
        request.getData().put(key, new DockerProbe("private-daemon-B", null));
        var second = new StringBuilder();
        assertNotNull(TestPolicy.appendInputs(second, session, mojo));
        assertFalse(first.toString().contentEquals(second));
        request.getData().put(key, new DockerProbe(null, "Docker unavailable"));
        assertThrows(IllegalStateException.class, () -> TestPolicy.appendInputs(new StringBuilder(), session, mojo));
        project.getProperties().setProperty("cacheteria.testcontainers", "off");
        var off = new StringBuilder();
        assertNull(TestPolicy.appendInputs(off, session, mojo));
        assertFalse(first.toString().contentEquals(off));
    }

    @Test
    void imageInventoryIgnoresOrderingButTracksTagsAndDigests() throws Exception {
        String first = "registry/sample|latest|<none>|sha256:" + "a".repeat(64);
        String second = "db|1|sha256:" + "b".repeat(64) + "|sha256:" + "c".repeat(64);
        String digest = DockerProbe.imageDigest(first + "\n" + second + "\n");
        assertEquals(digest, DockerProbe.imageDigest(second + "\r\n" + first + "\r\n"));
        assertFalse(digest.equals(DockerProbe.imageDigest(first.replace("latest", "old") + "\n" + second)));
        assertFalse(digest.equals(DockerProbe.imageDigest(first + "\n" + second.replace("bb", "dd"))));
        assertThrows(IllegalStateException.class, () -> DockerProbe.imageDigest("not an inventory"));
    }

    @Test
    @EnabledOnOs({OS.LINUX, OS.MAC})
    void moduleInputsKeepMavensSymlinkedBasedir(@TempDir Path temp) throws Exception {
        Path root = temp.toRealPath();
        Path real = Files.createDirectory(root.resolve("real"));
        Path module = Files.createSymbolicLink(root.resolve("app"), real);
        Path sources = Files.createDirectories(module.resolve("src/main/java"));
        Path input = Files.writeString(sources.resolve("App.java"), "class App {}");
        var inputs = CompilerInputs.resolve(root, module, List.of(sources.toFile()), new StringBuilder());
        assertEquals("compiler_input:src/main/java/App.java", inputs.capture(input));
        Path external = Files.createDirectory(root.resolve("external"));
        Path alias = Files.createSymbolicLink(module.resolve("alias"), external);
        assertThrows(
                IllegalStateException.class,
                () -> CompilerInputs.resolve(root, module, List.of(alias.toFile()), new StringBuilder()));
    }

    @Test
    void siblingStatusOnlyAcceptsFilesInDeclaredCheckoutRoots(@TempDir Path temp) throws Exception {
        var root = Files.createDirectory(temp.resolve("checkout")).toRealPath();
        var module = Files.createDirectory(root.resolve("app"));
        var shared = Files.createDirectories(root.resolve("shared/src"));
        var source = Files.writeString(shared.resolve("Shared.java"), "class Shared {}");
        var outside = Files.createDirectory(temp.resolve("outside"));
        var other = Files.writeString(root.resolve("other.java"), "class Other {}");
        var declared = module.resolve("../shared/src");
        var inputs = CompilerInputs.resolve(root, module, List.of(declared.toFile()), new StringBuilder());
        var literal = declared.resolve(source.getFileName());
        assertEquals("compiler_sibling:shared/src/Shared.java", inputs.capture(literal));
        assertEquals(literal.toString(), inputs.replay("shared/src/Shared.java"));
        assertThrows(IllegalStateException.class, () -> inputs.capture(other));
        assertThrows(IllegalStateException.class, () -> inputs.replay("shared/src/../../other.java"));
        assertThrows(
                IllegalStateException.class,
                () -> CompilerInputs.resolve(root, module, List.of(outside.toFile()), new StringBuilder()));
    }

    @Test
    void unexpectedSkipsIdentifyOrdinaryTestsWithoutLeakingReasonsOrParameters(@TempDir Path dir) throws Exception {
        Files.writeString(dir.resolve("TEST-a.xml"), """
                <testsuite tests="3" skipped="2" failures="0" errors="0">
                    <testcase classname="demo.Sample" name="passed"/>
                    <testcase classname="demo.Sample" name="optional"><skipped message="PRIVATE reason"/></testcase>
                    <testcase classname="demo.Sample" name="case[PRIVATE]"><skipped/></testcase>
                </testsuite>
                """);
        var error = assertThrows(
                IllegalStateException.class, () -> TestReports.parse("").validate(dir, Map.of(), Rule.SUREFIRE));
        assertTrue(error.getMessage().contains("2 unexpected skips"));
        assertTrue(error.getMessage().contains("demo.Sample#optional"));
        assertFalse(error.getMessage().contains("PRIVATE"));
    }

    @Test
    void autoRequiresFreshCompleteReportsAndNoSkippedTests(@TempDir Path dir) throws Exception {
        var reports = TestReports.parse("");
        assertThrows(IllegalStateException.class, () -> reports.validate(dir, Map.of(), Rule.SUREFIRE));
        String success = """
                <testsuite tests="1" skipped="0" errors="0" failures="0"><testcase/></testsuite>
                """;
        Path report = Files.writeString(dir.resolve("TEST-unit.xml"), success);
        reports.validate(dir, Map.of(), Rule.SUREFIRE);
        var stale = TestReports.snapshot(dir);
        assertThrows(IllegalStateException.class, () -> reports.validate(dir, stale, Rule.SUREFIRE));
        Files.writeString(dir.resolve("failsafe-summary.xml"), """
                <failsafe-summary timeout="false"><completed>2</completed><errors>0</errors>
                <failures>0</failures><skipped>1</skipped></failsafe-summary>
                """);
        assertThrows(IllegalStateException.class, () -> reports.validate(dir, Map.of(), Rule.FAILSAFE));
        for (String invalid : List.of(
                success.replace("skipped=\"0\"", "skipped=\"1\""),
                success.replace("<testcase/>", "<testcase><skipped/></testcase>"),
                success.replace("errors=\"0\"", "errors=\"1\""),
                success.replace("<testcase/>", ""),
                "<testsuite/>")) {
            Files.writeString(report, invalid);
            assertThrows(IllegalStateException.class, () -> reports.validate(dir, Map.of(), Rule.SUREFIRE));
        }
    }

    @Test
    void expectedSkipsMatchBothTestAndReasonAndRequireAnExecutedTest(@TempDir Path dir) throws Exception {
        var reports = TestReports.parse("""
                demo.Sample#benchmark=System property [benchmark] does not exist
                demo.Sample#optional=Assumption failed: optional feature
                """);
        String suite = """
                <testsuite tests="3" skipped="2" failures="0" errors="0">
                  <testcase classname="demo.Sample" name="always"/>
                  <testcase classname="demo.Sample" name="benchmark">
                    <skipped message="System property [benchmark] does not exist"/>
                  </testcase>
                  <testcase classname="demo.Sample" name="optional">
                    <skipped type="org.opentest4j.TestAbortedException">org.opentest4j.TestAbortedException: Assumption failed: optional feature
                \tat demo.Sample.optional(Sample.java:23)</skipped>
                  </testcase>
                </testsuite>
                """;
        Path xml = Files.writeString(dir.resolve("TEST-demo.Sample.xml"), suite);
        Files.writeString(dir.resolve("failsafe-summary.xml"), """
                <failsafe-summary timeout="false"><completed>3</completed><errors>0</errors>
                <failures>0</failures><skipped>2</skipped></failsafe-summary>
                """);
        reports.validate(dir, Map.of(), Rule.SUREFIRE);
        reports.validate(dir, Map.of(), Rule.FAILSAFE);
        for (String invalid : List.of(
                suite.replace("optional feature", "Docker unavailable"),
                suite.replace("optional feature", "optional feature\nDocker unavailable"),
                suite.replace("name=\"benchmark\"", "name=\"other\""),
                suite.replace("demo.Sample", "demo.Other"),
                suite.replace("skipped=\"2\"", "skipped=\"1\""),
                suite.replace("tests=\"3\"", "tests=\"2\"")
                        .replace("<testcase classname=\"demo.Sample\" name=\"always\"/>", ""))) {
            Files.writeString(xml, invalid);
            assertThrows(IllegalStateException.class, () -> reports.validate(dir, Map.of(), Rule.SUREFIRE));
        }
        for (String invalid : List.of("Test#*=anything", "Test#test=", "Test#test", "Test#test=a\nTest#test=b")) {
            assertThrows(IllegalStateException.class, () -> TestReports.parse(invalid));
        }
    }

    @Test
    void failsafeCanOptInOrOutWithoutChangingOtherExtendedRules() {
        var request = new DefaultMavenExecutionRequest();
        var session = new MavenSession(null, null, request, new DefaultMavenExecutionResult());
        session.setCurrentProject(new MavenProject());
        assertFalse(TestPolicy.failsafeEnabled(session));
        request.getUserProperties().setProperty("cacheteria.extended", "true");
        assertTrue(TestPolicy.failsafeEnabled(session));
        session.getCurrentProject().getProperties().setProperty("cacheteria.failsafe", "false");
        assertFalse(TestPolicy.failsafeEnabled(session));
        request.getUserProperties().remove("cacheteria.extended");
        request.getUserProperties().setProperty("cacheteria.failsafe", "true");
        assertTrue(TestPolicy.failsafeEnabled(session));
    }

    @Test
    void declaredEnvironmentIsRequiredAndNotSentToTheEngine(@TempDir Path base) throws Exception {
        var inputs = new StringBuilder();
        TestPolicy.appendInputs(inputs, base, "", null, "MODE", Map.of("MODE", "line-one\nline-two"));
        assertFalse(inputs.toString().contains("line-one"));
        assertThrows(
                IllegalStateException.class, () -> TestPolicy.appendInputs(inputs, base, "", null, "MODE", Map.of()));
    }

    @Test
    void redirectsBothRepositoryViewsWithoutChangingTheOriginal(@TempDir Path temp) throws IOException {
        Path overlay = Files.createDirectory(temp.resolve("worktree #1"));
        var client = new CacheteriaClient() {
            @Override
            public Response openRepo(MavenExecutionRequest request, File root) throws IOException {
                return new Response(
                        "repo_open",
                        "{\"worktree_id\":\"abc\",\"pool\":" + q(temp.toString()) + ",\"overlay\":"
                                + q(overlay.toString()) + "}");
            }
        };
        var request = new DefaultMavenExecutionRequest();
        var layout = new DefaultRepositoryLayout();
        var original = new MavenArtifactRepository("local", temp.toUri().toString(), layout, null, null);
        request.setLocalRepository(original);
        request.addRemoteRepository(
                new MavenArtifactRepository("libs", "https://example.org/libs", layout, null, null));
        request.addPluginArtifactRepository(
                new MavenArtifactRepository("plugins", "https://example.org/plugins", layout, null, null));
        new CacheteriaEventSpy(client).onEvent(request);

        assertEquals(temp, Path.of(original.getBasedir()));
        assertEquals(overlay, request.getLocalRepositoryPath().toPath());
        assertEquals(overlay, Path.of(request.getLocalRepository().getBasedir()));
        assertEquals(
                Set.of("libs=https://example.org/libs", "plugins=https://example.org/plugins"), client.remoteRepos);
    }

    @Test
    void manifestCoordinatesFollowRuntimeClasspathOrderAndEligibility() {
        var project = new MavenProject();
        var jar = new DefaultArtifactHandler("jar");
        jar.setAddedToClasspath(true);
        project.setArtifacts(new LinkedHashSet<>(List.of(
                new DefaultArtifact("demo", "z", "1", "runtime", "jar", null, jar),
                new DefaultArtifact("demo", "provided", "1", "provided", "jar", null, jar),
                new DefaultArtifact("demo", "metadata", "1", "compile", "pom", null, new DefaultArtifactHandler("pom")),
                new DefaultArtifact("demo", "a", "1", "compile", "jar", "extra", jar))));
        assertEquals("", Rule.jarArtifactCoordinates(null, project));

        var config = new Xpp3Dom("configuration");
        var archive = new Xpp3Dom("archive");
        archive.addChild(new Xpp3Dom("index"));
        config.addChild(archive);
        assertEquals("demo:z:1:1:jar::,demo:a:1:1:jar:extra:", Rule.jarArtifactCoordinates(config, project));
    }

    @Test
    @Timeout(10)
    @EnabledOnOs({OS.LINUX, OS.MAC})
    void stopsUsingAnUnresponsiveSharedInstance() throws Exception {
        Path root = Files.createTempDirectory(Path.of("/tmp"), "ct-");
        Path socket = root.resolve("run/daemon.sock");
        Files.createDirectory(socket.getParent());
        CacheteriaClient client = new CacheteriaClient();
        Properties user = new Properties();
        user.setProperty("cacheteria.dir", root.toString());
        user.setProperty("cacheteria.timeoutMillis", "500");
        try (var listener = ServerSocketChannel.open(StandardProtocolFamily.UNIX)) {
            listener.bind(UnixDomainSocketAddress.of(socket));
            FutureTask<Boolean> connect = new FutureTask<>(() -> client.enabled(user, null));
            new Thread(connect).start();
            try (var peer = listener.accept()) {
                var reader = new BufferedReader(Channels.newReader(peer, StandardCharsets.UTF_8));
                assertTrue(reader.readLine().contains("\"op\":\"hello\""));
                Channels.newOutputStream(peer).write("{\"ok\":true}\n".getBytes(StandardCharsets.UTF_8));
                assertTrue(connect.get());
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
    void publishesNewPackagesAndMergesExistingOutputs(@TempDir Path base) throws IOException {
        Path classes = Files.createDirectories(base.resolve("classes"));
        Files.writeString(classes.resolve("config.properties"), "existing");
        try (var stage = new RestoreStage()) {
            Path pkg = Files.createDirectories(stage.directory.resolve("classes/demo"));
            Files.writeString(pkg.resolve("A.class"), "a");
            Files.writeString(pkg.resolve("B.class"), "b");
            Files.writeString(Files.createDirectory(pkg.resolve("nested")).resolve("C.class"), "c");
            Files.writeString(pkg.getParent().resolve("Top.class"), "top");
            stage.publish(base, List.of(classes.toFile()), 4, false);
        }
        assertEquals("existing", Files.readString(classes.resolve("config.properties")));
        assertEquals("top", Files.readString(classes.resolve("Top.class")));
        assertEquals("a", Files.readString(classes.resolve("demo/A.class")));
        assertEquals("b", Files.readString(classes.resolve("demo/B.class")));
        assertEquals("c", Files.readString(classes.resolve("demo/nested/C.class")));
    }

    @Test
    @EnabledOnOs({OS.LINUX, OS.MAC})
    void validatesWholeSubtreeBeforePublishingNewDirectories(@TempDir Path base) throws IOException {
        Path classes = base.resolve("classes");
        try (var stage = new RestoreStage()) {
            Path pkg = Files.createDirectories(stage.directory.resolve("classes/demo"));
            Files.writeString(pkg.resolve("A.class"), "a");
            Files.createSymbolicLink(pkg.resolve("link"), base);
            assertThrows(IOException.class, () -> stage.publish(base, List.of(classes.toFile()), 2, false));
            assertFalse(Files.exists(classes));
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
                    () -> CacheteriaMojosExecutionStrategy.validateState(Rule.SUREFIRE, List.of(entry), null));
        }
    }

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
    void rejectsUntrackedInputsInLocalCheckstyleRules() {
        for (String rule : List.of(
                "<module name=\"SuppressionFilter\"><property name=\"file\" value=\"other.xml\"/></module>",
                "<module name=\"my.CustomCheck\"/>",
                "<property name=\"cacheFile\" value=\"cache.bin\"/>",
                "<property name=\"charset\" value=\"${custom.encoding}\"/>")) {
            String xml = "<module name=\"Checker\">" + rule + "</module>";
            assertThrows(IllegalStateException.class, () -> CheckstyleRules.validateXml(xml));
        }
    }

    @Test
    void validatesAllModuleOutputsBeforePublishingInGoalOrder(@TempDir Path base) throws IOException {
        Path classes = base.resolve("target/classes");
        Path jar = base.resolve("target/app.jar");
        try (var stage = new RestoreStage()) {
            Files.createDirectories(stage.directory.resolve("target/classes"));
            Files.writeString(stage.directory.resolve("target/classes/A.class"), "class");
            var compile = stage.publication(base, List.of(classes.toFile()), 1, false);
            var archive = stage.publication(base, List.of(jar.toFile()), 1, true);
            assertThrows(IOException.class, () -> stage.validate(List.of(compile, archive)));
            assertFalse(Files.exists(classes));
        }
        try (var stage = new RestoreStage()) {
            Files.createDirectories(stage.directory.resolve("target/classes"));
            Files.writeString(stage.directory.resolve("target/classes/A.class"), "class");
            Files.writeString(stage.directory.resolve("target/app.jar"), "jar");
            var compile = stage.publication(base, List.of(classes.toFile()), 1, false);
            var archive = stage.publication(base, List.of(jar.toFile()), 1, true);
            stage.validate(List.of(compile, archive));
            compile.publish();
            assertEquals("class", Files.readString(classes.resolve("A.class")));
            assertFalse(Files.exists(jar));
            archive.publish();
            assertEquals("jar", Files.readString(jar));
        }
    }

    @Test
    void moduleHitsRequireCompleteMembersAndMatchingFileCounts() throws IOException {
        String key = CacheteriaClient.q("a".repeat(64));
        String member = "{\"hit\":true,\"key\":" + key + ",\"files\":1,\"state\":[\"artifact:classes\"]}";
        String prefix = "{\"key\":" + key + ",\"files\":2,\"results\":[" + CacheteriaClient.q(member) + ",";
        String json = prefix + CacheteriaClient.q(member) + "]}";
        var result = new CacheteriaClient.Response("lookup_module", json);
        assertEquals(List.of("artifact:classes"), result.results.get(1).state);
        assertThrows(
                IOException.class, () -> new CacheteriaClient.Response("lookup_module", json.replace(":2,", ":3,")));
        assertThrows(IOException.class, () -> new CacheteriaClient.Response("lookup_module", prefix + "\"{}\"]}"));
    }

    @Test
    void requiresCompleteUnambiguousHits() throws IOException {
        String hit = "{\"hit\":true,\"key\":\"" + "a".repeat(64) + "\",\"files\":0,\"state\":[]}";
        assertTrue(new CacheteriaClient.Response("lookup", hit).hit);
        String verified = hit.replace("\"files\":0", "\"verified\":42");
        assertEquals(42, new CacheteriaClient.Response("verify_outputs", verified).files);
        assertThrows(IOException.class, () -> new CacheteriaClient.Response("verify_outputs", hit));
        assertThrows(IOException.class, () -> new CacheteriaClient.Response("lookup", verified));
        assertEquals(
                List.of("sources", "hash"),
                new CacheteriaClient.Response("lookup", hit.replace("[]", "[],\"fingerprints\":[\"sources\",\"hash\"]"))
                        .fingerprints);
        assertEquals(
                5_000_000_000L,
                new CacheteriaClient.Response("lookup", hit.replace("[]", "[],\"execution_ns\":5000000000"))
                        .executionNanos);
        for (String invalid : List.of(
                "{\"hit\":true}",
                hit.replace(",\"state\":[]", ""),
                hit.replace("[]", "[1]"),
                hit.replace("[]", "[],\"fingerprints\":[\"sources\"]"),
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
