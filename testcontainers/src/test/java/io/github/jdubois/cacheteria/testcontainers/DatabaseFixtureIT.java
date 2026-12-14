package io.github.jdubois.cacheteria.testcontainers;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Files;
import java.nio.file.Path;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/** Docker integration workload for scripts/testcontainers.py. Every fork gets a different input root. */
class DatabaseFixtureIT {
    @Test
    void restoresOnlyPreTestData(@TempDir Path inputs) throws Exception {
        int count = Integer.getInteger("fixture.count", 100);
        int seed = Integer.getInteger("fixture.seed", 1);
        boolean flyway = "flyway".equals(System.getProperty("fixture.tool"));
        StringBuilder changes = new StringBuilder("--liquibase formatted sql\n");
        for (int i = 1; i <= count; i++) {
            String sql = (i == 1 ? "CREATE TABLE sample (id INT PRIMARY KEY, n INT NOT NULL);\n" : "")
                    + "INSERT INTO sample VALUES (" + i + ", " + seed + ");\n";
            if (flyway) {
                Files.writeString(inputs.resolve("V" + i + "__seed.sql"), sql);
            } else {
                changes.append("--changeset demo:").append(i).append('\n').append(sql);
            }
        }
        if (!flyway) {
            Files.writeString(inputs.resolve("changes.sql"), changes);
        }
        DatabaseFixture fixture =
                flyway ? DatabaseFixture.flyway(inputs) : DatabaseFixture.liquibase(inputs, "changes.sql");
        String image = System.getProperty("fixture.image");
        try (var database = image.startsWith("postgres") ? fixture.postgres(image) : fixture.mysql(image);
                var connection = database.createConnection("");
                var statement = connection.createStatement()) {
            try (var result = statement.executeQuery("SELECT id, n FROM sample ORDER BY id")) {
                int rows = 0;
                while (result.next()) {
                    assertEquals(++rows, result.getInt(1));
                    assertEquals(seed, result.getInt(2));
                }
                assertEquals(count, rows);
            }
            assertTrue(statement.executeUpdate("DELETE FROM sample") > 0);
        }
    }
}
