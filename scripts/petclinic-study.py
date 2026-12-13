#!/usr/bin/env python3
"""Spring Petclinic counterpart of the BootUI impact study.

Runs plain Maven and Cacheteria on the same pinned Petclinic commit, records
wall time, CPU time and hit/miss/bypass counts per scenario, and stops unless
every cached build's classes and Surefire outcomes match the plain build.
See docs/reproduce-petclinic.md.
"""
import argparse
import json
import re
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from benchmark import fingerprint_outputs  # noqa: E402

PETCLINIC_URL = "https://github.com/spring-projects/spring-petclinic.git"
PETCLINIC_REF = "1a87d2987d2cb7bd4247859db286b068cad1c40c"
CONTROLLER = "src/main/java/org/springframework/samples/petclinic/owner/OwnerController.java"
CLEAN_TEST = ["clean", "test"]
# PostgresIntegrationTests binds the fixed host port 5432 through Docker
# Compose, so two concurrent builds would collide. Exclude it in both modes.
PARALLEL_CLEAN_TEST = ["-Dtest=!PostgresIntegrationTests", *CLEAN_TEST]
VARIANTS = {"default": [], "nojacoco": ["-Djacoco.skip=true"]}


class Study:
    def __init__(self, lab, source, variant, ext, binary):
        self.lab, self.source, self.variant = lab, source, variant
        self.flags = VARIANTS[variant]
        self.ext, self.binary = ext, binary
        self.store = lab / f"store-{variant}"
        self.out = lab / f"results-{variant}.json"
        self.rows = []

    def command(self, cached, goals):
        cmd = ["./mvnw", "-B", "-ntp", *self.flags]
        if cached:
            cmd += [
                f"-Dmaven.ext.class.path={self.ext}",
                f"-Dcacheteria.bin={self.binary}",
                f"-Dcacheteria.dir={self.store}",
                "-Dcacheteria.repo=false",
                "-Dcacheteria.daemon=false",
            ]
        return cmd + goals

    def run(self, builds, tag):
        """Run builds concurrently; return wall, CPU, H/M/B per build and fingerprints."""
        logs = [self.lab / f"{self.variant}-{tag}-{i}.log" for i in range(len(builds))]
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        start = time.perf_counter()
        procs = []
        for (tree, cached, goals), log in zip(builds, logs):
            handle = log.open("w")
            procs.append((subprocess.Popen(self.command(cached, goals), cwd=tree, stdout=handle,
                                           stderr=subprocess.STDOUT), handle))
        for proc, handle in procs:
            proc.wait()
            handle.close()
        wall = time.perf_counter() - start
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
        for (proc, _), log in zip(procs, logs):
            if proc.returncode != 0:
                raise SystemExit(f"Build failed; see {log}")
        counts = [hit_miss_bypass(log.read_text()) for log in logs]
        prints = [fingerprint_outputs(tree) for tree, _, _ in builds]
        return wall, cpu, counts, prints

    def record(self, name, plain, cached):
        match = plain[3] == cached[3]
        row = {
            "name": name,
            "plain_wall": round(plain[0], 2),
            "cached_wall": round(cached[0], 2),
            "plain_cpu": round(plain[1], 2),
            "cached_cpu": round(cached[1], 2),
            "hmb": "+".join(cached[2]),
            "match": match,
        }
        self.rows.append(row)
        print(json.dumps(row), flush=True)
        self.out.write_text(json.dumps(self.rows, indent=1) + "\n")
        if not match:
            raise SystemExit(f"Output mismatch in {name}; compare {self.lab} logs")

    def pair(self, name, plain_builds, cached_builds):
        tag = re.sub(r"\W+", "-", name.lower())
        plain = self.run(plain_builds, f"plain-{tag}")
        self.record(name, plain, self.run(cached_builds, f"cached-{tag}"))

    def worktree(self, name):
        path = self.lab / f"{self.variant}-{name}"
        if path.exists():
            git(self.source, "worktree", "remove", "--force", str(path))
        git(self.source, "worktree", "add", "-q", "--detach", str(path), "HEAD")
        return path

    def main(self):
        if self.store.exists():
            shutil.rmtree(self.store)
        m, c = self.worktree("m"), self.worktree("c")
        print(f"[{self.variant}] warming Maven dependencies (not measured)", flush=True)
        self.run([(m, False, CLEAN_TEST)], "warm")
        self.pair("First fill", [(m, False, CLEAN_TEST)], [(c, True, CLEAN_TEST)])
        for trial in "ABC":
            self.pair(f"Clean {trial}", [(m, False, CLEAN_TEST)], [(c, True, CLEAN_TEST)])
        self.pair("Repeat", [(m, False, ["test"])], [(c, True, ["test"])])
        edit(m, 256)
        edit(c, 256)
        self.pair("App edit", [(m, False, ["test"])], [(c, True, ["test"])])
        m1, c1 = self.worktree("m1"), self.worktree("c1")
        edit(m1, 80)
        edit(c1, 80)
        self.pair("One worker", [(m1, False, CLEAN_TEST)], [(c1, True, CLEAN_TEST)])
        ma, mb, ca, cb = (self.worktree(n) for n in ("ma", "mb", "ca", "cb"))
        for tree, size in ((ma, 320), (ca, 320), (mb, 88), (cb, 88)):
            edit(tree, size)
        self.pair("Two workers", [(ma, False, PARALLEL_CLEAN_TEST), (mb, False, PARALLEL_CLEAN_TEST)],
                  [(ca, True, PARALLEL_CLEAN_TEST), (cb, True, PARALLEL_CLEAN_TEST)])
        summarize(self.variant, self.rows)


def hit_miss_bypass(log):
    found = re.findall(r"\[cacheteria\] (\d+) hits, (\d+) misses(?:, (\d+) bypassed)?", log)
    if not found:
        return "-"
    hits, misses, bypassed = found[-1]
    return f"{hits}/{misses}/{bypassed or 0}"


def edit(tree, value):
    """Add or change one constant so the main classes and their consumers recompile."""
    path = tree / CONTROLLER
    text = re.sub(r"\n\tprivate static final int CACHETERIA_EDIT = \d+;\n", "", path.read_text())
    marker = "class OwnerController {\n"
    if marker not in text:
        raise SystemExit(f"Cannot find {marker.strip()!r} in {path}")
    path.write_text(text.replace(marker, f"{marker}\n\tprivate static final int CACHETERIA_EDIT = {value};\n", 1))


def summarize(variant, rows):
    clean = [r for r in rows if r["name"].startswith("Clean ")]
    print(f"\n[{variant}] medians of {len(clean)} clean reruns", flush=True)
    for kind in ("wall", "cpu"):
        plain = statistics.median(r[f"plain_{kind}"] for r in clean)
        cached = statistics.median(r[f"cached_{kind}"] for r in clean)
        print(f"  {kind}: {plain:.2f} -> {cached:.2f} s ({(plain - cached) / plain:.1%} saved)", flush=True)


def git(cwd, *args):
    subprocess.run(["git", "-C", str(cwd), *args], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--lab", type=Path, help="working directory (default: a new temporary directory)")
    parser.add_argument("--variant", choices=[*VARIANTS, "both"], default="both")
    parser.add_argument("--ref", default=PETCLINIC_REF, help="Petclinic commit to check out")
    args = parser.parse_args()

    ext = ROOT / "maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar"
    binary = ROOT / "engine/target/release/cacheteria"
    for path in (ext, binary):
        if not path.is_file():
            raise SystemExit(f"Missing {path}; build the engine and package the extension first")
    if subprocess.run(["docker", "info"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        raise SystemExit("Docker is required: Petclinic skips its MySQL and Postgres tests without it")

    lab = (args.lab or Path(tempfile.mkdtemp(prefix="cacheteria-petclinic-"))).resolve()
    lab.mkdir(parents=True, exist_ok=True)
    source = lab / "petclinic"
    if not source.exists():
        subprocess.run(["git", "clone", "-q", PETCLINIC_URL, str(source)], check=True)
    git(source, "checkout", "-q", "--detach", args.ref)
    print(f"Lab: {lab}", flush=True)
    for variant in VARIANTS if args.variant == "both" else [args.variant]:
        Study(lab, source, variant, ext, binary).main()


if __name__ == "__main__":
    main()
