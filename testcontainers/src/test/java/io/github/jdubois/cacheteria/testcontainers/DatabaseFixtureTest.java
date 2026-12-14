package io.github.jdubois.cacheteria.testcontainers;

import static org.junit.jupiter.api.Assertions.assertThrows;

import java.io.IOException;
import java.nio.file.Path;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class DatabaseFixtureTest {
    @Test
    void rejectsChangelogsOutsideTheKeyedDirectory(@TempDir Path root) {
        var migrations = root.resolve("db");
        assertThrows(IllegalArgumentException.class, () -> DatabaseFixture.liquibase(migrations, "../changes.sql"));
        assertThrows(
                IllegalArgumentException.class,
                () -> DatabaseFixture.liquibase(
                        migrations, root.resolve("changes.sql").toString()));
    }

    @Test
    void missingMigrationDirectoryFailsBeforeStartingDocker(@TempDir Path root) {
        var fixture = DatabaseFixture.flyway(root.resolve("missing"));
        assertThrows(IOException.class, () -> fixture.postgres("postgres:17"));
    }
}
