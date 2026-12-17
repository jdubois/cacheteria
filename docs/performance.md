# Performance: build time, CPU and disk usage

[Spring Boot builds](#spring-boot-builds) · [Seven-project benchmark](#clean-builds-across-seven-projects) ·
[BootUI CLI study](#bootui-cli) · [Parallel builds](#working-in-parallel) ·
[Measure your project](#estimate-the-gain-for-your-project)

## BootUI fork coverage comparison

On 17 December 2026 the [hosted pilot](https://github.com/jdubois/cacheteria/actions/runs/50028391010)
compared the [pinned BootUI](https://github.com/jdubois/boot-ui/tree/48397ea9713e7378088cbbf0a1ee32585cd0fde3)
engine and agent bridge on Ubuntu 24.04, Temurin 17 and the project's Maven
wrapper (`-T 1C -Pcoverage -pl bootui-engine -am clean verify`). Both consumers
restored the same run-specific 22.8 MB archive. The first forced fresh tests;
the second opted into [numbered forks](reference.md#jacoco-coverage).

| Job | Maven wall time | Whole job, including tool build and transfer | Outcome |
|---|---:|---:|---|
| [Producer](https://github.com/jdubois/cacheteria/actions/runs/50028391010/job/154219484799) | 282.38 s | 396 s | Saved both suites; cache save step 2 s |
| [Fresh tests](https://github.com/jdubois/cacheteria/actions/runs/50028391010/job/154223659621) | 154.01 s | 249 s | Maven passed; exact coverage comparison failed |
| [Restored tests](https://github.com/jdubois/cacheteria/actions/runs/50028391010/job/154223659731) | 16.17 s | 106 s | Matched producer reports, fork bytes and merged coverage |

All three reported the same 15,828 test outcomes, including 13 skips, and
passed Maven's JaCoCo checks. The independent fresh execution covered 93,135
engine lines versus 93,127 for the producer. Both modules' coverage digests
differed. **This is not evidence of equivalent fresh coverage.** Keep fork
reuse opt-in. Timings describe one pair of consumer jobs (restore steps 1 s
and 2 s respectively), not the full BootUI build or an amortized CI saving.
The producer cost is separate.

The manual [comparison workflow](../.github/workflows/bootui-coverage.yml)
fails on any difference in sorted test outcomes, method/class counters or
source-line coverage. The restore job also requires matching raw fork data.
Only run it for trusted sources: it transfers test reports and coverage via
a run-specific GitHub Actions cache. No release or BootUI change is required.

### BootUI restore and eviction profile

One local JDK 17 warm run of the coverage reactor above restored 6,945
files (54.2 MB uncompressed). `CACHETERIA_TRACE=1` recorded 8.85 s for
keys, 1.75 s for engine writes and 10.19 s for Java publication, including
5.71 s for engine test compilation outputs. These are summed phase timings,
not independent wall-time savings. The next measurement to repeat on a
quiet host is publication into a mixed Kotlin/Java output directory.

The nine-entry local store referenced 22.3 MB of blobs. On separate copies
of that store, [`gc --verbose`](storage.md#reclaim-space) evicted nothing at
BootUI's 48 MiB limit. At 16 MiB it evicted the engine compiler result;
at 8 MiB it also evicted test compilation and the 119.56 s Surefire result.
The last two limits are stress tests. This subset is not the entire CI
store and does not establish a benefit from changing the retention policy.

## Spring Boot builds

On 15 December 2026, both applications reused their executable Spring Boot
JARs and **restored Surefire reports without rerunning tests**. The two
experiments used different Maven commands and controls:

| Workload (raw results) | Uncached | Warm | Goals reused |
|---|---:|---:|---:|
| [Spring Petclinic](../benchmarks/2026-12-15/petclinic.json) · `mvn clean verify` | 45.514 s | **7.729 s** | 6/16 |
| [BootUI Spring sample](../benchmarks/2026-12-15/bootui-spring-package.json) · repeat `mvn package` | 98.512 s | **4.488 s** | 3/10 |

Both ran on an Apple M1 Pro with Maven 3.10.3, Docker running, repository
isolation off and Cacheteria
[`26b9aae`](https://github.com/jdubois/cacheteria/commit/26b9aae678c00f0c8161093b0ed6ae03dd7f59a8).
SHA-256 fingerprints of classes, normalized JAR contents and Surefire
outcomes matched the corresponding uncached builds.

### Spring Petclinic

The [pinned Petclinic project](https://github.com/spring-projects/spring-petclinic/tree/1a87d2987d2cb7bd4247859db286b068cad1c40c)
ran on JDK 25. The table compares the median of two runs with caching
disabled against two with a warm shared engine. The extension was loaded
in both modes. The first fill took 44.197 s. After a bytecode change, only
one goal hit and the build took 52.354 s.

**What changed since [14 December](#clean-builds-across-seven-projects)?**
In a [separate comparison](../benchmarks/2026-12-15/petclinic-matched.json),
we alternated the two revisions on the same machine, four warm runs each.
Median time fell from **32.602 s to 5.843 s**. The earlier revision reused
four goals but ran the tests and repackaged the JAR. The new revision
reused both under [Testcontainers Auto](reference.md#testcontainers) and
[Spring Boot main JAR support](reference.md#supported-goals).
The cache occupied 195.76 MiB after the benchmark, including edits, versus
[1.75 MiB in the earlier run](../benchmarks/2026-12-14/petclinic.json).

### BootUI Spring sample

This is the [Spring sample application](https://github.com/jdubois/boot-ui/tree/cfd156ae4ab4eb555d75d14abe9606fb6028a11f/bootui-spring-sample-app),
not the [CLI study](#bootui-cli). We ran `mvn package` on JDK 27 in the
sample module with its dependencies already installed. The table compares
one repeat build without the extension to the median of three repeats with
a warm private engine (5.132, 4.488 and 4.080 s). Neither side used `clean`.
With an empty `target/`, plain Maven took 104.983 s, the first cache fill
took 108.512 s and a warm build restored five goals in 4.521 s.

The control reported 400 passes and three skips: an optional benchmark and
two inapplicable conformance tests. We [declared those three skips](reference.md#expected-skips)
for Surefire's `default-test` execution so Auto could save the results. All 55 warm
XML reports matched the first fill byte for byte. Renaming one test method
reran Surefire (94.417 s for the build). Without Docker, Auto bypassed test
reuse and the MySQL and PostgreSQL tests skipped, just as in plain Maven.

The large saving is **versus plain Maven**. In [six alternating warm runs
per revision](../benchmarks/2026-12-15/bootui-spring-matched.json), the
previous Auto implementation and the new one were effectively tied
(3.656 s versus 3.632 s).

## Clean builds across seven projects

This table preserves the **14 December 2026** comparison on a single
revision. BootUI CLI and Petclinic both reported 100% hit rates for eligible
goals, but Petclinic ran tests fresh under the then-default `strict` policy.
See [Spring Boot builds](#spring-boot-builds) for the newer Auto results.

![14 December warm shared cache speedups relative to cache off: BootUI CLI 16.05×, OpenFeign 11.71×, Druid core 4.39×, generated reactor 2.55×, jsoup 1.91×, Hutool 1.22× and Spring Petclinic 1.01× under the earlier strict policy.](images/clean-build-speedups.svg)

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
agent task times. To reproduce this historical selection, use the
[harness at the measured revision](https://github.com/jdubois/cacheteria/blob/2b717832ea3076f8af32c8a0f909de93e4f6fb83/scripts/benchmark.py).
The [current benchmark corpus](#other-reproducible-benchmarks) has changed.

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

![BootUI CLI elapsed times, plain Maven versus Cacheteria: first clean build 112.97 vs. 117.06 seconds, repeat clean build 112.97 vs. 7.30, CLI edit without cleaning 110.22 vs. 43.15, and two parallel builds 177.59 vs. 33.80.](images/bootui-wall-time.svg)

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
  cacheteria analyze "$trial/$run.json" --html "$trial/$run.html"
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

### Compare two builds

To see which inputs changed, capture two local reports in the same environment.
Keep the first one outside `target/`. For example, in a project with the
extension already enabled:

```sh
trial=$(mktemp -d)
export CACHETERIA_CAPTURE_INPUTS=1
mvn -Dcacheteria.analyze=true clean package &&
  cp target/cacheteria-analysis.json "$trial/before.json"
# Make an edit, then keep the existing target directories.
mvn -Dcacheteria.analyze=true package &&
  cp target/cacheteria-analysis.json "$trial/after.json"
unset CACHETERIA_CAPTURE_INPUTS
cacheteria analyze "$trial/after.json" --compare "$trial/before.json"
cacheteria analyze "$trial/after.json" --compare "$trial/before.json" --json
```

The comparison runs offline and never edits a project. It matches modules,
plugins, goals and execution IDs, flags ambiguous matches and shows changed
input labels, not their raw values. `inputs unknown` is not a match. With
older reports, identities can also be missing. The text view omits unchanged
compared rows; JSON includes all rows. Use `--html` for a single report only.
Treat reports as local data: file names, content fingerprints and action
keys can identify private project inputs. Keep capture off for timing runs.

For example, OpenFeign's Bundle plugin changed the OSGi manifest in an
otherwise unchanged Core module on the first incremental build. The
comparison linked the observed manifest change with a Surefire classpath
miss. Compare a third build to check whether the file stabilizes. Do not
ignore manifest changes: runtime code can read them. The fixture in
`scripts/plugin-scenarios.sh` covers this case.

### Concurrent test experiment

Two isolated Git worktrees ran the selected OpenFeign reactor through
`clean package`, then edited different modules (SLF4J and Fastjson2) and
repeated `clean package`. Five rotated rounds, Apple M1 Pro, JDK 25,
Maven 3.10.3, private engines and an empty shared output store per round.
This was a working-tree prototype based on `080b38c`, not that commit alone.
Times are medians in seconds for the pair, including JVM startup.

| Mode | Initial wall | Initial CPU | Initial tests executed | Edited wall |
|---|---:|---:|---:|---:|
| Plain Maven | 51.21 | 136.24 | 3,034 | 50.29 |
| Cacheteria, no wait | 53.16 | 141.24 | 3,034 | 6.52 |
| Cacheteria, 60 s wait limit | 51.42 | 109.94 | 1,517 | 6.72 |

[Raw measurements](../benchmarks/2026-12-15/feign-worktree-pairs.json).
Both cache modes executed 16 tests across the edited pair. Class files,
normalized JAR contents and Surefire outcomes matched the plain controls
in every round. The 22% reduction in initial CPU versus no wait fell short
of the 25% experimental target. The elapsed difference was small. This is
not evidence of a win on non-clean builds or with an already primed store.

After building the release engine and packaging the extension, run from
the repository root. `--repo` must contain the pinned upstream commit.
The harness creates temporary linked worktrees and uses a fresh build store.

```sh
python3 -m scripts.benchmark_workflows --project feign --repo "$FEIGN" \
  --scenario cold --clean --coordinate --trials 5 --output /tmp/pairs.json
python3 -m scripts.benchmark_workflows --scenario test --diagnostics \
  --output /tmp/control.json
```

Use `cold`, `compile` or `primed` for concurrent agents with no prime,
test compilation or a full base build. The total loop includes priming.
For `test`, `leaf` and `core`, the sequence is clean build, edit, repeat,
second edit and revert of that second edit. Compare normal caching with
`CACHETERIA_BENCH_READ_ONLY=1` on the edited builds (`--empty` also on
the first). This benchmark-only control reads eligible results but does
not publish goal outputs on misses. It is not a filesystem read-only mode.
`--diagnostics` retains local reports and records overlapping exact-key
miss windows. `--shared` uses a shared engine and omits its CPU measurement.
`--apache` adds an independent Apache 1.3.0 control on OpenFeign with
classes, test classes and reports attached. A divergent trial records the
affected outputs and makes the command fail; do not compare its speed.

To investigate OpenFeign's producer separately, use `--bundle rebuildBundle`
or `--bundle supportIncrementalBuild` with `--scenario test`. These set
the named Felix option and force fresh JAR creation in **every** arm:
otherwise ModiTect can encounter an already modular JAR. Neither option
made incremental and clean JARs identical in our diagnostic runs. No
producer option, manifest exclusion or new cache rule is applied to users'
builds. Read-only misses also reran tests that ordinary writes could reuse
on the next build, so the default write policy is unchanged.

### Module fast path

The [module fast path](reference.md#module-fast-path) cut 32 goal lookups
to eight module lookups in the synthetic Java reactor. In three rotating
trials of `clean package` on macOS arm64 (Maven 3.10.3, OpenJDK 27), the
median warm build took **5.3% less time** than goal-only Cacheteria. The
median in a second worktree fell **9.2%**.

| Median wall time | Goal-only (`4dfc206`) | Module fast path | Apache 1.3.0 |
|---|---:|---:|---:|
| Empty build cache | 6.226 s | 6.238 s | 5.828 s |
| Warm, same worktree | 1.931 s | 1.828 s | 1.824 s |
| Warm, second worktree | 1.853 s | 1.683 s | 1.734 s |

All three matched uncached Maven for class files, normalized JAR contents,
test outcomes and the sampled loose resource. The two module approaches
were close on warm builds; this small fixture does not establish a general
winner. Indexing adds work on a miss, and the warm wall-time improvement
did not consistently reduce CPU time.

```sh
python3 -m scripts.benchmark_workflows --project synthetic --scenario warm \
  --trials 3 --ab 4dfc206 --apache --output /tmp/module-warm.json
```

### Plugin-heavy builds

The synthetic result does not predict the cost of running extra plugins.
On the historical OpenFeign and Druid workloads, extending **individual goal**
coverage saved more time than grouping lookups. Neither project used the
module shortcut in these measurements.

| Warm `clean package` | Before (`3edcbc5`) | With plugin rules | Apache 1.3.0 |
|---|---:|---:|---:|
| OpenFeign, selected modules (JDK 25) | 5.420 s | 3.711 s | 3.109 s |
| Druid core, selected tests (JDK 21) | 25.600 s | 8.585 s | 7.080 s |

These are medians of three rotated warm runs in the same checkout per
mode, after one fill, with Maven 3.10.3 on macOS arm64. Classes, normalized
JARs and Surefire outcomes matched plain Maven. OpenFeign reused 46 of 97
goals instead of 32, including seven Felix manifests and seven ModiTect
rewrites. Its loose manifests and generated module sources also matched.
Grouping just test compilation, Surefire and JAR after manifest generation
was slower in a separate experiment, so that partial group is not enabled.

Druid reused five of nine goals instead of four. Cacheteria restored all
four Checkstyle files byte for byte from its fill. The Apache control
skipped Checkstyle without restoring `checkstyle-result.xml`; the report
outputs are **not** equivalent. The Checkstyle gain applies to repeat
builds in the same checkout, not fresh worktrees.

### Other reproducible benchmarks

[`scripts/benchmark.py`](../scripts/benchmark.py) defaults to the synthetic
reactor. `--suite oss` runs four pinned projects. Use `--projects extended`
for just the four optional projects, `--projects all` for all eight, or a
comma-separated list to mix tiers. `--suite all` adds the synthetic reactor
to the selected OSS projects. The harness builds local tools
without installing a snapshot and uses temporary stores. Set `JAVA_HOME_21`
and `JAVA_HOME_25` to the respective JDK homes and install Python 3, Git and
the [source prerequisites](build-from-source.md#native-tools).

| Tier | Project selector | JDK | Workload |
|---|---|---:|---|
| Default | `jhipster` | 25 | JHipster sample backend, `-P-webapp clean package`, incremental repeats and a domain edit |
| Default | `feign` | 25 | OpenFeign core and six adapters, `clean test`, edits, parallel worktrees and simulated CI |
| Default | `maven` | 21 | Apache Maven 3.9.11, full source reactor through `clean test` |
| Default | `boot-ui` | 25 | BootUI CLI and dependencies, `clean test`, fresh worktrees and a CLI edit |
| Extended | `petclinic` | 25 | Spring Petclinic, `clean verify` with executable JAR packaging and database tests |
| Extended | `spring-data-jpa` | 21 | Spring Data JPA 3.5.5, `spring-data-jpa` and prerequisites, including unit and persistence tests |
| Extended | `quarkus` | 21 | Quarkus 3.20.2, ArC runtime and processor with their unit tests |
| Extended | `camel` | 21 | Apache Camel 4.10.3, `camel-util`, `camel-api`, `camel-support` and prerequisites in the core reactor |

The last three use `-am clean test`. Spring Data JPA and Quarkus run
without their upstream `.mvn/extensions.xml` in the benchmark checkouts
to avoid build scans and other caches in both control and cached runs.
The separate ArC `tests` module generates different class bytes between
uncached runs, so it is outside the selection. Camel retains its build
extensions but uses `-Dcamel.surefire.parallel=false` because concurrent
JUnit classes can change which XML report contains each case. Neither
workload relaxes the parity checks.

The [paired harness](#concurrent-test-experiment) supports `--scenario warm`
for Maven, Spring Data JPA, Quarkus and Camel. Do not use `--apache` with Camel.

```sh
# Run sequentially, writing new results outside the checkout.
out=$(mktemp -d)
python3 scripts/benchmark.py --suite synthetic --trials 3 \
  --compare benchmarks/baseline.json --save-baseline "$out/synthetic.json"

# Use the tools just built. Use --projects maven,quarkus for a subset.
python3 scripts/benchmark.py --suite oss --no-build --trials 2 \
  --save-baseline "$out/oss.json"

# Extended tier only. Start Docker for Petclinic's database tests.
python3 scripts/benchmark.py --suite oss --projects extended \
  --no-build --trials 2 --save-baseline "$out/extended.json"

# Compare two revisions back-to-back on the same machine
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main
```

`boot-ui` runs `-pl bootui-cli -am clean test`, not the Spring sample or the full repository.
`petclinic` runs `clean verify`, including executable JAR packaging. Use
`JAVA_HOME_25` to select JDK 25 for these projects and start Docker to run
Petclinic's database tests; the project can skip them without Docker. For
each trial the harness also restores in a fresh detached Git worktree
(`relocated`), then changes the CLI response buffer or Petclinic's pet list
capacity (`leaf_edit`) and checks that the edit actually changed bytecode.

For the [JHipster sample application](https://github.com/jhipster/jhipster-sample-app/tree/cd6f935f6733d51b7051d1f50d418263ebc0dcd2),
run `python3 scripts/benchmark.py --suite oss --projects jhipster --trials 3`.
This runs Surefire and packages the Spring Boot JAR, without the frontend
or Failsafe integration tests. Don't compare these timings with the old
`test-compile` workload. It compares non-clean repeats with compiler
verification off (`incremental`) and on (`incremental_verify`), alternating
their order. Each repeat follows a warm clean build with the same settings
and a private engine. It also restores in a fresh worktree and changes the
initial capacity of the user's authority set. SHA-256 checks include generated
main and test sources and Hibernate indexes, even after the edit. Existing
generated sources can trigger a conservative compiler bypass.

For a non-clean developer loop, point `JHIPSTER` at a clone containing the
pinned commit. This adds a mapper test, repeats the build, changes `User`
and reverts that last edit in temporary worktrees:

```sh
python3 -m scripts.benchmark_workflows --project jhipster --repo "$JHIPSTER" \
  --scenario test --trials 2 --output "$out/jhipster-loop.json"
```

The harness compares SHA-256 fingerprints of classes, normalized JAR entries
and Surefire outcomes **after each trial**, including synthetic `-T 4` and every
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
for the seven-project comparison and the [15 December results](../benchmarks/2026-12-15)
for the Spring Boot follow-up.
