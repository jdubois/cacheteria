# Does Cacheteria save disk space?

**Compared with keeping a separate uncompressed cache per worktree, it can.
Compared with plain Maven and no build cache, it adds storage.** A hit still
puts files in the current module's `target/`. You can remove a finished
worktree and retain the reusable outputs without keeping that checkout alive.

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
- **Sharing dependencies.** With [repository isolation](worktrees.md), eligible
  third-party releases can live in one `m2/` pool rather than a full copy
  per agent. Local installs and snapshots stay private. Four isolated agents
  that would each download the same 1 GiB of eligible releases could avoid
  up to 3 GiB of duplicate releases. That's an illustration, not a measured
  BootUI result. Ordinary Maven already shares `~/.m2` by default; seeding
  a pool from it can instead cost an extra copy.

Small projects or many unique revisions may use **more** space than a single
build tree. In the [synthetic baseline](../benchmarks/baseline.json), one
`target/` set totaled 0.17 MiB while the store after many variants reached
1.03 MiB. The portable subset was 0.83 MiB and its simulated gzip transfer
0.43 MiB. That's not a measurement of GitHub Actions compression.

## Reproduce the measurement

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
can change the sizes. To assess dependency pooling separately, compare
equivalent builds using a full repository per agent against one pool **plus
all overlays**, keeping the original repository in the total if it still exists.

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
