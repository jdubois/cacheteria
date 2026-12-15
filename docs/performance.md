# Performance: build time, CPU and disk usage

[Seven-project benchmark](#clean-builds-across-seven-projects) ·
[BootUI study](#bootui-cli) · [Parallel builds](#working-in-parallel) ·
[Measure your project](#estimate-the-gain-for-your-project)

## Clean builds across seven projects

On 14 December 2026, a warm shared cache cut the BootUI CLI build from
**114.27 s to 7.12 s**. Petclinic took **43.40 s versus 42.83 s**, a
difference small enough to be noise. Both reported **100% hit rates**.
BootUI reused 10 of 25 goals, including tests. Petclinic reused only 4
of 16 and ran tests fresh under the then-default `strict`
[Testcontainers policy](reference.md#testcontainers). The current default is `auto`.

| Workload (raw results) | Cache off | First fill | Warm, private | Warm, shared | Shared hits / all goals |
|---|---:|---:|---:|---:|---:|
| [BootUI CLI + dependencies](../benchmarks/2026-12-14/boot-ui.json) | 114.273 s | 120.216 s | 8.189 s | 7.120 s | 10/25 |
| [Druid core, selected tests](../benchmarks/2026-12-14/druid-core.json) | 96.216 s | 102.885 s | 22.333 s | 21.939 s | 4/9 |
| [OpenFeign, selected modules](../benchmarks/2026-12-14/feign.json) | 43.775 s | 45.362 s | 4.056 s | 3.737 s | 24/80 |
| [Spring Petclinic](../benchmarks/2026-12-14/petclinic.json) | 43.398 s | 44.362 s | 42.299 s | 42.827 s | 4/16 |
| [jsoup](../benchmarks/2026-12-14/jsoup.json) | 13.268 s | 14.270 s | 7.150 s | 6.950 s | 3/17 |
| [Hutool, selected tests, `-T 4`](../benchmarks/2026-12-14/hutool-t4.json) | 10.026 s | 11.639 s | 8.283 s | 8.219 s | 5/34 |
| [Generated eight-module reactor](../benchmarks/2026-12-14/synthetic.json) | 5.210 s | 6.824 s | 2.276 s | 2.041 s | 32/57 |

These are median wall times for unchanged clean builds, two trials per
mode for pinned projects and three for the generated reactor. **Cache off**
loads the extension with caching disabled. **First fill** starts with an
empty output store, not empty Maven dependencies. **Private** starts an
engine for each invocation; **shared** connects to a running instance.
The first fill was slower on every project.

The [harness](../scripts/benchmark.py) ran on an Apple M1 Pro (10 cores,
32 GiB, macOS 27.2.1 arm64) at Cacheteria
[`2b717832ea30`](https://github.com/jdubois/cacheteria/commit/2b717832ea3076f8af32c8a0f909de93e4f6fb83)
with Maven 3.10.3 and repository isolation off. SHA-256 comparisons
matched the uncached controls for classes, normalized JAR contents and
Surefire outcomes where produced. That checks restored results, not
whether skipped tests would still pass.

In fresh worktrees, BootUI took **5.95 s** unchanged and **20.28 s**
after a CLI bytecode change. For six simultaneous OpenFeign worktrees
with different edits, the median time until all finished fell from
**67.04 s to 17.55 s**. These are local builds, not hosted CI or total
agent task times. [Reproduce the benchmarks](#other-reproducible-benchmarks).

## BootUI CLI

The [README](../README.md#when-does-it-help) uses a separate study on the
same Mac and [BootUI revision](https://github.com/jdubois/boot-ui/tree/2eeee5391e7003fdcbbfef1dc6729f4814191709).
It compares **plain Maven without the extension** with **a private engine**
using BootUI's Maven 3.10.2 wrapper. Median time for repeat clean tests
fell from **112.97 s to 7.30 s**, saving 105.67 s (93.5%).

The same three clean reruns used **95.7% less CPU time**. The median fell
from 394.58 to 17.06 CPU-seconds, saving 377.52 CPU-seconds per build.
CPU time adds up work across cores, so it can exceed the time you spend
waiting. Both percentages compare the medians of the plain and cached runs
in [trials 2, 3 and 8](reproduce-bootui.md#original-measurements).

![BootUI elapsed time in seconds. The first build took slightly longer. Repeat clean builds, application edits and two parallel builds finished faster.](images/bootui-wall-time.svg)

The study ran `./mvnw -pl bootui-cli -am test` with or without `clean`. The
**app** in the chart is BootUI's command-line application (`bootui-cli`).
The build also included its shared library (`bootui-engine`), the parent
and the agent bridge. It did not measure packaging,
Failsafe, Spring, Quarkus, frontend or end-to-end builds. The first fill was
slower than plain Maven.

[Reproduce the study and see all trials](reproduce-bootui.md) ·
[Disk usage](#disk-usage) · [Agent setup](worktrees.md)

### What made the difference?

Of 16,451 reported cases, 15,364 belonged to the engine. A Surefire hit
restored those reports **without executing those tests again**. On the first
warm clean run, ten hits restored 7,142 files:

| Module | Compile Java | Compile Kotlin tests | Compile Java tests | Surefire |
|---|---|---|---|---|
| Agent bridge | Restored | — | Restored | Restored reports |
| Engine | Restored | Restored | Restored | Restored reports |
| CLI | Restored | — | Restored | Restored reports |

Both `kotlin:test-compile` and `compiler:testCompile` hit in the engine.
Maven still ran 15 unsupported goals, including resource processing and
POM flattening. Use the [dashboard](dashboard.md#why-did-this-build-take-longer)
to see which goals account for the remaining time in your build.

### Working in one checkout

The developer sequence used one checkout per mode and a previously populated
store. It measured only the wait for Maven, not time spent editing.

| Consecutive builds | Plain Maven | Cacheteria | Saved |
|---|---:|---:|---:|
| Start clean (trial B) | 110.36 s | 7.22 s | 103.14 s |
| Repeat without cleaning | 112.23 s | 30.38 s | 81.85 s |
| Change a CLI buffer size, don't clean | 110.22 s | 43.15 s | 67.07 s |
| **Total** | **332.81 s** | **80.75 s** | **252.06 s** |

On both non-clean runs Maven handled all seven compiler goals. The CLI edit
reran CLI tests but left the other reports reusable. By contrast, a clean
build after changing **engine bytecode** ran both engine and CLI tests:
118.35 s versus 99.65 s, only 18.70 s saved.

If you normally run just a few tests, expect less. With three selected classes
(203 cases), median edit time fell from 34.43 s to 33.36 s. Including the
initial fill, the entire four-build loop was **4.90 s slower** with
Cacheteria (144.48 s versus 139.58 s).

### Working in parallel

Scripts simulated agents making different CLI edits in fresh Git worktrees.
Each had its own `target/` and shared a primed store. Each cached worker
restored 6,926 files while running its own CLI compilation and tests.

| Workload | Plain elapsed | Cached elapsed | Plain CPU | Cached CPU |
|---|---:|---:|---:|---:|
| One worktree | 110.49 s | 20.87 s | 383.78 s | 53.43 s |
| Two concurrent worktrees | 177.59 s | 33.80 s | 927.71 s | 125.43 s |

Two workers saved **143.79 s until both finished** and used **86.5% less
CPU time**. CPU seconds add across cores and processes; elapsed time doesn't.
One pair per concurrency level was measured. This excludes Git setup, model
inference and editing. It isn't a measurement of energy, bills or total agent
task duration.

The single CLI edit reused seven goals and saved 89.62 s. The engine edit
reused six but saved only 18.70 s. The difference was **which** goals hit:
the expensive engine tests had to run after the engine changed.

## Disk usage

On **BootUI**, two isolated Git worktrees used **408.44 MiB instead of
541.70 MiB**, saving **133.27 MiB (24.6%)**. This was a separate experiment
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
| Plain Maven, one repository per agent | 69.50 MiB | Yes |
| Cacheteria, shared release pool and private installs | **36.67 MiB** | Yes |
| Plain Maven, one shared repository | 35.23 MiB | No |

Cacheteria used **47.2% less space than two independent Maven repositories**.
The first build put 305 verified release files into the shared pool. The
second read them there instead of keeping another full copy. Compared with
Maven's usual shared repository, Cacheteria used **1.45 MiB more** in exchange
for isolated installs and reusable build outputs.

**What about the build outputs themselves?** In the separate BootUI disk
experiment, 44.50 MiB of cacheable outputs fit in a 16.58 MiB store, including
indexes, mostly thanks to compression. A second worktree restored 7,142 files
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

For a live view of the timeline and cache decisions, use the
[dashboard](dashboard.md). To keep reports for comparison, use the
following procedure.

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

**Cache opportunities** ranks up to five completed goals that ran without
a hit, excluding failures. Each row names the execution and suggests what
to check. Its duration is an observed cost, not a promise that the goal
can be cached. The full table includes hits and failures too:

| Outcome | What happened |
|---|---|
| `hit` | Restored a previous result. The duration includes lookup and restore. |
| `miss` | Ran the goal and saved its outputs. Compare the first build or changed inputs with the next run. |
| `bypass` | Maven ran the goal because a safety check or cache operation prevented reuse. Check the reason and Maven log. |
| `unsupported` / `disabled` | No matching rule, an optional rule is off, or caching is disabled or unavailable. |
| `unsaved` / `failed` | Maven ran the goal but the result couldn't be stored, or execution failed. Check Maven's verdict. |

**Estimated goal time saved** subtracts each hit's full cost (including
lookup and publication) from the time Maven spent producing that result,
then sums the differences. A negative total is shown as **time added**.
The report shows how many hits had original timings. It excludes older
entries without them. Machine load and the producer's environment can
differ from today's build.

**Stored work is not time saved.** It measures just the Maven execution
time of successful misses. A fully warm build can show zero stored work.
Goal durations include cache overhead and may overlap in parallel or nested
builds. Report elapsed time starts after Maven reads the projects, so use
the external `time` results for the end-to-end comparison. Repeat after
a typical edit to see which expensive goals still hit.

### Other reproducible benchmarks

The [seven-project benchmark](#clean-builds-across-seven-projects) uses
[`scripts/benchmark.py`](../scripts/benchmark.py), not the separate
[BootUI wrapper study](reproduce-bootui.md). It builds local tools without
installing a snapshot and uses temporary stores. From the Cacheteria root
with Python 3, Git and the [source prerequisites](build-from-source.md#native-tools),
set `JAVA_HOME_21` and `JAVA_HOME_25` to the respective JDK homes. The
recorded runs used Homebrew OpenJDK 21.0.13.1 and 25.0.5.1, Python 3.15.3,
Cargo 1.100.1 and a running Docker engine.

```sh
# Run sequentially, writing new results outside the checkout.
out=$(mktemp -d)
python3 scripts/benchmark.py --suite synthetic --trials 3 \
  --compare benchmarks/baseline.json --save-baseline "$out/synthetic.json"

# Use the tools just built. BootUI, Feign and Petclinic use JDK 25.
for project in boot-ui jsoup druid-core feign petclinic; do
  python3 scripts/benchmark.py --suite oss --projects "$project" \
    --no-build --trials 2 --save-baseline "$out/$project.json" || break
done

# The pinned Hutool targets Java 8 and needs the Java 8 JAXB API on JDK 21.
MAVEN_ARGS=-Dmaven.compiler.release=8 python3 scripts/benchmark.py \
  --suite oss --projects hutool-t4 --no-build --trials 2 \
  --save-baseline "$out/hutool-t4.json"

# Compare two revisions back-to-back on the same machine
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main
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
JVM. The [historical baseline](../benchmarks/baseline.json) used Maven
3.9.9 and an earlier schema. Compare modes within a run, not revisions
across different toolchains. Use the [dated results](../benchmarks/2026-12-14)
for the measurements above.
