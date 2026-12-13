# Does Cacheteria save disk space?

**Yes, if it replaces duplicate Maven repositories.** If you already share one
Maven repository and have no build cache, expect some extra storage instead.
There are two distinct effects: sharing **dependencies** across isolated
worktrees and compressing **build outputs** for reuse after `clean`.

## Two agents with isolated Maven repositories

We ran `clean verify` on Cacheteria's own extension in two Git worktrees.
Both builds used the same sources, Maven 3.10.3 and JDK 21 on macOS arm64.
Each mode started with empty repositories. We ran the builds sequentially so
the second could read releases promoted by the first. This measures storage
after the builds, not peak use during simultaneous downloads.

| Setup | Repositories and cache | Both `target/` trees | Total allocated |
|---|---:|---:|---:|
| Maven, separate repositories | 111.03 MiB | 0.73 MiB | 111.77 MiB |
| Cacheteria, isolated worktrees | 56.86 MiB | 0.74 MiB | 57.60 MiB |
| Maven, shared repository | 55.52 MiB | 0.73 MiB | 56.25 MiB |

Totals use unrounded `du -sk` readings. They exclude the common source
checkouts, Git data and tool installations. The Cacheteria row includes
the whole store: the release pool, both private overlays, build outputs and
indexes. The other rows include only the Maven repositories used in that mode
plus the two build trees. The [fingerprint helper](../scripts/benchmark.py)
found matching classes, normalized JAR contents and Surefire outcomes across
all three setups. We also compared the 22 restored files with the first
cached build's outputs. All were byte-for-byte identical, including the JAR.

The first build promoted 432 verified files into the pool. Sharing them saved
**54.17 MiB (48.5%)** versus separate repositories. Maven's default shared
repository was still the smallest, but two agents installing the same
coordinates there can overwrite each other's work. The advantage depends on
how many releases the builds have in common. Snapshots and private installs
don't qualify. See [worktree isolation](worktrees.md).

### Reproduce the repository comparison

From a Cacheteria checkout at `52e5f48407b95c73b7ec03c94db84b8b78f39529`,
build the engine and package the extension as in the
[quick start](../README.md#quick-start), stopping before the trial. Use a
fresh temporary directory and no remote snapshot. Run each pair in sequence:

```sh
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

## What we measured on BootUI

This was a **separate disk experiment**, not part of the [timing study](performance.md).
It used the same pinned sources, JDK 25 for BootUI, and
`-pl bootui-cli -am clean test` on macOS arm64. The extension was packaged with JDK 21. A first
build filled an empty store; a second ran at the same commit in a new Git
worktree sharing that store. Both used `-Dcacheteria.repo=false`, so these
figures exclude Maven dependencies and worktree repository isolation.

| Store and checkout measurements | After first build | After second worktree |
|---|---:|---:|
| Goal manifests | 8 | 8 |
| Output file references | 5,027 | 5,027 |
| Unique stored blobs | 4,479 | 4,479 |
| Uncompressed bytes represented by the manifests | 32.54 MiB | 32.54 MiB |
| Stored blobs (`cas/`) | 9.56 MiB | 9.56 MiB |
| **Whole store, including manifests and indexes** | **10.97 MiB** | **11.07 MiB** |
| Live `target/` directories, per checkout | 46.65 MiB | 46.65 MiB |

The first store used **66% fewer logical bytes** than a raw copy of the
cacheable outputs. That is **not** a 66% reduction in total disk usage.
The second worktree restored all 5,027 files without adding a blob. Its
indexes grew the store by 111,040 bytes, and it still needed its own build
directories. The two builds matched on 5,994 class and test fingerprints.

Logical size sums file lengths. Allocated space can be much larger for many
small files. Here `du -sk` reported **29.40 MiB** for the store after the first
build and **36.18 MiB** after the second. Filesystem block size, metadata and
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
build tree. In the [synthetic baseline](../benchmarks/baseline.json), one
`target/` set totaled 0.17 MiB while the store after many variants reached
1.03 MiB. The portable subset was 0.83 MiB and its simulated gzip transfer
0.43 MiB. That's not a measurement of GitHub Actions compression.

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
"$CACHETERIA_BIN" stats
"$CACHETERIA_BIN" gc --max-size 2G
"$CACHETERIA_BIN" stats
```

`stats` reports manifests, blobs, combined output and index size, then the
Maven pool and worktree overlays separately. `gc` prunes deleted worktrees
without active leases and evicts older entries to fit **referenced blobs**
within the budget (default `5G`). Unreferenced blobs and new worktrees have
a grace period (default 600 seconds). Indexes, the pool, live overlays and
checkout outputs aren't bounded by that budget. Prefer quiet periods for GC.

**`clear` deletes the entire selected store**, including worktree installs
and the Maven pool. Stop all builds and any shared engine before using it.
Don't use `clear` to clean a single project in a shared store.
