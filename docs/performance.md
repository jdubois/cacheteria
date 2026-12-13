# Performance: build time, CPU and disk usage

On [BootUI 2.7.0](https://github.com/jdubois/boot-ui/tree/e5c4b8dadfa23ac755a336e8b461b5e6dbb6b422),
an unchanged clean test run took **113.60 s with plain Maven and 25.46 s with
a warm cache**. That's 88.14 s less waiting, or 77.6%, comparing medians of
three runs per mode. The best predictor of the gain was whether Maven could
skip the **engine test suite**, not the number of hits.

![BootUI wall time in seconds. Warm clean tests and CLI changes were much faster; engine edits and focused tests were close to plain Maven. Exact readings follow.](images/bootui-wall-time.svg)

This is the December 2026 **Cacheteria impact report** study, not a full
BootUI build or a GitHub-hosted runner benchmark. It ran
`./mvnw -pl bootui-cli -am test` with or without `clean`, covering the parent, agent bridge, engine
and CLI on one Mac. It did not measure packaging, Failsafe, Spring, Quarkus,
frontend or end-to-end builds. The first fill was slower than plain Maven.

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

**Cacheteria saves the most space when each agent would otherwise keep a
full Maven repository.** In a separate experiment, we built Cacheteria's
Maven extension in two worktrees at the same revision. We counted the
repositories, the entire Cacheteria store when enabled, and both `target/`
directories. These are allocated sizes reported by `du`, not file lengths.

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
