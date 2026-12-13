# Cacheteria

**Reuse Maven build outputs across clean builds and Git worktrees.** Change a
CLI command, for example, and Maven can rerun the CLI tests without recompiling
the unchanged engine or rerunning its test suite.

Cacheteria works one Maven goal at a time. A Java extension asks a local Rust
engine for matching classes, test reports or JARs. The store lives outside
`target/`, so it survives `clean`. You don't need a server or a POM change.

On [BootUI's CLI and its dependencies](docs/performance.md), an unchanged
`clean test` took **25.46 s instead of 113.60 s** with a warm cache. A change
to the engine saved only 3 s, and filling the cache took longer than plain
Maven. The biggest gains come from reusing expensive work.

> [!WARNING]
> Cacheteria is experimental. Use only with trusted projects and cache writers.
> A Surefire hit restores reports **without running tests**. If tests depend on
> a database, environment variables or other hidden inputs, results can be stale.
> Run `mvn -Dcacheteria.enabled=false clean verify` for fresh verification.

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
| Estimate the time and disk trade-offs | [BootUI measurements](docs/performance.md) · [Disk usage](docs/storage.md) |
| Reuse work on fresh CI runners | [GitHub Actions](docs/github-actions.md) |
| Understand a hit or miss | [How it works](docs/README.md#how-does-it-work) · [Technical architecture](docs/architecture.md) |

## Limitations

By default, only **3.x** versions of Maven Compiler (`compile`, `testCompile`),
Surefire (`test`) and JAR (`jar`, `test-jar`) are eligible. Unsupported goals
and configurations run normally. Existing classes, coverage agents and custom
toolchains can prevent reuse. See [supported goals and settings](docs/reference.md)
and the [trust model](SECURITY.md) before relying on cached outputs.

[Contributing](CONTRIBUTING.md) · [Apache License 2.0](LICENSE)
