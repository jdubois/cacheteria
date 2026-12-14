# Configuration reference

[User guide](README.md) · [Architecture](architecture.md) · [Disk usage](storage.md)

## Supported goals

The extension uses an [explicit allow-list](../maven-extension/src/main/java/io/github/jdubois/cacheteria/maven/Rule.java).
An eligible goal can still be bypassed. Other goals, including resource
copying, `clean`, `install` and `deploy`, run normally.

| Plugin enabled by default | Goals | What a hit does |
|---|---|---|
| Maven Compiler 3.x | `compile`, `testCompile` | Restores compiler outputs and tracking files, registers generated source roots and replays Maven project state. |
| Kotlin Maven 2.x | `compile`, `test-compile` | Restores Kotlin classes and module metadata. A following `javac` fingerprints the Kotlin outputs. |
| Maven Surefire 3.x | `test` | Restores reports and supported [JaCoCo data](#jacoco-coverage) instead of executing tests. |
| Maven JAR 3.x | `jar`, `test-jar` | Restores the archive and reestablishes the main or attached artifact. |
| Maven Shade 3.x | `shade` | Restores and attaches a separate shaded JAR. Requires `shadedArtifactAttached=true`, `createDependencyReducedPom=false`, no minimization, transformers or extra archives. |
| Spring Boot 3.x/4.x | `repackage` | Restores and attaches a separate repackaged JAR. Requires a classifier, no custom layout factory, layers or launch script. |

Neither Shade nor Spring Boot can reuse a build that replaces the main JAR.

### Verification checks

Cacheteria caches the following checks by default. Use `-Dcacheteria.checks=false`
to run them normally without disabling other cache rules.

| Goal | Supported configuration |
|---|---|
| Enforcer 3.x `enforce` | Java and Maven version requirements |
| Spotless 3.x `check` | Java, UNIX line endings, only `trimTrailingWhitespace` or `endWithNewline` |
| Checkstyle 3.x `check` | Bundled Sun or Google policies |
| PMD 3.28.0 `check` | `skipPmdError=false`, default rules and reports |

Custom policies and Git-dependent formatting run normally. Reports and
indexes containing local paths are only reused within the same checkout.

### When reuse is unsafe

- **Undeclared inputs:** environment variables, databases, networks, external
  files and side effects aren't automatically tracked. This includes inputs
  read by annotation processors and test fixtures. A checksum cannot establish
  that the producer was trustworthy or tests would pass now.
- **Compilation:** existing classes or execution status generally cause a
  bypass. A clean versioned `META-INF/versions/<N>` output can still qualify.
  Non-`javac` compilers, custom executables, `failOnError=false` and flags
  that redirect paths are unsupported. Standard JDK toolchains and resolved
  `annotationProcessorPaths` are fingerprinted.
- **Kotlin:** requires non-incremental compilation with standard outputs and
  no existing classes or Kotlin module metadata. Custom compiler plugins,
  arguments, scripts and JDK overrides run uncached.
- **Tests:** bypasses include offline JaCoCo instrumentation, other agents
  with options, agents injected via JVM environment settings, JVM argument
  files (such as `-DargLine=@options.txt`), `forkCount=0`,
  `testFailureIgnore=true`, custom JVMs, `additionalClasspathDependencies`,
  `dependenciesToScan` and `classpathDependencyScopeExclude`.
- **Packaging:** a manifest setting that would embed a normalized local path
  can prevent reuse. An external `manifestFile` is fingerprinted by content.
  Plugin side effects not covered by a rule cannot be inferred from files.

For fully uncached verification run `mvn -Dcacheteria.enabled=false clean verify`. See
[how keys and restores work](architecture.md#keys-and-portability) and
[security guidance](../SECURITY.md).

### Fresh tests and declared inputs

`mvn -Dcacheteria.tests=false clean verify` prevents both reads and writes
of Surefire and Failsafe results, including associated JaCoCo data. Existing
entries stay intact. Maven still decides which tests to run. This does not override `-DskipTests`,
JUnit conditions or Docker availability. Other rules, including `testCompile`,
stay enabled.

Separate deterministic tests from container tests using distinct plugin
executions with **different report and coverage destinations**. For example,
set these properties in the module POM or on the Maven command line:

```xml
<properties>
  <cacheteria.tests.database-tests>false</cacheteria.tests.database-tests>
  <cacheteria.testInputs.default-test>fixtures,config/test.json</cacheteria.testInputs.default-test>
  <cacheteria.testEnv.default-test>DEMO_REGION,DEMO_MODE</cacheteria.testEnv.default-test>
</properties>
```

This runs `database-tests` normally and adds inputs to `default-test`.
The global `tests=false` wins. IDs match exactly across both plugins.
`testInputs` and `testEnv` without an ID apply to all test executions,
in addition to execution-specific lists. Specify comma-separated files or
directories (module-relative or absolute) and required environment variable
names. Missing inputs bypass reuse. Names and order matter; use relative
paths for portable keys. Only an environment digest goes to the engine,
but test reports themselves may contain sensitive data. Don't use secrets.
Declarations affect test results, **not** database snapshots.

`-Dcacheteria.testcontainers=strict` bypasses test-result caching when
`org.testcontainers` is in the resolved dependencies. This includes mixed
suites: Maven cannot prove Docker availability, image selection or skip
conditions in a test JVM. Neither a pass nor a Docker-related skip is reused
in this mode. Use `tests=false` for Docker Compose or custom clients without
that dependency. Failsafe caching still requires opt-in.

### Testcontainers fixtures

For fresh, disposable databases with deterministic SQL migrations, install
the optional Java 17 library with `mvn -f testcontainers/pom.xml install`.
Add this dependency alongside your JDBC driver and either Flyway (core
and database module) or Liquibase:

```xml
<dependency>
  <groupId>io.github.jdubois.cacheteria</groupId>
  <artifactId>cacheteria-testcontainers</artifactId>
  <version>0.1.0-SNAPSHOT</version>
  <scope>test</scope>
</dependency>
```

The helper uses Testcontainers Java 2.x. Use the returned, already started
container's JDBC URL and credentials, then close it:

```java
import io.github.jdubois.cacheteria.testcontainers.DatabaseFixture;
import java.nio.file.Path;

// Inside a test or suite setup:
try (var db = DatabaseFixture.flyway(Path.of("src/main/resources/db/migration"))
        .postgres("postgres:17");
     var connection = db.createConnection("")) {
    // Exercise the migrated database here.
}
```

For Liquibase, use `DatabaseFixture.liquibase(Path.of("src/test/db"), "changes.sql")`.
Both plans support `.postgres("postgres:17")` and `.mysql("mysql:8.4.6")`.
Use the official images with default database settings. Don't also start
this container with JUnit or run a second initializer in Spring.

If you installed the snapshot in `~/.m2/repository`, run
`mvn -Dcacheteria.repo=false -Dcacheteria.fixtures=true clean verify` with
`CACHETERIA_BIN` pointing to the release engine. This lets Maven see the
local install. The helper reads settings in the test JVM;
keep Maven user property promotion enabled or pass settings to that JVM
explicitly. Without the flag, or with `-Dcacheteria.enabled=false`, the
helper migrates normally. A direct library dependency or `fixtures=true`
makes test goals run fresh by default. Set `cacheteria.tests.<id>=true`
only for a separate, self-contained execution that does not use fixtures.

On a miss the helper migrates and saves a logical dump before returning
the database. On a hit it restores into a new container. No volumes, ports
or running databases are shared. Lookup failures run migrations; failed
restores discard the container before retrying from scratch. Startup and
migration failures still fail the test. Disable snapshots when testing
migrations themselves.

Keep all scripts, changelogs and seed data in one directory. Don't enable
snapshots for external includes, custom callbacks, runtime placeholders,
time-dependent data, server-wide objects such as roles, or external side
effects. Dumps contain data and execute SQL on restore. Use only trusted,
non-sensitive test data and trusted local writers. The separate `fixtures/`
store is not included in the normal remote index or setup action. Use
`cacheteria --dir /absolute/store/fixtures gc` for its own disk budget.

To prefetch images, pass `-Dcacheteria.prefetchImages=...` with comma-separated
`repository@sha256:<64 lowercase hex digits>` references. The Maven process
uses the Docker CLI to inspect and pull missing images in the background.
Use the same Docker endpoint and pinned references as your tests. Offline
Maven and `cacheteria.enabled=false` disable prefetching. Testcontainers
retains its normal pull policy.

### JaCoCo coverage

No Cacheteria flag is needed for Surefire. Keep `jacoco:prepare-agent`
enabled. If you customize Surefire's `argLine`, preserve the agent with
`@{argLine}` (or the property configured in JaCoCo). Use `clean verify`
to start with fresh outputs. The [opt-in Failsafe rule](#optional-goals)
also supports `prepare-agent-integration` with its own `jacoco-it.exec`.

Cacheteria recognizes a single standard `org.jacoco.agent-0.8.x-runtime.jar`
in the resolved arguments. It requires one reusable fork, a new reports
directory and an absolute `destfile` naming a separate, nonexistent `.exec`
file under the module's build directory. `append` may be omitted because
there is no prior data, or explicitly `false`. File output, dumping on exit,
disabled JMX, class filters and session IDs are supported.

Explicit `append=true`, multiple agents or forks, TCP output, class dumps,
ambiguous arguments, agent property overrides, `systemPropertiesFile` and
legacy `systemProperties` make Maven run the tests normally. Don't depend
on untracked inputs or share coverage files between test executions.

A hit restores the **original** execution data, including session information.
JaCoCo's `report`, `merge` and `check` goals still run when configured. To
collect fresh coverage, disable Cacheteria, not JaCoCo.

### Optional goals

Quarkus and Failsafe caching are **off by default**. Use `-Dcacheteria.extended=true`
only for deterministic, self-contained clean builds.

| Goal | Constraints |
|---|---|
| Quarkus 3.x `build` | Checkout-local fast JAR only. Pass `-Dquarkus.package.jar.type=fast-jar` and `-Dcacheteria.quarkusInputs=DIR`. |
| Failsafe 3.x `integration-test` | Checkout-local, standard reports, packaged JAR and a successful nonempty summary. `failsafe:verify` always runs. |

The Quarkus directory must cover **all** extra augmentation inputs, including
locked deployment dependencies and external configuration. Don't opt in for
native builds, mutable deployment inputs, live services or build-time side
effects. The same hidden-input warning applies to integration tests.

## Settings

Maven user properties (`-D`) take precedence over system properties, then
the listed environment variables. Use absolute paths. CLI examples assume
`CACHETERIA_BIN` points to the engine; use `cacheteria` instead if on `PATH`.

| Setting | Default | Effect |
|---|---|---|
| `-Dcacheteria.enabled=false` | `true` | Disable build caching and worktree repositories. Maven still has to load the extension. |
| `-Dcacheteria.analyze=true` | `false` | Write [local goal timings and cache decisions](performance.md#analyze-a-local-build) to `cacheteria-analysis.json` in the top-level project's build directory. |
| `-Dcacheteria.bin` / `CACHETERIA_BIN` | `cacheteria` on `PATH` | Executable for a private engine. |
| `-Dcacheteria.dir` / `CACHETERIA_DIR` | `~/.cache/cacheteria` | Store shared by trusted builds. The CLI also accepts `--dir PATH`. |
| `-Dcacheteria.repo` / `CACHETERIA_REPO` | [Depends on the build](#repository-selection) | Select worktree repository isolation independently of goal caching. |
| `-Dcacheteria.daemon=false` | `true` | Ignore a running shared instance and use a private process. |
| `-Dcacheteria.timeoutMillis` | `30000` | Positive timeout per connection or request. Timeout disables caching for the rest of the session. |
| `-Dcacheteria.checks=false` | `true` | Disable caching for Enforcer, Spotless, Checkstyle and PMD. |
| `-Dcacheteria.tests=false` | `true` | [Run Surefire and Failsafe normally](#fresh-tests-and-declared-inputs), without reading or saving results, even with `-Dcacheteria.extended=true`. |
| `-Dcacheteria.tests.<id>=false` | Inherited | Disable test caching by execution ID. |
| `-Dcacheteria.testInputs` / `-Dcacheteria.testEnv` | Unset | Declare extra files, directories or environment variables for test results. |
| `-Dcacheteria.testcontainers=strict` | `off` | Run test goals with Testcontainers dependencies normally. |
| `-Dcacheteria.fixtures=true` | `false` | Enable [database snapshots](#testcontainers-fixtures) in the optional helper. |
| `-Dcacheteria.prefetchImages` | Unset | Prefetch explicitly pinned Docker images. |
| `-Dcacheteria.extended=true` | `false` | Enable selected Quarkus and Failsafe rules. |
| `CACHETERIA_TRACE=1` | Unset | Log dependency preparation, input construction, restored-file publication and private engine operation timings. |
| `CACHETERIA_IMMUTABLE_M2` | Unset | Absolute root of a [sealed Maven repository](#immutable-maven-repositories). |
| `CACHETERIA_REMOTE` and `CACHETERIA_REMOTE_SHA256` | Unset | Fetch missing objects from a [pinned snapshot](#read-only-remote-snapshots). |

## Repository selection

Online local builds normally use [worktree isolation](worktrees.md). The
first build may download dependencies again. To import eligible releases
from `~/.m2/repository`, run `"$CACHETERIA_BIN" seed-pool` first, optionally
with `--from PATH` to select another source.

- Use `-Dcacheteria.repo=false` to read or write installs in Maven's usual
  repository while keeping build-output caching.
- Isolation defaults to off offline (`mvn -o`), when `CI` or `GITHUB_ACTIONS`
  is set, or with a non-default `<localRepository>` in `settings.xml`. Use
  `-Dcacheteria.repo=true` to opt in, for example to reuse an already populated
  worktree repository offline.
- An explicit `-Dmaven.repo.local=...` **always wins**, even with
  `-Dcacheteria.repo=true`.

External scripts that need to hold an overlay lease outside the extension's
lifecycle can use `"$CACHETERIA_BIN" exec -- <command>`.

## Shared instance

The disk store works without a daemon. Maven connects to a running instance
on Unix or launches a private `cacheteria serve` process. A shared engine
also reuses in-memory digests and shows concurrent build activity.

```sh
"$CACHETERIA_BIN" start --daemon
"$CACHETERIA_BIN" status
mvn clean verify
"$CACHETERIA_BIN" stop
```

For live progress run `"$CACHETERIA_BIN" start` in another terminal instead.
Use the same store in both terminals and keep its path short (Unix socket
paths are limited to about 100 bytes). Stop the foreground instance with
Ctrl-C. `status` exits 1 if no instance is running. `stop` waits up to
10 seconds by default. The daemon logs to `run/daemon.log` and rotates at
5 MiB with one backup.

`start --verbose` shows individual connections, hits, misses, saves and
pool events. `--status-interval N` prints changed totals every N seconds
(default off, 10 seconds in verbose mode, `0` disables). Steps are lookups
so far. Hit time sums lookup and restore time across workers, **not time
saved**. Concurrent builds receive separate summaries, not Maven verdicts.

`mvnd` reuses the Maven JVM independently. Use the same extension settings;
each Maven request resets connections, worktree state and counters.

### Live dashboard

Both `start` and `start --daemon` print a private **Dashboard** link.
Open the entire link. The random text after `#` is a temporary access
token that lets the page read build and cache data. Keep the link private;
`status` shows it again. The read-only page uses an available port on
`127.0.0.1`. No separate web app is needed. **Builds** refreshes once a
second while visible.

With the current extension enabled, builds appear after Maven reads the
projects. **Follow latest** follows the newest running build, or the most
recent build if none are running. Select a build or inspect a goal to stay
on that build. The worktree label is a directory name, not a Git branch.
Click a module to search for its goals, or a bar to see its
[outcome and timing](performance.md#analyze-a-local-build). Parallel goals
can overlap. **Pause updates** freezes the display, not Maven.

Search for `fixture`, `PostgreSQL` or `MySQL`, then expand a test goal.
**Cache off** refers to the test result. A **Hit** under the database name
means the helper restored setup, not test reports. **Reports hit** on the
goal itself means Maven did not rerun that goal. Only helper-managed
containers report phases, including image resolution in startup. The
dashboard shows up to 12 fixture attempts per goal after it completes.

Passed and failed reflect Maven's session result. **Interrupted** means the
connection closed without a verdict; check the Maven log. The instance
keeps up to 50 builds in memory, evicting finished builds first, and the
latest 2,000 goals per build. Counts include earlier goals. Stopping the
instance discards this history and expires the link. To keep a report,
enable `-Dcacheteria.analyze=true` separately.

**Cache** reads the local store when you open it or select **Refresh**.
It includes results from earlier sessions and other worktrees, not just
the selected build. Select a row in **Storage** to browse its contents:

- **Stored outputs** lists saved goals. Search by module, goal, execution
  or key. Expand a result to see its key, module-relative paths and original
  file sizes. Some checks save a result without output files.
- **Shared dependencies** groups files in the store's `m2/` by Maven
  group, artifact and version. Search by coordinate or filename. Expand a
  version to see its JARs, POMs, checksums and tracking files.
- **Private worktrees** counts stored repositories, not active builds.
  Search by checkout name, repository ID or file path. Expand a checkout
  to see files under `worktrees/<id>/`, including `meta.json` and its own
  `m2/` with local installs, snapshots and unverified downloads. The ID
  distinguishes checkouts with the same name or missing metadata. The
  Storage rail lists each checkout beneath **Private worktrees**, sorted by
  name with the first eight shown; select one to open only that checkout
  with its files expanded.

The Maven lists don't scan your usual `~/.m2/repository`. They can be
empty when [repository isolation](#repository-selection) is off.

**Storage** counts each stored output once, after compression where used.
It also shows metadata and indexes, aggregate database fixture storage
when present (including fixture metadata), shared Maven dependencies and private
worktree repositories. These are file lengths, not allocated disk blocks.
Logs, temporary files and checkout `target/` directories are excluded.
Entry sizes can add up to more than stored outputs because multiple
entries can use the same files. The snapshot does not verify that files
can still be restored. Refresh if a build or cleanup changed the store.

Use `start --no-dashboard` (also works with `--daemon`) to run without the
web listener or event stream. Restart to change this setting. A private
`serve` process never starts a dashboard. `-Dcacheteria.daemon=false` or
`-Dcacheteria.enabled=false` excludes that invocation from live reporting.
If the dashboard can't start, caching still works; check the console or
`run/daemon.log` for the reason.

## Immutable Maven repositories

Set `CACHETERIA_IMMUTABLE_M2` only for a sealed repository snapshot or
read-only release pool restored with tracking files, checksums and mtimes
intact. The first read verifies checksums and indexes the JAR. Later runners
can reuse the index without reading the entire archive. Never enable this on
a writable developer repository: replacing a file with the same size and
mtime but stale checksums breaks the contract. Normal hashing is the default.

## Read-only remote snapshots

A new runner can fetch missing actions, blobs and JAR summaries on demand.
Local hits win. No remote is contacted by default. This transport is separate
from Maven dependency downloads and **not disabled by `mvn -o`**.

On a trusted producer, set `CACHETERIA_DIR` to a project-specific store.
Stop builds and garbage collection. Outside the store, run:

```sh
"$CACHETERIA_BIN" remote-index > index.json
shasum -a 256 index.json
```

Cacheteria never uploads anything. For HTTP(S) or S3, publish `index.json`
and each listed object at its `org.opencontainers.image.title` path under
the same prefix. For OCI, publish the exact manifest bytes and corresponding
blobs, including the empty JSON config (`{}`). Don't expose the whole store.

On the consumer, obtain the 64-character lowercase SHA-256 digest independently
from a trusted writer. Set both variables **before starting the engine**:

```sh
export CACHETERIA_REMOTE=https://cache.example.org/project/snapshot
export CACHETERIA_REMOTE_SHA256="$TRUSTED_SNAPSHOT_SHA256"
```

Alternatively use `s3://bucket/prefix` (`AWS_REGION` defaults to `us-east-1`;
`CACHETERIA_S3_ENDPOINT` selects path-style S3-compatible storage) or
`oci://registry.example.org/team/project` without a tag. Only direct anonymous
GETs are supported: no credentials, redirects or registry token exchange.
Prefer HTTPS and a private network or trusted gateway. Restart a shared engine
to change snapshots. Imported entries persist offline, so separate stores by
trust boundary. See [limits and failure behavior](architecture.md#remote-read-through).
