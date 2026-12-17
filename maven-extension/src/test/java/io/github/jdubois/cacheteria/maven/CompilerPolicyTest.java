package io.github.jdubois.cacheteria.maven;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class CompilerPolicyTest {
    private static final long SECOND = TimeUnit.SECONDS.toNanos(1);

    @TempDir
    Path run;

    private CompilerPolicy compile() {
        return CompilerPolicy.select("auto", run, "core:compile", false);
    }

    @Test
    void learnsPerExecutionAndDoesNotForcePeriodicRecompilation() {
        compile().ranMaven(SECOND);
        assertFalse(compile().verify());
        compile().ranMaven(SECOND - 1);
        compile().ranMaven(3 * SECOND);
        assertFalse(compile().verify());
        compile().ranMaven(2 * SECOND);
        for (int n = 0; n < 12; n++) {
            var policy = compile();
            assertTrue(policy.verify());
            policy.verified(SECOND);
        }
        assertFalse(
                CompilerPolicy.select("auto", run, "core:testCompile", false).verify());
        assertFalse(CompilerPolicy.select("auto", run, "app:compile", false).verify());
        compile().verified(2 * SECOND);
        assertFalse(compile().verify());
    }

    @Test
    void naturalFallbackRefreshesCostAndFastMavenDisarmsVerification() {
        compile().ranMaven(SECOND);
        compile().ranMaven(SECOND);
        compile().ranMaven(3 * SECOND);
        compile().verified(2 * SECOND);
        assertTrue(compile().verify());
        compile().ranMaven(SECOND / 10);
        assertFalse(compile().verify());
    }

    @Test
    void overridesAndReadOnlyRunsDoNotTrainOrResetThePolicy() {
        var forced = CompilerPolicy.select("true", run, "core:compile", false);
        assertTrue(forced.verify());
        forced.ranMaven(2 * SECOND);
        compile().ranMaven(2 * SECOND);
        assertFalse(compile().verify());
        compile().ranMaven(2 * SECOND);
        for (var disabled : new CompilerPolicy[] {
            CompilerPolicy.select("false", run, "core:compile", false),
            CompilerPolicy.select("auto", run, "core:compile", true),
            CompilerPolicy.select("invalid", run, "core:compile", false)
        }) {
            assertFalse(disabled.verify());
            disabled.ranMaven(1);
        }
        assertTrue(compile().verify());
    }

    @Test
    void malformedOrUnavailableHistoryLeavesMavenInCharge() throws IOException {
        var policy = compile();
        policy.ranMaven(SECOND);
        Files.writeString(policy.history(), "2 broken");
        assertFalse(compile().verify());
        var blocked = Files.createFile(run.resolve("not-a-directory"));
        CompilerPolicy.select("auto", blocked, "core:compile", false).ranMaven(SECOND);
        assertFalse(
                CompilerPolicy.select("auto", blocked, "core:compile", false).verify());
    }
}
