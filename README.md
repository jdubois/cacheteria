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
[Analyze your build](#analyze-your-build)

## When does it help?

Look for **expensive work that stays unchanged**. A multi-module build with
slow tests in a stable library is a good fit. Expensive Java compilation can
also be worth reusing, especially in a new checkout with no local classes.
You don't need worktrees: a single-module project can benefit from repeated
clean builds, but a code change can invalidate its entire test suite.

![BootUI: 77.6% less build time and 85.1% less CPU time on repeat clean tests. Two isolated worktrees used 30.7% less disk than with separate Maven repositories.](docs/images/bootui-savings.svg)

In our [BootUI CLI benchmark](docs/performance.md), a repeat `clean test`
took **25 seconds instead of 114**. Most tests belonged to the shared engine.
Two [simulated agents](docs/performance.md#working-in-parallel) editing the
CLI finished in **44 seconds instead of 141**. Changing the engine itself
saved just **3 seconds** because both test suites had to run.

The first build can be slower. If most time goes to startup, unsupported
plugins or tests you always need to run, plain Maven may be faster. The
[disk savings](docs/storage.md#bootui-disk-usage-across-two-worktrees) compare
two isolated repositories. If you already share one, the cache adds space.

> [!NOTE]
> Cacheteria is experimental. Use it with trusted projects and cache writers.
> A test hit restores reports and any supported JaCoCo execution data
> **without rerunning tests**. For a fresh
> check, especially when tests rely on external services or environment
> variables, run `mvn -Dcacheteria.enabled=false clean verify`.

## Quick start

Try two clean builds of Cacheteria's own Maven extension. Use a POSIX shell,
Git, Rust 1.100+ with Cargo, Maven 3.10.3 and JDK 21. Check `mvn -v` first:
the extension's formatter needs a compatible JDK. Already cloned? Start at
the repository root and skip the first two lines.

```sh
git clone https://github.com/jdubois/cacheteria.git
cd cacheteria
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml package
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
```

Keep the extension outside `target/` so `clean` won't delete it. This trial
uses a temporary store and **turns off repository isolation**. Don't use the
trial function for concurrent installs.

```sh
demo=$(mktemp -d)
cp maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar "$demo/extension.jar"
cached_mvn() {
  mvn -Dmaven.ext.class.path="$demo/extension.jar" \
    -Dcacheteria.dir="$demo/cache" -Dcacheteria.repo=false "$@"
}

cached_mvn -f maven-extension/pom.xml clean verify &&
  cached_mvn -f maven-extension/pom.xml -Dcacheteria.analyze=true clean verify
```

Look for `BUILD SUCCESS` both times. The first run saves results (`MISS`);
the second restores them (`HIT`). The file count can vary:

```text
[cacheteria] 0 hits, 4 misses (0% hit rate), 0 files restored
[cacheteria] 4 hits, 0 misses (100% hit rate), 28 files restored
```

## Analyze your build

The second trial build recorded a local report. Read it in the terminal and
optionally export a self-contained HTML page:

```sh
"$CACHETERIA_BIN" analyze maven-extension/target/cacheteria-analysis.json --html "$demo/build.html"
```

In the same shell, switch to a trusted Maven project and run this twice:

```sh
cached_mvn -Dcacheteria.analyze=true clean verify
"$CACHETERIA_BIN" analyze
```

Start with the slowest goals. Did an expensive `surefire:test` turn into a
hit, or did most of the time go to goals Maven still runs? The report shows
durations, changed inputs and bypass reasons. [Compare elapsed times](docs/performance.md#analyze-a-local-build)
with plain Maven to measure savings. A hit rate alone can't tell you.

## Where to go next

| I want to… | Guide |
|---|---|
| Use Cacheteria with `mvn` or `./mvnw` | [Installation, prebuilt tools and troubleshooting](docs/README.md) |
| Run several AI agents without mixing their builds | [Git worktrees and isolated Maven installs](docs/worktrees.md) |
| Estimate time, CPU and disk savings | [Performance](docs/performance.md) · [Disk usage](docs/storage.md) |
| Reuse work on fresh CI runners | [GitHub Actions](docs/github-actions.md) |
| See which files Maven gets back | [Classes, reports and JARs](docs/README.md#what-files-does-cacheteria-restore) · [Technical architecture](docs/architecture.md) |

## Limitations

Cacheteria supports **3.x** versions of Maven Compiler (`compile`, `testCompile`),
Surefire (`test`) and JAR (`jar`, `test-jar`) by default. Other goals run
normally unless you enable an [optional rule](docs/reference.md#optional-goals).
[JaCoCo](docs/reference.md#jacoco-coverage) works with one reusable test fork
writing a fresh, module-local `.exec` file. JaCoCo's own goals still run.
Existing classes, custom toolchains and untracked test inputs can limit
reuse. See [supported configurations](docs/reference.md) and the
[trust model](SECURITY.md).

[Contributing](CONTRIBUTING.md) · [Apache License 2.0](LICENSE)
