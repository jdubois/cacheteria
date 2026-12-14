package io.github.jdubois.cacheteria.testcontainers;

import java.io.IOException;
import java.net.URISyntaxException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;
import java.util.function.Supplier;
import liquibase.Contexts;
import liquibase.LabelExpression;
import liquibase.Liquibase;
import liquibase.database.jvm.JdbcConnection;
import liquibase.resource.DirectoryResourceAccessor;
import org.flywaydb.core.Flyway;
import org.testcontainers.containers.GenericContainer;
import org.testcontainers.containers.JdbcDatabaseContainer;
import org.testcontainers.mysql.MySQLContainer;
import org.testcontainers.postgresql.PostgreSQLContainer;
import org.testcontainers.utility.MountableFile;

/** A deterministic, filesystem-only migration plan. The caller owns the returned fresh container. */
public final class DatabaseFixture {
    private static final String DUMP = "/tmp/cacheteria.dump";
    private final Path directory;
    private final String changelog;

    private DatabaseFixture(Path directory, String changelog) {
        this.directory = directory.toAbsolutePath().normalize();
        this.changelog = changelog;
    }

    public static DatabaseFixture flyway(Path directory) {
        return new DatabaseFixture(directory, null);
    }

    public static DatabaseFixture liquibase(Path directory, String changelog) {
        if (changelog.isBlank()
                || Path.of(changelog).isAbsolute()
                || Path.of(changelog).normalize().startsWith("..")) {
            throw new IllegalArgumentException("Expected a changelog relative to the migration directory");
        }
        return new DatabaseFixture(directory, changelog);
    }

    public PostgreSQLContainer postgres(String image) throws Exception {
        return start(() -> new PostgreSQLContainer(image), "PostgreSQL", enabled());
    }

    public MySQLContainer mysql(String image) throws Exception {
        return start(() -> new MySQLContainer(image), "MySQL", enabled());
    }

    private static boolean enabled() {
        return Boolean.getBoolean("cacheteria.fixtures")
                && Boolean.parseBoolean(System.getProperty("cacheteria.enabled", "true"));
    }

    private <T extends JdbcDatabaseContainer<?>> T start(Supplier<T> factory, String database, boolean cache)
            throws Exception {
        if (!Files.isDirectory(directory)) {
            throw new IOException("Missing migration directory: " + directory);
        }
        T db = factory.get();
        var timing = new Timing(database);
        boolean closeOnFailure = true;
        try {
            long start = System.nanoTime();
            try {
                db.start();
            } finally {
                timing.startup = System.nanoTime() - start;
            }
            try (var store = cache ? lookup(db, timing) : null) {
                if (store != null && store.hit()) {
                    start = System.nanoTime();
                    try {
                        restore(db, store.dump);
                    } catch (IOException | RuntimeException e) {
                        warn("restore failed; restarting with fresh migrations", e);
                        timing.restore = System.nanoTime() - start;
                        db.stop();
                        closeOnFailure = false;
                        return start(factory, database, false);
                    }
                    timing.restore = System.nanoTime() - start;
                    timing.outcome = "hit";
                } else {
                    start = System.nanoTime();
                    try {
                        migrate(db);
                    } finally {
                        timing.migration = System.nanoTime() - start;
                    }
                    timing.outcome = "bypass";
                    if (store != null) {
                        start = System.nanoTime();
                        try {
                            save(db, store.dump);
                            store.save();
                            timing.outcome = "miss";
                        } catch (IOException | RuntimeException e) {
                            warn("could not save fixture", e);
                            timing.outcome = "unsaved";
                        } finally {
                            timing.save = System.nanoTime() - start;
                        }
                    }
                }
            }
            closeOnFailure = false;
            return db;
        } finally {
            if (closeOnFailure) {
                db.stop();
            }
            timing.report();
        }
    }

    private FixtureStore lookup(JdbcDatabaseContainer<?> db, Timing timing) throws InterruptedException {
        long start = System.nanoTime();
        FixtureStore store = null;
        boolean success = false;
        try {
            String image = db.getContainerInfo().getImageId();
            if (image == null || !image.matches("sha256:[a-f0-9]{64}")) {
                throw new IOException("Missing resolved image identity");
            }
            var platform = db.getDockerClient().inspectImageCmd(image).exec();
            var settings = List.of(
                    timing.database,
                    image,
                    platform.getOs(),
                    platform.getArch(),
                    System.getProperty("java.version"),
                    Locale.getDefault().toLanguageTag(),
                    TimeZone.getDefault().getID(),
                    db.getDatabaseName(),
                    db.getUsername(),
                    changelog == null ? "flyway" : "liquibase:" + changelog);
            List<String> inputs = new ArrayList<>();
            inputs.add(directory.toString());
            inputs.add(jar(GenericContainer.class));
            inputs.add(jar(JdbcDatabaseContainer.class));
            inputs.add(jar(db.getClass()));
            inputs.add(jar(db.getJdbcDriverInstance().getClass()));
            if (changelog == null) {
                inputs.add(jar(Flyway.class));
                inputs.add(jar(Class.forName(
                        db instanceof PostgreSQLContainer
                                ? "org.flywaydb.database.postgresql.PostgreSQLDatabaseType"
                                : "org.flywaydb.database.mysql.MySQLDatabaseType")));
            } else {
                inputs.add(jar(Liquibase.class));
            }
            store = new FixtureStore();
            store.lookup(settings, inputs);
            success = true;
            return store;
        } catch (IOException | URISyntaxException | ClassNotFoundException | RuntimeException e) {
            warn("fixture bypassed", e);
            return null;
        } finally {
            if (!success && store != null) {
                store.close();
            }
            timing.lookup = System.nanoTime() - start;
        }
    }

    private static String jar(Class<?> type) throws URISyntaxException, IOException {
        Path jar =
                Path.of(type.getProtectionDomain().getCodeSource().getLocation().toURI());
        if (!Files.isRegularFile(jar)) {
            throw new IOException("Expected packaged migration dependencies");
        }
        return jar.toString();
    }

    private void migrate(JdbcDatabaseContainer<?> db) throws Exception {
        if (changelog == null) {
            FlywayMigration.run(db, directory);
        } else {
            LiquibaseMigration.run(db, directory, changelog);
        }
    }

    // Keep the verifier from resolving the other, optional migration library.
    private static final class FlywayMigration {
        static void run(JdbcDatabaseContainer<?> db, Path directory) {
            Flyway.configure()
                    .dataSource(db.getJdbcUrl(), db.getUsername(), db.getPassword())
                    .locations("filesystem:" + directory)
                    .validateMigrationNaming(true)
                    .load()
                    .migrate();
        }
    }

    private static final class LiquibaseMigration {
        static void run(JdbcDatabaseContainer<?> db, Path directory, String changelog) throws Exception {
            try (var resources = new DirectoryResourceAccessor(directory);
                    var connection = db.createConnection("");
                    var liquibase = new Liquibase(changelog, resources, new JdbcConnection(connection))) {
                liquibase.update(new Contexts(), new LabelExpression());
            }
        }
    }

    private static void save(JdbcDatabaseContainer<?> db, Path file) throws IOException, InterruptedException {
        if (db instanceof PostgreSQLContainer) {
            run(db, "pg_dump", "-U", db.getUsername(), "-Fc", "-Z0", "-f", DUMP, db.getDatabaseName());
        } else {
            run(
                    db,
                    "sh",
                    "-ec",
                    "MYSQL_PWD=\"$MYSQL_ROOT_PASSWORD\" mysqldump -uroot --single-transaction "
                            + "--set-gtid-purged=OFF --routines --events --triggers --hex-blob \"$MYSQL_DATABASE\" > "
                            + DUMP);
        }
        db.copyFileFromContainer(DUMP, file.toString());
    }

    private static void restore(JdbcDatabaseContainer<?> db, Path file) throws IOException, InterruptedException {
        db.copyFileToContainer(MountableFile.forHostPath(file), DUMP);
        if (db instanceof PostgreSQLContainer) {
            run(db, "pg_restore", "-U", db.getUsername(), "-d", db.getDatabaseName(), "--single-transaction", DUMP);
        } else {
            run(
                    db,
                    "sh",
                    "-ec",
                    "MYSQL_PWD=\"$MYSQL_ROOT_PASSWORD\" mysql -uroot --binary-mode \"$MYSQL_DATABASE\" < " + DUMP);
        }
    }

    private static void run(JdbcDatabaseContainer<?> db, String... command) throws IOException, InterruptedException {
        var result = db.execInContainer(command);
        if (result.getExitCode() != 0) {
            throw new IOException("Database tool failed with exit code " + result.getExitCode());
        }
    }

    private static void warn(String message, Exception cause) {
        System.err.println("[cacheteria] " + message + ": " + cause.getMessage());
    }

    private static final class Timing {
        final String database;
        String outcome = "failed";
        long startup, lookup, migration, save, restore;

        Timing(String database) {
            this.database = database;
        }

        void report() {
            System.out.printf(
                    Locale.ROOT,
                    "[cacheteria] %s fixture %s: startup %d ms, lookup %d ms, migration %d ms, snapshot %d ms, restore %d ms%n",
                    database,
                    outcome,
                    startup / 1_000_000,
                    lookup / 1_000_000,
                    migration / 1_000_000,
                    save / 1_000_000,
                    restore / 1_000_000);
            String path = System.getProperty("cacheteria.timingsDir");
            if (path != null) {
                try {
                    Files.writeString(
                            Files.createTempFile(Path.of(path), "fixture-", ".timing"),
                            database + " " + outcome + " " + startup + " " + lookup + " " + migration + " " + save + " "
                                    + restore);
                } catch (IOException | java.nio.file.InvalidPathException e) {
                    warn("cannot report fixture timings", e);
                }
            }
        }
    }
}
