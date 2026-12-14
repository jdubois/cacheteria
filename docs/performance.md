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
[Spring Petclinic comparison](#spring-petclinic-a-neutral-second-benchmark) ·
[Disk usage](#disk-usage) · [Agent setup](worktrees.md)

## When does Cacheteria help?

Cacheteria saves time only when Maven would otherwise **rerun an expensive,
supported goal whose inputs haven't changed**. In practice, that's mostly
test runs. The BootUI and Petclinic studies suggest this checklist:

| Your situation | Expect | Why |
|---|---|---|
| Multi-module build where you edit a few modules and others have slow tests | **Large savings** | Unchanged modules restore their test reports. BootUI's CLI edits saved 70–78 s. |
| Fresh Git worktrees, `clean` builds or new CI runners | **Large savings** if the item above also applies | Each starts with an empty `target/`, so plain Maven rebuilds and retests everything. |
| Several agents or worktrees building the same code | Savings per worktree, plus less disk than one Maven repository each | They share one store. Two BootUI workers finished in 44 s instead of 141 s. |
| Rebuilding code the store has already seen, after `clean` or in a fresh tree | **Large savings** | Every supported goal can hit. Petclinic without coverage: 40 s to 5 s. |
| Single-module project, and you change its code | **Almost none** | Every test depends on the changed classes and reruns. |
| JaCoCo or another Java agent in Surefire's `argLine` | **Almost none** | Tests always run, so only compilation is reused. Petclinic as shipped saved 2%. |
| Time mostly in unsupported goals: frontend, packaging plugins, integration tests, code generation | **Little** | Those goals run normally unless an [optional rule](reference.md#optional-goals) applies. |

**Lots of tests?** That's the main source of savings, but only for tests
in modules you didn't change. Tests in the module you edit, and in every
module that depends on it, run again. Editing a shared library saves little:
BootUI's engine edit saved 3.23 s out of 119 s. A hit also skips tests that
depend on databases, networks or environment variables, so make sure those
are [declared inputs](reference.md#when-reuse-is-unsafe) or excluded.

**Slow compilation?** That helps less than you might expect. Cacheteria
reuses compiler output only when `target/` has no previous classes, as after
`clean` or in a fresh worktree. Without `clean`, Maven's own incremental
compiler handles it and Cacheteria bypasses that goal. In both studies,
compilation was a small part of build time. We haven't measured a project
dominated by compilation.

**Without `clean`, in one checkout?** Maven still reruns tests on every
`test` or `verify`, so test reuse still helps. An unchanged BootUI repeat
took 33 s instead of 115 s.

The first build costs slightly more than plain Maven (1–4% in both studies)
while it fills the store. To check your own project, see
[estimate the gain](#estimate-the-gain-for-your-project).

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

## Spring Petclinic: a neutral second benchmark

Cacheteria's author also wrote BootUI, whose large shared library and
thousands of tests suit a build cache. To check a project we didn't choose
for that, the same scenarios ran on
[Spring Petclinic](https://github.com/spring-projects/spring-petclinic/tree/1a87d2987d2cb7bd4247859db286b068cad1c40c):
one module, 83 tests, MySQL and Postgres tests in Docker, and JaCoCo
coverage enabled in its POM.

As shipped, a repeat `clean test` took **42.43 s with plain Maven and
41.49 s with a warm cache**, saving only 2.2% of elapsed time and 6.1% of
CPU time. Adding `-Djacoco.skip=true` to both modes raised the savings to
**87.9%** (39.81 s to 4.82 s) and 66.9% of CPU time. All are medians of
three runs, and all 18 output comparisons matched.

![Spring Petclinic elapsed time in seconds, as shipped and with JaCoCo skipped. As shipped, every scenario took about as long as plain Maven. With JaCoCo skipped, a repeat clean build fell from 39.81 to 4.82 seconds; other scenarios took as long as plain Maven.](images/petclinic-wall-time.svg)

| Repeat `clean test`, median of three | Plain wall | Cached wall | Plain CPU | Cached CPU |
|---|---:|---:|---:|---:|
| BootUI (above) | 113.60 s | 25.46 s | 400.05 s | 59.67 s |
| Petclinic as shipped | 42.43 s | 41.49 s | 59.94 s | 56.30 s |
| Petclinic, `-Djacoco.skip=true` | 39.81 s | 4.82 s | 52.93 s | 17.50 s |

Three differences explain the gap:

- **Coverage forces tests to run.** JaCoCo's agent in Surefire's `argLine`
  makes Cacheteria [bypass the test goal](reference.md#when-reuse-is-unsafe).
  Only the two compiler goals were reused, saving about a second.
- **One module leaves nothing to reuse after an edit.** Any source change
  reruns every test. Even with JaCoCo skipped, an application edit, a fresh
  worktree with an edit and two parallel worktrees all took within about a
  second of plain Maven in two separate runs. BootUI saved time because
  unchanged engine tests were reused; its engine edit saved only 3.23 s.
- **Over half of the skipped time is in Docker tests.** About 13 s of each plain
  build ran the MySQL test and 6 s the Postgres test. A Surefire hit restores
  their reports without starting either container, which is the case the
  [README warns about](../README.md). CPU times don't count work inside
  containers.

Petclinic ran on JDK 27.0.1.1 and BootUI on JDK 25.0.5.1, so compare
patterns rather than exact seconds. Apart from the clean medians, each
scenario is one pair. The parallel scenario excluded the Postgres test in
both modes because its Docker Compose file binds port 5432. Disk usage
wasn't measured. [Reproduce the study and see all trials](reproduce-petclinic.md).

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

1. Warm Maven dependencies first. Time your usual command without the
   extension, with an empty Cacheteria store, then with the same store primed.
2. Repeat representative edits, including a change to a shared module.
   Compare medians, include the fill cost, and check the outputs against a
   fresh build. For CI, include tool setup and cache transfer in job time.
3. Check the per-goal log. If most time goes to unsupported plugins, tests
   that must always run or repeated cache misses, plain Maven may be faster.

### Other reproducible benchmarks

The repository's [benchmark harness](../scripts/benchmark.py) is **separate
from BootUI**. It builds local tools without installing a snapshot, uses
temporary stores and keeps Maven's normal dependency repository. From the
Cacheteria root with Python 3, Git and the [source prerequisites](README.md#from-source):

```sh
# Generated eight-module reactor against the recorded synthetic baseline
python3 scripts/benchmark.py --suite synthetic --trials 3 --compare benchmarks/baseline.json

# Compare two revisions back-to-back on the same machine
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main

# Include pinned jsoup, druid-core, hutool-t4 and feign projects
python3 scripts/benchmark.py --suite all --trials 2 --html /tmp/cacheteria-audit.html
```

The harness checks SHA-256 fingerprints of classes, normalized JAR entries
and Surefire outcomes against uncached reference builds. It also exercises
edits, 1/2/4/6 concurrent worktrees and simulated CI restores. Use `--pdf`
with a path and Chrome/Chromium for a PDF, or `MVN=mvnd` for a warm Maven
JVM. Treat [baseline.json](../benchmarks/baseline.json) as a historical
reference, not a hardware-independent threshold.
