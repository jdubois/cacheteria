# Architecture

[User guide](README.md) · [Supported goals](reference.md#supported-goals) ·
[Keys](#keys-and-portability) · [Store](#store) · [Protocol](#json-lines-protocol)

## Execution

```text
Maven core extension (Java 17)
  -> CacheteriaEventSpy: per-worktree overlay + shared release-pool tail (`repo_open`)
  -> explicit Rule allow-list (default goals plus opt-in profiles)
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
`RepositorySystemSession` (on Maven 3.10 and 4.0). Repository isolation defaults
to off in offline mode, when `CI` or `GITHUB_ACTIONS` is set, or with a custom
`settings.xml` `<localRepository>`. `-Dcacheteria.repo` or `CACHETERIA_REPO`
can override the default, but an explicit `-Dmaven.repo.local` always wins.
With isolation enabled, it points Maven's local repository at a per-worktree
overlay (`worktrees/<id>/m2`) and prepends the shared release pool (`m2/`) to
`maven.repo.local.tail` with `ignoreAvailability=false`, `file-lock`/`file-gav`
and `aether.installer.hardLink=false`. Setting user properties forwards absolute
paths into forked Surefire/Failsafe JVMs (such as `@QuarkusTest`).
The extension replaces the request's local repository while retaining its layout
and policies. `ResolverFiles` uses Resolver 2's path accessors on Maven 3.10
and 4, retaining the file accessors only for Maven 3.9's Resolver 1.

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
the current classpath and files. Running a mojo discards this context except
for the Maven Resources Plugin. Before lookup, the extension asks Maven to
load the plugin realm so the first execution also fingerprints the resolved
plugin artifacts. An empty or incomplete plugin classpath causes a bypass.
`CACHETERIA_TRACE=1` reports Java dependency preparation and input construction
per eligible lookup and publication time per hit, separately from the Rust
engine timings. The Maven summary counts all intercepted goals, even without
analysis enabled. The hit rate uses only hits and misses; the reuse fraction
also includes unsupported, disabled, bypassed and failed executions in its total.

Default rules cover Java and Kotlin compilation, Surefire tests, JAR packaging,
Felix manifest generation, ModiTect module descriptors, attached Shade JARs,
Spring Boot repackaging and selected verification
checks. `-Dcacheteria.extended=true` enables Quarkus and Failsafe.
An explicit `cacheteria.failsafe` setting overrides that default for
Failsafe alone.
`-Dcacheteria.tests=false` routes Surefire `test` and Failsafe `integration-test`
directly to Maven before cache lookup, even when extended rules are on.
It does not disable Java or Kotlin test compilation caching.
After dependency resolution, the extension checks for `org.testcontainers`
artifacts, including transitive dependencies. In `auto` (default), the first
eligible match runs `docker info --format` with a two-second deadline. All
reactor workers share the result on the Maven request, including failure.
An unavailable or indeterminate engine bypasses lookup and save. `strict`
always bypasses and `off` uses ordinary test caching, both without probing. The
[scoped form](reference.md#testcontainers) matches both plugin and execution ID.

Auto validates `TEST-*.xml` before save and again in staging before publishing
a hit. It requires at least one executed test, consistent test counts, no
unexpected skips, errors, failures or flakes, and a successful Failsafe
summary with matching completed and skipped counts. Each reported skip
must consume a distinct [declaration](reference.md#expected-skips) matching
both its test identifier and reason. On non-clean runs, an unchanged XML modification time prevents
stale evidence from qualifying a save. A rejected result leaves Maven's
verdict intact. These checks apply to the entire execution, including JaCoCo.

Java compilation evaluates the mojo's effective source roots,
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
checkout's absolute paths. For declared sibling roots under the Maven root,
`compiler-siblings-v1` keys ordered checkout-relative root names alongside
the existing ordered source content. `compiler_sibling` state stores an
input relative to the Maven root. Java checks that it exists under a current
declared sibling before staged publication. Root checks and ancestor
`lombok.config` discovery use canonical paths. Compiler tracking keeps Maven's
literal module path and declared sibling root, including `../` when present,
because Maven compares filenames without canonicalizing them. The record
is never an output. Inputs
outside the checkout or missing compiler tracking files prevent reuse.

For an existing javac status directory, `cacheteria.verifyCompilers=auto`
(default) decides whether to attempt a read-only `verify_outputs` lookup.
Two successive successful Maven executions of at least one second qualify
that compiler goal. The faster of the two durations is the initial estimate.
Successful verification keeps the estimate unchanged unless it costs at
least as much as Maven, in which case learning resets. A natural fallback
refreshes the estimate with Maven time alone, excluding the failed lookup.
A sub-second Maven execution resets learning. There is no periodic sampling
build, and neither clean runs nor failures contribute timings.

`run/compiler-timings-v1/` holds an advisory count and duration per hashed
checkout module path, mojo identity and plugin version. Atomic replacement
allows concurrent observations; the last writer wins. Timings are not key
material or evidence of correctness. Invalid history falls back to Maven.
Explicit `true` and `false` force or disable the attempt without updating
history. Benchmark read-only mode suppresses automatic learning and selection.

When verification is selected, `createdFiles.lst`
only proposes the set of class outputs to omit from the input fingerprint.
All other existing files, including Kotlin classes, remain keyed. The
clean manifest must contain exactly the proposed classes and the creation
list, with no duplicates. Rust checks regular files, rejects symlinks and
compares size, Unix executability and freshly computed BLAKE3 digests in
parallel. This needs no restore stage or output blobs, even when the
manifest comes from a pinned read-only remote. Reconstructed
input names must match `inputFiles.lst`. A hit replays Maven state without
publishing files or rewriting the input list. A mismatch, extra generated
files or an unavailable clean result runs Maven without saving. This path
uses existing clean keys and never promotes incremental outputs to clean ones.

JAR goals bypass caching if path normalization would change an evaluated
`archive` setting: the archiver can write that value literally into the manifest.
`manifestFile` is a location only; its contents are fingerprinted separately.
The `jar-metadata-v2` component retires previously normalized entries.
Surefire evaluates late `@{...}` `argLine` placeholders and bypasses when
offline JaCoCo instrumentation (`target/generated-classes/jacoco`)
or an unsupported `-javaagent` is active, when the fork uses an `@argfile`
whose contents are not tracked, when `testFailureIgnore=true`
or `forkCount=0`, or when `additionalClasspathDependencies`, `dependenciesToScan`
or `classpathDependencyScopeExclude` are set. Maven execution errors propagate;
failed executions are never saved, and `save` re-verifies that inputs did not
mutate while the mojo ran.

Before the first test lookup, the extension compares canonical report,
Failsafe summary and JaCoCo paths across the module's execution plan.
It tracks agent property assignments in plan order because
`prepare-agent-integration` can replace the unit test `argLine`. Equal or
nested outputs prevent conflicting restores. Failsafe with `skipITs` writes
no test outputs. With Failsafe caching off, Maven can append fresh integration
coverage to restored unit data without restoring a second coverage file.
If separation cannot be established, the test plan runs uncached.
This leaves duplicate detection to the plugin:
a hit cannot replay its in-memory record of executions already run.

For [supported JaCoCo configurations](reference.md#jacoco-coverage), Surefire
and opt-in Failsafe add a `jacoco-v1` component with the module-relative
destination and agent options. An `ordered` component hashes the raw agent
JAR, independently of classpath normalization. The reports directory and
the exact `.exec` file must both be absent before lookup, so a changed-file
snapshot captures the whole result. The extension checks the execution
data's file type, size and header before saving and again in staging before
publication. This is not a full coverage parser. JaCoCo goals run normally.

Opt-in [numbered Surefire coverage](reference.md#jacoco-coverage) uses
`jacoco-forks-v1` instead. Its key includes the destination template, options,
fork count and number of possible reactor-wide slots. The ordered agent
component includes the optional Mockito agent. Only a single Surefire test
execution with no competing test executions qualifies. Each possible
numbered path is declared individually, never the whole build directory.
The extension rejects pre-existing data, unexpected names and incomplete
fork sets. Maven still merges the original per-fork files and runs its checks.

Plain JAR and test-JAR keys (`jar-v2`) use the packaged directory, POM,
manifest and project metadata, not unrelated dependency files. Class-Path,
extension-list and index generation retain runtime coordinates and files.
Maven's own dependency preparation still runs for the complete plan.

### Module fast path

Like Apache's [Maven Build Cache strategy](https://github.com/apache/maven-build-cache-extension/blob/maven-build-cache-extension-1.3.0/src/main/java/org/apache/maven/buildcache/BuildCacheMojosExecutionStrategy.java),
Cacheteria lets Maven clean first and checks the requested lifecycle plan
before restoring a module. Unlike a module-only cache, it indexes a sequence
of successful goal actions rather than storing another set of outputs.
`ModuleCache` groups the default Java JAR segment: resources, compile,
test resources, test compile, Surefire and optionally JAR. An initial
Checkstyle check and a final ModiTect rewrite are handled independently,
including their normal Maven fallbacks. Interleaved custom goals such as
Felix manifest generation keep the plan on individual lookups. The
optimization targets three or four lookups and repeated reads of newly
restored classes, not Maven startup.

After main resources run, Java prepares the ordinary requests with the same
dependency, plugin, configuration and policy checks. The JAR's classes
directory can still be absent at this point. The `cacheteria-module-v1` key
hashes the ordered goal identities, inputs, module-relative outputs and
producer edges. External classpaths use full runtime hashes. Only an exact
leading match for the specified producer outputs is replaced by an edge:
main classes for test compilation and packaging, test then main classes for
Surefire. Main resource paths and bytes remain inputs. Test resources still
run between the two compilations; an unexpected test output abandons the
remaining staged hits.

On a miss, the ordinary goal loop runs. Only after all members were
successfully restored or stored does Java request indexing. Rust requires
the actual requests to agree with the plan, rechecks external inputs and
compares intermediate files with the compiler manifests and pre-existing
resources. The local `idx/*.module` index (sharded by identity) pins one
sequence of action keys and manifest digests per module and plan length.
Concurrent replacement, eviction or a missing blob costs a miss, not a
partial module hit. No new CAS objects, remote dependencies or changes to
individual action keys are needed.

On a hit Rust verifies and stages the entire group in one batch. Java
validates each member before publishing any files, then publishes each at
its original lifecycle position and replays its state and events. Per-goal
counts and original execution times are preserved; the first goal bears the
shared lookup time. Speculative misses are not additional goal misses.

## Local analysis

With `-Dcacheteria.analyze=true`, the extension records each intercepted
goal in a per-session concurrent queue, including normal Maven execution
and failures. At session end it atomically replaces `cacheteria-analysis.json`
in the top-level project's build directory. An I/O failure logs a warning
without changing Maven's verdict. The report file is independent of the
[live event stream](#dashboard-events).

`cacheteria analyze` reads the JSON file directly. Version 1 contains
`elapsed_ns`, `failed` and a `goals` array. Each row has `module`, `goal`,
`execution`, `outcome`, `reason`, `duration_ns` and `stored_execution_ns`.
Only a successful save contributes the measured Maven execution time to
the last field. Hits can also carry `original_execution_ns` from the saved
manifest. The CLI, HTML and dashboard derive advice from the outcome, goal
and reason, and estimate the net cost of timed hits separately from stored
work. See [timing semantics](performance.md#analyze-a-local-build).

Optional `module_path`, `plugin` and `plugin_version` fields disambiguate
execution identities. With `CACHETERIA_CAPTURE_INPUTS=1` and recording enabled,
the local report also includes `inputs` (alternating labels and digests),
`key`, and wall-clock `lookup_ms` and `finished_ms` for correlating overlapping
lookups across processes. `resources` observes three files under the main
classes directory: `META-INF/MANIFEST.MF`, `META-INF/build-info.properties`
and `git.properties`. Values are SHA-256, `absent` or `unknown` (including
files over 64 KiB). `modified` names files that changed during that goal.
This is an observation, not exclusive ownership or proof of a dependency.
None of these diagnostic fields changes keys, populates action manifests
or goes to the live dashboard. Reports without fingerprints still load.

The experimental `cacheteria.testWaitMillis` policy probes eligible Surefire
lookups without reserving a save. On a miss the extension attempts an OS
file lock under `run/tests/<key>.lock`, *outside* the engine transaction.
The holder recomputes the request and checks the expected key before restore.
The lease spans execution and publication, including failure paths. Leaving
the lock file in place avoids racing other openers; process exit releases
the lock. This coordinates participating JVMs, not Maven reactor scheduling.
Only completed, validated results may be shared.

## Keys and portability

Test policy applies before lookup and save. A disabled execution runs through
the normal Maven runner. Declared test files add `test-input-names-v1` and
an `ordered` raw-content component `test-inputs-v1`. `test-env-v1` contains
SHA-256 of serialized name/value pairs, never the literal values. Scoped
components append the execution ID. For Testcontainers modules in `auto` or
`off`, `testcontainers-profiles-v1` records requested
active profiles and injected profile IDs grouped by model, including parent
POMs. Only `auto` adds `testcontainers-docker-v1`, separating those results
from `off` and older entries. Its SHA-256 input includes the daemon ID,
server version, OS type, architecture and kernel version, then sorted names
and values for `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG`,
`DOCKER_TLS_VERIFY`, `DOCKER_CERT_PATH` and `TESTCONTAINERS_*`. Only the
digest goes to the engine. `docker-images-v1` separately hashes sorted
repository, tag, digest and full ID rows from `docker image ls --all
--no-trunc --digests` before each lookup. The bounded inventory (two
seconds, 8 MiB) is read again before save. Any change or error prevents
saving, including pulls during tests. Earlier entries without this component
cannot hit. Neither snapshot checks registries, configuration file contents,
forked JVM connectivity or service readiness.
When the effective `cacheteria.expectedSkips` list is nonempty, `auto`
also keys the SHA-256 digest of that declaration as
`testcontainers-expected-skips-v1`. Adding, changing or removing an exception
therefore cannot reuse a result from a different policy.

A mojo identity includes project group/artifact, plugin artifact, goal and
execution ID. BLAKE3 (`cacheteria-v5`) hashes that identity and named components:

- Plugin coordinates, version, goal and resolved plugin classpath.
- Dependency preparation mode (`maven-plan-v3`). This invalidates entries
  created without a resolved plugin classpath or with unordered source inputs.
- JVM vendor/version, OS/architecture, locale, timezone and default charset, or
  the resolved Maven JDK toolchain's `release` metadata (using `MojoExecutionScope`
  for build-context toolchains across Maven 3.10 and 4.x).
- Project version for JPMS compilations containing `module-info.java`.
- Evaluated effective mojo configuration (including `default-value` fallbacks,
  `Properties` maps, XML attributes and Surefire `@{...}` interpolation), plus
  promoted Maven user properties for Surefire. `user-properties-v3` hashes sorted
  names and values as separate JSON strings, including literal newlines. Only
  repository locations and Maven 4's `session.rootDirectory` and
  `session.topDirectory` when equal to the reactor root are relocatable here.
  In mojo configuration, known module, reactor root, Maven repository and home
  paths become boundary-checked placeholders.
- Ordered source-root content (including `lombok.config` and Surefire
  filter/property files). Swapping the contents of the include and exclude
  files must change the key. Pre-existing compiler output resources are
  keyed by module-relative name and content unless `-proc:none` is set;
  preceding Kotlin outputs are always included.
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

Rust memoizes file and archive hashes by path and metadata stamp within a
connection. A raw file digest is eligible for the shared daemon memo and
the Unix `stat/` index only if the file passes the two-second stability
check both when the connection opens and when it is hashed. This keeps
newly restored outputs out of both indexes even during slow builds. A
later connection can index the files if they remain unchanged. Archive
summaries retain their lookup-time stability check and content-addressed
`jar/` index. The cutoff does not affect key contents.
Checkout path and git branch names are not inputs; source changes still are.
For eligible javac classpaths the v4 archive/stat summaries and directory
digests use a conservative class ABI: resolve constant-pool references and
retain declarations at all visibilities, constants, generic signatures and
exceptions, omitting method Code. Unsupported attributes, signed archives
and unparseable classes keep full class bytes. Runtime and processor paths
never select the ABI digest.

`CACHETERIA_IMMUTABLE_M2` optionally permits a portable `jar/` alias for
read-only release JARs with remote-only Resolver provenance. The alias includes
the Maven-relative path (including classifier), length, mtime, SHA-1 and
optional SHA-256. Only checksums verified against the bytes that produced the
summary can populate it. A restored alias trusts the operator's immutable
snapshot; absent, malformed or writable sidecars and snapshots use raw hashing.

Changing the meaning of keys or manifests requires explicit invalidation.
The current key namespace is prototype versioned in `engine/src/hash.rs`;
the GitHub Actions key prefix is a separate archive-level namespace.

## Store

The default is `~/.cache/cacheteria`, shared across worktrees:

| Directory | Contents |
|---|---|
| `cas/` | Sharded BLAKE3-addressed output blobs (`.zst` compressed or `.raw` archives for OS CoW) |
| `ac/` | Action manifests: identity, key, components, file metadata and replayed Maven state |
| `idx/` | Last key/components per identity for miss explanations, and optional local module indexes |
| `jar/` | Content-addressed raw-archive to normalized/compile-only digest summaries |
| `stat/` | Non-racy Unix stat-stamp fast-path index for unchanged files and archives |
| `m2/` | Shared read-only third-party release pool (flat Maven layout, dual 1.x/2.x tracking keys) |
| `worktrees/` | Per-worktree local Maven overlays (`<id>/m2`), metadata and `.locks/<id>.lock` OS leases |
| `tmp/` | Unique per-process staging files for atomic rename |
| `run/` | Shared instance sockets, lock and optional daemon log |

See [disk usage](storage.md) for measured blob, index and checkout sizes and
[worktrees](worktrees.md) for the distinction between shared and private files.

Writes and restores use temporary files and atomic rename so readers do not
observe partial files and hardlinked targets are never truncated in place.
The engine compresses individual class files and reports with Zstandard and
decodes them into new files on restore. For nonempty archives such as JARs,
it uses `fs::copy` to store and restore the original archive bytes. This can
share physical blocks via copy-on-write when the OS and filesystem support
it; otherwise the copy needs its own blocks. Restores don't hardlink the
checkout to cache blobs. The engine validates relative paths and verifies
all blob content hashes before modifying destination files, removing corrupt
blobs automatically. Entries contain module-relative output paths.
For actions with at most 8 MiB of uncompressed output, the engine reads and
verifies all blobs in memory before writing any files. Larger actions run a
parallel verification preflight first and decode files as they are written,
bounding peak memory while avoiding partial restores.
Only files produced/changed since the pre-execution snapshot are saved;
outputs outside the module or symlinks fail the save rather than being silently
omitted.

### Remote read-through

Only `serve` and `start` read `CACHETERIA_REMOTE` and
`CACHETERIA_REMOTE_SHA256`. On the first local miss the engine retrieves one
inventory, shared across daemon clients. The SHA-256 pin covers the exact
inventory bytes, binding action keys and archive aliases to specific objects.
It does not establish that the producer is trustworthy. `remote-index` emits
an OCI schema 2 manifest with the portable `ac/` entries, their referenced
`cas/` objects and `jar/` summaries as layers. It excludes checkout-local
actions, overlays, Maven repositories, stat caches and diagnostic indexes.
Generate it on a quiescent, project-specific store. No new Maven protocol
fields are required.

HTTP(S) and S3 use `index.json` and the original sharded paths. S3 defaults
to the regional virtual-host endpoint. OCI uses the Distribution API
`/v2/<repo>/manifests/sha256:<pin>` and `/v2/<repo>/blobs/sha256:<digest>`
over HTTPS (HTTP for `127.0.0.1:port`). The engine checks the inventory
before requesting any object, validates each layer's SHA-256 and size,
checks the requested action identity, components, output paths and Maven
state, and verifies decoded file sizes and BLAKE3 hashes. Staged lookups
validate declared outputs against the module but restore only into the stage.
Compiler input records refer to existing source files, not writable outputs.
Remote `compiler_sibling` records require the compiler and sibling components,
a safe relative path and Java's pre-publication source-root check.
The local CAS is populated atomically. A remote action is retained only after
normal restore preflight and successful restore. Valid individual blobs can
survive a miss.

Limits: 32 MiB inventory, 8 MiB action, 256-byte archive summary, 128 MiB per
stored and decoded output. A missing entry, rejected action or oversized object
falls back to normal local computation. A failed index or transfer (including
a digest mismatch) disables further requests for the engine lifetime. The
pooled client allows 3 seconds to connect and 15 seconds per request; no
redirects, credentials or proxy discovery. Diagnostics go to stderr. Many
small objects can still cost more to fetch than to rebuild on high-latency
links. Maven offline mode does not control this independent transport.

### Release promotion

Only sessions that observe a successful Resolver `ARTIFACT_DOWNLOADED` event
request `repo_promote`. Other sessions just close the connection to release
the lease; deferred downloads remain usable locally until the next promotion.
At session end, when no other build holds a lease on the
worktree overlay, remote release artifacts in the overlay are staged, verified
against all present `.sha256`/`.sha1` sidecars and `_remote.repositories`
provenance (excluding `SNAPSHOT`s, reactor groupIds and locally installed
coordinates), checked against any existing pool copy to prevent silent byte
conflicts, and promoted atomically into `m2/` (read-only `0444` on Unix) with
`maven.repo.local.tail.ignoreAvailability=false`. `seed-pool` performs the same
verified import from an existing local repository. Both import paths parallelize
across version directories (up to eight workers) under the pool writer lock.
All classifiers and tracking records for one version stay on the same worker.

`gc --verbose` reports actual manifest evictions, the recorded producer
duration and the additional blob cost at that point in the LRU traversal.
It does not change retention order or the grace period.
`gc` prunes overlays of deleted/pruned Git worktrees (checked via `git worktree
list --porcelain` when no build lease is held), evicts manifests by recency to
meet the blob budget and sweeps unreferenced blobs and stale temporary files
older than a grace period. This is not a
transactional storage engine:
GC grace is best-effort protection, not a lease for arbitrary-duration builds.
Do not run `clear` while builds use the store. The shared store is a performance
optimization for trusted writers, not an isolation boundary.

`purge-worktree <id>` and the writable dashboard's per-worktree purge remove
one selected private overlay and its metadata regardless of checkout liveness.
They validate the exact ID and metadata and hold an exclusive lease for the
removal, refusing an active build. They do not remove the checkout, `m2/`,
`ac/` or `cas/`. A surviving checkout can open a fresh overlay on its next build.
The dashboard's `POST /worktrees/<id>/purge` requires the dashboard token,
matching Host and Origin, and live-settings write mode; read-only dashboards
reject it.

## Shared instance

`cacheteria start` runs one engine per store that every Maven invocation can
share. The foreground console shows one in-place progress row on a terminal
(unless `TERM=dumb`) and a permanent summary on the last disconnect for
each build. Overlapping builds share the row, not the final counts. Steps
are lookups, not the Maven execution plan. Hit time is summed across workers,
and the summary does not indicate Maven success. Each miss counts once:
changed entries collapse into their component names, grouped by set of
components and module. The top three groups are followed by the remaining
miss count. Cache errors and pool conflicts are reported immediately.

`--verbose` prints connections, `HIT`/`MISS` with key prefixes, `SAVE` and pool
events instead of the live row. Periodic instance totals are opt-in with
`--status-interval` (10 seconds by default in verbose mode, `0` disables).
`start --daemon` re-executes `start` detached in its own process group with
stdout/stderr appended to `run/daemon.log`. The instance rotates before a
console write would exceed 5 MiB, replacing `daemon.log.1` and redirecting
both descriptors to the new log. `status` and `stop` talk to the instance
without starting builds.

- **Single instance:** an exclusive advisory lock on `run/daemon.lock` (holding the
  pid) is taken before binding. The kernel drops it when the process dies, so a
  crash leaves no stale lock; a leftover socket file is removed under the lock.
- **Cache transport:** `run/daemon.sock`, a Unix domain socket inside a
  mode 0700 `run/` directory. Unix only; the Java client uses
  `UnixDomainSocketAddress`. Restores write below the requested `base`, so the
  socket must stay private to the owning user.
- **Isolation:** every connection gets its own request/snapshot/key state, while
  sharing non-racy file/archive digests in memory across connections over the
  same atomic store writes. Parallel Maven `-T` threads each open their own
  Unix domain socket connection for lock-free concurrent lookups and saves.
- **Build identity:** the extension sends `hello` on each shared connection,
  including the repository lease connection, with one random UUID per Maven
  session. The project label starts as the checkout directory name if the
  overlay opens before project discovery; workers supply the top-level
  artifact ID when available. The UUID only groups console statistics. It
  never affects keys, snapshots, repository leases or the private `serve`
  protocol. Closing the last socket releases the counters even on abrupt
  disconnect. Older clients without `hello` get a summary per connection
  that looks up or saves entries. If an older instance rejects the initial
  handshake, the extension falls back to `serve`.
- **Shutdown:** `stop` removes the socket (new builds fall back to `serve`) and the
  instance exits when connected clients disconnect. A killed instance makes
  connected clients log a cache failure and run Maven normally; Ctrl-C leaves a
  stale socket that the next `start` replaces. `clear` refuses while the lock
  is held.
- **Selection:** the extension connects to `<store>/run/daemon.sock` when it
  exists (`-Dcacheteria.daemon=false` disables this) and otherwise spawns `serve`.

### Dashboard events

Unless `--no-dashboard` is set, the shared instance serves embedded assets
and a dashboard on an OS-assigned IPv4 loopback port.
The [Docker image](docker.md#open-the-dashboard) sets `CACHETERIA_DOCKER_DASHBOARD_PORT`
to bind `0.0.0.0` inside the container on a fixed port. The advertised address
and required HTTP Host remain `127.0.0.1:<port>` in both modes. The dashboard
requires the per-instance random token from the URL fragment
in `X-Cacheteria` for build and cache data. `GET /builds/<id>` returns build summaries,
the selected ID and that build's goals. ID `0` follows the latest active
build. A browser that already has a completed trace sends its ID in
`X-Cacheteria-Completed` to omit unchanged goals. Responses are not
cacheable. `serve` starts neither listener.

The dashboard uses `run/edit.sock` by default. `start --no-live-settings`
selects the read-only `run/live.sock` instead, skipping the settings exchange.
Only the default mode accepts `POST /settings/<build-id>`,
requiring the same Host and token, the exact browser Origin and a JSON body
of at most 512 bytes. `{"apply":["tests=false","analyze=true"]}` queues
explicit switches for the selected checkout; `{"cancel":1}` withdraws the
matching queue ID. A missing build, existing queue or stale cancellation
returns 409. Snapshots expose `live_settings`, `can_apply` and `pending`
(ID and overrides or null), not the checkout identifier. Queued overrides
expire with the last retained build for that checkout or instance shutdown.

Before repository selection, an enabled shared-mode extension checks for
`edit.sock`. On a separate connection it sends `{"claim":"<checkout>"}`,
where `checkout` is the SHA-256 hex digest of the canonical Maven root path.
This distinguishes same-named directories even without repository isolation.
The instance atomically removes and returns `{"overrides":[...]}` (empty
if none) and closes the connection. Both sides validate switch names,
values and uniqueness. A timeout (500 ms) or invalid response logs a warning
and leaves the normal configuration in effect. Delivery is at most once,
not retried. The request's data map holds the immutable policy for all Maven
workers without injecting user properties into plugins or forked tests.

`GET /cache` scans the local store on demand, separate from live polling.
One scan worker at a time sums file lengths in `cas/`, `ac/` plus the
three indexes, `m2/` and `worktrees/`. It returns action IDs, keys,
output counts and uncompressed sizes, flagging skipped items. The same
snapshot groups repository file names and lengths by shared version
directory or private worktree ID. Only the checkout directory name from
`meta.json` is exposed, not its absolute path. Repository browsing and
search use this snapshot locally. Expanding a saved goal calls
`GET /cache/<key>` for relative output paths and sizes only.
Neither read touches eviction timestamps, reads blob or artifact contents
or contacts a remote. The scan does not lock out writers or GC, so an
entry may disappear before inspection.

After project discovery the extension opens the dashboard socket in the
private runtime directory. One nonblocking, one-way Unix connection covers
the entire Maven session, independent of `hello` and worker sockets.
The extension sends UTF-8 JSON lines in this order:

1. `project` (top-level artifact ID), `worktree` (directory name) and
   optional `settings` for the top-level project, plus `checkout` in live
   settings mode.
2. For each goal, a start with `id`, `module`, `goal`, `execution` and
   `start_ns` relative to session observation, then a completion with the
   same `id`, `outcome`, `reason`, `duration_ns` and `stored_execution_ns`.
   A hit can include `original_execution_ns`. Parallel starts and completions
   can interleave. Supported Surefire and Failsafe starts can also carry
   `settings` for that module and execution (`tests`, `failsafe`,
   `testcontainers`).
3. `elapsed_ns` and `failed` from Maven at session end. A disconnect
   before this event marks the trace interrupted, not failed.

`settings` maps [switch names](reference.md#live-dashboard) to a
normalized string `value` (`true`, `false`, `auto`, `strict`, `off` or `invalid`)
and a `source` label. The extension sends only these switches, not raw
property maps, environment values or paths. `/builds/<id>` includes settings
for the selected build only. Missing settings from older extensions are
unknown, not defaults. Flag drafts stay in the browser until explicitly
applied. Neither cache keys nor the analysis file use the observation metadata.

Live elapsed times are estimates until the extension reports measured
durations. A partial write or I/O error drops observation without retrying
or affecting cache operations. The dashboard has its own in-memory history
and lock. [Retention limits](reference.md#live-dashboard) apply only to
this view, not the optional JSON report.

## JSON-lines protocol

Each UTF-8 request and response occupies one line. The extension serializes calls
to one subprocess or socket connection. In `serve`, stdout carries only JSON and
diagnostics use stderr; `start` prints human-readable console output to stdout.
Requests and snapshots are scoped to that process and are not persistent handles.

| Operation | Request fields | Successful response |
|---|---|---|
| `hello` (shared instance only, once per socket) | non-empty string `build` (session UUID), `project` (display label) | `ok: true` |
| `repo_open` | `worktree` | `worktree_id`, `overlay`, `pool`; holds an overlay lease on this connection |
| `repo_promote` | optional `reactor_groups`, `remote_repos` | `promoted`, `promoted_bytes`, `reclaimed`, `conflicts` |
| `lookup` | `id`, absolute module `base`, `components`, optional `outputs`, `timing`, `diagnostics`, `read_only`, `expected_key` | `hit`, `key`; `files`, `state` and optionally `execution_ns` on hit, `changed` and `first` on miss; optional `fingerprints` |
| `lookup_staged` | as `lookup`, plus absolute private `stage` directory | same response, files written under `stage` rather than `base` |
| `lookup_module` | `id`, absolute `base`, fresh private `stage`, ordered `goals` | module `key`, total `files`, `results` (empty on miss, otherwise one encoded lookup hit string per goal) |
| `save_module` | `base`, module `key` from the pending miss on this connection | `stored` member count |
| `verify_outputs` | as `lookup`, with required `outputs` and nonempty `expected` array of module-relative file names with `/` separators | same response except `verified` replaces `files` on hit; no output writes or pending save, even on a miss |
| `snapshot` | absolute output `dirs` | numeric `snapshot` handle |
| `save` | `id`, `key`, `base`, `snapshot`, optional `state` and `execution_ns` | `stored` file count |
| `status` (shared instance only) | none | `running`, `pid`, `dir`, `dashboard` (private URL or null), uptime and counters |
| `shutdown` (shared instance only) | none | `ok`, `clients` still connected |

Each module goal supplies a `lookup` object, an `input` component name
and optional `edges` (zero-based indexes of earlier producers, in order).
Each producer's first output must match the corresponding leading input.
Files share one private stage with disjoint output roots. The flat response reader
validates each nested hit with the ordinary lookup schema. A module miss
reserves no goal saves; subsequent ordinary lookups and saves on the same
connection supply the actual member manifests.

`diagnostics: true` requests component digests plus classpath and source
entry details (alternating strings; `[truncated]` marks omitted details).
Declared test environment digests are not listed. `read_only: true` avoids
retaining a pending save on a miss; it does not disable hash memoization or
remote reads. An `expected_key` mismatch fails before any restore or save
reservation. All three options are independent of the key namespace.

`execution_ns` is the producer's Maven execution duration in nanoseconds,
measured even without analysis. It is optional manifest metadata, not
key material or restored state. Individual lookups and `verify_outputs`
return it only with `timing: true`. Module hits include available timings
for each member. Durations must fit a Java `long`. Untimed
entries remain usable and older clients keep their response shape. Use
matching versions: older engines may reject requests with new fields.

Components are tagged by `kind`: `text` uses `name`/`value`, `files` uses
`name`/`paths`, and `classpath` uses `name`/`entries` (plus optional boolean
`compile_only`). A `local` component records a digest of the module location
in manifest details, not the key. Restore requires a matching location before
touching outputs. Older engines reject the unfamiliar component and bypass.
Verification checks use effective config (including PMD's fork), user properties,
JVM/Maven versions, plugin classpath, parent POMs, and source/resource trees
for file-based checks. PMD also keys the compile classpath. On a clean target
the extension snapshots Checkstyle outputs, Spotless's index or PMD reports;
the version-only Enforcer profile has no file outputs.

`checkstyle-v2` keys the declared source and resource roots, parent licenses
and the resolved rules file. For local configuration, Java accepts only
known self-contained checks and literal properties, without fetching DTDs.
The staged or freshly generated `checkstyle-checker.xml` must match the
rules file byte for byte and `checkstyle-result.xml` must be present and
nonempty. Checkstyle actions remain checkout-local.

Felix uses `tree` (`name`, `paths`), an ordered raw-content component with
a `tree-v1` digest prefix. It excludes nested declared outputs on lookup
and save so writing `META-INF/MANIFEST.MF` does not invalidate its own
classes tree. Other resources, class bytes, source roots, POMs, effective
bundle headers and ordered binary dependencies remain inputs. Java requires
a fresh destination and checks for the symbolic name and version before
publishing. Other rules retain their existing component semantics.

ModiTect keys the exact pre-rewrite JAR using `moditect-original-v1` and
includes dependency bytes, coordinates, optional flags, configuration
and the Maven JVM running `jdeps`. Before saving and again in staging,
the main JAR must be modular, match the copy under `modules/` and have
generated descriptor source under `moditect/`. A hit rechecks the live
plain JAR digest, publishes the working files and copy before replacing
the main artifact, and replays `artifact_file`.

The extension sends `ordered` components (`name`, `paths`) for source inputs,
compiler output resources and the binary inputs of Kotlin, Shade, Felix,
ModiTect, Spring Boot, Quarkus and Failsafe. Unlike `files`, positions including missing roots
are significant; unlike `classpath`, archives are not normalized. This covers
Kotlin inline bodies and resources embedded by packagers. The Kotlin profile
records the produced class paths in project context; only a matching set can
pass javac's pre-existing-class guard, with paths and bytes keyed separately.
Shade and Spring Boot restore classified artifacts via attachment replay.
For standard Spring Boot replacement, `spring-boot-original-v1` hashes the
plain JAR's exact bytes with SHA-256 before lookup, instead of treating the
overwritten path as an unchanged input. Maven verifies the `.original`
backup against that digest after execution and again in staging alongside
the executable manifest. Hits recheck the live input, publish the backup
first and the executable last, then replay `artifact_file` for installation.
Quarkus snapshots fast-jar output and metadata, requiring an explicit
directory of extra build inputs. Failsafe uses the Surefire guards plus packaged
artifacts, and checks the summary for actual success before save. Maven 4's
generated consumer POM keeps its position and raw content hash but uses
`maven4-consumer-pom-v1` instead of its random temporary filename in key
metadata. Other attachments retain their paths. Failsafe's verify goal is
never intercepted. See [optional goals](reference.md#optional-goals)
for opt-in constraints and exclusions.
Errors return `{"error":"..."}`. The Java client logs cache failures and falls
back to Maven execution; it does not turn a failed build into success.

The extension uses `lookup_staged` and `lookup_module` for restores and
`verify_outputs` for read-only verification. Older engines reject unknown requests
instead of writing directly to a live output directory. Each connection and
exchange has a 30-second deadline (`cacheteria.timeoutMillis`). On timeout the
client disables caching for the session, interrupts the socket operation or
terminates its private process, and lets Maven proceed. A late daemon restore
can only write to that request's private staging directory. Maven checks the
response, file count and output locations before publishing by atomic rename.
After validating every staged file, Maven can rename a missing directory
inside a declared output in one operation. Existing directories (including
resources or Kotlin classes) are merged file by file. Cross-filesystem
publication uses temporary siblings and atomic file renames.

The Java reader accepts only a complete flat object matching the outstanding
operation. Lookup hits require a boolean `hit`, a 64-hex `key`, a nonnegative
`files` count (`verified` for verification) and a `state` string array (even when empty). Missing, duplicate,
mistyped or unexpected fields cause bypass, not a successful restore. Protocol
expansion requires synchronized changes and cross-language coverage. There is
no independent stable protocol version yet.

## Tests

Rust unit/integration tests cover hashing and storage/protocol behavior.
`scripts/scenarios.sh` exercises the installed extension and built engine in a
six-module reactor, including multiple worktrees and concurrent writers.
CI pins Maven 3.10.3 and 4.0.0-rc-7 for these scenarios. Use the same fixture for
key/restore regressions, but do not infer general plugin compatibility from it.

The prototype has [known limitations](reference.md#when-reuse-is-unsafe); new cache
rules require explicit modeling and evidence, not just better hit counts.
