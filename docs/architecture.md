# Architecture

## Execution

```text
Maven core extension (Java 17)
  -> explicit Rule allow-list
  -> dependency resolution + normalized mojo configuration
  -> JSON-lines client
       -> shared `cacheteria start` instance (one per store, Unix socket), or
       -> cacheteria serve (private Rust process per Maven invocation, fallback)
            -> fingerprints + store lookup
            -> hit: restore files and skip mojo
            -> miss: snapshot outputs, run mojo, save successful changes
```

`CacheteriaMojosExecutionStrategy` replaces Maven's execution strategy through
Sisu registration. Dependencies must be resolved before lookup: Maven ordinarily
resolves them lazily while running the mojo. A missing declared dependency causes
an observable cache bypass rather than an incomplete classpath key.
Cacheteria uses Maven's `MojoExecutor` to derive collection/resolution scopes
from the whole execution plan and apply the current mojo's artifact filter.
Thus a compile-only plan need not resolve test artifacts; a verify plan still
prepares the dependencies required by later goals. Adjacent cache hits reuse
the plan's dependency context, but still evaluate configuration and fingerprint
the current classpath and files. Running any mojo discards this context.
`CACHETERIA_TRACE=1` reports Java dependency preparation and input construction
per eligible lookup, separately from the Rust engine timings.

Only compiler compile/testCompile and Surefire test are eligible. Other goals
always run. Maven execution errors propagate; failed executions are never saved.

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
| `cas/` | Sharded BLAKE3-addressed, zstd-compressed output blobs |
| `ac/` | Action manifests: identity, key, components and file metadata |
| `idx/` | Last key/components per identity, for miss explanations |
| `tmp/` | Unique per-process staging files for atomic rename |

Writes use temporary files and rename so readers do not observe partial files.
Restores check blob content hashes. Entries contain module-relative output paths.
For actions with at most 8 MiB of uncompressed output, the engine reads and
verifies all blobs before writing any files. This avoids a separate existence
check per blob. Larger actions retain the existence preflight and decode files
as they are written, bounding temporary memory use.
Only files produced/changed since the pre-execution snapshot are saved.
Files outside the module are not captured.

GC evicts manifests by recency to meet the blob budget and sweeps unreferenced
blobs older than a grace period. This is not a transactional storage engine:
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
