---
name: perf-audit
description: Run Cacheteria's reproducible performance and SHA-256 output-parity benchmark audit, compare against `benchmarks/baseline.json` or an A/B git ref, and optionally generate an HTML/PDF delta report.
---

# Cacheteria Performance & Parity Audit

Use `scripts/benchmark.py` from the repository root to measure whether engine or Maven extension changes improve performance without regressing output correctness.

## Safety & Isolation Guarantees

- `scripts/benchmark.py` never touches `~/.cache/cacheteria` or installs `SNAPSHOT` JARs into `~/.m2/repository`; it packages the local worktree JAR and loads it via `-Dmaven.ext.class.path=...` against isolated `/tmp/cb-*` stores.
- Every audited project verifies SHA-256 output parity (`.class` files, normalized `.jar` entries, and Surefire test outcomes) against an uncached baseline before accepting any timing.

## Recommended Workflows

### 1. Back-to-Back A/B Check on a Code Change

Preferred when testing an optimization on the same machine—eliminates cross-day thermal and background-load drift by benchmarking `origin/main` and your current working tree back-to-back:

```sh
python3 scripts/benchmark.py --suite synthetic --trials 2 --ab origin/main
```

### 2. Compare Current Tree Against Checked-In Baseline

```sh
python3 scripts/benchmark.py --suite synthetic --trials 3 --compare benchmarks/baseline.json
```

### 3. Full Pinned Open-Source Audit + PDF Report (`jsoup`, `druid-core`, `hutool-t4`, `feign`)

Clones exact pinned upstream Git commit SHAs (cached under `/tmp/cacheteria-bench-repos`), warms `~/.m2`, runs human inner-loop edits, `N = 1, 2, 4, 6` parallel AI `git worktree` agents, and ephemeral CI simulations, and renders a vector-SVG PDF report:

```sh
python3 scripts/benchmark.py \
  --suite all \
  --trials 2 \
  --compare benchmarks/baseline.json \
  --pdf /tmp/cacheteria-audit-report.pdf
```

To run a subset of the OSS corpus (for example, single-module `jsoup` + multi-module `feign` only):

```sh
python3 scripts/benchmark.py --suite oss --projects jsoup,feign --trials 2 --ab origin/main
```

For the opt-in BootUI CLI reactor and Spring Petclinic (fresh worktrees and
bytecode-changing edits), set `JAVA_HOME_25` and start Docker for database
tests. These longer builds are not part of the default corpus:

```sh
python3 scripts/benchmark.py --suite oss --projects boot-ui,petclinic --trials 1
```

### 4. Refreshing `benchmarks/baseline.json`

Only update `benchmarks/baseline.json` when intentionally recording a new reference milestone on a quiet machine:

```sh
python3 scripts/benchmark.py --suite synthetic --trials 3 --save-baseline benchmarks/baseline.json
```

## Interpreting Results

- Compare `cpu_s`, `lookup_ms` (includes staging), `publish_ms` and `save_ms` alongside `wall_s`. A `null` timing was unavailable, not zero. Compare `hits` to `goals` to include unsupported, disabled and bypassed goals in the denominator.
- Check **`hit_pct`** and **`bypassed`**: a drop in `wall_s` accompanied by a parity error is a bug, and a drop in `hit_pct` on `comment_root` or `resource_root` indicates a cache-key regression.
