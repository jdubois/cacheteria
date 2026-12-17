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
| Maven Surefire 3.x | `test` | Restores reports and supported [JaCoCo data](#jacoco-coverage) instead of executing tests. [Testcontainers modules](#testcontainers) also check Docker by default. |
| Maven JAR 3.x | `jar`, `test-jar` | Restores the archive and reestablishes the main or attached artifact. |
| Apache Felix Maven Bundle 6.2.0 | `manifest` | Restores the generated OSGi manifest under `target/classes/META-INF` for standard JAR projects. |
| ModiTect 1.3.0.Final | `add-module-info` | Restores the modular main JAR, its `modules/` copy and the `moditect/` working files. |
| Maven Shade 3.x | `shade` | Restores and attaches a separate shaded JAR. Requires `shadedArtifactAttached=true`, `createDependencyReducedPom=false`, no minimization, transformers or extra archives. |
| Spring Boot 3.x/4.x | `repackage` | Restores the executable main JAR and its `.jar.original` backup or attaches a separate classified JAR. |

Spring Boot main JAR replacement requires a plain JAR at the standard
output path, `attach=true` and the default or `JAR` layout. Custom layout
factories, explicit layers, launch scripts, system-scope packaging and
nonstandard output locations run normally. The exact input JAR matters:
set `project.build.outputTimestamp` for reproducible archives. Shade still
requires a separate classifier.

Felix requires a fresh manifest and the default manifest-only configuration.
Custom Bnd instructions, filters, archive settings, SCR export, unpacking,
rebuild and incremental modes run normally. The JAR plugin may reference
the generated manifest. ModiTect supports generating a descriptor for
the plain main JAR with `moduleInfo` (`exports` and `addServiceUses`), an
optional `--multi-release=N` argument to `jdeps` and fresh default output
directories. External descriptors, additional modules, exclusions and
versioned descriptor destinations are not cached.

Java compiler goals can use additional source roots in sibling directories
under the Maven project root, including those registered by `build-helper`.
Declare them before compilation. Cacheteria fingerprints the roots and
rebuilds Maven's input list for the current checkout. Source directories
outside that checkout, symlinks to sibling source roots and outputs outside
the module are not supported.

### Module fast path

For an unchanged Java JAR module, `MODULE HIT core (4 goals)` means a single
lookup staged both compilations, Surefire reports and the JAR. A `test`
build can group the first three. Maven still runs `clean` and both resource
goals in their usual order. The summary, analysis and dashboard still count
individual goals. A restored report does not mean the tests ran again.

Cacheteria tries this automatically for a fresh output tree and the standard
lifecycle bindings through `test`, `package` or `verify`, without test
resource directories. A Checkstyle check at `validate` or a final ModiTect
rewrite can run separately on either side of the group. Interleaved goals
such as Felix manifest generation use per-goal caching instead. Custom outputs, test agents,
Testcontainers, fresh-test policies, coordinated tests and input diagnostics
use the usual goal path. A changed input or missing entry also falls back:
editing a test need not invalidate main classes or the JAR.

The first qualifying build learns the group. The next unchanged build can
avoid repeated class-directory scans and engine requests. A miss adds work,
so for frequently changing modules compare your usual build with
`-Dcacheteria.module=false`. This disables grouping, not the goal cache.

### Verification checks

Cacheteria caches the following checks by default. Use `-Dcacheteria.checks=false`
to run them normally without disabling other cache rules.

| Goal | Supported configuration |
|---|---|
| Enforcer 3.x `enforce` | Java and Maven version requirements |
| Spotless 3.x `check` | Java, UNIX line endings, only `trimTrailingWhitespace` or `endWithNewline` |
| Checkstyle 3.x `check` | Bundled Sun or Google policies, or self-contained local XML using supported built-in checks |
| PMD 3.28.0 `check` | `skipPmdError=false`, default rules and reports |

For local Checkstyle rules, `configLocation` must resolve unambiguously in
the module or a parent within the checkout. A single plugin dependency on
`com.puppycrawl.tools:checkstyle` can select the Checkstyle version. The
[supported checks](../maven-extension/src/main/java/io/github/jdubois/cacheteria/maven/CheckstyleRules.java)
include formatting, naming, import and line-length checks. External
suppressions, property expansion, custom checks and nonstandard report
locations run normally. Checkstyle reports and incremental files contain
local paths, so a different worktree runs the check again.

Other custom policies and Git-dependent formatting run normally. Reports
and indexes containing local paths are only reused within the same checkout.

### When reuse is unsafe

- **Undeclared inputs:** environment variables, databases, networks, external
  files and side effects aren't automatically tracked. This includes inputs
  read by annotation processors and test fixtures. A checksum cannot establish
  that the producer was trustworthy or tests would pass now.
- **Compilation:** existing classes or execution status prevent a normal
  restore. [In-place verification](#verify-existing-java-classes-experimental)
  can still qualify, as can a clean versioned `META-INF/versions/<N>` output.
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

### Verify existing Java classes (experimental)

`cacheteria.verifyCompilers` defaults to `auto`. After a cached `clean test`,
run `mvn test` normally. If the same Java compiler execution takes at least
one second on two consecutive successful non-clean Maven runs, Cacheteria
tries verification on the next run. It learns separately for main and test
compilation in each module and checkout. Fast Maven checks need no setup.

A `verified in place` hit means Cacheteria checked the existing classes and
Maven tracking files against a matching clean build. Timing alone can never
skip compilation. The engine hashes files directly without unpacking a second
copy or replacing the checkout's files. Use matching engine and extension versions.

Auto never schedules a periodic recompile. When Maven has to run anyway,
its execution time refreshes the estimate. A Maven run under one second
or verification that costs as much as compilation resets learning.
`-Dcacheteria.verifyCompilers=true` tries verification immediately, and
`false` always leaves non-clean compilation to Maven. Neither override
changes the learned timings or disables clean-build restores.

Only `javac` executions with complete tracking, class-only outputs and
no generated files qualify. Kotlin compilation still runs on non-clean
outputs. Its classes and other resources remain inputs to Java compilation.
On any mismatch Maven handles incremental compilation normally; Cacheteria
does not save that incremental result. Use `clean` to repair stale outputs
or populate a new clean result.

### Fresh tests and declared inputs

`mvn -Dcacheteria.tests=false clean verify` prevents both reads and writes
of Surefire and Failsafe results, including associated JaCoCo data. Existing
entries stay intact. Maven still decides which tests to run. This does not override `-DskipTests`,
JUnit conditions or Docker availability. Other rules, including `testCompile`,
stay enabled.

Separate deterministic tests from tests with external inputs using distinct plugin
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

If **Overlapping test outputs** names two executions, inspect
`mvn help:effective-pom` for a binding already supplied by a parent POM.
Remove redundant bindings. For genuinely different suites, keep report
directories, Failsafe summaries and JaCoCo files separate. Cacheteria
leaves conflicting executions to Maven before restoring anything for them:
restoring reports alone cannot tell the plugin it already ran a suite.

### Testcontainers

With a direct or transitive `org.testcontainers` dependency, the policy
applies to **each Surefire and eligible Failsafe execution in that module**,
not individual test classes. It covers reports and supported coverage data,
not compilation or packaging. Failsafe caching still requires [opt-in](#optional-goals).

| `cacheteria.testcontainers` | When can Cacheteria reuse results? |
|---|---|
| `auto` (default) | Docker responds, its fingerprint and other inputs match, and the saved run passed with no [unexpected skips](#expected-skips). |
| `strict` | Never. Maven runs the goal normally, with no test cache lookup or save. Use this for live services or mutable images. |
| `off` | Apply the usual test cache rules without checking Docker or skipped tests. Use only for self-contained suites. |

**Auto** runs `docker info` once, on the first eligible Testcontainers goal
of the Maven invocation. If the CLI is missing, fails, returns incomplete
information or takes more than two seconds, Cacheteria bypasses lookup and
save for these goals. Maven and JUnit still decide which tests run. A later
build checks Docker again.

The fingerprint covers the Docker engine ID, server version, OS type,
architecture, kernel version and [selected environment settings](architecture.md#keys-and-portability).
Auto also reads **all local image IDs, repositories, tags and digests**
before each lookup. Even an unrelated pull, removal or retag can cause a
miss. A second inventory before save must match. If tests pulled an image,
the next run can populate the cache once the inventory is stable. If either
inventory is unavailable, malformed or larger than 8 MiB, results aren't saved.

Cacheteria **does not** pull images to check a remote tag, test container
startup or check service health. The CLI and test JVM may use different
endpoints. A hit doesn't prove tests would still pass. Pin images
by digest and use `strict` when those assumptions don't hold.

Auto needs fresh `TEST-*.xml` reports showing that at least one test ran.
**One unexpected skip prevents saving the whole execution.** You can
[declare an intentional skip](#expected-skips) without disabling the Docker check.
Missing, stale or invalid reports also prevent saving. Check Maven's
`could not store` message or the dashboard's **Settings → Test caching**.
Run `mvn clean verify` to discard stale reports.

If only integration tests need Docker, keep them fresh and allow reuse of
just the self-contained unit suite:

```sh
mvn clean verify -Dcacheteria.testcontainers=strict -Dcacheteria.testcontainers.surefire.default-test=off
```

Use the exact execution ID shown by Maven, not a test class name.

If an existing `h2` profile also makes the integration suite self-contained,
put the exceptions in that profile's `<properties>`:

```xml
<properties>
  <cacheteria.testcontainers.surefire.default-test>off</cacheteria.testcontainers.surefire.default-test>
  <cacheteria.failsafe>true</cacheteria.failsafe>
  <cacheteria.testcontainers.failsafe.default>off</cacheteria.testcontainers.failsafe.default>
</properties>
```

Here `default` is the Failsafe execution ID. Activate the profile only for
the self-contained configuration. Cacheteria keys these exceptions by
Maven profiles, including inherited profiles. It does **not** infer safety
from a profile name or detect a live database. Declare other inputs
[explicitly](#fresh-tests-and-declared-inputs) or keep tests fresh.

Maven `-D` properties take precedence over JVM system properties, then
dashboard overrides, then module or profile properties. Within one source
the plugin and execution setting wins over `cacheteria.testcontainers`.
For example, `-Dcacheteria.testcontainers=strict` overrides the POM above.
Unknown modes bypass reuse. No mode overrides `cacheteria.tests=false` or other
safety checks. For Docker Compose or custom clients without a Testcontainers
dependency, use `-Dcacheteria.tests=false`.

No extra library or test changes are needed. If you used the former
`cacheteria-testcontainers` helper, switch back to your usual container and
migration setup and remove the helper dependency. Cacheteria no longer
creates or restores database snapshots.

To prefetch images, pass `-Dcacheteria.prefetchImages=...` with comma-separated
`repository@sha256:<64 lowercase hex digits>` references. The Maven process
uses the Docker CLI to inspect and pull missing images in the background.
Use the same Docker endpoint and pinned references as your tests. Offline
Maven and `cacheteria.enabled=false` disable prefetching. Testcontainers
retains its normal pull policy.

#### Expected skips

If a mixed suite deliberately skips a benchmark or an inapplicable test,
add one `classname#name=reason` line per test to the module's POM:

```xml
<properties>
  <cacheteria.expectedSkips.surefire.default-test>
    demo.BenchmarkTest#measure=System property [benchmark] does not exist
    demo.ApiTest#optional=Assumption failed: optional feature
  </cacheteria.expectedSkips.surefire.default-test>
</properties>
```

Use `classname` and `name` from the report's `<testcase>` and the exact
`message` from `<skipped>`. If JUnit reports `org.opentest4j.TestAbortedException`
as text instead, copy the first line after the exception class and `: `,
including `Assumption failed: ` but not the stack trace. Use single-line
reasons only. No wildcards or duplicate test IDs.

`cacheteria.expectedSkips` applies to all Auto executions. Append
`.surefire.<id>` or `.failsafe.<id>` to replace that list for one execution,
using the same precedence as `cacheteria.testcontainers`. The default is empty.
The list doesn't skip tests or require them to skip. It allows each listed
skip once, only for that reason. A different reason, an unlisted skip or
an entirely skipped execution prevents saving. Changing the list changes
the cache key. `strict` and `off` ignore the list.

**Only declare skips determined by tracked inputs.** A hit restores reports
without reevaluating JUnit conditions. For instance, pass `-Dbenchmark=true`
to Maven to change the test key when enabling the benchmark. Declare other
[inputs](#fresh-tests-and-declared-inputs) as needed. Never allow a skip due
to unavailable Docker, a live service or another untracked condition.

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

By default, explicit `append=true`, multiple agents or forks, TCP output, class dumps,
ambiguous arguments, agent property overrides, `systemPropertiesFile` and
legacy `systemProperties` make Maven run the tests normally. Don't depend
on untracked inputs. Use separate coverage files to cache both test suites.
If Failsafe caching is off, Failsafe can still append fresh data to a
restored Surefire file, just as it would after a fresh unit test run.

A hit restores the **original** execution data, including session information.
JaCoCo's `report`, `merge` and `check` goals still run when configured. To
collect fresh coverage, disable Cacheteria, not JaCoCo.

**Experimental numbered forks:** `-Dcacheteria.forkCoverage=true` also
supports one Surefire execution in the module's test plan with a fixed
positive integer `forkCount`, reusable forks and this JaCoCo configuration:

```xml
<destFile>${project.build.directory}/jacoco-${surefire.forkNumber}.exec</destFile>
<append>true</append>
```

Use fresh outputs and merge `jacoco-*.exec` with JaCoCo. The only optional
second agent is the option-free Mockito Core 5.x agent after JaCoCo.
Cacheteria requires one valid file per configured fork (at most 99 forks
and 256 possible slots including reactor parallelism). If fewer forks start,
for example with `-Dtest`, Maven's result stands but isn't saved. Do not
enable this for tests that depend on the assigned fork number. Fresh-test
policies still take precedence; `-Dcacheteria.tests=false` runs tests normally.

### Optional goals

Quarkus and Failsafe caching are **off by default**. For deterministic,
self-contained clean builds, use `-Dcacheteria.failsafe=true` to enable
only Failsafe, or `-Dcacheteria.extended=true` for both. An explicit
`cacheteria.failsafe=false` keeps integration tests fresh even with
extended rules on. You can also set `cacheteria.failsafe` in the module
POM or an active profile.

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
`cacheteria` is on `PATH`. To use another binary, export `CACHETERIA_BIN` with
its absolute path for Maven and run `"$CACHETERIA_BIN"` instead of
`cacheteria` in the shell. Setting the variable doesn't change `PATH`.

| Setting | Default | Effect |
|---|---|---|
| `-Dcacheteria.enabled=false` | `true` | Disable build caching and worktree repositories. Maven still has to load the extension. |
| `-Dcacheteria.module=false` | `true` | Disable the [module fast path](#module-fast-path) and look up goals individually. |
| `-Dcacheteria.analyze=true` | `false` | Write [local goal timings and cache decisions](performance.md#analyze-a-local-build) to `cacheteria-analysis.json` in the top-level project's build directory. |
| `-Dcacheteria.verifyCompilers` | `auto` | [Verify existing Java classes](#verify-existing-java-classes-experimental) selectively, on every eligible run (`true`), or never (`false`). |
| `CACHETERIA_CAPTURE_INPUTS=1` | Unset | Include diagnostic fingerprints in local analysis for [comparing two reports](performance.md#compare-two-builds). Requires analysis recording. |
| `-Dcacheteria.testWaitMillis` | `0` | Experimental [coordination across worktrees](worktrees.md#avoiding-duplicate-test-work). Maximum wait per eligible Surefire miss in milliseconds; zero disables it. |
| `-Dcacheteria.bin` / `CACHETERIA_BIN` | `cacheteria` on `PATH` | Executable for a private engine. |
| `-Dcacheteria.dir` / `CACHETERIA_DIR` | `~/.cache/cacheteria` | Store shared by trusted builds. The CLI also accepts `--dir PATH`. |
| `-Dcacheteria.repo` / `CACHETERIA_REPO` | [Depends on the build](#repository-selection) | Select worktree repository isolation independently of goal caching. |
| `-Dcacheteria.daemon=false` | `true` | Ignore a running shared instance and use a private process. |
| `-Dcacheteria.timeoutMillis` | `30000` | Positive timeout per connection or request. Timeout disables caching for the rest of the session. |
| `-Dcacheteria.checks=false` | `true` | Disable caching for Enforcer, Spotless, Checkstyle and PMD. |
| `-Dcacheteria.tests=false` | `true` | [Run Surefire and Failsafe normally](#fresh-tests-and-declared-inputs), without reading or saving results, even with `-Dcacheteria.extended=true`. |
| `-Dcacheteria.tests.<id>=false` | Inherited | Disable test caching by execution ID. |
| `-Dcacheteria.testInputs` / `-Dcacheteria.testEnv` | Unset | Declare extra files, directories or environment variables for test results. |
| `-Dcacheteria.testcontainers=strict` | `auto` | Choose [Testcontainers](#testcontainers) reuse: `auto`, `strict` or `off`. |
| `-Dcacheteria.testcontainers.surefire.<id>` / `-Dcacheteria.testcontainers.failsafe.<id>` | Inherited | Set `auto`, `strict` or `off` for one plugin execution. |
| `-Dcacheteria.expectedSkips` | Empty | Allow [exact test and reason pairs](#expected-skips) in Auto. Optionally scope to `.surefire.<id>` or `.failsafe.<id>`. |
| `-Dcacheteria.prefetchImages` | Unset | Prefetch explicitly pinned Docker images. |
| `-Dcacheteria.extended=true` | `false` | Enable selected Quarkus and Failsafe rules. |
| `-Dcacheteria.failsafe` | `cacheteria.extended` | Enable or disable Failsafe caching independently of Quarkus. |
| `CACHETERIA_TRACE=1` | Unset | Log dependency preparation, input construction, restored-file publication and private engine operation timings. |
| `CACHETERIA_IMMUTABLE_M2` | Unset | Absolute root of a [sealed Maven repository](#immutable-maven-repositories). |
| `CACHETERIA_REMOTE` and `CACHETERIA_REMOTE_SHA256` | Unset | Fetch missing objects from a [pinned snapshot](#read-only-remote-snapshots). |

## Repository selection

Online local builds normally use [worktree isolation](worktrees.md). The
first build may download dependencies again. To import eligible releases
from `~/.m2/repository`, run `cacheteria seed-pool` first, optionally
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
lifecycle can use `cacheteria exec -- <command>`.

## Shared instance

The disk store works without a daemon. Maven connects to a running instance
on Unix or launches a private `cacheteria serve` process. A shared engine
also reuses in-memory digests and shows concurrent build activity.

```sh
cacheteria start --daemon
cacheteria status
mvn clean verify
cacheteria stop
```

For live progress run `cacheteria start` in another terminal instead.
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

See the [dashboard tour](dashboard.md) for examples of the timeline, goal
details and storage browser.

Both `start` and `start --daemon` print a private **Dashboard** link.
Open the entire link. The random text after `#` is a temporary access
token that lets the page read build and cache data and, by default, queue
settings for the next build. Keep the link private; `status` shows it again.
The dashboard normally uses an available port on `127.0.0.1`.
The [Docker image](docker.md#open-the-dashboard) sets
`CACHETERIA_DOCKER_DASHBOARD_PORT=7878` to listen on all container interfaces
for port forwarding. Leave this unset on the host. **Builds** refreshes once
a second while visible.

With the current extension enabled, builds appear after Maven reads the
projects. **Follow latest** follows the newest running build, or the most
recent build if none are running. Select a build or inspect a goal to stay
on that build. The worktree label is a directory name, not a Git branch.
Click a module to search for its goals, or a bar to see its
[outcome and timing](performance.md#analyze-a-local-build). Parallel goals
can overlap. Expand **Cache opportunities** for the slowest uncached
goals and estimated goal time saved or added across the retained rows.
**Pause updates** freezes the display, not Maven.

**Reports hit** means Maven did not rerun the test goal. Expand a bypassed
goal to see why Maven ran it, for example because Docker was unavailable.
Search by reason, execution or test identifier as well as by module and goal.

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

**Settings → Observed settings** shows the selected build's top-level `enabled`, `tests`,
`checks`, `analyze`, `repo`, `daemon`, `extended`, `failsafe` and
`testcontainers` switches. `repo` reflects whether isolation was used.
Expand a goal under **Test caching** to see its cache decision
and any module or execution overrides.
The [Next build](dashboard.md#prepare-the-next-build) section copies explicit
Maven overrides only. Editing the selection never changes a build or its queue.

By default, anyone with the private link can
[queue or cancel](dashboard.md#apply-settings-without-copying) one set of
these nine switches per observed checkout. Use `start --no-live-settings`
(also with `--daemon`) for a read-only dashboard. The previous `--live-settings`
flag still works. Restart to change modes. No project files are edited.
The first matching Maven request claims the settings at startup, even if
the build later fails. Explicit
`-Dcacheteria.enabled=false` or `-Dcacheteria.daemon=false` skips the queue
entirely. Other Maven user or JVM properties override individual queued
values, which in turn precede POM, environment and automatic defaults.
`maven.repo.local` still wins. The extension logs the requested overrides;
if the exchange fails, it warns and uses the normal configuration.

**Storage** counts each stored output once, after compression where used.
It also shows metadata and indexes, shared Maven dependencies and private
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
cacheteria remote-index > index.json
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
