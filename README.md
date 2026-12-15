<picture>
  <source media="(prefers-color-scheme: dark)" srcset="engine/assets/cacheteria-dark.svg">
  <img align="right" src="engine/assets/cacheteria.svg" width="96" height="80" alt="">
</picture>

# Cacheteria

**Fast, isolated Maven builds for developers and AI coding agents.**

Change one application without recompiling and retesting every unchanged
library. Cacheteria reuses classes, test results and JARs **one Maven goal at
a time**, even after `clean`, on another branch or in a fresh Git worktree.
It runs locally, without a build server or changes to your POM.

Working in parallel? Two branches can `mvn install` different JARs under the
same version. Git separates the sources, but Maven normally shares the install
location. With [worktree isolation](docs/worktrees.md), each checkout keeps
its own installs and `target/` while sharing verified third-party releases
and matching build results.

[Try two builds](#quick-start) · [Set up worktrees](docs/worktrees.md) ·
[Open the dashboard](#watch-live-builds) · [See benchmarks](docs/performance.md)

[![Cacheteria Builds: worktrees on the left, a module timeline and the slowest Maven goals with an expanded cache miss on the right.](docs/images/dashboard-builds.png)](docs/dashboard.md)

**Read the timeline:** green bars are cache hits, orange bars are misses.
Select a bar to see why a goal ran, or open **Cache** to see the files
behind a hit. [Take the dashboard tour →](docs/dashboard.md)

## When does it help?

Look for **expensive work that stays unchanged**. A multi-module build with
slow tests in a stable library is a good fit. Expensive Java compilation can
also be worth reusing, especially in a new checkout with no local classes.
You don't need worktrees: a single-module project can benefit from repeated
clean builds, but a code change can invalidate its entire test suite.

![BootUI: 93.5% less build time and 95.7% less CPU time on repeat clean tests. Two isolated worktrees used 24.6% less disk than with separate Maven repositories.](docs/images/bootui-savings.svg)

In our [BootUI CLI study](docs/performance.md#bootui-cli), a repeat `clean test`
took **7.30 seconds instead of 112.97**. Most tests belonged to the shared engine.
Two [simulated agents](docs/performance.md#working-in-parallel) editing the
CLI finished in **34 seconds instead of 178**. Changing the engine itself
saved **19 seconds** because both test suites had to run.

Filling an empty cache was slower in all [seven benchmarks](docs/performance.md).
Even with a warm cache, Spring Petclinic took about **43 seconds either
way**: that benchmark used the previous strict Testcontainers default.

The [disk savings](docs/storage.md#bootui-disk-usage-across-two-worktrees)
compare two isolated repositories. If you already share one, the cache
adds space.

> [!NOTE]
> Cacheteria is experimental. Use it with trusted projects and cache writers.
> A test hit restores reports and any supported JaCoCo execution data
> **without rerunning tests**. To run tests against the current environment
> while reusing compiled classes, run `mvn -Dcacheteria.tests=false clean verify`.
> For a fully uncached release check, use `mvn -Dcacheteria.enabled=false clean verify`.

For [Testcontainers](docs/reference.md#testcontainers), the default **Auto**
mode checks Docker once per build. It can reuse a passing suite with no
skipped tests when the Docker fingerprint and other inputs match. If Docker
is unavailable, Maven runs the tests normally and Cacheteria saves no results.
The check doesn't track image contents or live services. Use
`-Dcacheteria.testcontainers=strict` to always run tests in those modules.

## Quick start

Add Cacheteria to an **existing Maven project**, without changing its POM.
You need Java 17+ and Maven; JDK 21 with Maven 3.10.3 is the tested combination.
Use the engine and extension from the **same revision**. The XML below
matches this checkout. For a published version, use the matching
[prebuilt engine and Maven Central extension](docs/README.md#prebuilt-tools)
instead and change the XML version to that release.

### 1. Install the tools

For the current development version, use Git, Rust 1.100+ with Cargo,
Maven and JDK 21. In a POSIX shell, build both tools once:

```sh
git clone https://github.com/jdubois/cacheteria.git
cd cacheteria
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml install
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
```

Keep `CACHETERIA_BIN` set in new shells, or put the binary on `PATH` as
`cacheteria`. Switch to the Maven project you want to build.

### 2. Enable it in your project

In your project's root (the reactor root for a multi-module build), create
`.mvn/extensions.xml`. If it already exists, add only the `<extension>`
element to its existing `<extensions>` list:

```xml
<extensions>
  <extension>
    <groupId>com.julien-dubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>0.1.0-SNAPSHOT</version>
  </extension>
</extensions>
```

Maven loads the extension at startup. `./mvnw` uses the same configuration.
Before committing this file, make sure every developer and CI runner has
both the matching engine and the locally installed snapshot, or use a
version published on Maven Central.

There is **no Maven `setup` or `init` goal** today. Downloading the Maven
artifact alone does not enable a core extension or install the Rust engine.
Once the binary and XML are in place, the build is the usual one-line command:

```sh
mvn clean verify
```

### 3. Repeat the build

```sh
mvn -Dcacheteria.analyze=true clean verify
```

Look for `BUILD SUCCESS` both times. Eligible goals save results on the
first run (`MISS`) and restore them on the second (`HIT`). For example:

```text
[cacheteria] 0 hits, 4 misses (0% hit rate), 0 files restored, 3 unsupported, 0 of 7 goals reused
[cacheteria] 4 hits, 0 misses (100% hit rate), 33 files restored, 3 unsupported, 4 of 7 goals reused
```

Your counts depend on the project and its [supported goals](docs/reference.md#supported-goals);
unsupported goals still run normally. The hit rate counts only hits and
misses. The final fraction includes all goals Maven ran or reused, including
`clean` and resource processing.

Regular online local builds also use a
[worktree-specific Maven repository](docs/worktrees.md). To keep Maven's
usual repository while caching build outputs, add `-Dcacheteria.repo=false`.

## Watch live builds

Want to try the dashboard with just Docker? [Build and run the engine image](docs/docker.md#open-the-dashboard).
The published port serves the browser, not Maven. If you run `mvn` on
your laptop, start Cacheteria there too. Your tests can still use Docker.

On Unix, `cacheteria start` and `cacheteria start --daemon` include a
**live dashboard**. Start the shared instance before your next build:

```sh
"$CACHETERIA_BIN" start --daemon
# Open the printed Dashboard link, then run:
mvn clean verify
```

In **Builds**, search for `surefire:test` and expand the row. **Reports hit**
means Maven restored the reports instead of running the tests. Switch to
**Cache → Stored outputs** and search for the same goal to see the files
and their sizes.

![Cache view in the storefront example: a saved Surefire goal expands to show its XML and text reports. The sidebar separates build outputs, shared dependencies and private worktrees.](docs/images/dashboard-outputs.png)

Open [**Settings**](docs/dashboard.md#prepare-the-next-build) to see
which cache switches the selected build used.
Choose **Fresh tests** and **Apply to next build** to reuse compiled classes
but not test results. Run Maven as usual in that checkout. The overrides
apply once, without editing your project or changing any running build.
To target a specific invocation instead, choose **Copy Maven flags** and
paste them after `mvn`.

The [illustrated tour](docs/dashboard.md) also shows how to find slow
goals, follow concurrent builds and browse shared dependencies and private
installs. **Refresh** rescans the store, including earlier sessions.
If repository isolation is disabled, both Maven lists can be empty.

```sh
"$CACHETERIA_BIN" status  # Show the private link again
"$CACHETERIA_BIN" stop    # Discard live history, keep the cache
```

Keep the full [dashboard](docs/reference.md#live-dashboard) link private.
By default, anyone with access to the link can queue settings for the next
build. Use `start --no-live-settings` for a read-only dashboard or
`start --no-dashboard` to share an engine without one. Maven itself doesn't
start a web server.

## Analyze your build

For a report you can keep after the shared instance stops, use
`-Dcacheteria.analyze=true`. The second quick-start build recorded one.
If you ran `clean` since then, run that build again before reading it:

```sh
mvn -Dcacheteria.analyze=true clean verify
"$CACHETERIA_BIN" analyze
```

To save an HTML report (use your build directory if it is not `target/`):

```sh
"$CACHETERIA_BIN" analyze target/cacheteria-analysis.json --html build.html
```

Start with **Cache opportunities** in the report or dashboard. It shows
the slowest goals Maven still ran and what to check, such as duplicate
test bindings inherited from a parent POM. The estimate compares earlier
goal executions with the cost of restoring them. [Compare elapsed times](docs/performance.md#analyze-a-local-build)
with plain Maven to measure end-to-end savings.

## Where to go next

| I want to… | Guide |
|---|---|
| Use Cacheteria with `mvn` or `./mvnw` | [Installation, prebuilt tools and troubleshooting](docs/README.md) |
| Try the dashboard in Docker or build a Maven image | [Docker quick start](docs/docker.md) |
| Inspect a live build or browse cached files | [Dashboard tour](docs/dashboard.md) |
| Run several AI agents without mixing their builds | [Git worktrees and isolated Maven installs](docs/worktrees.md) |
| Estimate time, CPU and disk savings | [Performance](docs/performance.md) · [Disk usage](docs/storage.md) |
| Reuse work on fresh CI runners | [GitHub Actions](docs/github-actions.md) |
| See which files Maven gets back | [Classes, reports and JARs](docs/README.md#what-files-does-cacheteria-restore) · [Technical architecture](docs/architecture.md) |

## Limitations

By default, Cacheteria supports Kotlin 2.x and Maven Compiler, Surefire and
JAR 3.x. It also caches selected Enforcer, Spotless, Checkstyle and PMD checks
and separate JARs attached by Shade or Spring Boot. Quarkus and Failsafe
caching require [explicit opt-in](docs/reference.md#optional-goals).

[JaCoCo](docs/reference.md#jacoco-coverage) works with one reusable test fork
writing a fresh, module-local `.exec` file. JaCoCo's own goals still run.
Existing classes, custom toolchains and untracked test inputs can limit
reuse. See [supported configurations](docs/reference.md) and the
[trust model](SECURITY.md).

[Contributing](CONTRIBUTING.md) · [Apache License 2.0](LICENSE)
