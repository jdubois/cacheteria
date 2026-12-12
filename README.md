# Cacheteria

**A shared build cache for Maven. Built in Rust, served locally.**

Cacheteria reuses individual Maven build steps across builds and git worktrees,
and isolates per-worktree local Maven repositories over a shared release pool.
A small Java core extension coordinates Maven; a Rust engine fingerprints inputs,
manages content-addressed outputs and promotes verified remote dependencies.
The store survives restarts and can be archived with GitHub Actions' cache.

> **Experimental prototype.** By default only compiler `compile`, compiler `testCompile`,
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
- **No server required:** a local process communicates with Maven over JSON
  lines, either privately (stdin/stdout) or through one shared per-machine
  instance on a Unix domain socket (no TCP port). A pinned remote snapshot
  can optionally supply missing entries.

The optional shared instance below only serves cache and pool operations; it
does not run builds.

## Quick start

**Today:** no Maven Central artifact has been published yet. Use
[the prebuilt binaries](#prebuilt-binaries-today) or
[the source setup](#from-source-today) for the prototype.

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
download or build the matching release's engine as below and put `cacheteria`
on `PATH` or set `CACHETERIA_BIN`. No daemon is required. Maven uses an existing shared
instance or starts a private process. If neither is available, the extension
warns and Maven proceeds without caching or repository isolation.

### Prebuilt binaries today

Use JDK 21 and Maven 3.9.9 or 4.0.0-rc-7; no Rust toolchain is needed.
[GitHub Releases](https://github.com/jdubois/cacheteria/releases)
carry the engine for Linux (x64, arm64; glibc 2.39+), macOS (arm64, x64) and
Windows (x64), the Maven extension JAR and POM, `COMMIT` and `SHA256SUMS`.
`edge` is a rolling prerelease of the latest `main` commit that passed CI;
`v*` tags are versioned releases. Always use the engine and the extension from
the same release: there is no cross-version protocol compatibility promise.

```sh
TAG=edge ASSET=cacheteria-macos-arm64   # pick your platform's asset
gh release download "$TAG" --repo jdubois/cacheteria \
  --pattern "$ASSET" --pattern 'cacheteria-maven-extension.*' --pattern SHA256SUMS
shasum -a 256 --check --ignore-missing SHA256SUMS   # or: sha256sum --check --ignore-missing
chmod +x "$ASSET"
mvn -B -ntp org.apache.maven.plugins:maven-install-plugin:3.2.0:install-file \
  -Dfile=cacheteria-maven-extension.jar -DpomFile=cacheteria-maven-extension.pom
export CACHETERIA_BIN="$PWD/$ASSET"
```

Binaries are not code-signed or notarized. Command-line downloads (`gh`, `curl`)
are not quarantined on macOS; if you downloaded with a browser, run
`xattr -d com.apple.quarantine <file>` (macOS) or accept the SmartScreen prompt
(Windows). Checksums prove integrity against the release, not provenance; releases
published while the repository is public also carry GitHub build provenance,
checked with `gh attestation verify <file> --repo jdubois/cacheteria`.

Then configure `.mvn/extensions.xml` and run Maven as shown after the source
setup below.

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

`mvnd` can also reuse Maven's JVM independently of the Rust instance. Use the
same extension configuration and replace `mvn` with `mvnd`. Each new Maven
request resets connections, worktree state and counters. With `mvnd` on PATH,
`scripts/mvnd-scenarios.sh` checks repeated builds, failure recovery and store
switching in a private Maven daemon registry.
Run `MVN=mvnd python3 scripts/benchmark.py --suite synthetic` to benchmark
with a warm Maven JVM. The audit passes store paths explicitly and disables
repository redirection so cold trials don't measure dependency downloads.

By default each Maven invocation starts a private `cacheteria serve` process.
To share one engine across builds, run a single instance per store:

```sh
"$CACHETERIA_BIN" start             # live progress in a terminal, one summary per build
"$CACHETERIA_BIN" start --verbose   # include individual operations and cache keys
"$CACHETERIA_BIN" start --daemon    # compact log in <store>/run/daemon.log
"$CACHETERIA_BIN" status            # pid, uptime, clients and counters (exit 1 if not running)
"$CACHETERIA_BIN" stop              # stop; waits for connected builds to finish
```

In a terminal, one line updates in place while Maven runs. The counts cover
cache lookups so far, not a prediction of how many steps remain:

```text
> build #1 my-app | 18 steps | 15 hits, 3 misses | 3 clients
```

When the build disconnects, the live line gives way to a summary, even for
parallel `mvn -T` builds. Misses are grouped by changed input and module;
only the three largest groups are shown. Concurrent builds share the live
line but get separate summaries. Errors appear immediately.

```text
06:09:18Z cacheteria 0.1.0 ready (pid 4355), store /home/me/.cache/cacheteria
06:09:30Z build #1 my-app | 24 steps | 21 hits (87%), 3 misses, 3 saves | 42ms on hits | 0 errors
           misses: sources changed in core (2), config changed in web (1)
06:10:12Z build #2 my-app | 24 steps | 24 hits (100%), 0 misses, 0 saves | 51ms on hits | 0 errors
```

These are cache results, **not Maven's build verdict**. Hit time adds up
lookup and restore time across workers, not wall-clock time saved. Redirected
output and `--daemon` get the same summaries without terminal controls.
The daemon rotates `daemon.log` at 5 MiB and keeps one backup (`daemon.log.1`).

For individual `HIT`, `MISS`, `SAVE`, pool and connection events, use
`--verbose` (also works with `--daemon`). `--status-interval N` adds an
instance-wide status line every N seconds when counters change. It defaults
to off in compact mode and 10 seconds in verbose mode; `0` disables it.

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
| `-Dcacheteria.checks=true` | false | Opt in to bounded verification rules on clean builds |
| `-Dcacheteria.extended=true` | false | Opt in to the additional Kotlin, packaging and Failsafe profiles below |
| `CACHETERIA_IMMUTABLE_M2` | unset | Absolute root of a trusted, immutable release snapshot (engine startup only) |
| `CACHETERIA_REMOTE` and `CACHETERIA_REMOTE_SHA256` | unset | Read missing objects from a [pinned snapshot](#read-only-remote-snapshots) |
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

If a partial build resolves an exact reactor release version from the pool,
Cacheteria warns once per coordinate. Maven can still use that published
artifact: use `-pl ... -am` or install the matching sources in this worktree
first. The warning covers projects visible in Maven's reactor, not unrelated
standalone invocations.

For ephemeral CI, set `CACHETERIA_IMMUTABLE_M2` only for a **sealed** Maven
repository snapshot (or a read-only pooled release tree) whose files, remote
tracking and checksums are restored together with preserved mtimes. A first
read verifies the checksums and indexes the archive in `jar/`. Later runners
can reuse that index without reading the JAR. Do not point this at a writable
developer repository: a stale checksum on a replaced file with identical
size and mtime violates the immutability contract. Normal hashing is the default.

`cacheteria.checks` covers Enforcer Java/Maven version requirements,
Spotless Java with UNIX line endings and built-in steps, Checkstyle's bundled
Sun/Google policies, and PMD 3.28.0 `check` with `skipPmdError=false` and
default rules and reports. These checks are **not all pure predicates**.
Reports and indexes containing local paths are only reused in the same
checkout. Custom policies, Git-dependent formatting and unsupported options
run normally. Run `scripts/plugin-scenarios.sh` after building both tools.

**Extended profiles** are experimental. Use only with clean, deterministic,
self-contained builds. Unsupported configurations run the original mojo.

- Kotlin 2.x `compile`/`test-compile`: standard outputs, non-incremental,
  no custom compiler plugins, arguments or scripts. A following javac run
  fingerprints these classes rather than assuming an empty output directory.
- Shade 3.x `shade`: attached classifier, `createDependencyReducedPom=false`,
  no minimization, transformers or extra archives. Spring Boot 3.x/4.x
  `repackage`: separate attached classifier, no custom layout or launch script.
  Neither rule replaces the main artifact.
- Quarkus 3.x `build`: explicitly pass `-Dquarkus.package.jar.type=fast-jar`
  and `-Dcacheteria.quarkusInputs=DIR`. Supply a directory covering **all**
  extra augmentation inputs, including locked deployment dependencies and
  external configuration. Don't enable this for native builds, external
  services, mutable deployment inputs or build-time side effects.
- Failsafe 3.x `integration-test`: standard reports and a packaged JAR.
  Only successful nonempty summaries qualify. `failsafe:verify` always runs.
  Do not opt in for integration tests requiring live systems or other hidden
  inputs. Quarkus and Failsafe hits are checkout-local.

## Read-only remote snapshots

For a new CI runner or worktree with an empty store, Cacheteria can fetch
only the actions, output blobs and JAR summaries it needs. Local hits still
win. This is independent of Maven dependency downloads and Maven's `-o` flag.
No remote is contacted by default. Cacheteria never uploads a snapshot.

On a trusted producer, with builds and GC stopped, generate the inventory:

```sh
cacheteria --dir "$CACHETERIA_DIR" remote-index > index.json
shasum -a 256 index.json
```

The inventory is an OCI manifest. For HTTP(S) or S3, the snapshot must expose
`index.json` and each listed object at its `org.opencontainers.image.title`
path relative to the same prefix. For OCI, use the exact manifest bytes and
the corresponding blobs, including the empty JSON config (`{}`). Publication
is a separate operator responsibility. Do not expose the whole store.

On the consumer, set these **before starting the engine**:

```sh
export CACHETERIA_REMOTE=https://cache.example.org/project/snapshot
export CACHETERIA_REMOTE_SHA256="$TRUSTED_SNAPSHOT_SHA256"
```

Alternatively use `s3://bucket/prefix` (`AWS_REGION`, default `us-east-1`;
`CACHETERIA_S3_ENDPOINT` for path-style S3-compatible storage) or
`oci://registry.example.org/team/project` without a tag. Only direct,
anonymous GETs are supported: no credentials, redirects or registry token
exchange. Use a private network or trusted gateway and prefer HTTPS. Obtain
the 64-digit lowercase hex digest independently from a **trusted writer**, not from the remote
being verified. Restart a shared engine to change snapshots. Use a separate
local store for each trust boundary: imported entries persist offline.
See [limits and failure behavior](docs/architecture.md#remote-read-through).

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

Set `release: <tag>` (for example a `v*` tag, or `edge`) to download the
prebuilt engine and extension from GitHub Releases instead of building them.
The action verifies them against the release's `SHA256SUMS` and needs `gh` on
the runner (preinstalled on GitHub-hosted runners). `edge` changes with every
successful `main` build, so pin a versioned tag for reproducible builds.

See the [consumer workflow](examples/github-workflow.yml). **This repository is
private:** a different repository normally needs a read-scoped token or GitHub
App token to check it out. The example uses `CACHETERIA_READ_TOKEN`; fork PRs
without that secret cannot run the example unchanged. Pin the checkout to a
reviewed commit. Never give untrusted PR code a privileged token. While the
repository is private, `release` downloads also need that token as `github-token`.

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
  an unmodeled Kotlin execution or left by an incremental build), while multi-release `META-INF/versions/<N>`
  overlays remain eligible when their versioned directory is clean.
- **Conservative Java ABI reuse:** plain `javac` can reuse compilation across
  method-body edits. Annotations, records, unfamiliar class attributes and
  signed archives retain full class bytes. Tests still see bytecode changes.
- **Internal Maven APIs:** interception depends on `MojosExecutionStrategy` and
  `MojoExecutor`, which can change between Maven releases.
- **Not a security boundary:** stored hashes check integrity, not provenance.
  Cache archives must come from trusted writers; see [SECURITY.md](SECURITY.md).
- **Prototype protocol and distribution:** no stable cache/protocol compatibility
  promise, Maven Central artifact, code signing, auto-update or hosted cache
  service. Prebuilt binaries are unsigned and Linux builds need glibc 2.39+;
  other platforms must build from source.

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
