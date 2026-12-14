# Performance: build time, CPU and disk usage

On [BootUI 2.7.0](https://github.com/jdubois/boot-ui/tree/e5c4b8dadfa23ac755a336e8b461b5e6dbb6b422),
an unchanged clean test run took **113.60 s with plain Maven and 25.46 s with
a warm cache**. That's 88.14 s less waiting, or 77.6%, comparing medians of
three runs per mode. Reusing the test results of a large shared library
accounted for most of the improvement.

The same three clean reruns used **85.1% less CPU time**. The median fell
from 400.05 to 59.67 CPU-seconds, saving 340.38 CPU-seconds per build.
CPU time adds up work across cores, so it can exceed the time you spend
waiting. Both percentages compare the medians of the plain and cached runs
in [trials 2, 3 and 8](reproduce-bootui.md#original-measurements).

![BootUI elapsed time in seconds. The first build took slightly longer. Repeat clean builds, application edits and two parallel builds finished faster.](images/bootui-wall-time.svg)

This is the December 2026 **Cacheteria impact report** study, not a full
BootUI build or a GitHub-hosted runner benchmark. It ran
`./mvnw -pl bootui-cli -am test` with or without `clean` on one Mac. The
**app** in the chart is BootUI's command-line application (`bootui-cli`).
The build also included its shared library (`bootui-engine`), the parent
and the agent bridge. It did not measure packaging,
Failsafe, Spring, Quarkus, frontend or end-to-end builds. The first fill was
slower than plain Maven.

[Reproduce the study and see all trials](reproduce-bootui.md) ·
[Disk usage](#disk-usage) · [Agent setup](worktrees.md)

## What made the difference?

Of 16,451 reported cases, 15,364 belonged to the engine. A Surefire hit
restored those reports **without executing those tests again**. On the first
warm clean run, eight hits restored 5,027 files:

| Module | Compile Java | Compile Java tests | Surefire |
|---|---|---|---|
| Agent bridge | Restored | Restored | Restored reports |
| Engine | Restored | Ran normally | Restored reports |
| CLI | Restored | Restored | Restored reports |

Kotlin had already compiled test fixtures into the engine's output directory,
so the Java test compiler bypassed the cache. Maven startup, resources, POM
flattening and other work still ran. That's why **100% of lookups hitting**
didn't mean an instant build: the one bypass wasn't counted in the hit rate.

The study predates [default Kotlin caching](reference.md#supported-goals).
On a repeat clean build today, both `bootui-engine kotlin:test-compile` and
`bootui-engine compiler:testCompile` can hit. The figures above don't include
those savings.

## Working in one checkout

The developer sequence used one checkout per mode and a previously populated
store. It measured only the wait for Maven, not time spent editing.

| Consecutive builds | Plain Maven | Cacheteria | Saved |
|---|---:|---:|---:|
| Start clean (trial B) | 112.26 s | 25.46 s | 86.80 s |
| Repeat without cleaning | 114.70 s | 33.19 s | 81.51 s |
| Change a CLI buffer size, don't clean | 115.74 s | 44.81 s | 70.93 s |
| **Total** | **342.70 s** | **103.46 s** | **239.24 s** |

On both non-clean runs Maven handled all six compiler goals. The CLI edit
reran CLI tests but left the other reports reusable. By contrast, a clean
build after changing **engine bytecode** ran both engine and CLI tests:
119.41 s versus 116.18 s, only 3.23 s saved.

If you normally run just a few tests, expect less. With three selected classes
(203 cases), median edit time fell from 34.22 s to 32.98 s. Including the
initial fill, the entire four-build loop went from 136.87 s to 136.36 s.
That half-second difference could be noise.

## Working in parallel

Scripts simulated agents making different CLI edits in fresh Git worktrees.
Each had its own `target/` and shared a primed store. Each cached worker
restored 4,811 files while running its own CLI compilation and tests.

| Workload | Plain elapsed | Cached elapsed | Plain CPU | Cached CPU |
|---|---:|---:|---:|---:|
| One worktree | 117.37 s | 39.10 s | 402.58 s | 90.30 s |
| Two concurrent worktrees | 140.63 s | 44.30 s | 868.45 s | 192.81 s |

Two workers saved **96.33 s until both finished** and used about **78% less
CPU time**. CPU seconds add across cores and processes; elapsed time doesn't.
One pair per concurrency level was measured. This excludes Git setup, model
inference and editing. It isn't a measurement of energy, bills or total agent
task duration.

The single worker and the engine edit each logged **five hits, three misses
and one bypass**. Those five hits saved 78.27 s for the CLI edit versus 3.23 s
for the engine edit. Compare the cost of the goals you reuse, not just the
hit rate.

## Disk usage

On **BootUI**, two isolated Git worktrees used **374.82 MiB instead of
541.16 MiB**, saving **166.34 MiB (30.7%)**. This was a separate experiment
from the timing runs. Instead of giving each worktree a complete Maven
repository, Cacheteria shared verified dependencies and kept local installs
private. We counted both build trees and either the two Maven repositories
or the entire Cacheteria store. [See the measurements and reproduce them](storage.md#bootui-disk-usage-across-two-worktrees).

**The baseline matters.** Plain Maven normally shares one writable repository.
If that's what you use, a build cache can add space. To illustrate the
difference, we also measured a smaller project, **Cacheteria's own Maven
extension**, with three setups. These are allocated sizes reported by `du`.

| Two worktrees after `clean verify` | Disk used | Are local installs isolated? |
|---|---:|---|
| Plain Maven, one repository per agent | 111.77 MiB | Yes |
| Cacheteria, shared release pool and private installs | **57.60 MiB** | Yes |
| Plain Maven, one shared repository | 56.25 MiB | No |

Cacheteria used **48.5% less space than two independent Maven repositories**.
The first build put 432 verified release files into the shared pool. The
second read them there instead of keeping another full copy. Compared with
Maven's usual shared repository, Cacheteria used **1.35 MiB more** in exchange
for isolated installs and reusable build outputs.

**What about the build outputs themselves?** In the separate BootUI disk
experiment, 32.54 MiB of cacheable outputs fit in a 10.97 MiB store, including
indexes, mostly thanks to compression. A second worktree restored 5,027 files
without adding another output blob. Those are logical sizes, not a reduction
in total disk use: each checkout still needs real files in `target/`.

See [disk measurements and reproduction steps](storage.md) for both experiments,
including filesystem overhead and how to measure your own project.

## Estimate the gain for your project

Start with the part of the build that makes you wait. An expensive test
suite in a library that rarely changes is a better candidate than many
fast tests in a module you edit every time. Slow compilation matters most
when you frequently start without classes, as in new worktrees. If your
normal loop is incremental, measure that too.

1. Warm Maven dependencies first. Time your usual command without the
   extension, with an empty Cacheteria store, then with the same store primed.
2. Repeat representative edits, including a change to a shared module.
   Compare medians, include the fill cost, and check the outputs against a
   fresh build. For CI, include tool setup and cache transfer in job time.
3. Check the per-goal log. If most time goes to unsupported plugins, tests
   that must always run or repeated cache misses, plain Maven may be faster.

### Analyze a local build

With the [extension loaded](README.md#enable-the-extension), record two
builds of the same revision. Keep the first report outside `target/` so
the next `clean` doesn't remove it. This example keeps the usual Maven
repository and uses a new temporary store to isolate the cost of goal reuse.

```sh
trial=$(mktemp -d)
for run in first repeat; do
  time mvn -Dcacheteria.repo=false -Dcacheteria.dir="$trial/cache" \
    -Dcacheteria.analyze=true clean verify || break
  cp target/cacheteria-analysis.json "$trial/$run.json"
  "$CACHETERIA_BIN" analyze "$trial/$run.json" --html "$trial/$run.html"
done
time mvn -Dcacheteria.enabled=false clean verify
```

`cacheteria analyze [REPORT] [--html PATH.html]` works offline. With no
path it reads `target/cacheteria-analysis.json`. Maven prints the actual
path, which can differ with `-f`, `-pl` or a custom build directory. The
JSON and optional self-contained HTML stay local. They include project
names and diagnostic labels, so review them before sharing.

Read the slowest rows first:

| Outcome | What happened |
|---|---|
| `hit` | Restored a previous result. The duration includes lookup and restore. |
| `miss` | Ran the goal and saved its outputs. Compare the first build or changed inputs with the next run. |
| `bypass` | Maven ran the goal because a safety check or cache operation prevented reuse. Check the reason and Maven log. |
| `unsupported` / `disabled` | No matching rule, an optional rule is off, or caching is disabled or unavailable. |
| `unsaved` / `failed` | Maven ran the goal but the result couldn't be stored, or execution failed. Check Maven's verdict. |

**Stored work is not time saved.** It measures just the Maven execution
time of successful misses. A fully warm build can show zero stored work.
Goal durations include cache overhead and may overlap in parallel or nested
builds. Report elapsed time starts after Maven reads the projects, so use
the external `time` results for the end-to-end comparison. Repeat after
a typical edit to see which expensive goals still hit.

### Testcontainers benchmark

With Docker running and the release engine and extension built, run:

```sh
python3 scripts/testcontainers.py --image postgres:17 --tool flyway --count 100 --trials 3
python3 scripts/testcontainers.py --image mysql:8.4.6 --tool liquibase --count 100 --trials 3
```

The [fixture benchmark](../scripts/testcontainers.py) copies the test project
into a temporary directory with an isolated store. It starts a new JVM and
container for every trial. The test checks every seeded row, then deletes
them all. A warm run must see the original rows and a fixture hit, and an
edited seed must miss and return the new values. Both tools work with both
databases. Startup includes any image pull. Compare median setup after
startup separately from Maven wall time: compilation can also hit, and
restoring a dump can cost more than a short migration. This synthetic
workload is not a Spring Petclinic measurement.

### Other reproducible benchmarks

The repository's [benchmark harness](../scripts/benchmark.py) is separate
from the historical study above. It builds local tools without installing a snapshot, uses
temporary stores and keeps Maven's normal dependency repository. From the
Cacheteria root with Python 3, Git and the [source prerequisites](README.md#from-source):

```sh
# Generated eight-module reactor against the recorded synthetic baseline
python3 scripts/benchmark.py --suite synthetic --trials 3 --compare benchmarks/baseline.json

# Compare two revisions back-to-back on the same machine
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main

# Include pinned jsoup, druid-core, hutool-t4 and feign projects
python3 scripts/benchmark.py --suite all --trials 2 --html /tmp/cacheteria-audit.html

# Opt in to either or both larger projects (not included by default)
python3 scripts/benchmark.py --suite oss --projects boot-ui,petclinic --trials 1
```

`boot-ui` runs `-pl bootui-cli -am clean test`, not the full repository.
`petclinic` runs `clean verify`, including executable JAR packaging. Use
`JAVA_HOME_25` to select JDK 25 for these projects and start Docker to run
Petclinic's database tests; the project can skip them without Docker. For
each trial the harness also restores in a fresh detached Git worktree
(`relocated`), then changes the CLI response buffer or Petclinic's pet list
capacity (`leaf_edit`) and checks that the edit actually changed bytecode.

The harness compares SHA-256 fingerprints of classes, normalized JAR entries
and Surefire outcomes **after each trial**, including `-T 4` and every
parallel worker. Edits use uncached controls with the same source changes.
Control builds and hashing are outside the cached build timer but can
substantially increase total audit time.

In schema 2, `goals` includes unsupported, disabled and bypassed executions;
`hit_pct` still counts only hits and misses. Missing timings are `null`
(`—` in reports), not zero. Private-engine `lookup_ms` includes restoring
files to staging; there is no separate `restore_ms` for staged lookups.
Shared-instance engine timings aren't available from Maven's trace.
`publish_ms` sums Java's staged file validation and publication time.
The harness also exercises edits, 1/2/4/6 concurrent worktrees and simulated
CI restores. `mean_agent_s` averages each worker's own elapsed time, while
`wall_s` measures the group from start to last completion. Use `--pdf`
with a path and Chrome/Chromium for a PDF, or `MVN=mvnd` for a warm Maven
JVM. Treat [baseline.json](../benchmarks/baseline.json) as a historical
reference, not a hardware-independent threshold.
