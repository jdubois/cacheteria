# Reproduce the Spring Petclinic study

[Interpret the results](performance.md#spring-petclinic-a-neutral-second-benchmark) · [BootUI study](reproduce-bootui.md)

This study repeats the [BootUI scenarios](reproduce-bootui.md) on
[Spring Petclinic](https://github.com/spring-projects/spring-petclinic/tree/1a87d2987d2cb7bd4247859db286b068cad1c40c),
a single-module Spring Boot 4.2 application that Cacheteria's authors didn't
write. It ran on 13 December 2026 on the same Apple M1 Pro as BootUI (10
logical CPUs, 32 GiB RAM, macOS 27.2.1 arm64). Unlike the BootUI study, it
has a script: [`scripts/petclinic-study.py`](../scripts/petclinic-study.py).
Petclinic is **not** a project in `scripts/benchmark.py --suite all`.

## 1. Build the tools and run the script

Use Bash, Git, Python 3, Cargo 1.100.1, Maven 3.10.3 and a running Docker
engine. Petclinic's MySQL test uses Testcontainers and its Postgres test uses
Docker Compose. **Both skip silently without Docker**, so the script refuses
to start without it. The study packaged the extension and ran Petclinic on
Homebrew OpenJDK 27.0.1.1, with Petclinic's Maven 3.10.2 wrapper and Java 17
target. Set `JAVA_HOME` to a JDK 17 or later before starting.

```sh
LAB=$(mktemp -d)
git clone https://github.com/jdubois/cacheteria.git "$LAB/cacheteria"
cd "$LAB/cacheteria"
git checkout --detach ac05f6a6e0ec00e3cc4a9b92986f2f8b6e940547
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -q -f maven-extension/pom.xml package -Dspotless.check.skip=true
unset CACHETERIA_REMOTE CACHETERIA_REMOTE_SHA256 CACHETERIA_IMMUTABLE_M2
python3 scripts/petclinic-study.py --lab "$LAB/petclinic-study"
```

The committed script was added after that revision, so to replay the
original setup, copy `scripts/petclinic-study.py` from a newer checkout into
`$LAB/cacheteria/scripts/` first. To measure the current code, skip the
`git checkout` line.

The script clones Petclinic, checks out the pinned commit and runs every
scenario below twice. The `default` variant builds Petclinic as shipped. The
`nojacoco` variant adds `-Djacoco.skip=true` to **both** modes. Use
`--variant default` or `--variant nojacoco` to run one. A run takes about
20 minutes. Each variant gets an empty store, `store-default` or
`store-nojacoco`, in the lab directory. It never uses your default
Cacheteria store.

## 2. What the script does

Both modes use `./mvnw -B -ntp` and Maven's ordinary dependency repository.
Plain Maven loads no extension. Cacheteria mode adds the same flags as the
BootUI study:

```sh
-Dmaven.ext.class.path="$EXT" -Dcacheteria.bin="$BIN" -Dcacheteria.dir="$STORE" \
  -Dcacheteria.repo=false -Dcacheteria.daemon=false
```

Each variant first runs one unmeasured plain `clean test` to warm
dependencies and Docker images. Every scenario then runs plain Maven first,
then Cacheteria. The script records wall time with `time.perf_counter()`
and CPU time as user plus system time of Maven and its forked JVMs. **CPU
time excludes work inside Docker containers.** After each build, it
fingerprints the outputs with the [benchmark helper](../scripts/benchmark.py).
It stops on a failed build or when any cached output differs from the plain
output.

| # | Trial | Worktrees and edits | Goals |
|---:|---|---|---|
| 1 | First fill | One plain and one cached worktree, unchanged | `clean test` |
| 2–4 | Clean A–C | Same worktrees | `clean test` |
| 5 | Repeat | Same worktrees | `test` |
| 6 | App edit | Same worktrees, add a constant to `OwnerController` | `test` |
| 7 | One worker | Fresh pair, a different constant | `clean test` |
| 8 | Two workers | Two fresh pairs, a different constant in each pair | Concurrent `-Dtest=!PostgresIntegrationTests clean test` |

The edit adds `private static final int CACHETERIA_EDIT = 256;` (80 for one
worker; 320 and 88 for two workers) to
[OwnerController.java](https://github.com/spring-projects/spring-petclinic/blob/1a87d2987d2cb7bd4247859db286b068cad1c40c/src/main/java/org/springframework/samples/petclinic/owner/OwnerController.java).
It changes the main classes, so every test reruns. Petclinic has no other
module whose results could be reused.

Row 8 excludes `PostgresIntegrationTests` in **both** modes. Its Docker
Compose file binds host port 5432, so two concurrent builds collide. Plain
Maven and Cacheteria each run both workers at once; the time is measured
until both finish.

## Original measurements

All times are seconds. H/M/B are Cacheteria hits, misses and bypasses for
`compile`, `testCompile` and `test`. Use rows 2–4 for the clean medians.
Other scenarios are single observations.

### As shipped

JaCoCo's `prepare-agent` goal adds its agent to Surefire's `argLine`, so
Cacheteria [bypasses Surefire](reference.md) and always reruns the tests.

| # | Trial | Plain wall | Cached wall | Plain CPU | Cached CPU | H/M/B |
|---:|---|---:|---:|---:|---:|---:|
| 1 | First fill | 42.58 | 43.47 | 60.76 | 61.41 | 0/2/1 |
| 2 | Clean A | 42.43 | 41.43 | 59.94 | 56.30 | 2/0/1 |
| 3 | Clean B | 42.37 | 41.51 | 59.76 | 56.11 | 2/0/1 |
| 4 | Clean C | 42.66 | 41.49 | 60.12 | 56.89 | 2/0/1 |
| 5 | Repeat | 41.19 | 41.36 | 56.59 | 56.01 | 0/0/3 |
| 6 | App edit | 42.57 | 42.33 | 60.90 | 59.66 | 0/0/3 |
| 7 | One worker | 42.97 | 42.85 | 61.79 | 60.34 | 0/2/1 |
| 8 | Two workers | 43.56 | 41.85 | 129.94 | 126.79 | 0/2/1 ×2 |

### With `-Djacoco.skip=true`

| # | Trial | Plain wall | Cached wall | Plain CPU | Cached CPU | H/M/B |
|---:|---|---:|---:|---:|---:|---:|
| 1 | First fill | 40.07 | 41.04 | 52.18 | 55.63 | 0/3/0 |
| 2 | Clean A | 39.81 | 4.75 | 51.73 | 17.50 | 3/0/0 |
| 3 | Clean B | 39.59 | 4.82 | 52.93 | 17.64 | 3/0/0 |
| 4 | Clean C | 39.81 | 4.82 | 53.14 | 17.37 | 3/0/0 |
| 5 | Repeat | 38.50 | 4.68 | 47.41 | 17.36 | 1/0/2 |
| 6 | App edit | 39.57 | 39.65 | 51.95 | 51.94 | 0/1/2 |
| 7 | One worker | 39.92 | 39.84 | 53.14 | 52.86 | 0/3/0 |
| 8 | Two workers | 38.95 | 39.19 | 113.04 | 113.00 | 0/3/0 ×2 |

On rows 5 and 6, both compiler goals bypassed the cache because Maven had
already marked them incremental in the existing `target/`.

**All 18 output comparisons matched**, including each concurrent worker.
The fingerprints compared relative paths and SHA-256 digests of 76 files
per build (75 without the Postgres test): class files and Surefire XML
results, with test names and outcomes sorted and elapsed time ignored.
Every plain build and every build that ran tests reported 83 cases (81
without Postgres), with no failures, errors or skips. A Surefire hit
restores reports without running the tests, including the MySQL and
Postgres containers. Matching reports aren't evidence that rerunning those
tests would pass. This study stopped before JAR packaging.

## Second run

To check the committed script, the whole study ran again the same evening,
from a new lab directory with empty stores. Clean medians were 42.59 s to
41.69 s as shipped (2.1% elapsed, 7.1% CPU saved) and 39.85 s to 4.80 s with
JaCoCo skipped (88.0% elapsed, 67.0% CPU saved). Hit, miss and bypass counts
were identical to the original run. Edit and worktree scenarios again took
within about a second of plain Maven. All 18 output comparisons matched.
