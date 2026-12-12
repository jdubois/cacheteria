# Cacheteria

**A shared build cache for Maven. Built in Rust, served locally.**

Cacheteria reuses individual Maven build steps across builds and git worktrees,
and isolates per-worktree local Maven repositories over a shared release pool.
A small Java core extension coordinates Maven; a Rust engine fingerprints inputs,
manages content-addressed outputs and promotes verified remote dependencies.
The store survives restarts and can be archived with GitHub Actions' cache.

> **Experimental prototype.** Only compiler `compile`, compiler `testCompile`,
> Surefire `test`, and JAR `jar`/`test-jar` are cached. Hidden inputs and plugin
> side effects are not fully modeled. Use only with trusted projects and cache
> writers, and compare against uncached builds before relying on results.
> See [limitations](#limitations).

## Why Cacheteria?

- **Per-step reuse:** a source edit that produces identical bytecode need not
  invalidate downstream compilation, tests and JAR packaging.
- **Zero-config worktree isolation:** each Git worktree automatically gets an
  isolated local Maven repository overlay (`worktrees/<id>/m2`) backed by one
  shared, checksum-verified third-party release pool (`m2/`), preventing
  cross-worktree `mvn install` collisions without duplicating dependencies.
- **Copy-on-write archives:** JAR outputs and pooled release dependencies use raw
  storage with OS CoW (`clonefile` on macOS APFS, reflinks on Linux where
  supported) and worktree-aware garbage collection.
- **Persistent and inspectable:** content-addressed files, integrity checks,
  miss explanations and size-bounded garbage collection.
- **No remote cache server:** a local process communicates with Maven over JSON
  lines, either privately (stdin/stdout) or through one shared per-machine
  instance on a Unix domain socket (no TCP port).

The optional shared instance below only serves cache and pool operations; it
does not run builds.

## Quick start

**Today:** no Maven artifact or native binary has been published yet.
Use [the source setup](#from-source-today) for the prototype.

### Once the extension is published to Maven Central

In the root of the consuming project, create `.mvn/extensions.xml` (or merge
the `<extension>` into the existing file). Replace `RELEASE_VERSION` with an
actual published version and commit the file. No POM or wrapper changes are
needed, including in a multi-module build.

```xml
<extensions>
  <extension>
    <groupId>io.github.jdubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>RELEASE_VERSION</version>
  </extension>
</extensions>
```

Contributors run `./mvnw clean verify` or `mvn clean verify` as usual with
Java 17 or newer. At startup Maven resolves the Java extension from its local
repository, downloading it from Central or a configured mirror if needed.
This is **required** even with `-Dcacheteria.enabled=false`: an offline first
build without the artifact, or a mirror that blocks it, stops Maven at startup.

The **Rust engine is optional** and Maven does not download it. For caching,
build the matching release's engine as below and put `cacheteria` on `PATH`
or set `CACHETERIA_BIN`. No daemon is required. Maven uses an existing shared
instance or starts a private process. If neither is available, the extension
warns and Maven proceeds without caching or repository isolation.

### From source today

Use Rust 1.100.1, JDK 21 and Maven 3.9.9 or 4.0.0-rc-7.
The extension targets Java 17 bytecode. Build both components from source:

```sh
git clone https://github.com/jdubois/cacheteria.git
cd cacheteria
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml install
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
```

In the Maven project you want to cache, merge this into `.mvn/extensions.xml`.
Keep this snapshot configuration local unless all contributors and CI jobs
install the extension before running Maven:

```xml
<extensions>
  <extension>
    <groupId>io.github.jdubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>0.1.0-SNAPSHOT</version>
  </extension>
</extensions>
```

```sh
"$CACHETERIA_BIN" seed-pool   # optional: one-time import of verified releases from ~/.m2/repository
mvn clean verify
mvn clean verify              # reuses eligible steps and pooled dependencies across worktrees
"$CACHETERIA_BIN" stats
"$CACHETERIA_BIN" gc --max-size 2G
```

Windows users should set `CACHETERIA_BIN` to the absolute path of `cacheteria.exe`
using their shell's environment syntax. The commands above use a POSIX shell.

### Shared instance (foreground or daemon)

By default each Maven invocation starts a private `cacheteria serve` process.
To share one engine across builds, run a single instance per store:

```sh
"$CACHETERIA_BIN" start             # foreground (default): live console output
"$CACHETERIA_BIN" start --daemon    # background: output goes to <store>/run/daemon.log
"$CACHETERIA_BIN" status            # pid, uptime, clients and counters (exit 1 if not running)
"$CACHETERIA_BIN" stop              # stop; waits for connected builds to finish
```

The foreground console prints one timestamped line per event, then a status
line every `--status-interval` seconds (default 10, `0` disables) when something
changed:

```text
06:09:18Z cacheteria 0.1.0 started (pid 4355), store /home/me/.cache/cacheteria
06:09:18Z listening on /home/me/.cache/cacheteria/run/daemon.sock
06:09:20Z client #1 connected (1 active)
06:09:21Z #1 MISS g:a:compiler:compile:default key=3f9a1c07be52 changed: sources > src/A.java (41ms)
06:09:22Z #1 SAVE g:a:compiler:compile:default 12 files stored (9ms)
06:09:30Z #1 HIT  g:a:surefire:test:default key=a07c19d2e4b8 3 files restored (2ms)
06:09:30Z status: up 12s | 1 clients | 1 hits, 1 misses (50% hit rate) | 15 files restored, 12 stored | 0 errors
```

Only one instance can run per store (the default store, or the one given by
`--dir`/`CACHETERIA_DIR`): a second `start` fails in the foreground and reports
the running pid with `--daemon`. Maven connects to a running instance
automatically and otherwise falls back to a private `serve` process, so builds
never depend on it. Stop it with Ctrl-C (foreground) or `stop`; `clear` refuses
to run while an instance is active. The socket lives in a private `run/`
directory (mode 0700) of the store, so only the owning user can connect.
The instance requires a Unix platform; the socket path is limited to about
100 bytes, so avoid very long store paths.

| Setting | Default | Purpose |
|---|---|---|
| `-Dcacheteria.enabled=false` | enabled | Run Maven without caching or worktree repository isolation |
| `-Dcacheteria.repo=false` / `CACHETERIA_REPO=false` | `true` locally, `false` offline or when `CI`/`GITHUB_ACTIONS` is set | Disable per-worktree local repository isolation and release pooling |
| `-Dcacheteria.bin=...` / `CACHETERIA_BIN` | `cacheteria` on PATH | Engine executable |
| `-Dcacheteria.dir=...` / `CACHETERIA_DIR` | `~/.cache/cacheteria` | Shared local store |
| `-Dcacheteria.daemon=false` | true | Never use a running shared instance; always start a private engine |
| `-Dcacheteria.timeoutMillis=...` | `30000` | Deadline in milliseconds for each engine connection or request. A timeout disables caching for the rest of the build. |
| `CACHETERIA_TRACE=1` | off | Maven dependency/input timings per lookup and engine operation timings |

Offline builds (`mvn -o`) keep Maven's normal local repository by default.
Output caching remains available. If dependencies are available only in a
previously populated worktree overlay or shared pool, use `-Dcacheteria.repo=true`
to select those repositories offline.

System/user Maven properties take precedence over the corresponding environment
variables. An explicit `-Dmaven.repo.local=...` always overrides redirection;
a custom `settings.xml` `<localRepository>` does so unless `cacheteria.repo=true`
is set explicitly. Note that `mvn install` under worktree
isolation writes to that worktree's private overlay rather than `~/.m2/repository`
(pass `-Dcacheteria.repo=false` to publish across unrelated local repositories).
External scripts that need to hold a worktree lease outside Maven's extension
lifecycle can run `"$CACHETERIA_BIN" exec -- <command>`. Engine startup failures
log a warning and leave Maven running uncached. Use separate stores for
unrelated trust boundaries. Stop builds using a store before running the
destructive `clear` command.

## GitHub Actions

The [setup action](.github/actions/setup-cacheteria/action.yml) exports
`CACHETERIA_BIN` and `CACHETERIA_DIR` and restores/saves the build-output store.
Set `install-extension: "true"` to also install the Java extension into Maven's
local repository; otherwise install it separately. On GitHub-hosted runners,
an exact tool-cache hit skips the Rust build and (when requested) installs the
previously built JAR without recompiling. This cache is separate from build
outputs and Maven dependencies. It has no branch/platform fallback: the key
includes the Cacheteria checkout commit, runner OS/image and architecture, and
the Maven/JDK versions when the extension is included. Only use tools from trusted writers.
Custom engine paths, dirty or non-Git checkouts and self-hosted runners build
from source. Set `cache-tools: "false"` for custom build flags or toolchains.

See the [consumer workflow](examples/github-workflow.yml). **This repository is
private:** a different repository normally needs a read-scoped token or GitHub
App token to check it out. The example uses `CACHETERIA_READ_TOKEN`; fork PRs
without that secret cannot run the example unchanged. Pin the checkout to a
reviewed commit. Never give untrusted PR code a privileged token.

Cache snapshots use OS, architecture, branch, commit and run identifiers, with
branch/platform restore fallbacks. Each run can save a new immutable snapshot.
Use `gc --max-size` to bound one snapshot; repository-wide Actions cache quotas,
eviction and access policy are controlled by GitHub, not Cacheteria.

## Development

Read [AGENTS.md](AGENTS.md) for executable checks and correctness invariants,
[CONTRIBUTING.md](CONTRIBUTING.md) for the contribution workflow, and
[architecture](docs/architecture.md) for keys, storage and the Java/Rust protocol.

```sh
cargo test --locked --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml verify
# After building the release engine and installing the extension:
scripts/scenarios.sh
```

The scenario runner generates six Maven modules and two git worktrees in a fresh
temporary workspace, with its own store. It checks cold/warm builds, relocation,
source and dependency changes, failed tests and concurrent writers.
Set `MVN=/absolute/path/to/mvn` to choose another Maven installation.

To measure performance changes reproducibly (human inner-loop edits, `N = 1..6`
parallel AI worktrees, ephemeral CI simulation and SHA-256 output parity), run
`scripts/benchmark.py`:

```sh
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main
python3 scripts/benchmark.py --suite all --compare benchmarks/baseline.json --pdf /tmp/audit.pdf
```

The original prototype passed all 15 scenarios on macOS arm64 with Maven 3.9.9,
3.9.16, 3.10.2 and 4.0.0-rc-7. Those results are not a guarantee of other Maven
versions or plugin configurations. CI checks Rust and Java on Linux, macOS and
Windows and runs scenarios on Linux with Maven 3.9.9 and 4.0.0-rc-7.

## Limitations

- **Hidden inputs:** tests may read environment variables, external files,
  databases or network state that are not in the key. Forked compiler/Surefire
  executables (`executable` / `jvm`) and annotation processors with arbitrary
  external inputs are bypassed or not modeled; standard Maven JDK toolchains and
  `annotationProcessorPaths` are fingerprinted.
- **Maven state and plugin side effects:** compiler hits replay module-local
  artifact directory and generated-source-root registrations plus completed
  lifecycle phases. Surefire runs uncached when a JaCoCo agent is active in its
  resolved `argLine` or offline JaCoCo classes exist under
  `target/generated-classes/jacoco`, when `forkCount=0` or `testFailureIgnore=true`,
  or when configured with unmodeled `-javaagent` options or
  `additionalClasspathDependencies`.
- **Pre-existing class files:** compiler goals run uncached if their effective
  output directory already contains classes (for example, classes generated by
  Kotlin or left by an incremental build), while multi-release `META-INF/versions/<N>`
  overlays remain eligible when their versioned directory is clean.
- **No ABI awareness:** method-body changes invalidate downstream compilation
  even when public signatures are unchanged.
- **Internal Maven APIs:** interception depends on `MojosExecutionStrategy` and
  `MojoExecutor`, which can change between Maven releases.
- **Not a security boundary:** stored hashes check integrity, not provenance.
  Cache archives must come from trusted writers; see [SECURITY.md](SECURITY.md).
- **Prototype protocol and distribution:** no stable cache/protocol compatibility
  promise, prebuilt native binaries, auto-download or remote cache service.

## Alternatives and initial findings

The Apache Maven Build Cache Extension already supports shared local stores and
worktree reuse. Cacheteria explores finer-grained, output-based reuse instead:

| Six-module fixture | Apache extension 1.3.0 | Cacheteria prototype |
|---|---|---|
| Warm build in another worktree | 6/6 modules reused | 24/24 steps reused |
| Comment-only change in root module | 0/6 modules reused | 23/24 steps reused |
| Test-only change in root module | 0/6 modules reused | 23/24 steps reused |
| Concurrent worktree builds & `install` isolation | build cache supported | passed fixture |

These are exploratory fixture results, not a general performance claim.
Contributing the techniques upstream remains an alternative to maintaining a
separate implementation.

## License

[Apache License 2.0](LICENSE).
