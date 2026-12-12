# Architecture

## Execution

```text
Maven core extension (Java 17)
  -> CacheteriaEventSpy: per-worktree overlay + shared release-pool tail (`repo_open`)
  -> explicit Rule allow-list (`compile`, `testCompile`, `test`, `jar`, `test-jar`)
  -> dependency resolution + reactor-isolation guard + normalized mojo configuration
  -> JSON-lines client
       -> shared `cacheteria start` instance (one per store, Unix socket), or
       -> cacheteria serve (private Rust process per Maven invocation, fallback)
            -> fingerprints + store lookup
            -> hit: staged restore (zstd or raw CoW) + Maven publication and state replay, skip mojo
            -> miss: snapshot outputs, run mojo, save successful changes
            -> session end: checksum-verified release promotion (`repo_promote`)
```

`CacheteriaEventSpy` runs on `MavenExecutionRequest` before Maven builds its
`RepositorySystemSession` (across Maven 3.9, 3.10 and 4.0). Unless disabled
(`-Dcacheteria.repo=false`, or offline mode or `CI`/`GITHUB_ACTIONS` without explicit opt-in)
or overridden by an explicit `-Dmaven.repo.local` or custom `settings.xml`
`<localRepository>`, it points Maven's local repository at a per-worktree
overlay (`worktrees/<id>/m2`) and prepends the shared release pool (`m2/`) to
`maven.repo.local.tail` with `ignoreAvailability=false`, `file-lock`/`file-gav`
and `aether.installer.hardLink=false`. Setting user properties forwards absolute
paths into forked Surefire/Failsafe JVMs (such as `@QuarkusTest`).

`CacheteriaMojosExecutionStrategy` replaces Maven's execution strategy through
Sisu registration. Dependencies must be resolved before lookup: Maven ordinarily
resolves them lazily while running the mojo. A missing declared dependency or a
reactor coordinate resolved outside the reactor or current worktree overlay
causes an observable cache bypass rather than an incomplete or contaminated key.
Cacheteria uses Maven's `MojoExecutor` to derive collection/resolution scopes
from the whole execution plan and apply the current mojo's artifact filter.
Thus a compile-only plan need not resolve test artifacts; a verify plan still
prepares the dependencies required by later goals. Adjacent cache hits reuse
the plan's dependency context, but still evaluate configuration and fingerprint
the current classpath and files. Running any mojo discards this context.
`CACHETERIA_TRACE=1` reports Java dependency preparation and input construction
per eligible lookup, separately from the Rust engine timings.

Only Maven 3.x compiler `compile`/`testCompile`, Surefire `test`, and JAR
`jar`/`test-jar` are eligible. Other goals always run. Compilation evaluates the mojo's effective source roots,
output directory (including `multiReleaseOutput` `META-INF/versions/<release>`
overlays) and generated-sources directory, and bypasses the cache if the output
directory already contains class files or uses unsupported flags (`failOnError=false`,
non-`javac` compilers, custom executables or path-altering `compilerArgs`).
Compiler hits replay completed lifecycle phases, module-local artifact directory
bindings and generated-source-root registrations so downstream reactor modules
and packaging plugins observe the same `MavenProject` state as an uncached run.
Compiler keys include the module-relative execution status directory to invalidate
older entries. Hits restore Maven's relative `createdFiles.lst` and reconstruct
`inputFiles.lst` from module-relative `compiler_input` state using the current
checkout's absolute paths. Pre-existing execution status bypasses the cache;
classes without tracking files or inputs outside the module prevent saving.
JAR goals bypass caching if path normalization would change an evaluated
`archive` setting: the archiver can write that value literally into the manifest.
`manifestFile` is a location only; its contents are fingerprinted separately.
The `jar-metadata-v2` component retires previously normalized entries.
Surefire evaluates late `@{...}` `argLine` placeholders and bypasses when a
JaCoCo agent, offline JaCoCo instrumentation (`target/generated-classes/jacoco`),
or parameterized `-javaagent` is active, when `testFailureIgnore=true`
or `forkCount=0`, or when `additionalClasspathDependencies`, `dependenciesToScan`
or `classpathDependencyScopeExclude` are set. Maven execution errors propagate;
failed executions are never saved, and `save` re-verifies that inputs did not
mutate while the mojo ran.

## Keys and portability

A mojo identity includes project group/artifact, plugin artifact, goal and
execution ID. BLAKE3 (`cacheteria-v3`) hashes that identity and named components:

- Plugin coordinates, version, goal and resolved plugin classpath.
- Dependency preparation mode (`maven-plan-v2`).
- JVM vendor/version, OS/architecture, locale, timezone and default charset, or
  the resolved Maven JDK toolchain's `release` metadata (using `MojoExecutionScope`
  for build-context toolchains across Maven 3.9 and 4.x).
- Project version for JPMS compilations containing `module-info.java`.
- Evaluated effective mojo configuration (including `default-value` fallbacks,
  `Properties` maps, XML attributes and Surefire `@{...}` interpolation), plus
  promoted Maven user properties for Surefire. `user-properties-v3` hashes sorted
  names and values as separate JSON strings, including literal newlines. Only
  repository locations and Maven 4's `session.rootDirectory` and
  `session.topDirectory` when equal to the reactor root are relocatable here.
  In mojo configuration, known module, reactor root, Maven repository and home
  paths become boundary-checked placeholders.
- Source-root content (including `lombok.config` and Surefire filter/property
  files), plus pre-existing output resources unless `-proc:none` is set.
- Resolved `annotationProcessorPaths` artifacts when configured.
- Ordered classpath content (including Surefire `additionalClasspathElements`
  and option-free `-javaagent` JARs). JAR entries (including directory entries
  and duplicates) are sorted and hashed by name/content; archive timestamps,
  compression, unsigned `Bnd-LastModified` headers in `META-INF/MANIFEST.MF` and
  leading `#` comments in `META-INF/maven/<g>/<a>/pom.properties` do not affect
  the key. For `javac` compilations without external processor paths or
  `-Xplugin` flags and with no `Processor`/`Plugin` service descriptors on the
  classpath, `compile_only` classpath mode hashes only `.class`/`.java` entries,
  `META-INF/services/*` and `javac`-observable manifest attributes
  (`Automatic-Module-Name`, `Class-Path`, `Multi-Release`), preventing build-time
  resource timestamps from invalidating downstream compilation.

Rust memoizes file and archive hashes in-process by path and metadata stamp
(parallelizing cold file and archive hashing), shares non-racy (>2s old) digests
in memory across connections in `start`, and caches content-addressed (`jar/`)
and Unix stat-stamped (`stat/`) digests on disk across Maven invocations.
Checkout path and git branch names are not inputs; source changes still are.
This is whole-output hashing, not public-signature/ABI hashing.

Changing the meaning of keys or manifests requires explicit invalidation.
The current key namespace is prototype versioned in `engine/src/hash.rs`;
the GitHub Actions key prefix is a separate archive-level namespace.

## Store

The default is `~/.cache/cacheteria`, shared across worktrees:

| Directory | Contents |
|---|---|
| `cas/` | Sharded BLAKE3-addressed output blobs (`.zst` compressed or `.raw` archives for OS CoW) |
| `ac/` | Action manifests: identity, key, components, file metadata and replayed Maven state |
| `idx/` | Last key/components per identity, for miss explanations |
| `jar/` | Content-addressed raw-archive to normalized/compile-only digest summaries |
| `stat/` | Non-racy Unix stat-stamp fast-path index for unchanged files and archives |
| `m2/` | Shared read-only third-party release pool (flat Maven layout, dual 1.x/2.x tracking keys) |
| `worktrees/` | Per-worktree local Maven overlays (`<id>/m2`), metadata and `.locks/<id>.lock` OS leases |
| `tmp/` | Unique per-process staging files for atomic rename |

Writes and restores use temporary files and atomic rename so readers do not
observe partial files and hardlinked targets are never truncated in place.
Archive outputs (`.jar`, `.war`, `.zip`, `.tar.gz`) are stored raw so `fs::copy`
leverages OS copy-on-write (`clonefile` on macOS APFS, reflinks on Linux where
supported). Restores validate relative paths and verify all blob content hashes before
modifying destination files, removing corrupt blobs automatically. Entries
contain module-relative output paths.
For actions with at most 8 MiB of uncompressed output, the engine reads and
verifies all blobs in memory before writing any files. Larger actions run a
parallel verification preflight first and decode files as they are written,
bounding peak memory while avoiding partial restores.
Only files produced/changed since the pre-execution snapshot are saved;
outputs outside the module or symlinks fail the save rather than being silently
omitted.

At session end (`repo_promote`), when no other build holds a lease on the
worktree overlay, remote release artifacts in the overlay are staged, verified
against all present `.sha256`/`.sha1` sidecars and `_remote.repositories`
provenance (excluding `SNAPSHOT`s, reactor groupIds and locally installed
coordinates), checked against any existing pool copy to prevent silent byte
conflicts, and promoted atomically into `m2/` (read-only `0444` on Unix) with
`maven.repo.local.tail.ignoreAvailability=false`. `seed-pool` performs the same
verified import from an existing local repository.

`gc` prunes overlays of deleted/pruned Git worktrees (checked via `git worktree
list --porcelain` when no build lease is held), evicts manifests by recency to
meet the blob budget and sweeps unreferenced blobs and stale temporary files
older than a grace period. This is not a
transactional storage engine:
GC grace is best-effort protection, not a lease for arbitrary-duration builds.
Do not run `clear` while builds use the store. The shared store is a performance
optimization for trusted writers, not an isolation boundary.

## Shared instance

`cacheteria start` runs one engine per store that every Maven invocation can
share. It runs in the foreground by default, printing timestamped events
(client connect/disconnect, HIT/MISS with the changed components, SAVE, errors)
and a periodic status line. `start --daemon` re-executes `start` detached in its
own process group with stdout/stderr appended to `run/daemon.log`
(truncated at startup beyond 5 MiB). `status` and `stop` talk to the instance.

- **Single instance:** an exclusive advisory lock on `run/daemon.lock` (holding the
  pid) is taken before binding. The kernel drops it when the process dies, so a
  crash leaves no stale lock; a leftover socket file is removed under the lock.
- **Transport:** `run/daemon.sock`, a Unix domain socket (no TCP port) inside a
  mode 0700 `run/` directory. Unix only; the Java client uses
  `UnixDomainSocketAddress`. Restores write below the requested `base`, so the
  socket must stay private to the owning user.
- **Isolation:** every connection gets its own request/snapshot/key state, while
  sharing non-racy file/archive digests in memory across connections over the
  same atomic store writes. Parallel Maven `-T` threads each open their own
  Unix domain socket connection for lock-free concurrent lookups and saves.
- **Shutdown:** `stop` removes the socket (new builds fall back to `serve`) and the
  instance exits when connected clients disconnect. A killed instance makes
  connected clients log a cache failure and run Maven normally; Ctrl-C leaves a
  stale socket that the next `start` replaces. `clear` refuses while the lock
  is held.
- **Selection:** the extension connects to `<store>/run/daemon.sock` when it
  exists (`-Dcacheteria.daemon=false` disables this) and otherwise spawns `serve`.

## JSON-lines protocol

Each UTF-8 request and response occupies one line. The extension serializes calls
to one subprocess or socket connection. In `serve`, stdout carries only JSON and
diagnostics use stderr; `start` prints human-readable console output to stdout.
Requests and snapshots are scoped to that process and are not persistent handles.

| Operation | Request fields | Successful response |
|---|---|---|
| `lookup` | `id`, absolute module `base`, optional `outputs`, `components` | `hit`, `key`; `files` and `state` on hit, `changed` and `first` on miss |
| `lookup_staged` | as `lookup`, plus absolute private `stage` directory | same response, files written under `stage` rather than `base` |
| `snapshot` | absolute output `dirs` | numeric `snapshot` handle |
| `save` | `id`, `key`, `base`, `snapshot`, optional `state` | `stored` file count |
| `status` (shared instance only) | none | `running`, `pid`, `dir`, uptime and counters |
| `shutdown` (shared instance only) | none | `ok`, `clients` still connected |

Components are tagged by `kind`: `text` uses `name`/`value`, `files` uses
`name`/`paths`, and `classpath` uses `name`/`entries` (plus optional boolean
`compile_only`).
Errors return `{"error":"..."}`. The Java client logs cache failures and falls
back to Maven execution; it does not turn a failed build into success.

The extension uses only `lookup_staged`, so an older engine rejects the request
instead of writing directly to a live output directory. Each connection and
exchange has a 30-second deadline (`cacheteria.timeoutMillis`). On timeout the
client disables caching for the session, interrupts the socket operation or
terminates its private process, and lets Maven proceed. A late daemon restore
can only write to that request's private staging directory. Maven checks the
response, file count and output locations before publishing by atomic rename.

The Java reader accepts only a complete flat object matching the outstanding
operation. Lookup hits require a boolean `hit`, a 64-hex `key`, a nonnegative
`files` count and a `state` string array (even when empty). Missing, duplicate,
mistyped or unexpected fields cause bypass, not a successful restore. Protocol
expansion requires synchronized changes and cross-language coverage. There is
no independent stable protocol version yet.

## Tests

Rust unit/integration tests cover hashing and storage/protocol behavior.
`scripts/scenarios.sh` exercises the installed extension and built engine in a
six-module reactor, including multiple worktrees and concurrent writers.
CI pins Maven 3.9.9 and 4.0.0-rc-7 for these scenarios. Use the same fixture for
key/restore regressions, but do not infer general plugin compatibility from it.

The prototype has known correctness gaps documented in README.md; new cache
rules require explicit modeling and evidence, not just better hit counts.
