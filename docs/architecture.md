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
            -> hit: atomic restore (zstd or raw CoW) + Maven state replay, skip mojo
            -> miss: snapshot outputs, run mojo, save successful changes
            -> session end: checksum-verified release promotion (`repo_promote`)
```

`CacheteriaEventSpy` runs on `MavenExecutionRequest` before Maven builds its
`RepositorySystemSession` (across Maven 3.9, 3.10 and 4.0). Unless disabled
(`-Dcacheteria.repo=false` or `GITHUB_ACTIONS=true` without `CACHETERIA_REPO=true`)
or overridden by an explicit `-Dmaven.repo.local`, it points Maven's local
repository at a per-worktree overlay (`worktrees/<id>/m2`) and prepends the
shared release pool (`m2/`) to `maven.repo.local.tail` with `file-lock`/`file-gav`
and `aether.installer.hardLink=false`. Setting user properties forwards absolute
paths into forked Surefire/Failsafe JVMs (such as `@QuarkusTest`).

`CacheteriaMojosExecutionStrategy` replaces Maven's execution strategy through
Sisu registration. Dependencies must be resolved before lookup: Maven ordinarily
resolves them lazily while running the mojo. A missing declared dependency or a
reactor coordinate resolved outside the current worktree/overlay causes an
observable cache bypass rather than an incomplete or contaminated key.
Cacheteria uses Maven's `MojoExecutor` to derive collection/resolution scopes
from the whole execution plan and apply the current mojo's artifact filter.
Thus a compile-only plan need not resolve test artifacts; a verify plan still
prepares the dependencies required by later goals. Adjacent cache hits reuse
the plan's dependency context, but still evaluate configuration and fingerprint
the current classpath and files. Running any mojo discards this context.
`CACHETERIA_TRACE=1` reports Java dependency preparation and input construction
per eligible lookup, separately from the Rust engine timings.

Only compiler `compile`/`testCompile`, Surefire `test`, and JAR `jar`/`test-jar`
are eligible. Hits replay Maven project state (`project.getArtifact().setFile`
and `MavenProjectHelper.attachArtifact`). Other goals always run. Maven execution
errors propagate; failed executions are never saved.

## Keys and portability

A mojo identity includes project group/artifact, plugin artifact, goal and
execution ID. BLAKE3 hashes that identity and named components:

- Plugin coordinates, version and goal.
- Dependency preparation mode (`maven-plan-v1`), invalidating keys computed
  under the older all-scopes artifact filter.
- JVM vendor/version and OS/architecture.
- Evaluated effective mojo configuration. Known checkout, reactor root,
  Maven repository and home paths become placeholders.
- Source-root content, with relative paths.
- Ordered classpath content. JAR entries are sorted and hashed by name/content;
  archive timestamps and compression do not affect the key.

Rust memoizes file hashes by path, size and mtime within the build process.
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
| `ac/` | Action manifests: identity, key, components and file metadata |
| `idx/` | Last key/components per identity, for miss explanations |
| `m2/` | Shared read-only third-party release pool (flat Maven layout, dual 1.x/2.x tracking keys) |
| `worktrees/` | Per-worktree local Maven overlays (`<id>/m2`), metadata and `.locks/<id>.lock` OS leases |
| `tmp/` | Unique per-process staging files for atomic rename |

Writes and restores stage all files in temporary files, verify every blob's
content hash, and atomically rename into place so readers never observe partial
files, corrupt large actions leave outputs untouched, and hardlinked targets are
never truncated in place. Archive outputs (`.jar`, `.war`, `.zip`, `.tar.gz`)
are stored raw so `fs::copy` leverages OS copy-on-write (`clonefile` on macOS
APFS, reflinks on Linux where supported). Entries contain module-relative output
paths. Only files produced/changed since the pre-execution snapshot are saved.
Files outside the module are not captured.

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
meet the blob budget, and sweeps unreferenced blobs older than a grace period.
This is not a transactional storage engine: GC grace is best-effort protection,
not a lease for arbitrary-duration builds. Do not run `clear` while builds use
the store. The shared store is a performance optimization for trusted writers,
not an isolation boundary.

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
- **Isolation:** every connection gets its own request/snapshot/key state and hash
  memoization, exactly like a `serve` process, over the same atomic store writes.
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
| `lookup` | `id`, absolute module `base`, `components` | `hit`, `key`; `files` on hit, `changed` and `first` on miss |
| `snapshot` | absolute output `dirs` | numeric `snapshot` handle |
| `save` | `id`, `key`, `base`, `snapshot` | `stored` file count |
| `repo_open` | `worktree` path | `worktree_id`, absolute `overlay` and `pool` paths |
| `repo_promote` | `reactor_groups`, `remote_repos` | `promoted`, `promoted_bytes`, `reclaimed`, `conflicts` |
| `status` (shared instance only) | none | `running`, `pid`, `dir`, uptime and counters |
| `shutdown` (shared instance only) | none | `ok`, `clients` still connected |

Components are tagged by `kind`: `text` uses `name`/`value`, `files` uses
`name`/`paths`, and `classpath` uses `name`/`entries`.
Errors return `{"error":"..."}`. The Java client logs cache failures and falls
back to Maven execution; it does not turn a failed build into success.

The Java response parser is intentionally small and not a general JSON library.
Protocol expansion must account for its limitations and include cross-language
coverage. There is no independent stable protocol version yet.

## Tests

Rust unit/integration tests cover hashing and storage/protocol behavior.
`scripts/scenarios.sh` exercises the installed extension and built engine in a
six-module reactor, including multiple worktrees and concurrent writers.
CI pins Maven 3.9.9 and 4.0.0-rc-7 for these scenarios. Use the same fixture for
key/restore regressions, but do not infer general plugin compatibility from it.

The prototype has known correctness gaps documented in README.md; new cache
rules require explicit modeling and evidence, not just better hit counts.
