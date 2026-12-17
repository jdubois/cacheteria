# Does Cacheteria save disk space?

**Yes, if it replaces duplicate Maven repositories.** If you already share one
Maven repository and have no build cache, expect some extra storage instead.
There are two distinct effects: sharing **dependencies** across isolated
worktrees and compressing **build outputs** for reuse after `clean`.

To inspect a running store, open the [dashboard's Cache tab](dashboard.md#what-did-the-cache-save).
It shows file lengths across sessions, not the allocated disk blocks
measured by `du` below.

## BootUI disk usage across two worktrees

The [README chart](../README.md) compares **two isolated Maven repositories**
with **one Cacheteria store serving two worktrees**. Each setup built the same
BootUI application and dependencies twice, once per checkout, using
`./mvnw -pl bootui-cli -am clean test`. The repositories started empty.
Within each setup the second build started after the first finished.

| Allocated space after both builds | Plain Maven | Cacheteria |
|---|---:|---:|
| Two Maven repositories or the whole Cacheteria store | 427,568 KiB | 283,428 KiB |
| Both worktrees' `target/` directories | 127,136 KiB | 134,812 KiB |
| **Total** | **541.70 MiB** | **408.44 MiB** |

The first cached build promoted 1,175 verified release files to the shared
pool. The second reused the pool and restored 7,142 output files. **The
savings came from avoiding duplicate dependencies**, not from shrinking
`target/`. Even including both private repositories, the pool, cached
outputs and indexes, the total fell by **133.27 MiB (24.6%)**, calculated
before rounding. The 5,424 class files and 570 Surefire outcome
fingerprints matched across all four builds.

This is a separate measurement from the [timing study](reproduce-bootui.md),
which disabled repository isolation. We measured allocated space with
`du -sk` on macOS arm64 after the builds, excluding source checkouts, Git
metadata and tool installations. We didn't measure peak usage or a saving
over Maven's default shared `~/.m2/repository`.

### Reproduce the BootUI disk comparison

Follow the [pinned setup](reproduce-bootui.md#1-pin-the-sources-and-build-the-tools)
in a fresh lab. Use JDK 21 to package Cacheteria and JDK 25 for BootUI.
After defining the [fingerprint function](reproduce-bootui.md#2-compare-identical-inputs),
run the following instead of the timed trials. Keep `STORE` empty at the start.

```sh
disk_build() {
  local tree=$1
  shift
  git -C "$LAB/boot" worktree add --detach "$LAB/$tree" HEAD &&
    (cd "$LAB/$tree" &&
      ./mvnw -B -ntp "$@" -pl bootui-cli -am clean test &&
      fingerprint "$tree" &&
      du -sk bootui-agent-bridge/target bootui-engine/target bootui-cli/target)
}

(
  set -e
  disk_build one -Dmaven.repo.local="$LAB/m2-one"
  disk_build two -Dmaven.repo.local="$LAB/m2-two"
  du -sk "$LAB/m2-one" "$LAB/m2-two"

  export CACHETERIA_BIN="$BIN" CACHETERIA_DIR="$STORE"
  for tree in cached-one cached-two; do
    disk_build "$tree" -Dmaven.ext.class.path="$EXT" \
      -Dcacheteria.repo=true -Dcacheteria.daemon=false
  done
  du -sk "$STORE"
  cmp "$LAB/one.json" "$LAB/two.json"
  cmp "$LAB/one.json" "$LAB/cached-one.json"
  cmp "$LAB/one.json" "$LAB/cached-two.json"
)
```

For each setup, sum the repository or store reading(s) and all six `target/`
readings in KiB, then divide by 1,024. Compare the resulting totals, not the
store sizes alone.

## Two agents with isolated Maven repositories

We ran `clean verify` on Cacheteria's own extension in two Git worktrees.
Both builds used the same sources, Maven 3.10.3 and JDK 21 on macOS arm64.
Each mode started with empty repositories. We ran the builds sequentially so
the second could read releases promoted by the first. This measures storage
after the builds, not peak use during simultaneous downloads.

| Setup | Repositories and cache | Both `target/` trees | Total allocated |
|---|---:|---:|---:|
| Maven, separate repositories | 68.55 MiB | 0.95 MiB | 69.50 MiB |
| Cacheteria, isolated worktrees | 35.71 MiB | 0.96 MiB | 36.67 MiB |
| Maven, shared repository | 34.27 MiB | 0.95 MiB | 35.23 MiB |

Totals use unrounded `du -sk` readings. They exclude the common source
checkouts, Git data and tool installations. The Cacheteria row includes
the whole store: the release pool, both private overlays, build outputs and
indexes. The other rows include only the Maven repositories used in that mode
plus the two build trees. The [fingerprint helper](../scripts/benchmark.py)
found matching classes, normalized JAR contents and Surefire outcomes across
all three setups. We also compared the 31 restored files with the first
cached build's outputs. All were byte-for-byte identical, including the JAR.

The first build promoted 305 verified files into the pool. Sharing them saved
**32.83 MiB (47.2%)** versus separate repositories. Maven's default shared
repository was still the smallest, but two agents installing the same
coordinates there can overwrite each other's work. The advantage depends on
how many releases the builds have in common. Snapshots and private installs
don't qualify. See [worktree isolation](worktrees.md).

### Reproduce the repository comparison

From a Cacheteria checkout at `2b717832ea3076f8af32c8a0f909de93e4f6fb83`,
[package the tools without installing](build-from-source.md#package-without-installing).
Use a fresh temporary directory and no remote snapshot. Run each pair in sequence:

```sh
export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"
lab=$(mktemp -d)
git clone --no-hardlinks . "$lab/one"
git -C "$lab/one" worktree add --detach "$lab/two" HEAD
cp maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar "$lab/extension.jar"
export CACHETERIA_DIR="$lab/store"
unset CACHETERIA_REMOTE CACHETERIA_REMOTE_SHA256 CACHETERIA_IMMUTABLE_M2
build() {
  (cd "$lab/$1" && shift && mvn -B -ntp -f maven-extension/pom.xml "$@" clean verify)
}
sizes() {
  du -sk "$@" "$lab/one/maven-extension/target" "$lab/two/maven-extension/target"
}

# Two independent repositories.
build one -Dmaven.repo.local="$lab/m2-one" &&
  build two -Dmaven.repo.local="$lab/m2-two" &&
  sizes "$lab/m2-one" "$lab/m2-two"

# Reuse the first plain build; point the second at the first repository.
build two -Dmaven.repo.local="$lab/m2-one" && sizes "$lab/m2-one"

# Two private overlays, one shared pool and build cache.
build one -Dmaven.ext.class.path="$lab/extension.jar" -Dcacheteria.repo=true &&
  build two -Dmaven.ext.class.path="$lab/extension.jar" -Dcacheteria.repo=true &&
  sizes "$CACHETERIA_DIR" && "$CACHETERIA_BIN" stats
```

Add the KiB readings for each setup and divide by 1,024 for MiB. Check for
two different `[cacheteria] worktree repo` paths and the same pool. Don't
add the pool and overlay sizes from `stats` to `du` again. Remove the
temporary lab when finished. For everyday use, count any extra repositories
you retain, including the original `~/.m2/repository` if you seed a pool.

## BootUI build outputs without repository isolation

This was a **separate disk experiment**, not part of the [timing study](performance.md).
It used the same pinned sources, JDK 25 for BootUI, and
`-pl bootui-cli -am clean test` on macOS arm64. The extension was packaged with JDK 21. A first
build filled an empty store; a second ran at the same commit in a new Git
worktree sharing that store. Both used `-Dcacheteria.repo=false`, so these
figures exclude Maven dependencies and worktree repository isolation.

| Store and checkout measurements | After first build | After second worktree |
|---|---:|---:|
| Goal manifests | 10 | 10 |
| Output file references | 7,142 | 7,142 |
| Unique stored blobs | 6,594 | 6,594 |
| Uncompressed bytes represented by the manifests | 44.50 MiB | 44.50 MiB |
| Stored blobs (`cas/`) | 14.28 MiB | 14.28 MiB |
| **Whole store, including manifests and indexes** | **16.58 MiB** | **16.73 MiB** |
| Live `target/` directories, per checkout | 46.95 MiB | 46.93 MiB |

The first store used **63% fewer logical bytes** than a raw copy of the
cacheable outputs. That is **not** a 63% reduction in total disk usage.
The second worktree restored all 7,142 files without adding a blob. The
store grew by 160,768 bytes, and the checkout still needed its own build
directories. The two builds matched on 5,994 class and test fingerprints.

Logical size sums file lengths. Allocated space can be much larger for many
small files. Here `du -sk` reported **55.32 MiB** for the store after the first
build and **65.14 MiB** after the second. Filesystem block size, metadata and
shared extents affect those numbers. Measure both on your runner before
choosing a budget.

## Where savings come from

- **Compression.** The engine compresses ordinary files individually with
  Zstandard. In this first fill, deduplicating identical outputs removed
  only 186 uncompressed bytes, despite 548 duplicate references. Compression
  accounted for almost all of the initial reduction.
- **Sharing across builds.** Each goal manifest points to blobs by BLAKE3
  digest and encoding. Unchanged content can serve many keys and worktrees.
  Already compressed archives such as JARs are stored raw so the filesystem
  can use copy-on-write where supported. Don't assume every copy is free.
- **Retaining results after cleanup.** Remove a finished worktree and its
  `target/` directories without losing reusable results. The next worktree
  restores only the files for the goals that hit.

Small projects or many unique revisions may use **more** space than a single
build tree. In the [14 December synthetic run](../benchmarks/2026-12-14/synthetic.json), one
`target/` set totaled 0.17 MiB while the store after many variants reached
2.46 MiB. The portable subset was 2.39 MiB and its simulated gzip transfer
0.89 MiB. That's not a measurement of GitHub Actions compression.

## Reproduce the BootUI measurement

Use the [pinned setup and shell functions](reproduce-bootui.md#1-pin-the-sources-and-build-the-tools)
with JDK 21 for packaging. Start with a fresh `LAB` and stop before the
three timed commands. From `"$LAB/boot"`, run:

```sh
measure() {
  "$BIN" --dir "$STORE" stats
  du -sk "$STORE" bootui-agent-bridge/target bootui-engine/target bootui-cli/target
  PYTHONPATH="$LAB/cacheteria/scripts" python3 -B - "$STORE" <<'PY'
import json, sys
from pathlib import Path
from benchmark import dir_size_bytes, target_dirs_bytes

store = Path(sys.argv[1])
files = [f for p in (store / "ac").rglob("*") if p.is_file()
         for f in json.loads(p.read_text())["files"]]
unique = {(f["hash"], f["encoding"]): f["size"] for f in files}
print("references", len(files), "unique", len(unique))
for label, size in [("outputs", sum(f["size"] for f in files)),
                    ("unique", sum(unique.values())),
                    ("blobs", dir_size_bytes(store / "cas")),
                    ("store", dir_size_bytes(store)),
                    ("targets", target_dirs_bytes(Path.cwd()))]:
    print(label, size, round(size / 2**20, 2), "MiB")
PY
}
cached clean test && measure && fingerprint first &&
  git worktree add --detach "$LAB/second" HEAD &&
  (cd "$LAB/second" && cached clean test && measure && fingerprint second) &&
  cmp "$LAB/first.json" "$LAB/second.json"
```

`du -sk` reports KiB. The Python snippet reads the manifest format at the
pinned revision. Different paths, generated reports and filesystem layouts
can change the sizes.

## Reclaim space

Use the same `CACHETERIA_DIR` as your builds or pass `--dir PATH` to the CLI.
For a store you own, with builds stopped:

```sh
cacheteria stats
cacheteria gc --max-size 2G
cacheteria stats
```

`stats` reports manifests, blobs, combined output and index size, then the
Maven pool and worktree overlays separately. `gc` prunes deleted worktrees
without active leases and evicts older entries to fit **referenced blobs**
within the budget (default `5G`). Unreferenced blobs and new worktrees have
a grace period (default 600 seconds). Indexes, the pool, live overlays and
checkout outputs aren't bounded by that budget. Prefer quiet periods for GC.

`cacheteria gc --max-size 2G --verbose` performs the **same cleanup** and
logs each evicted goal to stderr. `execution` is its original Maven time
(`unknown` if unavailable), not estimated savings. `additional_bytes` is
what keeping that entry would have added to the blobs already selected by
recency. It isn't reclaimed space: later entries can share blobs, and the
grace period still applies. Use a disposable store copy to compare budgets.

For a single private worktree repository, including one whose checkout still
exists, use `cacheteria worktrees` to find its exact ID, then
`cacheteria purge-worktree ID`. The dashboard's **Private worktrees** view
offers the same action when live settings are enabled. Purge refuses a
repository with an active build and leaves the shared pool, stored goal
outputs and Git checkout untouched. A surviving checkout recreates its
private repository on its next build.

**`clear` deletes the entire selected store**, including worktree installs
and the Maven pool. Stop all builds and any shared engine before using it.
Don't use `clear` to clean a single project in a shared store.
