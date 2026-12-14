# Cacheteria

**Get faster Maven builds, even after `clean` or in a fresh Git worktree.**

![BootUI: 77.6% less build time and 85.1% less CPU time on repeat clean tests. Two isolated worktrees used 30.7% less disk than with separate Maven repositories.](docs/images/bootui-savings.svg)

In our [BootUI benchmark](docs/performance.md), a repeat `clean test` saved
**88 seconds** by reusing compiled classes and test reports. In a separate
[disk comparison](docs/storage.md#bootui-disk-usage-across-two-worktrees),
two worktrees saved **166 MiB** by sharing dependencies rather than keeping
two full Maven repositories. If you already share one repository, the build
cache takes extra space.

Savings depend on the project. Cacheteria helps most in **multi-module
builds with slow tests**, when you edit some modules and rebuild in `clean`
trees, fresh Git worktrees or new CI runners. It helps little for a
single-module project you keep editing, or when a coverage agent such as
JaCoCo forces tests to run. On [Spring Petclinic](docs/performance.md#spring-petclinic-a-neutral-second-benchmark),
which is both, a repeat `clean test` saved only **2%**.
[When does Cacheteria help?](docs/performance.md#when-does-cacheteria-help)

![Repeat clean test savings versus plain Maven. BootUI: 77.6% build time and 85.1% CPU time. Spring Petclinic as shipped: 2.2% and 6.1%. Petclinic with JaCoCo skipped: 87.9% and 66.9%.](docs/images/bootui-vs-petclinic.svg)

Cacheteria reuses classes, test reports and JARs one Maven goal at a time.
Edit your application and Maven can rerun its tests while reusing results
for unchanged libraries. In our [two-agent simulation](docs/performance.md#working-in-parallel),
both builds finished in **44 seconds instead of 141**.

The Java extension starts a local Rust process for each build, or connects to
an [optional shared instance](docs/reference.md#shared-instance) on Unix.
The cache lives outside `target/`, and each worktree can keep its own
`mvn install` results. There's no POM change or separate service to set up.

> [!NOTE]
> Cacheteria is experimental. Use it with trusted projects and cache writers.
> A Surefire hit restores reports **without rerunning tests**. For a fresh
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
uses a temporary store and leaves Maven's usual repository in place.

```sh
demo=$(mktemp -d)
cp maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar "$demo/extension.jar"
cached_mvn() {
  mvn -Dmaven.ext.class.path="$demo/extension.jar" \
    -Dcacheteria.dir="$demo/cache" -Dcacheteria.repo=false "$@"
}

cached_mvn -f maven-extension/pom.xml clean verify &&
  cached_mvn -f maven-extension/pom.xml clean verify
```

Look for `BUILD SUCCESS` both times. The first run saves results (`MISS`);
the second restores them (`HIT`). The file count can vary:

```text
[cacheteria] 0 hits, 4 misses (0% hit rate), 0 files restored
[cacheteria] 4 hits, 0 misses (100% hit rate), 22 files restored
```

In the same shell, switch to a trusted project and try `cached_mvn clean verify`
twice. Compare with plain `mvn clean verify`. No installation or configuration
files are needed.

## Where to go next

| I want to… | Guide |
|---|---|
| Use Cacheteria with `mvn` or `./mvnw` | [Installation, prebuilt tools and troubleshooting](docs/README.md) |
| Run several AI agents without mixing their builds | [Git worktrees and isolated Maven installs](docs/worktrees.md) |
| Estimate time, CPU and disk savings | [Performance](docs/performance.md) · [Spring Petclinic](docs/performance.md#spring-petclinic-a-neutral-second-benchmark) · [Disk usage](docs/storage.md) |
| Reuse work on fresh CI runners | [GitHub Actions](docs/github-actions.md) |
| See which files Maven gets back | [Classes, reports and JARs](docs/README.md#what-files-does-cacheteria-restore) · [Technical architecture](docs/architecture.md) |

## Limitations

Cacheteria supports **3.x** versions of Maven Compiler (`compile`, `testCompile`),
Surefire (`test`) and JAR (`jar`, `test-jar`) by default. Maven runs other
goals normally. Existing classes, coverage agents and custom toolchains can
prevent reuse. See [supported goals and settings](docs/reference.md) and
the [trust model](SECURITY.md).

[Contributing](CONTRIBUTING.md) · [Apache License 2.0](LICENSE)
