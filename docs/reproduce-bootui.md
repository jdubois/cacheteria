# Reproduce the BootUI impact report

[Interpret the results](performance.md#bootui-cli) · [Measure disk usage after the first fill](storage.md)

The study ran on 14 December 2026 on one Apple M1 Pro (10 logical
CPUs, 32 GiB RAM, macOS 27.2.1 arm64). It used 13 plain Maven and 14
Cacheteria invocations. The commands below reconstruct the study. The
[opt-in BootUI benchmark](performance.md#other-reproducible-benchmarks)
uses the same source revisions but a different Maven version, control
and workload. Its shared-engine times aren't part of this study.

## 1. Pin the sources and build the tools

Use Bash, Git, Python 3, Cargo 1.100.1 and Maven 3.10.3. The study packaged
the extension on JDK 21.0.13.1 with Spotless skipped. BootUI itself used
Homebrew OpenJDK 25.0.5.1, its Maven 3.10.2 wrapper, a Java 17 target and
the project's two Surefire forks. Set `BOOT_JDK` to your JDK 25 home before
starting. Start with `JAVA_HOME` pointing to JDK 21. Keep all commands
in the same shell.

```sh
LAB=$(mktemp -d)
git clone https://github.com/jdubois/cacheteria.git "$LAB/cacheteria"
git clone https://github.com/jdubois/boot-ui.git "$LAB/boot"
git -C "$LAB/boot" checkout --detach 2eeee5391e7003fdcbbfef1dc6729f4814191709
cd "$LAB/cacheteria"
git checkout --detach 2b717832ea3076f8af32c8a0f909de93e4f6fb83
```

[Package the tools without installing](build-from-source.md#package-without-installing)
using the BootUI options, then continue in the same shell:

```sh
BIN="$PWD/engine/target/release/cacheteria"
EXT="$PWD/maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar"
STORE="$LAB/full"
export JAVA_HOME="${BOOT_JDK:?Set BOOT_JDK to the JDK 25 home}"
unset CACHETERIA_REMOTE CACHETERIA_REMOTE_SHA256 CACHETERIA_IMMUTABLE_M2
cd "$LAB/boot"
./mvnw -v
```

## 2. Compare identical inputs

Use the ordinary Maven dependency repository for both modes. **Cold** means
an empty build-output store, not empty Maven dependencies. Use no extra
profiles, daemon, remote snapshot or optional rules. `-am` includes upstream
modules required by the CLI. Plain Maven loads **no extension**.

```sh
plain() {
  /usr/bin/time -p ./mvnw -B -ntp -pl bootui-cli -am "$@"
}
cached() {
  CACHETERIA_TRACE=1 /usr/bin/time -p ./mvnw -B -ntp \
    -Dmaven.ext.class.path="$EXT" -Dcacheteria.bin="$BIN" \
    -Dcacheteria.dir="$STORE" -Dcacheteria.repo=false \
    -Dcacheteria.daemon=false -pl bootui-cli -am "$@"
}
fingerprint() {
  PYTHONPATH="$LAB/cacheteria/scripts" python3 -B -c '
import json
from pathlib import Path
from benchmark import fingerprint_outputs
print(json.dumps(fingerprint_outputs(Path.cwd()), sort_keys=True))' > "$LAB/$1.json"
}
```

Record `real` for wall time and add `user` and `sys` for CPU seconds.
Time only wrapper launch through exit, not checkout, editing or hashing.
Stop on a failed build or comparison. Capture fingerprints **before** the
next build changes the outputs.

```sh
plain clean test && fingerprint plain &&
  cached clean test && fingerprint cold && cmp "$LAB/plain.json" "$LAB/cold.json" &&
  cached clean test && fingerprint warm && cmp "$LAB/plain.json" "$LAB/warm.json"
```

This reproduces rows 1–2 below. Maven dependencies were already warm
from the benchmark suite. The first plain run is the control for both
rows. Keep the populated store for the remaining broad
runs. For the [separate disk experiment](storage.md#reproduce-the-bootui-measurement),
measure immediately after the cold build, before the warm run.

## 3. Replay the edits

Create a fresh detached pair per scenario except where noted. For example:

```sh
pair() {
  git -C "$LAB/boot" worktree add --detach "$LAB/$1-m" HEAD &&
    git -C "$LAB/boot" worktree add --detach "$LAB/$1-c" HEAD
}
pair developer
(cd "$LAB/developer-c" && cached clean test && fingerprint dev-c) &&
  (cd "$LAB/developer-m" && plain clean test && fingerprint dev-m) &&
  cmp "$LAB/dev-m.json" "$LAB/dev-c.json"
```

This is row 3. Use the same fingerprint and compare procedure for each
source variant. `M/C` means plain first, then cached; `C/M` reverses the
order. Make each edit in both corresponding trees. The CLI edits change the
initial capacity in `StringBuilder out = new StringBuilder();` or
`StringBuilder line = new StringBuilder();` in
[HelpListing.java](https://github.com/jdubois/boot-ui/blob/2eeee5391e7003fdcbbfef1dc6729f4814191709/bootui-cli/src/main/java/io/github/jdubois/bootui/cli/HelpListing.java).
For example, `out=256` means `StringBuilder out = new StringBuilder(256);`.

| Rows | Worktrees and edits | Goals and order |
|---|---|---|
| 3–5 | Keep the developer pair. Start clean, repeat unchanged, then set `out=256`. | `clean test` C/M, `test` M/C, `test` C/M |
| 6 | Fresh pair, `line=80` | `clean test` C/M |
| 7 | Fresh pair. In [SqlDurations.roundedMillis](https://github.com/jdubois/boot-ui/blob/2eeee5391e7003fdcbbfef1dc6729f4814191709/bootui-engine/src/main/java/io/github/jdubois/bootui/engine/sqltrace/SqlDurations.java), replace `Math.round(millis(micros))` with `Math.round(millis((double) micros))`. | `clean test` M/C |
| 8 | Fresh pair, unchanged | `clean test` M/C |
| 9–12 | Fresh pair, **separate empty store** `STORE="$LAB/narrow"`. Start unchanged, then set `out` to 384, 448 and 512 in turn. Keep previous outputs. | Focused `clean test` M/C, then focused `test` C/M, M/C, C/M |
| 13 | Return to `STORE="$LAB/full"`. Create two fresh pairs. Set `out=320` in one pair and `line=88` in the other. | Concurrent `clean test` in both plain trees, then both cached trees |

For rows 9–12, add `-Dtest=AgentRingTests,SqlDurationsTests,BootUiCliTests`
before the goals in **both** functions' calls, e.g.
`plain -Dtest=AgentRingTests,SqlDurationsTests,BootUiCliTests clean test`.

For row 13, after `pair first`, `pair second` and the edits above, measure
from dispatch until both processes finish. Don't add the two wall times.

```sh
STORE="$LAB/full"
batch() {
  local start a b ra=0 rb=0
  start=$(python3 -c 'import time; print(time.monotonic())')
  (cd "$LAB/first-$1" && "$2" clean test) > "$LAB/first-$1.log" 2>&1 &
  a=$!
  (cd "$LAB/second-$1" && "$2" clean test) > "$LAB/second-$1.log" 2>&1 &
  b=$!
  wait "$a" || ra=$?
  wait "$b" || rb=$?
  python3 -c 'import sys,time; print(time.monotonic()-float(sys.argv[1]))' "$start"
  if (( ra || rb )); then
    echo "Build failed; inspect both $1 logs" >&2
    return 1
  fi
  (cd "$LAB/first-$1" && fingerprint "first-$1") &&
    (cd "$LAB/second-$1" && fingerprint "second-$1")
}
batch m plain && batch c cached &&
  cmp "$LAB/first-m.json" "$LAB/first-c.json" &&
  cmp "$LAB/second-m.json" "$LAB/second-c.json"
```

The original harness used Python's `time.perf_counter()` around the two
workers. This shell equivalent includes a small timer process startup cost.
Add the two logs' CPU times and goal counts within each mode.

## Original measurements

All times are seconds. H/M/B are Cacheteria hits, misses and bypasses.
Use rows 2, 3 and 8 for the clean medians and 10–12 for focused edit
medians. Other scenarios are single observations.

| # | Trial | Plain wall | Cached wall | Plain CPU | Cached CPU | H/M/B |
|---:|---|---:|---:|---:|---:|---:|
| 1 | First fill | 112.97 | 117.06 | 388.38 | 411.08 | 0/10/0 |
| 2 | Clean A | 112.97 | 8.28 | 388.38 | 16.83 | 10/0/0 |
| 3 | Clean B | 110.36 | 7.22 | 394.58 | 17.06 | 10/0/0 |
| 4 | Repeat | 112.23 | 30.38 | 403.25 | 66.89 | 3/0/7 |
| 5 | CLI edit | 110.22 | 43.15 | 387.53 | 95.34 | 2/1/7 |
| 6 | One worker | 110.49 | 20.87 | 383.78 | 53.43 | 7/3/0 |
| 7 | Engine edit | 118.35 | 99.65 | 411.78 | 373.34 | 6/4/0 |
| 8 | Clean C | 114.19 | 7.30 | 406.20 | 17.72 | 10/0/0 |
| 9 | Focus fill | 33.56 | 37.73 | 77.29 | 85.24 | 0/10/0 |
| 10 | Focus edit A | 34.26 | 33.22 | 79.03 | 74.36 | 2/1/7 |
| 11 | Focus edit B | 34.43 | 33.36 | 78.27 | 76.17 | 2/1/7 |
| 12 | Focus edit C | 37.33 | 40.17 | 83.65 | 80.99 | 2/1/7 |
| 13 | Two workers | 177.59 | 33.80 | 927.71 | 125.43 | 14/6/0 |

**All 14 output comparisons matched**, including each concurrent worker.
The [fingerprint helper](../scripts/benchmark.py) compared relative paths
and SHA-256 digests of 5,424 class files and 570 Surefire XML result sets
per broad build (three result sets when focused). Test names and outcomes
were sorted, ignoring elapsed time. Broad runs reported 16,451 cases,
eight skipped, no failures or errors. Matching reports are not independent
evidence that rerunning tests would pass. This study stopped before JAR
packaging and did not compare other build products.
