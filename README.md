# rcache — a per-mojo build cache for Maven, with a Rust engine

Prototype of a local, Gradle-style build cache for Maven, designed for developers and AI agents
working in multiple **git worktrees**, persisted on disk, and reusable on **GitHub Actions** through
`actions/cache`.

```
mvn ──(.mvn/extensions.xml)──▶ rcache-maven-extension (Java, ~500 lines)
          replaces Maven's MojosExecutionStrategy:
          for allow-listed mojos → lookup key → HIT: restore outputs, skip mojo
                                              → MISS: run mojo, store new outputs
                     │ JSON lines over stdin/stdout (one process per build)
                     ▼
               rcache serve (Rust)
          ├─ BLAKE3 fingerprints: sources, classpath, normalized mojo config, plugin, JVM
          ├─ jars hashed by entry content (timestamps ignored), memoized per session
          ├─ content-addressed store: cas/ (zstd blobs), ac/ (manifests), idx/ (last key per mojo)
          ├─ atomic tmp+rename writes → safe for concurrent builds in several worktrees
          ├─ blobs verified on restore (corruption ⇒ miss, never bad output)
          └─ CLI: stats, gc --max-size (LRU), clear
```

## Why not just use the Apache Maven Build Cache Extension?

We benchmarked the official extension (1.3.0) first on a 6-module chain
(`core ← util ← api ← service ← web ← app`, 480 classes, 240 tests):

| Scenario | Apache extension | rcache |
|---|---|---|
| Warm rebuild in another **git worktree** | 6/6 modules cached ✅ | 18/18 mojos ✅ |
| Concurrent builds in 2 worktrees, shared cache | ✅ | ✅ |
| **Comment-only change** in root module | **0/6** — everything rebuilt and retested | 17/18 (only `core compile` runs) |
| **Test-only change** in root module | **0/6** | 17/18 (only `core testCompile` runs) |

The Apache extension already handles worktrees well. Its main gap is **granularity**: a module's key
includes its upstream modules' *sources*, so any change at the bottom of the graph re-runs every
downstream test suite. rcache keys each mojo on its upstream *outputs* (classes/jars content), like
Gradle, so an unchanged compilation result stops the invalidation wave.

## Results (Maven 3.9.9, 3.9.16, 3.10.2 and 4.0.0-rc-7, macOS arm64)

`scripts/scenarios.sh` generates the project, creates two worktrees and asserts hit counts — all
15 scenarios pass on **Maven 3.9.9, 3.9.16, 3.10.2 and 4.0.0-rc-7** (the run below is from 3.10.2):

```
PASS cold build                                           hits=0    expected=0      7.0s
PASS warm rebuild, same checkout                          hits=18   expected=18     2.2s
PASS warm rebuild, other git worktree                     hits=18   expected=18     2.3s
PASS comment-only change in root module (core)            hits=17   expected=17     2.8s
PASS test-only change in root module (core)               hits=17   expected=17     2.6s
PASS comment-only change in leaf module (app)             hits=17   expected=17     2.6s
PASS bytecode change in core invalidates all dependents   hits=0    expected=0      7.2s
PASS breaking change fails the build (not cached)         hits=fail expected=fail   3.5s
PASS ...and fails again on rebuild                        hits=fail expected=fail   2.2s
PASS -DskipTests re-keys surefire only                    hits=12   expected=12     2.3s
PASS test-scope dependency upgrade (junit)                hits=6    expected=6      7.1s
PASS back to original dependency version                  hits=18   expected=18     2.2s
PASS concurrent: agent 1 (edits api)                      hits=17   expected=17     3.3s
PASS concurrent: agent 2 (edits web)                      hits=17   expected=17     3.0s
PASS after concurrent run, original sources still hit     hits=18   expected=18     4.8s
```

- `clean verify`: **5.7 s without cache → 1.5 s fully cached**; cold-cache overhead ≈ 0.5 s.
- A cache archived, extracted elsewhere and used by a fresh clone at another path gives 100% hits
  (this is what `actions/cache` does between runners). Store size for this project: ~2 MiB.

## Usage

```bash
# 1. Build the engine and install the extension
cargo build --release --manifest-path rcache/Cargo.toml
mvn -f maven-extension/pom.xml install
export RCACHE_BIN=$PWD/rcache/target/release/rcache   # or put `rcache` on PATH

# 2. In your project: .mvn/extensions.xml
#   <extensions><extension>
#     <groupId>dev.rcache</groupId><artifactId>rcache-maven-extension</artifactId>
#     <version>0.1.0-SNAPSHOT</version>
#   </extension></extensions>

mvn clean verify
# [rcache] MISS core compiler:compile (changed: sources > src/main/java) -> stored 40 files
# [rcache] HIT  util compiler:compile (40 files restored)
# [rcache] 17 hits, 1 misses (94% hit rate), 920 files restored

rcache stats                 # location, entries, size
rcache gc --max-size 2G      # LRU eviction
```

| Setting | Default | |
|---|---|---|
| `-Drcache.enabled=false` | `true` | Bypass the cache entirely |
| `-Drcache.bin=…` / `RCACHE_BIN` | `rcache` on PATH | Engine binary; if missing, the build runs uncached with a warning |
| `-Drcache.dir=…` / `RCACHE_DIR` | `~/.cache/rcache` | Store location; shared by every worktree on the machine |
| `RCACHE_TRACE=1` | off | Print engine timing per operation |

**GitHub Actions**: see [`examples/github-workflow.yml`](examples/github-workflow.yml) and the
composite action [`.github/actions/setup-rcache`](.github/actions/setup-rcache/action.yml)
(builds the engine, restores the store with `actions/cache`, keyed per commit with branch → any-branch
fallback; run `rcache gc --max-size …` as the last step to bound each saved entry).

## How keys are built

Per mojo execution (`groupId:artifactId:plugin:goal:executionId`), the key hashes:

- **plugin** — plugin GAV and goal
- **jvm** — vendor, version, OS, architecture
- **config** — every parameter of the effective mojo configuration, *evaluated* (so `-DskipTests`,
  `-Dtest=…`, profiles and properties count), with `$BASEDIR`, `$ROOT`, `$M2`, `$HOME` placeholders
  instead of absolute paths (relocatable across worktrees and machines)
- **sources** — content of each source root, by relative path
- **classpath** — ordered; directories by content, jars by entry names + contents (timestamps ignored)

Outputs are the files created/changed under the mojo's output directories, stored relative to the
module. Misses are explained against the previous key of the same mojo
(`changed: classpath > core-1.0-SNAPSHOT.jar`).

Cached mojos (allow-list): `compiler:compile`, `compiler:testCompile`, `surefire:test`.
Everything else (resources, jar, install, any other plugin) always runs.

## Risks and known limitations

| Risk | Status in prototype |
|---|---|
| **False hits** (undeclared inputs) | Allow-list only; dependency-resolution fail-safe (bypasses the cache if a declared dependency is not resolved — added after the miss diagnostics exposed a real false-hit bug where reactor dependencies were missing from keys); failures never cached. **Not covered**: environment variables read by tests, files read by tests outside `src/test`, network/database state, toolchains (`maven-toolchains-plugin`), annotation processors loaded from the compile classpath with external inputs. |
| Mojos with side effects beyond files | compiler/surefire only; `jacoco` agent data (`target/jacoco.exec`) is **not** restored on a surefire hit, and project-state changes by the compiler (adding `generated-sources/annotations` as a source root) are not replayed. |
| Incremental (non-`clean`) builds | On a miss, previous `.class` files are deleted so the compiler does a full, cacheable compilation (avoids storing an empty “up to date” result). Stale classes from deleted sources remain on a hit, as with plain Maven. |
| No ABI-aware keys | A method-body change in `core` re-runs all downstream compilations (Gradle only re-runs them if `core`'s ABI changes). Parsing class files in Rust to hash only public signatures is the next big win. |
| Cache size | `gc` is LRU with a size budget on blobs; GitHub's 10 GB/repo limit and immutable keys are handled by per-commit keys + restore-keys. |
| Two-language distribution | Engine must be on the machine. Prebuilt binaries per OS/arch (and auto-download by the extension) are not done yet; Windows is untested (CI matrix included). |
| Maven internals | Uses `MojosExecutionStrategy` and `LifecycleDependencyResolver` (internal APIs, also used by the Apache extension). Verified on Maven 3.9.9, 3.9.16, 3.10.2 and 4.0.0-rc-7 (older 3.9.x releases untested); may break on future releases. |
| Competition with Apache | The ABI/output-based keying could instead be proposed upstream to `maven-build-cache-extension`. |

## Layout

```
rcache/                    Rust engine + CLI (cargo test: unit + integration tests)
maven-extension/           Maven core extension (Java 17, no runtime dependencies)
scripts/scenarios.sh       End-to-end correctness & benchmark suite (MVN=… to pick Maven version)
.github/actions/setup-rcache   Composite action for GitHub Actions
.github/workflows/ci.yml   CI: Linux/macOS/Windows
examples/github-workflow.yml   Example consumer workflow
```
