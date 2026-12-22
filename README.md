<picture>
  <source media="(prefers-color-scheme: dark)" srcset="engine/assets/cacheteria-dark.svg">
  <img align="right" src="engine/assets/cacheteria.svg" width="96" height="80" alt="">
</picture>

# Cacheteria

> [!IMPORTANT]
> **Cacheteria is retired.** We're archiving this repository for reference.
> Our work on improving Maven builds continues in [BootUI](https://github.com/jdubois/boot-ui).

**Why is my build slow? Did my change help? Did all the tests still run?**
BootUI helps you answer those questions in your own project, without
installing Cacheteria or changing your POM.

- **Maven Build** checks your configuration, points to the affected files
  and suggests fixes or performance experiments. Run `bootui maven doctor`
  before you even start the application.
- **Maven Dashboard** shows where time went across modules and goals.
  Record a build with `bootui maven observe -- ./mvnw verify`, then compare
  runs to see what got faster and what work changed.

BootUI helps you improve the build you already have. It doesn't cache
outputs or replay test results. These [Maven tools](https://github.com/jdubois/boot-ui/blob/main/docs/CLI.md#maven-builds)
were unreleased when they merged on 22 December 2026.

**[Why we're retiring Cacheteria and how to improve your Maven build with BootUI →](docs/retirement.md)**

<details>
<summary>Historical Cacheteria documentation, benchmarks and setup instructions (unmaintained)</summary>

## What Cacheteria did

Change one application without recompiling and retesting every unchanged
library. Cacheteria reuses classes, test results and JARs **by Maven goal**,
even after `clean`, on another branch or in a fresh Git worktree. For
[unchanged Java modules](docs/reference.md#module-fast-path), it can restore
those goals together in one lookup.
It runs locally, without changes to your POM.

Working in parallel? Two branches can `mvn install` different JARs under the
same version. Git separates the sources, but Maven normally shares the install
location. With [worktree isolation](docs/worktrees.md), each checkout keeps
its own installs and `target/` while sharing verified third-party releases
and matching build results.

[Quick start](#quick-start) · [Run with Docker](#install-and-run-with-docker) ·
[AI agents and git worktrees](docs/worktrees.md) · [Open the dashboard](#watch-live-builds) ·
[See benchmarks](docs/performance.md) · [FAQ](docs/faq.md)

[![BootUI Spring sample after clean package: five of eleven goals hit the cache, including both compiler goals, Surefire, JAR and Spring Boot repackaging. The expanded Surefire row shows 165 files restored.](docs/images/dashboard-bootui.png)](docs/dashboard.md)

**Read the timeline:** this BootUI `clean package` build reused all five
eligible goals in green. The other six ran normally. Expand **Reports hit**
to see how long the original tests took and what Maven restored.
[Take the dashboard tour →](docs/dashboard.md)

## When does it help?

Look for **expensive work that stays unchanged**. A multi-module build with
slow tests in a stable library is a good fit. Expensive Java compilation can
also be worth reusing, especially in a new checkout with no local classes.
You don't need worktrees: a single-module project can benefit from repeated
clean builds, but a code change can invalidate its entire test suite.

On builds without `clean`, Cacheteria [automatically checks existing Java
classes](docs/reference.md#verify-existing-java-classes-experimental) when a
compiler goal has been slow twice in a row. Fast up-to-date checks stay
with Maven. Use `-Dcacheteria.verifyCompilers=false` to opt out.

In our [Spring Boot benchmarks](docs/performance.md#spring-boot-builds),
Spring Petclinic's `clean verify` took **7.7 seconds instead of 45.5** with a
warm cache. On BootUI's Spring sample, a repeat `mvn package` took
**4.5 seconds instead of 98.5**.

[![Elapsed time with a warm cache versus uncached: Spring Petclinic was 5.9× faster with a shared engine and BootUI Spring was 22× faster with a private engine.](docs/images/spring-boot-builds.svg)](docs/performance.md#spring-boot-builds)

Both warm builds restored test reports instead of rerunning tests. BootUI
reported 403 cases, including three [declared skips](docs/reference.md#expected-skips).
The first build can be slower. Changing one test in the Spring sample
invalidated the whole suite and brought `mvn package` back to 94.4 seconds.

In a separate [BootUI CLI study](docs/performance.md#bootui-cli), a repeat `clean test`
took **7.30 seconds instead of 112.97**. Most tests belonged to the shared engine.
Two [simulated agents](docs/performance.md#working-in-parallel) editing the
CLI finished in **34 seconds instead of 178**. Changing the engine itself
saved **19 seconds** because both test suites had to run.

![BootUI CLI: 93.5% less build time and 95.7% less CPU time on repeat clean tests. Two isolated worktrees used 24.6% less disk than with separate Maven repositories.](docs/images/bootui-savings.svg)

The [disk savings](docs/storage.md#bootui-disk-usage-across-two-worktrees)
compare two isolated repositories. If you already share one, the cache
adds space.

For [Testcontainers](docs/reference.md#testcontainers), the default **Auto**
mode can reuse a passing suite when the Docker engine, local image inventory
and other inputs match. Skips prevent reuse unless
you [declare the exact test and reason](docs/reference.md#expected-skips). If Docker
is unavailable, Maven runs the tests normally and Cacheteria saves no results.
The check doesn't query registries or check live services. Use
`-Dcacheteria.testcontainers=strict` to always run tests in those modules.

## Quick start

Install a **released engine** and use it with your existing Maven installation
(Java 17+). No Rust, Docker or POM changes are needed.

### 1. Install the engine

**macOS and Linux** (Linux needs glibc 2.39+):

```sh
curl -fsSL https://github.com/jdubois/cacheteria/releases/latest/download/install.sh | sh
```

**Windows** (PowerShell):

```powershell
irm https://github.com/jdubois/cacheteria/releases/latest/download/install.ps1 | iex
```

The installer downloads the engine for your OS and CPU from
[GitHub Releases](https://github.com/jdubois/cacheteria/releases), checks its
SHA-256 against the release's `SHA256SUMS` and installs it as `cacheteria`:
in `~/.local/bin` on macOS and Linux, or in
`%LOCALAPPDATA%\Programs\cacheteria` on Windows, which it adds to your user `PATH`.
On macOS and Linux, if `~/.local/bin` isn't on your `PATH`, the installer
prints the line to add to your shell profile. Then check:

```sh
cacheteria --version
```

To install a specific release, replace `latest/download` with
`download/vX.Y.Z` in the URL, or set `CACHETERIA_VERSION=X.Y.Z`. Set
`CACHETERIA_INSTALL_DIR` to choose another directory. The binaries are
unsigned; see [prebuilt tools](docs/README.md#prebuilt-tools) for build
attestations.

<details>
<summary>Manual download (or a release without the installer)</summary>

Download `cacheteria-linux-x64`, `cacheteria-linux-arm64`,
`cacheteria-macos-x64`, `cacheteria-macos-arm64` or
`cacheteria-windows-x64.exe` from
[GitHub Releases](https://github.com/jdubois/cacheteria/releases) and
[verify its checksum](docs/README.md#prebuilt-tools). On macOS or Linux:

```sh
mkdir -p "$HOME/.local/bin"
install -m 755 "$HOME/Downloads/cacheteria-macos-arm64" "$HOME/.local/bin/cacheteria"
export PATH="$HOME/.local/bin:$PATH"
```

On Windows, rename the download to `cacheteria.exe` and put it in a directory
on your `PATH`.

</details>

The engine and the
[Maven Central extension](https://central.sonatype.com/artifact/com.julien-dubois.cacheteria/cacheteria-maven-extension)
must use the **same version**; step 2 takes care of that. For platforms
without a prebuilt engine, see [Building from source](docs/build-from-source.md).

### 2. Enable it in your project

From the Maven project root (the reactor root for a multi-module build):

```sh
cacheteria init
cacheteria doctor
```

`init` creates `.mvn/extensions.xml` with the matching version. If the
file already exists, it checks the configuration without overwriting it.
[Doctor](docs/README.md#check-your-setup) checks your setup without running
a build. If you use the Maven Wrapper, check its version with `./mvnw --version`.

With Maven 3.10 or newer (including Maven 4), use `cacheteria init --global`
to [enable it for every project](docs/README.md#enable-it-for-every-project) instead.

<details>
<summary>Manual setup for Docker, older releases or an existing extensions.xml</summary>

Replace `X.Y.Z` with the release version without the leading `v`.
If `.mvn/extensions.xml` exists, add only the `<extension>` element:

```xml
<extensions>
  <extension>
    <groupId>com.julien-dubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>X.Y.Z</version>
  </extension>
</extensions>
```

</details>

Maven downloads the extension from Maven Central at startup. `./mvnw` uses
the same configuration. Each developer and CI runner needs the matching engine.

### 3. Run two builds

```sh
mvn clean verify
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

## Install and run with Docker

The Docker image packages the **Cacheteria engine**. How you use it depends
on where you run Maven:

- **Running Maven on your laptop?** [Start the engine on your laptop](#watch-live-builds).
  The [standalone Docker dashboard](docs/docker.md#open-the-dashboard) serves
  your browser, not Maven requests. It won't show builds running on the host.
  Your tests can still use Docker.
- **Building inside Docker?** Mount the engine in the official Maven container
  as shown below, or [copy it into your Maven image](docs/docker.md#add-the-engine-to-a-maven-build-image).

[Enable the extension](#2-enable-it-in-your-project) in your project,
then pull the matching [Docker Hub image](https://hub.docker.com/r/jdubois/cacheteria/tags).
Replace `X.Y.Z` with the version in your XML. There is no `latest` tag.

```sh
IMAGE=jdubois/cacheteria:X.Y.Z
docker pull "$IMAGE"
```

The following command requires a POSIX shell and
Docker with [image mounts](https://docs.docker.com/engine/storage/image-mounts/)
and the containerd image store. From your Maven project's root, run:

```sh
mkdir -p "$HOME/.cache/cacheteria-docker"
docker run --rm --user "$(id -u):$(id -g)" \
  --mount "type=image,src=$IMAGE,dst=/opt/engine" \
  -e CACHETERIA_BIN=/opt/engine/cacheteria \
  -e HOME=/data -e MAVEN_CONFIG=/data/.m2 -e MAVEN_OPTS=-Duser.home=/data \
  -v "$PWD:$PWD" -w "$PWD" \
  -v "$HOME/.cache/cacheteria-docker:/data" \
  maven:3.10.2-eclipse-temurin-21 mvn clean verify
```

Repeat `docker run` and look for `[cacheteria] HIT`. Each container writes
`target/` in your checkout and reuses Maven downloads and cached outputs
under `/data`.

## Watch live builds

The **live dashboard** is built into the Cacheteria engine. You don't need
Docker to watch local builds. On Unix, start the shared engine on the same
machine as Maven, using the same cache directory:

```sh
cacheteria start --daemon
# Open the full Dashboard link printed above, then run:
mvn clean verify
```

The dashboard shows builds that connect to this engine after it starts.
Caching also works without the dashboard or a running daemon.

In **Builds**, search for `surefire:test` and expand the row. **Reports hit**
means Maven restored the reports instead of running the tests. Switch to
**Cache → Stored outputs** and search for the same goal to see the files
and their sizes.

![Cache view in the storefront example: a saved Surefire goal expands to show its XML and text reports. The sidebar separates build outputs, shared dependencies and private worktrees.](docs/images/dashboard-outputs.png)

Open [**Settings**](docs/dashboard.md#prepare-the-next-build) and select
**Observed settings** to see which cache switches the selected build used.
Under **Next build**, choose **Fresh tests** and **Queue for next build**
to reuse compiled classes but not test results. Run Maven as usual in that
checkout. The overrides apply once, without editing your project or
changing any running build.
To target a specific invocation instead, choose **Copy flags** and
paste them after `mvn`.

The [illustrated tour](docs/dashboard.md) also shows how to find slow
goals, follow concurrent builds and browse shared dependencies and private
installs. **Refresh** rescans the store, including earlier sessions.
If repository isolation is disabled, both Maven lists can be empty.

```sh
cacheteria status  # Show the private link again
cacheteria stop    # Discard live history, keep the cache
```

Keep the full [dashboard](docs/reference.md#live-dashboard) link private.
By default, anyone with access to the link can queue settings for the next
build. Use `start --no-live-settings` for a read-only dashboard or
`start --no-dashboard` to share an engine without one. Maven itself doesn't
start a web server.

## Analyze your build

To save a report without starting the dashboard, use
`-Dcacheteria.analyze=true`. The second quick-start build recorded one.
If you ran `clean` since then, run that build again before reading it:

```sh
mvn -Dcacheteria.analyze=true clean verify
cacheteria analyze
```

To save an HTML report (use your build directory if it is not `target/`):

```sh
cacheteria analyze target/cacheteria-analysis.json --html build.html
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
| Run Cacheteria in a container | [Docker image and Maven integration](docs/docker.md) |
| Inspect a live build or browse cached files | [Dashboard tour](docs/dashboard.md) |
| Run several AI agents without mixing their builds | [Git worktrees and isolated Maven installs](docs/worktrees.md) |
| Estimate time, CPU and disk savings | [Performance](docs/performance.md) · [Disk usage](docs/storage.md) |
| Reuse work on fresh CI runners | [GitHub Actions](docs/github-actions.md) |
| See which files Maven gets back | [Classes, reports and JARs](docs/README.md#what-files-does-cacheteria-restore) · [Technical architecture](docs/architecture.md) |

## Limitations

Use Cacheteria only with [trusted projects and cache writers](SECURITY.md).
A test hit restores reports and supported JaCoCo data **without rerunning tests**.
Use `mvn -Dcacheteria.tests=false clean verify` for fresh tests or
`mvn -Dcacheteria.enabled=false clean verify` for a fully uncached release check.

By default, Cacheteria supports Kotlin 2.x and Maven Compiler, Surefire and
JAR 3.x. It also caches selected Enforcer, Spotless, Checkstyle and PMD checks
and supports attached Shade JARs and Spring Boot's executable JARs,
including standard main JAR replacement. Quarkus and Failsafe
caching require [explicit opt-in](docs/reference.md#optional-goals).

[JaCoCo](docs/reference.md#jacoco-coverage) works with one reusable test fork
writing a fresh, module-local `.exec` file. JaCoCo's own goals still run.
Existing classes, custom toolchains and untracked test inputs can limit
reuse. See [supported configurations](docs/reference.md).

</details>

[Historical documentation](docs/README.md) · [Apache License 2.0](LICENSE)
