"""Opt-in paired Maven experiments. Run from the root with python3 -m scripts.benchmark_workflows."""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path

from scripts import benchmark as bench

APACHE_EXTENSION = """<extensions><extension>
  <groupId>org.apache.maven.extensions</groupId>
  <artifactId>maven-build-cache-extension</artifactId><version>1.3.0</version>
</extension></extensions>"""

APACHE_OUTPUTS = """<cache xmlns="http://maven.apache.org/BUILD-CACHE-CONFIG/1.4.0">
  <configuration><enabled>true</enabled><attachedOutputs><dirNames>
    <dirName>classes</dirName><dirName>test-classes</dirName><dirName>surefire-reports</dirName>
  </dirNames></attachedOutputs></configuration>
</cache>"""

PAIR_SCENARIOS = ("cold", "compile", "primed")


def overlap(left: list[dict], right: list[dict]) -> list[dict]:
    """Only successful publications with the same key and intersecting miss windows count."""
    matches = []
    for a in left:
        for b in right:
            if a["outcome"] != "miss" or b["outcome"] != "miss" or not a.get("key") or a["key"] != b.get("key"):
                continue
            ms = min(a["finished_ms"], b["finished_ms"]) - max(a["lookup_ms"], b["lookup_ms"])
            if ms > 0:
                matches.append({"module": a["module"], "goal": a["goal"], "overlap_ms": ms})
    return matches


def differences(reference: dict, actual: dict) -> list[str]:
    if not reference:
        raise RuntimeError("Missing plain Maven reference outputs")
    return sorted(k for k in reference.keys() | actual.keys() if reference.get(k) != actual.get(k))


@contextmanager
def worktree(repo: Path, dest: Path, sha: str):
    subprocess.run(["git", "worktree", "add", "-q", "--detach", str(dest), sha], cwd=repo, check=True)
    try:
        (dest / ".mvn").mkdir(exist_ok=True)
        if (dest / ".mvn/extensions.xml").exists():
            raise RuntimeError("Expected a fixture without preconfigured extensions")
        yield dest
    finally:
        subprocess.run(["git", "worktree", "remove", "--force", str(dest)], cwd=repo, check=True)


def edit(root: Path, project: str, change: str, variant: int = 0):
    if project == "synthetic":
        module = "core" if change == "core" else "logging" if not variant else "codec"
        path = root / f"{module}/src/main/java/bench/{module}/Svc0.java"
        before, after = "acc * 33", "acc * 37"
        if change == "test":
            path = root / "core/src/test/java/bench/core/SvcTest.java"
            before, after = "assertNotEquals(0, sum);", "assertNotEquals(0, sum);\n        assertNotEquals(1, sum);"
    elif project == "feign":
        if change == "test":
            path = root / "jackson/src/test/java/feign/jackson/JacksonCodecTest.java"
            before = "class JacksonCodecTest {"
            after = before + """
  @Test
  void noContentIgnoresUnexpectedBody() throws Exception {
    Response response = Response.builder().status(204).reason("No Content")
        .request(Request.create(HttpMethod.GET, "/api", Collections.emptyMap(), null, Util.UTF_8))
        .headers(Collections.emptyMap()).body("not JSON", UTF_8).build();
    assertThat(new JacksonDecoder().decode(response, List.class)).isEqualTo(Collections.emptyList());
  }
"""
        elif change == "core":
            path = root / "core/src/main/java/feign/Feign.java"
            before, after = "method.getParameterTypes().length", "method.getParameterCount()"
        elif variant:
            path = root / "fastjson2/src/main/java/feign/fastjson2/Fastjson2Decoder.java"
            before, after = "this.features = features;", "this.features = features.clone();"
        else:
            path = root / "slf4j/src/main/java/feign/slf4j/Slf4jLogger.java"
            before = "String.format(methodTag(configKey) + format, args)"
            after = "methodTag(configKey) + String.format(format, args)"
    elif project == "boot-ui" and change in ("test", "core"):
        package = "io/github/jdubois/bootui/engine/web/"
        if change == "test":
            path = root / "bootui-engine/src/test/java" / package / "HttpExchangeBufferTest.java"
            before = "class HttpExchangeBufferTest {"
            after = before + """
    @Test
    void negativeThresholdDisablesSlowClassification() {
        assertThat(new HttpExchangeBuffer(10, 20, -1).slowThresholdMillis()).isZero();
    }
"""
        else:
            path = root / "bootui-engine/src/main/java" / package / "HttpExchangeBuffer.java"
            before, after = "Math.max(0L, slowThresholdMillis)", "slowThresholdMillis < 0 ? 0 : slowThresholdMillis"
    elif project == "petclinic" and change == "core":
        path = root / bench.PINNED_OSS[project]["edit"][0]
        before, after = "this.telephone = telephone;", "this.telephone = (telephone != null) ? telephone.strip() : null;"
    else:
        rel, before, pattern, size = bench.PINNED_OSS[project]["edit"]
        path, after = root / rel, pattern.format(size=size + variant)
    source = path.read_text()
    if source.count(before) != 1:
        raise RuntimeError(f"Expected a unique edit target in {path}")
    path.write_text(source.replace(before, after))
    return path, source


def cpu():
    if bench.resource:
        r = bench.resource.getrusage(bench.resource.RUSAGE_CHILDREN)
        return r.ru_utime + r.ru_stime
    return None


def run_batch(runner, roots, args, store, mode, diagnostics, isolated, shared):
    def launch(root):
        env = os.environ.copy()
        for key in ("CACHETERIA_BENCH_READ_ONLY", "CACHETERIA_CAPTURE_INPUTS", "CACHETERIA_REMOTE",
                    "CACHETERIA_REMOTE_SHA256", "CACHETERIA_TRACE"):
            env.pop(key, None)
        if runner.default_jdk:
            env["JAVA_HOME"] = runner.default_jdk
        if mode in ("plain", "clean", "apache"):
            cmd = [runner.mvn_bin, "-B", "-ntp"]
            if isolated:
                cmd.append(f"-Dmaven.repo.local={store.parent / ('m2-' + root.name)}")
            if mode == "apache":
                (root / ".mvn/extensions.xml").write_text(APACHE_EXTENSION)
                cmd.extend([f"-Dmaven.build.cache.location={store}", "-Dmaven.build.cache.remote.enabled=false",
                            f"-Dmaven.build.cache.configPath={store.parent / 'outputs.xml'}"])
        else:
            cmd = runner.command(store, isolated=isolated)
            if not shared:
                cmd.append("-Dcacheteria.daemon=false")
            if diagnostics:
                cmd.append("-Dcacheteria.analyze=true")
                env["CACHETERIA_CAPTURE_INPUTS"] = "1"
            if mode in ("readonly", "empty"):
                env["CACHETERIA_BENCH_READ_ONLY"] = "1"
            if mode == "coordinated":
                cmd.append("-Dcacheteria.testWaitMillis=60000")
        if isolated:
            cmd.append(f"-Dmaven.repo.local.tail={Path.home() / '.m2/repository'}")
        start = time.perf_counter()
        proc = subprocess.run(cmd + args, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        finish = time.perf_counter()
        return start, finish, proc

    start_cpu = cpu()
    with ThreadPoolExecutor(max_workers=len(roots)) as pool:
        processes = list(pool.map(launch, roots))
    end_cpu = cpu()
    start = min(p[0] for p in processes)
    end = max(p[1] for p in processes)
    concurrent = min(p[1] for p in processes) - max(p[0] for p in processes)
    row = {"wall_s": round(end - start, 3), "agents": [],
           "cpu_s": None if shared or end_cpu is None else round(end_cpu - start_cpu, 3)}
    if len(roots) > 1:
        if concurrent <= 0:
            raise RuntimeError("Maven workers did not overlap")
        row["concurrent_s"] = round(concurrent, 3)
    overlays = set()
    goals = []
    for root, (t0, t1, proc) in zip(roots, processes):
        log = proc.stdout
        if proc.returncode:
            raise RuntimeError(f"{mode} Maven failed ({proc.returncode}) in {root}:\n{log[-2500:]}")
        if mode == "apache":
            if "Loading cache configuration from" not in log or "Cache is INITIALIZED" not in log:
                raise RuntimeError("Apache cache or attached outputs unavailable")
        elif mode not in ("plain", "clean"):
            if not bench.SUMMARY_RE.search(log) or "cache disabled" in log:
                raise RuntimeError(f"Extension not active in {root}")
            if shared and "using the running instance" not in log:
                raise RuntimeError("Shared engine unavailable")
            if isolated:
                overlay = re.search(r"worktree repo (.+?) \(shared pool (.+?)\)", log)
                if not overlay or Path(overlay[2]).resolve() != (store / "m2").resolve() or overlay[1] in overlays:
                    raise RuntimeError("Missing or shared writable worktree repository")
                overlays.add(overlay[1])
            if diagnostics:
                report = json.loads((root / "target/cacheteria-analysis.json").read_text())
                if report["failed"] or not any("key" in g for g in report["goals"]):
                    raise RuntimeError("Missing successful diagnostic capture")
                goals.append(report["goals"])
        suites = re.findall(r"^\[INFO\] Tests run: ([\d,]+), Failures: \d+, Errors: \d+, Skipped: ([\d,]+)\s*$", log, re.M)
        row["agents"].append({"wall_s": round(t1 - t0, 3), **bench.goal_counts(log),
                              "store_disabled": log.count("executed, store disabled (benchmark)"),
                              "write_failures": log.count("could not store") + log.count("Failed to save project"),
                              "module_restores": log.count("Found cached build, restoring"),
                              "executed_tests": sum(int(n.replace(",", "")) - int(s.replace(",", "")) for n, s in suites)})
    if len(goals) == 2:
        row["matching_misses"] = overlap(*goals)
    return row, [bench.fingerprint_outputs(root) for root in roots]


def experiment(runner, repo, project, sha, scenario, mode, diagnostics, scratch, clean=False, shared=False,
               bundle=None):
    args = list(bench.PINNED_OSS[project]["args"]) if project != "synthetic" else ["clean", "package"]
    if project == "feign":
        args[args.index("test")] = "package"
        # The hook installer otherwise races across linked worktrees' common .git directory.
        args.append("-Dgcf.skipInstallHooks=true")
        if bundle:
            # ModiTect rewrites the JAR after packaging; never feed the modular JAR back to it.
            args.extend([f"-D{bundle}=true", "-Dmaven.jar.forceCreation=true"])
    if mode == "apache":
        (scratch / "outputs.xml").write_text(APACHE_OUTPUTS)
    loop = args if clean else [a for a in args if a != "clean"]
    pair = scenario in PAIR_SCENARIOS
    store = scratch / "store"
    rows, snapshots = {}, {}

    def measure(label, roots, command, policy=mode):
        if mode == "clean" and "clean" not in command:
            command = ["clean", *command]
        rows[label], snapshots[label] = run_batch(runner, roots, command, store, policy, diagnostics, pair, shared)
        if diagnostics and policy not in ("plain", "clean", "apache"):
            for tree in roots:
                shutil.copyfile(tree / "target/cacheteria-analysis.json",
                                diagnostics / f"{mode}-{tree.name}-{label}.json")

    with worktree(repo, scratch / "first", sha) as first:
        if pair:
            with worktree(repo, scratch / "second", sha) as second:
                if scenario != "cold":
                    with worktree(repo, scratch / "base", sha) as base:
                        prime = ["test-compile" if a in ("test", "package", "verify") else a for a in args]
                        measure("prime", [base], prime if scenario == "compile" else args)
                roots = [first, second]
                measure("unchanged", roots, args)
                for i, path in enumerate(roots):
                    edit(path, project, "leaf", i)
                measure("edited", roots, loop)
        else:
            measure("base", [first], args, "current" if mode == "readonly" else mode)
            edit(first, project, scenario)
            measure("edit", [first], loop)
            measure("repeat", [first], loop)
            second, previous = edit(first, project, "leaf" if scenario != "leaf" else "core", 1)
            measure("second_edit", [first], loop)
            second.write_text(previous)
            measure("revert", [first], loop)
    if mode == "clean":
        for stage, prior in [("edit", "base"), ("second_edit", "edit"), ("edited", "unchanged")]:
            for index, new in enumerate(snapshots.get(stage, [])):
                changed = differences(snapshots[prior][index], new)
                if not any(k.startswith("class:") for k in changed):
                    raise RuntimeError(f"{stage} did not change bytecode")
    return rows, snapshots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=["synthetic", "feign", "boot-ui", "petclinic"], default="synthetic")
    parser.add_argument("--repo", type=Path, help="Pinned upstream Git checkout; only disposable linked worktrees are built")
    parser.add_argument("--scenario", choices=["test", "leaf", "core", *PAIR_SCENARIOS], required=True)
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--diagnostics", action="store_true", help="Capture exact-key miss windows; do not use for timings")
    parser.add_argument("--empty", action="store_true", help="Disable stores even for the read-only initial build")
    parser.add_argument("--coordinate", action="store_true", help="Also measure bounded reuse of concurrent Surefire work")
    parser.add_argument("--clean", action="store_true", help="Clean before edited builds as well")
    parser.add_argument("--shared", action="store_true", help="Use a shared engine; its CPU time is unavailable")
    parser.add_argument("--apache", action="store_true", help="Also compare Apache 1.3.0 with attached outputs (Feign)")
    parser.add_argument("--bundle", choices=["rebuildBundle", "supportIncrementalBuild"],
                        help="Test a Felix option and force fresh JAR creation in all Feign modes")
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    if opts.trials < 1 or (not opts.repo and opts.project != "synthetic"):
        parser.error("Use positive trials and provide --repo for pinned projects")
    if opts.project == "petclinic" and opts.scenario != "leaf":
        parser.error("Petclinic binds a fixed database port; use another project for parallel runs")
    if opts.empty and opts.scenario in PAIR_SCENARIOS:
        parser.error("--empty only applies to the read-only developer control")
    if opts.coordinate and opts.scenario not in PAIR_SCENARIOS:
        parser.error("--coordinate requires two agents")
    if (opts.apache or opts.bundle) and opts.project != "feign":
        parser.error("--apache and --bundle require OpenFeign")
    root = bench.REPO_ROOT
    java, _ = bench.detect_jdk(21 if opts.project == "synthetic" else 25)
    runner = bench.Runner(bench.find_mvn(), root / "engine/target/release/cacheteria", bench.extension_jar(root), java)
    if not runner.engine_bin.is_file() or not runner.ext_jar.is_file():
        parser.error("Build the release engine and package the Maven extension first")
    with tempfile.TemporaryDirectory(prefix="cb-loop-", dir=bench.short_tmp_root()) as tmp:
        repo = opts.repo
        if opts.project == "synthetic":
            repo = Path(tmp) / "fixture"
            repo.mkdir()
            bench.generate_synthetic_reactor(repo)
            sha = "HEAD"
        else:
            sha = bench.PINNED_OSS[opts.project]["sha"]
        doc = {"project": opts.project, "sha": sha, "scenario": opts.scenario, "diagnostics": opts.diagnostics,
               "host": bench.host_metadata(runner.mvn_bin, java, root), "trials": []}
        modes = ["plain", "current"] if opts.scenario in PAIR_SCENARIOS else ["plain", "current", "readonly"]
        if opts.coordinate:
            modes.append("coordinated")
        if opts.apache:
            modes.append("apache")
        doc.update(empty=opts.empty, clean=opts.clean, shared=opts.shared, bundle=opts.bundle)
        opts.output.parent.mkdir(parents=True, exist_ok=True)
        reference = experiment(runner, repo, opts.project, sha, opts.scenario, "clean", None, Path(tmp),
                               bundle=opts.bundle)[1]
        for n in range(opts.trials):
            capture = None
            if opts.diagnostics:
                capture = opts.output.with_suffix(".reports") / str(n + 1)
                capture.mkdir(parents=True, exist_ok=True)
            results = {}
            offset = n % len(modes)
            for mode in modes[offset:] + modes[:offset]:
                with tempfile.TemporaryDirectory(dir=tmp) as scratch:
                    policy = "empty" if mode == "readonly" and opts.empty else mode
                    shared = opts.shared and mode not in ("plain", "apache")
                    store = Path(scratch) / "store"
                    if shared:
                        runner.start_daemon(store)
                    try:
                        results[mode] = experiment(runner, repo, opts.project, sha, opts.scenario,
                                                   policy, capture, Path(scratch), opts.clean, shared, opts.bundle)
                    finally:
                        if shared:
                            runner.stop_daemon(store)
            trial = {}
            for mode, (rows, snapshots) in results.items():
                for stage, batch in snapshots.items():
                    for i, fp in enumerate(batch):
                        delta = differences(results["plain"][1][stage][i], fp)
                        rows[stage]["agents"][i]["different_outputs"] = delta
                        clean_delta = differences(reference[stage][i], fp)
                        rows[stage]["agents"][i]["different_from_clean"] = clean_delta
                        if delta or clean_delta:
                            print(f"NOT EQUIVALENT: {mode}/{stage}/{i}: incremental={delta[:3]}, "
                                  f"clean={clean_delta[:3]}", file=sys.stderr)
                trial[mode] = rows
                print(n + 1, mode, {k: v["wall_s"] for k, v in rows.items()}, flush=True)
            doc["trials"].append(trial)
            doc["median_loop_s"] = {mode: round(statistics.median(
                sum(stage["wall_s"] for stage in record[mode].values()) for record in doc["trials"]
            ), 3) for mode in modes}
            doc["equivalent"] = not any(agent["different_outputs"] or agent["different_from_clean"]
                                        for record in doc["trials"] for stages in record.values()
                                        for batch in stages.values() for agent in batch["agents"])
            opts.output.write_text(json.dumps(doc, indent=2) + "\n")
        if not doc["equivalent"]:
            raise SystemExit("Output divergence: diagnostic results only; do not claim equivalent speedups")


if __name__ == "__main__":
    main()
