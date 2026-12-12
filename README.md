# Cacheteria

**Reuse Maven build steps across clean builds and Git worktrees.**

Run `mvn clean verify` in a second worktree and Cacheteria can restore compiled
classes, test reports and JARs from the first. A Java core extension checks each
eligible goal separately. A Rust engine stores the results locally, outside
`target/`, so `clean` doesn't erase them. No server is required.

[Quick start](#quick-start) | [Use in your project](#use-in-your-project) |
[Configuration](#configuration) | [GitHub Actions](#github-actions) | [Limitations](#limitations)

> **Experimental.** Use only with trusted projects and cache writers. A Surefire
> hit restores reports **without running tests**. If tests depend on a database,
> environment variables or other inputs Cacheteria can't see, results can be
> stale. Run `mvn -Dcacheteria.enabled=false clean verify` for a fresh check.

## Why Cacheteria?

- **Reuse individual steps.** In the [six-module example](#alternatives-and-initial-findings),
  a comment edit triggered one compilation. The other 23 eligible steps reused
  their outputs because the bytecode didn't change.
- **Work on two branches at once.** With [worktree isolation](#worktree-repositories),
  `mvn install` results stay in their own worktree. Worktrees share verified
  third-party releases instead of downloading a separate copy for each checkout.
- **See what happened.** Maven logs hits, misses and reasons for bypassing the
  cache. Unsupported goals still run normally.

By default, Cacheteria handles **3.x** versions of the Maven Compiler
(`compile`, `testCompile`), Surefire (`test`) and JAR (`jar`, `test-jar`)
plugins, subject to [configuration limits](#limitations).

## Quick start

Try Cacheteria on its own Maven extension. You don't need to edit a project,
install the extension in your Maven repository or start a background process.

### From source today

Use Git, Rust 1.100+ with Cargo, JDK 21 and **Maven 3.10.3**. CI also tests
the Maven 4 preview (`4.0.0-rc-7`). Check `mvn -v` first: Maven should be
running on **JDK 21**. The extension targets Java 17, but its formatter fails
on JDK 27.

No Maven artifacts are published yet; to skip the Rust build, use a
[prebuilt engine](#prebuilt-binaries) for `CACHETERIA_BIN` instead. These
commands use a POSIX shell and require read access to the repository. If you've already cloned
it, start at the repository root and skip the first two lines.

```sh
git clone https://github.com/jdubois/cacheteria.git
cd cacheteria
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml package
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
```

On Windows, set `CACHETERIA_BIN` to the absolute path of `cacheteria.exe`
using your shell's environment syntax.

### Run two clean builds

In the same shell, copy the extension JAR outside `target/` so `clean` won't
delete it. The `cached_mvn` function loads that copy, uses a temporary cache
and keeps Maven's usual local repository (`-Dcacheteria.repo=false`).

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

Look for `BUILD SUCCESS` both times. The first build runs the goals and stores
their outputs (`MISS`). The second restores them (`HIT`). For example:

```text
[cacheteria] 0 hits, 4 misses (0% hit rate), 0 files restored
[cacheteria] 4 hits, 0 misses (100% hit rate), 20 files restored
```

The file count can vary. To inspect the demo store, run
`"$CACHETERIA_BIN" --dir "$demo/cache" stats`.

## Use in your project

**For a trial**, switch to a trusted Maven project in the same shell after the
quick start. Compare two cached builds with a normal build, without editing
your POM or Maven configuration:

```sh
cached_mvn clean verify && cached_mvn clean verify
mvn clean verify
```

The function lasts only for this shell session. When you're done, you can
delete the temporary directory shown by `echo "$demo"`.

**For regular use**, return to the Cacheteria checkout and install the extension:

```sh
mvn -B -ntp -f maven-extension/pom.xml install
```

Then create `.mvn/extensions.xml` at the root of your Maven project. If it
already exists, add just the `<extension>` element inside `<extensions>`.
Keep this snapshot configuration local unless all contributors and CI jobs
install the extension before running Maven. Maven **must resolve the Java
extension at startup**, even with `-Dcacheteria.enabled=false`.

```xml
<extensions>
  <extension>
    <groupId>io.github.jdubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>0.1.0-SNAPSHOT</version>
  </extension>
</extensions>
```

Run `./mvnw clean verify` or `mvn clean verify` as usual with Java 17 or newer.
Unlike the trial, this enables [worktree repository isolation](#worktree-repositories)
by default for online local builds. To remove the extension, delete its
`<extension>` entry.

**The Rust engine is optional.** Maven doesn't download it. For caching,
download the matching [prebuilt engine](#prebuilt-binaries) or build it
[from source](#from-source-today) and keep
`CACHETERIA_BIN` set in new shells or put `cacheteria` on your `PATH`.
Maven uses a running shared instance or starts a private process. If neither
is available, it warns and proceeds without caching or repository isolation.

### Prebuilt binaries

[GitHub Releases](https://github.com/jdubois/cacheteria/releases) carry the
engine for Linux (x64, arm64; glibc 2.39+), macOS (arm64, x64) and Windows
(x64), the Maven extension JAR and POM, `COMMIT` and `SHA256SUMS`. `edge` is a
rolling prerelease of the latest `main` commit that passed CI; `v*` tags are
versioned releases. Always use the engine and the extension from the same
release: there is no cross-version protocol compatibility promise. This
replaces the Rust build and `mvn install` above:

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
(Windows). Checksums prove integrity against the release, not provenance;
releases published while the repository is public also carry GitHub build
provenance, checked with `gh attestation verify <file> --repo jdubois/cacheteria`.

### Once the extension is published to Maven Central

Replace `0.1.0-SNAPSHOT` in the XML above with the published version and
commit `.mvn/extensions.xml`. No POM or wrapper changes are needed, even in
a multi-module build. Maven will resolve the Java extension from its local
repository, downloading it from Central or a configured mirror if needed.
A first offline build without the artifact or a mirror that blocks the
download will stop Maven before the build starts.

### Not seeing hits?

- **No `[cacheteria]` output:** run without `-q`, check that the extension is
  loaded and confirm the build uses one of the supported plugin goals.
- **`MISS`:** check the reason in parentheses. Try the same command twice with
  unchanged sources, JDK, Maven properties and cache directory.
- **`cache bypassed`:** read the warning for the specific goal. For example,
  pre-existing classes can prevent compilation reuse. Try `clean verify`
  rather than `verify`.

## Configuration

| Setting | Default | Purpose |
|---|---|---|
| `-Dcacheteria.enabled=false` | enabled | Run Maven without caching or worktree repository isolation |
| `-Dcacheteria.repo=false` / `CACHETERIA_REPO=false` | [Enabled locally, disabled offline and in CI](#worktree-repositories) | Keep Maven's usual local repository while caching build steps |
| `-Dcacheteria.bin=...` / `CACHETERIA_BIN` | `cacheteria` on PATH | Engine executable |
| `-Dcacheteria.dir=...` / `CACHETERIA_DIR` | `~/.cache/cacheteria` | Shared local store |
| `-Dcacheteria.daemon=false` | true | Ignore any [shared instance](#shared-instance-foreground-or-daemon) and start a private engine |
| `-Dcacheteria.timeoutMillis=...` | `30000` | Deadline in milliseconds for each engine connection or request. A timeout disables caching for the rest of the build. |
| `-Dcacheteria.checks=true` | false | Cache selected [verification goals](#optional-goals) on clean builds |
| `-Dcacheteria.extended=true` | false | Enable [Kotlin, packaging and Failsafe profiles](#optional-goals) |
| `CACHETERIA_IMMUTABLE_M2` | unset | Absolute root of a trusted [immutable Maven repository](#immutable-maven-repositories) (engine startup only) |
| `CACHETERIA_REMOTE` and `CACHETERIA_REMOTE_SHA256` | unset | Read missing objects from a [pinned snapshot](#read-only-remote-snapshots) |
| `CACHETERIA_TRACE=1` | off | Maven dependency/input timings per lookup and engine operation timings |

Maven user properties take precedence over system properties, then environment
variables. Use separate stores for projects that don't trust each other.

### Worktree repositories

With isolation enabled, `mvn install` writes to `worktrees/<id>/m2` inside the
store, not `~/.m2/repository`. Other worktrees can't see those installs. Maven
can still read checksum-verified third-party releases from the shared `m2/`
pool. The first build may download dependencies again. To import eligible
releases from `~/.m2/repository` first, run `"$CACHETERIA_BIN" seed-pool`.

- Use `-Dcacheteria.repo=false` if you need an artifact installed in your
  usual Maven repository, either to consume it or to share it with another build.
- Offline builds (`mvn -o`) keep Maven's usual repository but can still cache
  build outputs. Use `-Dcacheteria.repo=true` if the dependencies are only
  available in a previously populated worktree repository or shared pool.
- Isolation defaults to off when `CI` or `GITHUB_ACTIONS` is set or when
  `settings.xml` points to a non-default `<localRepository>`. You can opt in
  with `-Dcacheteria.repo=true` or `CACHETERIA_REPO=true`.
- **`-Dmaven.repo.local=...` always wins**, even with `-Dcacheteria.repo=true`.

If a partial build resolves an exact reactor release version from the pool,
Cacheteria warns once per coordinate. Maven can still use that published
artifact: use `-pl ... -am` or install the matching sources in this worktree
first. The warning covers projects visible in Maven's reactor, not unrelated
standalone invocations.

External scripts that need to hold a worktree lease outside Maven's extension
lifecycle can run `"$CACHETERIA_BIN" exec -- <command>`.

### Inspect and trim the cache

```sh
"$CACHETERIA_BIN" stats
"$CACHETERIA_BIN" gc --max-size 2G
```

`gc` removes cache directories for deleted worktrees and evicts entries to fit
their stored outputs within the budget. It's **not a total disk limit**: recent unreferenced
blobs have a grace period, and indexes, the Maven pool and active worktree
repositories are separate. `clear` deletes the **entire store**, including
worktree installs. Stop all builds and any shared instance before using it.

### Optional goals

**`-Dcacheteria.checks=true`** covers Enforcer Java/Maven version requirements,
Spotless Java with UNIX line endings and only `trimTrailingWhitespace` or
`endWithNewline`, Checkstyle's bundled Sun/Google policies, and PMD 3.28.0
`check` with `skipPmdError=false` and default rules and reports. Reports and
indexes containing local paths are only reused in the same checkout. Custom
policies, Git-dependent formatting and unsupported options run normally.

**`-Dcacheteria.extended=true`** enables the experimental profiles below.
Use only with clean, deterministic, self-contained builds. Unsupported
configurations run the original goal.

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

## Shared instance (foreground or daemon)

Builds share the on-disk cache even without a daemon. By default, Maven starts
a private `cacheteria serve` process. On Unix, you can share one Rust engine
per store for live progress and in-memory reuse. It doesn't run Maven builds.

```sh
"$CACHETERIA_BIN" start --daemon    # log to <store>/run/daemon.log
"$CACHETERIA_BIN" status            # PID, uptime, clients and counters (exit 1 if not running)
mvn clean verify                   # connects automatically
"$CACHETERIA_BIN" stop              # request shutdown; wait up to 10 seconds by default
```

For live progress, run `"$CACHETERIA_BIN" start` in a separate terminal
instead of `start --daemon`. Use the same store in both terminals. Stop
the foreground instance with Ctrl-C. If no instance is reachable, Maven
falls back to a private engine. Keep the store path short: the Unix socket
path under `run/` is limited to about 100 bytes.

```text
> build #1 my-app | 18 steps | 15 hits, 3 misses | 3 clients
```

Steps count lookups so far, not how many goals remain. Concurrent builds
share the live line but get separate summaries, even with `mvn -T`:

```text
06:09:30Z build #1 my-app | 24 steps | 21 hits (87%), 3 misses, 3 saves | 42ms on hits | 0 errors
           misses: sources changed in core (2), config changed in web (1)
06:10:12Z build #2 my-app | 24 steps | 24 hits (100%), 0 misses, 0 saves | 51ms on hits | 0 errors
```

These are cache results, **not Maven's build verdict**. Hit time adds up
lookup and restore time across workers, not wall-clock time saved. The daemon
rotates `daemon.log` at 5 MiB and keeps one backup (`daemon.log.1`).

For individual `HIT`, `MISS`, `SAVE`, pool and connection events, use
`start --verbose` (also works with `--daemon`). `--status-interval N` adds an
instance-wide status line every N seconds when counters change. It defaults
to off in compact mode and 10 seconds in verbose mode; `0` disables it.

To reuse Maven's JVM independently of the Rust engine, replace `mvn` with
`mvnd` using the same extension configuration. Each new Maven request resets
connections, worktree state and counters.

## Read-only remote snapshots

For a new CI runner or worktree with an empty store, Cacheteria can fetch
only the actions, output blobs and JAR summaries it needs. Local hits still
win. This is independent of Maven dependency downloads and Maven's `-o` flag.
No remote is contacted by default. Cacheteria never uploads a snapshot.

On a trusted producer, set `CACHETERIA_DIR` to a project-specific store.
Stop builds and garbage collection, then generate the inventory:

```sh
"$CACHETERIA_BIN" remote-index > index.json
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

Start with the [example workflow](examples/github-workflow.yml) and the
[project extension configuration](#use-in-your-project). The
[setup action](.github/actions/setup-cacheteria/action.yml) exports
`CACHETERIA_BIN` and `CACHETERIA_DIR` and restores/saves build outputs.
Set `install-extension: "true"` to install the Java extension into Maven's
local repository; otherwise install it separately.

**This repository is private:** a different repository normally needs a
read-scoped token or GitHub App token to check it out. The example uses
`CACHETERIA_READ_TOKEN`; fork PRs without that secret cannot run the example
unchanged. Pin the checkout to a reviewed commit. Never give untrusted PR
code a privileged token. While the repository is private, `release` downloads
also need that token as `github-token`.

Set `release: <tag>` (for example a `v*` tag, or `edge`) to download the
prebuilt engine and extension from GitHub Releases instead of building them.
The action verifies them against the release's `SHA256SUMS` and needs `gh` on
the runner (preinstalled on GitHub-hosted runners). `edge` changes with every
successful `main` build, so pin a versioned tag for reproducible builds.

Otherwise, on GitHub-hosted runners,
an exact tool-cache hit skips the Rust build and (when requested) installs the
previously built JAR without recompiling. This cache is separate from build
outputs and Maven dependencies. It has no branch/platform fallback: the key
includes the Cacheteria checkout commit, runner OS/image and architecture, and
the Maven/JDK versions when the extension is included. Only use tools from trusted writers.
Custom engine paths, dirty or non-Git checkouts and self-hosted runners build
from source. Set `cache-tools: "false"` for custom build flags or toolchains.

Cache snapshots use OS, architecture, branch, commit and run identifiers, with
branch/platform restore fallbacks. Each run can save a new immutable snapshot.
Use [`gc --max-size`](#inspect-and-trim-the-cache) to trim cached outputs before
saving. GitHub controls repository-wide cache quotas, eviction and access.

### Immutable Maven repositories

For ephemeral CI, set `CACHETERIA_IMMUTABLE_M2` only for a **sealed** Maven
repository snapshot (or a read-only pooled release tree) whose files, remote
tracking and checksums are restored together with preserved mtimes. A first
read verifies the checksums and indexes the archive in `jar/`. Later runners
can reuse that index without reading the JAR. Do not point this at a writable
developer repository: a stale checksum on a replaced file with identical
size and mtime violates the immutability contract. Normal hashing is the default.

## Development

Read [AGENTS.md](AGENTS.md) for executable checks and correctness invariants,
[CONTRIBUTING.md](CONTRIBUTING.md) for the contribution workflow, and
[architecture](docs/architecture.md) for keys, storage and the Java/Rust protocol.

```sh
cargo test --locked --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml verify
# After building the release engine and installing the extension with mvn install:
scripts/scenarios.sh
scripts/plugin-scenarios.sh
```

The scenario runner generates six Maven modules and two git worktrees in a fresh
temporary workspace, with its own store. It checks cold/warm builds, relocation,
source and dependency changes, failed tests and concurrent writers.
Set `MVN=/absolute/path/to/mvn` to choose another Maven installation.
With `mvnd` on `PATH`, `scripts/mvnd-scenarios.sh` checks repeated builds,
failure recovery and store switching in a private Maven daemon registry.

To measure performance changes reproducibly (human inner-loop edits, `N = 1..6`
parallel AI worktrees, ephemeral CI simulation and SHA-256 output parity), run
`scripts/benchmark.py`:

```sh
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main
python3 scripts/benchmark.py --suite all --compare benchmarks/baseline.json --pdf /tmp/audit.pdf
```

The PDF report requires Chrome or Chromium. To benchmark with a warm Maven
JVM, run `MVN=mvnd python3 scripts/benchmark.py --suite synthetic`. The audit
passes store paths explicitly and disables repository redirection so cold
trials don't measure dependency downloads.

CI checks Rust 1.100.1 and the Java extension with Maven 3.10.3 on Linux,
macOS and Windows. The Linux worktree scenarios run with Maven 3.10.3 and
4.0.0-rc-7.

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
| Comment-only change in `core` source | 0/6 modules reused | 23/24 steps reused |
| Comment-only change in `core` test source | 0/6 modules reused | 23/24 steps reused |
| Concurrent worktree builds & `install` isolation | build cache supported | passed fixture |

These are exploratory fixture results, not a general performance claim.
Contributing the techniques upstream remains an alternative to maintaining a
separate implementation.

## License

[Apache License 2.0](LICENSE).
