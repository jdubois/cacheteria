"""Opt-in paired Maven experiments. Run from the root with python3 -m scripts.benchmark_workflows."""
from __future__ import annotations

import argparse
import hashlib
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
from contextlib import ExitStack, contextmanager
from pathlib import Path

from scripts import benchmark as bench

APACHE_VERSION = "1.3.0"
APACHE_EXTENSION = f"""<extensions><extension>
  <groupId>org.apache.maven.extensions</groupId>
  <artifactId>maven-build-cache-extension</artifactId><version>{APACHE_VERSION}</version>
</extension></extensions>"""

APACHE_OUTPUTS = """<cache xmlns="http://maven.apache.org/BUILD-CACHE-CONFIG/1.4.0">
  <configuration><enabled>true</enabled><attachedOutputs><dirNames>
    <dirName>classes</dirName><dirName>test-classes</dirName><dirName>surefire-reports</dirName>
  </dirNames></attachedOutputs></configuration>
</cache>"""

PAIR_SCENARIOS = ("cold", "compile", "primed")
INDIVIDUAL_EDITS = ("test", "leaf", "core", "resource")
PREPARATION_RE = re.compile(
    r"\[cacheteria-trace\] (\S+) (\S+): dependency preparation (\d+) us, lookup inputs (\d+) us"
)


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


def outputs(root: Path, project: str = "synthetic") -> dict[str, str]:
    result = bench.fingerprint_outputs(root, generated=project == "jhipster")
    # Check loose resources too: a correct JAR alone does not prove the working tree was restored.
    for path in [root / "core/target/classes/core.properties",
                 *root.glob("target/classes/META-INF/sbom/*")]:
        if path.is_file():
            result["resource:" + path.relative_to(root).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
    return result


def preparation(log: str) -> dict:
    """Separate the first observation of each goal label from subsequent input preparation."""
    totals = {}
    seen = set()
    for module, goal, dependency, inputs in PREPARATION_RE.findall(log):
        row = totals.setdefault(module, {"dependency_us": 0, "inputs_us": 0, "first_goal_inputs_us": 0})
        row["dependency_us"] += int(dependency)
        row["inputs_us"] += int(inputs)
        if goal not in seen:
            row["first_goal_inputs_us"] += int(inputs)
            seen.add(goal)
    return totals


def trace_details(log: str) -> dict:
    phases = {}
    for name, us in re.findall(r"\[cacheteria-trace\] phase (\w+) (\d+) us", log):
        phases[name] = phases.get(name, 0) + int(us)
    plugins = {}
    for goal, metrics in re.findall(r"\[cacheteria-trace\] plugin (\S+) (.*)", log):
        plugin = goal.rsplit(":", 1)[0]
        row = plugins.setdefault(plugin, {"calls": 0})
        row["calls"] += 1
        for name, value in re.findall(r"(\w+_us)=(\d+)", metrics):
            row[name] = row.get(name, 0) + int(value)
    restore = {}
    for line in re.findall(r"\[cacheteria-trace\] restore (.*)", log):
        for name, value in re.findall(r"(\w+)=(\d+)", line):
            restore[name] = restore.get(name, 0) + int(value)
    return dict(preparation=preparation(log), phases_us=phases, plugins=plugins, restore=restore,
                worker_batches=log.count("[cacheteria-trace] batch items="),
                **bench.trace_timings(log))


def paired_stats(trials: list[dict], stage: str, metric: str) -> dict | None:
    pairs = [(trial["baseline"][stage][metric], trial["current"][stage][metric]) for trial in trials]
    if any(a is None or b is None for a, b in pairs):
        return None
    return {"baseline": round(statistics.median(a for a, _ in pairs), 4),
            "current": round(statistics.median(b for _, b in pairs), 4),
            "baseline_range": [min(a for a, _ in pairs), max(a for a, _ in pairs)],
            "current_range": [min(b for _, b in pairs), max(b for _, b in pairs)],
            "delta": [round(b - a, 3) for a, b in pairs]}


def summarize(doc: dict):
    agents = [agent for trial in doc["trials"] for stages in trial.values()
              for batch in stages.values() for agent in batch["agents"]]
    doc["equivalent"] = not any(a["different_outputs"] or a["different_from_clean"] for a in agents)
    doc["write_failures"] = sum(a["write_failures"] for a in agents)
    complete = len(doc["trials"]) == doc["requested_trials"]
    if complete and doc["equivalent"] and not doc["write_failures"] and not doc["diagnostics"]:
        doc["median_loop_s"] = {mode: round(statistics.median(
            sum(stage["wall_s"] for stage in trial[mode].values()) for trial in doc["trials"]
        ), 3) for mode in doc["trials"][0]}
        if "baseline" in doc["trials"][0]:
            doc["paired"] = {stage: {metric: paired_stats(doc["trials"], stage, metric)
                                     for metric in ("wall_s", "cpu_s")}
                             for stage in doc["trials"][0]["baseline"]}


@contextmanager
def checkout(repo: Path, dest: Path, sha: str):
    subprocess.run(["git", "worktree", "add", "-q", "--detach", str(dest), sha], cwd=repo, check=True)
    try:
        yield dest
    finally:
        subprocess.run(["git", "worktree", "remove", "--force", str(dest)], cwd=repo, check=True)


@contextmanager
def worktree(repo: Path, dest: Path, sha: str, project: str):
    with checkout(repo, dest, sha):
        (dest / ".mvn").mkdir(exist_ok=True)
        bench.prepare_oss_checkout(dest, project)
        if project != "camel" and (dest / ".mvn/extensions.xml").exists():
            raise RuntimeError("Expected a fixture without preconfigured extensions")
        yield dest


def runtime_sources(root: Path, copy_to: Path | None = None) -> str:
    """Fingerprint build inputs including untracked sources, never stale target directories."""
    files = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
                                     "--", "engine", "maven-extension"], cwd=root)
    digest = hashlib.sha256()
    for name in sorted(files.split(b"\0")):
        source = root / os.fsdecode(name)
        if not name or not source.is_file():
            continue
        data = source.read_bytes()
        digest.update(name + b"\0" + hashlib.sha256(data).digest())
        if copy_to:
            dest = copy_to / os.fsdecode(name)
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
    return digest.hexdigest()


def build_pair(root: Path, baseline: Path, candidate: Path, mvn: str, java: str | None, aa: bool):
    sources = {"baseline": runtime_sources(baseline), "current": runtime_sources(root, candidate)}
    if (sources["baseline"] == sources["current"]) != aa:
        raise ValueError("Expected identical runtime sources for --aa and distinct sources for --ab alone")
    runners, identities = {}, {}
    for mode, path in (("baseline", baseline), ("current", candidate)):
        engine, jar = bench.build_cacheteria(path, mvn, java)
        if not all(artifact.resolve().is_relative_to(path.resolve()) for artifact in (engine, jar)):
            raise RuntimeError(f"{mode} build artifacts are not isolated")
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True,
                                           cwd=baseline if mode == "baseline" else root).strip()
        identities[mode] = dict(revision=revision, sources_sha256=sources[mode],
                                engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
                                extension_sha256=hashlib.sha256(jar.read_bytes()).hexdigest())
        runners[mode] = bench.Runner(mvn, engine, jar, java)
    if not aa and all(identities["current"][k] == identities["baseline"][k]
                      for k in ("engine_sha256", "extension_sha256")):
        raise RuntimeError("Identical runtime artifacts in both arms")
    return runners, identities


def edit(root: Path, project: str, change: str, variant: int = 0):
    if project == "synthetic":
        module = "core" if change == "core" else "logging" if not variant else "codec"
        path = root / f"{module}/src/main/java/bench/{module}/Svc0.java"
        before, after = "acc * 33", "acc * 37"
        if change == "test":
            path = root / "core/src/test/java/bench/core/SvcTest.java"
            before, after = "assertNotEquals(0, sum);", "assertNotEquals(0, sum);\n        assertNotEquals(1, sum);"
        elif change == "resource":
            path = root / "core/src/main/resources/core.properties"
            before, after = "version=1.0", "version=2.0"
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
    elif project == "jhipster" and change == "test":
        path = root / "src/test/java/io/github/jhipster/sample/service/mapper/UserMapperTest.java"
        before = "class UserMapperTest {"
        after = before + """

    @Test
    void newUserHasNoAuthorities() {
        assertThat(new User().getAuthorities()).isEmpty();
    }"""
    elif project == "jhipster" and change == "core":
        path = root / "src/main/java/io/github/jhipster/sample/service/mapper/UserMapper.java"
        before, after = "authorities = new HashSet<>()", "authorities = new HashSet<>(4)"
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


def analysis_file(root: Path, args: list[str]) -> Path:
    if "-f" in args:
        root = (root / args[args.index("-f") + 1]).parent
    return root / "target/cacheteria-analysis.json"


def run_batch(runner, roots, args, store, mode, diagnostics, isolated, shared, project):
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
                env["CACHETERIA_TRACE"] = "1"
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
                report = json.loads(analysis_file(root, args).read_text())
                if report["failed"] or not any("key" in g for g in report["goals"]):
                    raise RuntimeError("Missing successful diagnostic capture")
                goals.append(report["goals"])
        suites = re.findall(r"^\[INFO\] Tests run: ([\d,]+), Failures: \d+, Errors: \d+, Skipped: ([\d,]+)\s*$", log, re.M)
        row["agents"].append({"wall_s": round(t1 - t0, 3), **bench.goal_counts(log),
                              "store_disabled": log.count("executed, store disabled (benchmark)"),
                              "write_failures": log.count("could not store") + log.count("Failed to save project"),
                              "module_restores": log.count("Found cached build, restoring") + log.count("[cacheteria] MODULE HIT "),
                              "executed_tests": sum(int(n.replace(",", "")) - int(s.replace(",", "")) for n, s in suites)})
        if diagnostics and mode not in ("plain", "clean", "apache"):
            row["agents"][-1].update(trace_details(log))
    if len(goals) == 2:
        row["matching_misses"] = overlap(*goals)
    return row, [outputs(root, project) for root in roots]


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
        rows[label], snapshots[label] = run_batch(runner, roots, command, store, policy, diagnostics, pair, shared, project)
        if diagnostics and policy not in ("plain", "clean", "apache"):
            for tree in roots:
                shutil.copyfile(analysis_file(tree, command),
                                diagnostics / f"{mode}-{tree.name}-{label}.json")

    with worktree(repo, scratch / "first", sha, project) as first:
        if scenario in ("warm", "matrix"):
            measure("base", [first], args)
            measure("warm", [first], args)
            with worktree(repo, scratch / "second", sha, project) as second:
                measure("relocated", [second], args)
                if scenario == "matrix":
                    for change in INDIVIDUAL_EDITS:
                        path, original = edit(second, project, change)
                        measure(change, [second], args)
                        path.write_text(original)
                    measure("revert", [second], args)
        elif pair:
            with worktree(repo, scratch / "second", sha, project) as second:
                if scenario != "cold":
                    with worktree(repo, scratch / "base", sha, project) as base:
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
        if scenario in ("warm", "matrix"):
            for stage in ("warm", "relocated", "revert"):
                if stage in snapshots:
                    bench.assert_parity(stage, snapshots["base"][0], snapshots[stage][0])
        if scenario == "matrix":
            for change in INDIVIDUAL_EDITS:
                delta = differences(snapshots["base"][0], snapshots[change][0])
                prefix = "resource:" if change == "resource" else "class:"
                if not any(key.startswith(prefix) for key in delta):
                    raise RuntimeError(f"{change} did not change {prefix} outputs")
        for stage, prior in [("edit", "base"), ("second_edit", "edit"), ("edited", "unchanged")]:
            for index, new in enumerate(snapshots.get(stage, [])):
                changed = differences(snapshots[prior][index], new)
                if not any(k.startswith("class:") for k in changed):
                    raise RuntimeError(f"{stage} did not change bytecode")
    return rows, snapshots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=["synthetic", *bench.PINNED_OSS], default="synthetic")
    parser.add_argument("--repo", type=Path, help="Pinned upstream Git checkout; only disposable linked worktrees are built")
    parser.add_argument("--scenario", choices=["test", "leaf", "core", "warm", "matrix", *PAIR_SCENARIOS],
                        required=True, help="warm: clean repeats and relocation; matrix: also independent synthetic edits")
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--diagnostics", action="store_true",
                        help="Trace input preparation and exact-key miss windows; do not use for timings")
    parser.add_argument("--empty", action="store_true", help="Disable stores even for the read-only initial build")
    parser.add_argument("--coordinate", action="store_true", help="Also measure bounded reuse of concurrent Surefire work")
    parser.add_argument("--clean", action="store_true", help="Clean before edited builds as well")
    parser.add_argument("--shared", action="store_true", help="Use a shared engine; its CPU time is unavailable")
    parser.add_argument("--apache", action="store_true", help="Also compare Apache 1.3.0 with attached outputs")
    parser.add_argument("--ab", metavar="REF", help="Build an isolated baseline ref and working tree, then rotate both")
    parser.add_argument("--aa", action="store_true", help="Require identical sources for an intentional --ab noise check")
    parser.add_argument("--bundle", choices=["rebuildBundle", "supportIncrementalBuild"],
                        help="Test a Felix option and force fresh JAR creation in all Feign modes")
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    if opts.trials < 1 or (not opts.repo and opts.project != "synthetic"):
        parser.error("Use positive trials and provide --repo for pinned projects")
    if opts.scenario == "matrix" and opts.project != "synthetic":
        parser.error("--scenario matrix requires the synthetic reactor")
    if opts.project in ("maven", "spring-data-jpa", "quarkus", "camel") and opts.scenario != "warm":
        parser.error(f"{opts.project} supports the warm scenario only")
    if opts.project == "camel" and opts.apache:
        parser.error("The Apache cache control would replace Camel's required Maven extensions")
    if opts.project == "petclinic" and opts.scenario not in ("leaf", "warm"):
        parser.error("Petclinic supports leaf and warm only; parallel builds would share a fixed database port")
    developer_loop = opts.scenario in ("test", "leaf", "core")
    if opts.empty and not developer_loop:
        parser.error("--empty only applies to the read-only developer control")
    if opts.coordinate and opts.scenario not in PAIR_SCENARIOS:
        parser.error("--coordinate requires two agents")
    if opts.bundle and opts.project != "feign":
        parser.error("--bundle requires OpenFeign")
    if opts.aa and not opts.ab:
        parser.error("--aa requires --ab REF")
    root = bench.REPO_ROOT
    java, major = bench.detect_jdk(25 if opts.project in bench.JDK_25_PROJECTS else 21)
    runner = bench.Runner(bench.find_mvn(), root / "engine/target/release/cacheteria", bench.extension_jar(root), java)
    if not opts.ab and (not runner.engine_bin.is_file() or not runner.ext_jar.is_file()):
        parser.error("Build the release engine and package the Maven extension first")
    with tempfile.TemporaryDirectory(prefix="cb-loop-", dir=bench.short_tmp_root()) as tmp, ExitStack() as stack:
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
        modes = ["plain", "current"]
        runners = {}
        if opts.ab:
            ref = subprocess.check_output(["git", "rev-parse", "--verify", "--end-of-options",
                                           f"{opts.ab}^{{commit}}"], cwd=root, text=True).strip()
            baseline = stack.enter_context(checkout(root, Path(tmp) / "baseline", ref))
            runners, doc["runtimes"] = build_pair(root, baseline, Path(tmp) / "candidate",
                                                   runner.mvn_bin, java, opts.aa)
            runner = runners["current"]
            modes.insert(1, "baseline")
            doc["comparison"] = "A/A" if opts.aa else "A/B"
            doc["jdk"] = subprocess.check_output([str(Path(java) / "bin/java") if java else "java", "-version"],
                                                  stderr=subprocess.STDOUT, text=True).splitlines()[0]
        if developer_loop:
            modes.append("readonly")
        if opts.coordinate:
            modes.append("coordinated")
        if opts.apache:
            modes.append("apache")
        doc.update(requested_trials=opts.trials, empty=opts.empty,
                   clean=opts.clean or opts.scenario in ("warm", "matrix"),
                   shared=opts.shared, bundle=opts.bundle, jdk_major=major,
                   apache_version=APACHE_VERSION if opts.apache else None)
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
                active_runner = runners.get(mode, runner)
                with tempfile.TemporaryDirectory(dir=tmp) as scratch:
                    policy = "empty" if mode == "readonly" and opts.empty else mode
                    shared = opts.shared and mode not in ("plain", "apache")
                    store = Path(scratch) / "store"
                    if shared:
                        active_runner.start_daemon(store)
                    try:
                        results[mode] = experiment(active_runner, repo, opts.project, sha, opts.scenario,
                                                   policy, capture, Path(scratch), opts.clean, shared, opts.bundle)
                    finally:
                        if shared:
                            active_runner.stop_daemon(store)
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
            summarize(doc)
            opts.output.write_text(json.dumps(doc, indent=2) + "\n")
        if not doc["equivalent"]:
            raise SystemExit("Output divergence: diagnostic results only; do not claim equivalent speedups")
        if doc["write_failures"]:
            raise SystemExit("Cache writes failed: diagnostic results only; do not compare timings")


if __name__ == "__main__":
    main()
