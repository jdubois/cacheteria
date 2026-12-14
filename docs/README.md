<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../engine/assets/cacheteria-dark.svg">
  <img align="right" src="../engine/assets/cacheteria.svg" width="96" height="80" alt="">
</picture>

# Using Cacheteria

Start with the [quick start](../README.md#quick-start) to add Cacheteria to
an existing Maven project and try two clean builds. Below are the detailed
[installation options](#install-the-tools) and [extension configuration](#enable-the-extension).

| Task | Read |
|---|---|
| See what gets copied into `target/` | [Classes, reports and JARs](#what-files-does-cacheteria-restore) |
| Give each AI agent its own checkout and Maven installs | [Agents and Git worktrees](worktrees.md) |
| Follow builds, explain misses and browse stored files | [Dashboard tour](dashboard.md) · [Settings and limits](reference.md#live-dashboard) |
| Find slow goals, misses and bypasses | [Analyze a local build](performance.md#analyze-a-local-build) |
| Decide whether caching pays off | [Benchmark results](performance.md) · [Reproduce the benchmarks](performance.md#other-reproducible-benchmarks) |
| Inspect the store, estimate overhead or reclaim space | [Disk usage](storage.md) |
| Use a new runner for each build | [GitHub Actions](github-actions.md) |
| Check supported plugins, settings, shared processes and remote snapshots | [Configuration reference](reference.md) |
| Understand cache keys, file restoration or the Java/Rust protocol | [Architecture](architecture.md) |

## How does it work?

Maven's local repository holds dependencies. It doesn't tell Maven that a
previous checkout already compiled your sources and ran your tests. Cacheteria
stores those results separately, **per plugin goal execution**, not as a copy
of the entire build directory.

The Java extension normally starts `cacheteria serve`, a private Rust process
that answers requests over standard input and output and exits with the build.
On Unix, you can instead run a [shared engine](reference.md#shared-instance)
that listens on a local Unix socket. Both modes use the same on-disk store.

1. The Java core extension checks the goal and its configuration against
   [explicit rules](reference.md#supported-goals). If no rule applies, Maven
   runs the goal. For an eligible goal, the extension prepares dependencies
   and identifies the relevant inputs and outputs.
2. The Rust engine fingerprints inputs such as source contents, effective
   plugin settings, the JDK and the ordered classpath. A branch name or a new
   checkout path alone doesn't invalidate portable results.
3. On a **hit**, the engine verifies and stages the files. The extension
   publishes them and restores Maven state, such as generated source roots
   or an attached JAR. Maven skips just that goal.
4. On a **miss**, Maven runs the goal. Cacheteria saves new or changed outputs
   only if execution succeeded and the inputs stayed stable. Maven failures
   still fail the build.

For example, editing a comment in `core` changes the source fingerprint, so
Maven recompiles `core`. If it produces identical bytes, downstream tests
and packaging can still hit. Even a method-body change can leave enough of
the Java interface unchanged to reuse downstream compilation. **Tests use
runtime content**, not that abbreviated compiler view.

## What files does Cacheteria restore?

**Both compiled classes and packaged JARs**, but at different points in the
build. Imagine running `mvn clean package` in a second worktree. Maven deletes
that worktree's `target/` as usual. As each eligible goal comes up, a cache
hit puts real files back where the plugin would have written them:

| Goal | Typical files restored on a hit | Work skipped |
|---|---|---|
| `compiler:compile` | `target/classes/com/example/App.class`, generated sources and compiler tracking files | Compiling the main Java sources |
| `compiler:testCompile` | `target/test-classes/com/example/AppTest.class` and test compiler tracking files | Compiling the Java tests |
| `kotlin:compile` or `kotlin:test-compile` | Kotlin classes and `META-INF/*.kotlin_module` in the main or test output directory | Compiling Kotlin sources or test fixtures |
| `surefire:test` | XML and text reports in `target/surefire-reports/` and, for [supported JaCoCo configurations](reference.md#jacoco-coverage), `target/jacoco.exec` or the configured data file | Executing that test suite |
| [`failsafe:integration-test`](reference.md#optional-goals) (opt-in) | Reports and `failsafe-summary.xml` in `target/failsafe-reports/`, plus supported JaCoCo data | Running integration tests, not `failsafe:verify` |
| `jar:jar` or `jar:test-jar` | The complete archive, such as `target/app-1.0.jar` or `target/app-1.0-tests.jar` | Packaging that JAR |
| `shade:shade` or `spring-boot:repackage` | A separate JAR such as `target/app-1.0-boot.jar`, attached to the Maven project | Bundling dependencies without replacing the main JAR |

Modules with [Testcontainers dependencies](reference.md#testcontainers)
run tests without reusing or saving their results by default. Use
`-Dcacheteria.tests=false` to do this for all modules. Compilation,
including test compilation, can still hit the cache.
For mixed suites, [scope an exception](reference.md#testcontainers) to an
execution that needs no external services. Self-contained integration tests
also need the [Failsafe opt-in](reference.md#optional-goals).

Cacheteria also reuses [supported verification checks](reference.md#verification-checks)
by default. A hit restores any reports or indexes without running the check.
Use `-Dcacheteria.checks=false` to run the checks while still caching other goals.

The engine decompresses individual `.class` files and reports. It copies
a cached JAR as a whole, byte for byte, without unpacking or rebuilding it.
The extension checks the staged files, moves them into the current worktree
and tells Maven which JAR is the main or attached artifact. The files are
independent of the original worktree: editing or deleting one checkout's
`target/` doesn't change another's.

A typical Java JAR project following the [quick start](../README.md#quick-start)
can restore classes, compiler tracking files, Surefire reports and its JAR.
The extension also rebuilds the compiler's input lists with paths for the
current checkout.

These are **separate hits**. `mvn clean test` normally stops before packaging,
so it can restore classes and reports without creating a JAR. Conversely,
if you change only a manifest entry, Maven can reuse the compiled classes
and build a new JAR. `install` and `deploy` still run when requested.

**Dependency JARs are different.** A library downloaded from Maven Central
is an input, not a JAR your project built. With [worktree isolation](worktrees.md),
Maven can read verified releases directly from a shared pool instead of
keeping a copy per agent. See [how this affects disk usage](performance.md#disk-usage).

## How does this compare with module-level caching?

In an early six-module fixture, a comment-only edit to a core source or test
left 23 of 24 steps reusable. The Apache Maven Build Cache Extension 1.3.0
reused 0 of 6 modules for those edits. Both reused everything measured in an
unchanged second worktree. These are different units of reuse, not a speed
comparison. See the [real-project timings](performance.md) for elapsed time.

## Install the tools

Use the engine and extension from the **same revision**. For the latest
development changes, [build from source](#from-source). There is no stable
cross-version protocol. The extension
targets Java 17. CI uses JDK 21 with Maven 3.10.3 and also runs scenarios on
Maven 4.0.0-rc-7. The extension uses Maven internals, so other releases may
behave differently.

### Prebuilt tools

Use this option only when the same version is available on both
[GitHub Releases](https://github.com/jdubois/cacheteria/releases) and
[Maven Central](https://central.sonatype.com/artifact/com.julien-dubois.cacheteria/cacheteria-maven-extension).
No Rust toolchain is needed. Otherwise, [build from source](#from-source).
Set `VERSION` to the published version without the `v` prefix. With the
GitHub CLI and a POSIX shell, download into an empty directory **outside**
the consumer project:

```sh
: "${VERSION:?Set VERSION to a published Cacheteria version}"
ASSET=cacheteria-macos-arm64
tools="$HOME/.local/share/cacheteria/$VERSION"
mkdir -p "$tools"
gh release download "v$VERSION" --repo jdubois/cacheteria --dir "$tools" \
  --pattern "$ASSET" --pattern COMMIT --pattern SHA256SUMS &&
  (cd "$tools" && shasum -a 256 --check --ignore-missing SHA256SUMS) &&
  chmod +x "$tools/$ASSET"
export CACHETERIA_BIN="$tools/$ASSET"
```

Choose `cacheteria-linux-x64` or `cacheteria-linux-arm64` (glibc 2.39+),
`cacheteria-macos-x64` or `cacheteria-macos-arm64`, or
`cacheteria-windows-x64.exe`. On Windows use your shell's environment syntax
and the absolute `.exe` path. On Linux you can use `sha256sum --check --ignore-missing`.
Check that the engine and `COMMIT` each report `OK` before using them.
There is no need to download or locally install the extension JAR: Maven
resolves it after you [enable the extension](#enable-the-extension).

The binaries are unsigned and not notarized. Checksums verify integrity
against the release, not the identity of its publisher. Where build
attestations are published, use
`gh attestation verify "$tools/$ASSET" --repo jdubois/cacheteria`. `COMMIT` identifies
the source revision.

### Docker image

Versioned releases also publish a minimal Linux engine image for amd64 and
arm64 on Docker Hub. It contains no Maven or JDK and is not a remote cache
server. See [Docker quick start](docker.md#open-the-dashboard) to open the
dashboard, run one-off commands or copy the engine into a Maven build image.

### From source

For development, build both components from the **same revision** instead
of mixing a source build with published artifacts. From the Cacheteria
checkout, use JDK 21 for explicit Spotless checks and formatting (the pinned
formatter fails on JDK 27), and Rust 1.100+ with Cargo. The formatter is not
bound to Maven's build lifecycle, so `install` does not run it.

```sh
cargo build --locked --release --manifest-path engine/Cargo.toml
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
mvn -B -ntp -f maven-extension/pom.xml install
```

Copy the source POM's version into `.mvn/extensions.xml`.
Every developer and CI job using that configuration
must install the source-built extension first.

When available, `edge` is a rolling GitHub prerelease from successful `main`
builds, not a versioned Maven Central release. To use it without building
from source, download its engine, `cacheteria-maven-extension.jar`,
`cacheteria-maven-extension.pom` and `SHA256SUMS` together into an empty
directory, verify their checksums, and install the matching JAR and POM:

```sh
mvn -B -ntp org.apache.maven.plugins:maven-install-plugin:3.2.0:install-file \
  -Dfile=cacheteria-maven-extension.jar -DpomFile=cacheteria-maven-extension.pom
```

Set `CACHETERIA_BIN` to that engine and use the version from the downloaded
POM in the XML. Do not mix `edge` with a versioned release.

## Enable the extension

Keep `CACHETERIA_BIN` set in new shells or place the executable on `PATH` as
`cacheteria`. In the **consumer project's root**, create `.mvn/extensions.xml`
or add just the `<extension>` element to the existing `<extensions>` list:

```xml
<extensions>
  <extension>
    <groupId>com.julien-dubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>0.1.0-SNAPSHOT</version>
  </extension>
</extensions>
```

This example matches the source checkout. For prebuilt tools, replace the
version with the one you downloaded. Commit this file for project-wide
setup only after the extension is available to everyone. Maven resolves
published releases from Maven Central; each developer and CI job needs
the matching Rust engine. There is no Maven `setup` or `init` goal: resolving the JAR
alone does not create this configuration or install the engine. **Maven
resolves the extension at startup**, even when caching is disabled. A missing Java extension stops
Maven. A missing Rust engine produces a warning and Maven proceeds without
caching or repository isolation if no shared engine is available.

```sh
mvn clean verify
mvn clean verify
"$CACHETERIA_BIN" stats
```

`./mvnw` works with the same configuration. Regular online
local builds normally use a [worktree-specific repository](worktrees.md).
Use `-Dcacheteria.repo=false` to keep Maven's usual repository while caching
goals. Use `-Dcacheteria.enabled=false` to turn both features off. Remove the
XML entry to stop loading the extension entirely.

## Why am I not seeing hits?

| Symptom | What to check |
|---|---|
| No `[cacheteria]` lines | Remove `-q`. Check extension loading, the executable path, and whether your build invokes a supported goal. |
| `Live dashboard offline` | A stopped instance can leave a socket behind. Maven can still reuse cached outputs. Run `cacheteria start --daemon` where Maven runs before the next build, then open the new link. A separate [Docker dashboard](docker.md#open-the-dashboard) won't show host builds. |
| `MISS` | Read the changed inputs in parentheses. Repeat with the same source, JDK, profiles, Maven properties and store. A first lookup in an empty store should miss. |
| `cache bypassed` | Read the reason. Existing `.class` files or [JaCoCo data](reference.md#jacoco-coverage) can prevent reuse; try `clean verify`. |
| `compiler output already contains class files` after `clean` in a mixed Kotlin/Java module | Check the earlier Kotlin log for a bypass. `javac` can reuse [supported Kotlin outputs](reference.md#supported-goals) only if Cacheteria tracked them and the set of class files hasn't changed. |
| 100% hit rate but Maven is still busy | Compare `goals reused` with the total: the hit rate excludes bypassed, disabled and unsupported goals. [Analyze a local build](performance.md#analyze-a-local-build) to see where goal time goes. |
| An installed dependency disappeared | Check the worktree repository in the log. Build upstream modules with `-pl ... -am`, install in this worktree or explicitly select Maven's usual repository. |
| Results look stale | Run an uncached clean build. Check for undeclared inputs and use a separate store for each trust boundary. See [security guidance](../SECURITY.md). |

For more detail, run `CACHETERIA_TRACE=1 mvn clean verify`. Compare lookup,
restore and save costs with time spent on the goals themselves. Inspect the
default store with `"$CACHETERIA_BIN" stats`. If you set `-Dcacheteria.dir`
for a build, pass that same directory to the CLI with `--dir`.
