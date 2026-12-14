#!/usr/bin/env python3
"""Measure actual setup phases and verify fresh database state across separate Maven JVMs."""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
MODULE = ROOT / "testcontainers"
EXTENSION = ROOT / "maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar"
PHASES = ("startup", "lookup", "migration", "save", "restore")


def run(args, env, module, mode):
    expected = {"baseline": "bypass", "cold": "miss", "warm": "hit", "edited": "miss"}[mode]
    command = [
        os.environ.get("MVN", "mvn"), "-B", "-ntp", "-q", f"-Dmaven.ext.class.path={EXTENSION}",
        "-Dcacheteria.analyze=true", "-Dcacheteria.repo=false", "-Dcacheteria.tests=false",
        "-Dcacheteria.fixtures=true", f"-Dcacheteria.enabled={str(mode != 'baseline').lower()}",
        f"-Dfixture.tool={args.tool}", f"-Dfixture.image={args.image}", f"-Dfixture.count={args.count}",
        f"-Dfixture.seed={2 if mode == 'edited' else 1}", "-Dtest=DatabaseFixtureIT", "clean", "test",
    ]
    start = time.monotonic()
    result = subprocess.run(command, cwd=module, env=env, capture_output=True, text=True)
    if result.returncode:
        print(result.stdout, result.stderr)
        result.check_returncode()
    elapsed = time.monotonic() - start
    report = json.loads((module / "target/cacheteria-analysis.json").read_text())
    tests = [g for g in report["goals"] if g["goal"] == "surefire:test"]
    if report["failed"] or len(tests) != 1 or tests[0]["outcome"] != "disabled":
        raise RuntimeError("Expected successful, uncached Surefire execution")
    timing, = tests[0]["containers"]
    if timing["outcome"] != expected:
        print(result.stdout, result.stderr)
        raise RuntimeError(f"{mode}: expected {expected}, got {timing}")
    phases = [timing[name + "_ns"] / 1e9 for name in PHASES]
    print(f"{mode:9s} {elapsed:8.3f}" + "".join(f"{v:11.3f}" for v in phases), flush=True)
    return sum(phases[1:])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", choices=("postgres:17", "mysql:8.4.6"), default="postgres:17")
    parser.add_argument("--tool", choices=("flyway", "liquibase"), default="flyway")
    parser.add_argument("--count", type=int, default=100)
    parser.add_argument("--trials", type=int, default=3)
    args = parser.parse_args()
    if min(args.count, args.trials) < 1:
        parser.error("count and trials must be positive")
    with tempfile.TemporaryDirectory(prefix="cacheteria-fixtures-") as work:
        module = shutil.copytree(MODULE, Path(work) / "consumer", ignore=shutil.ignore_patterns("target"))
        env = dict(os.environ, CACHETERIA_DIR=str(Path(work) / "store"))
        env.setdefault("CACHETERIA_BIN", str(ROOT / "engine/target/release/cacheteria"))
        print(f"{args.image} {args.tool}, {args.count} migrations. Seconds:", flush=True)
        print("mode          wall" + "".join(f"{name:>11}" for name in PHASES), flush=True)
        baseline = [run(args, env, module, "baseline") for _ in range(args.trials)]
        run(args, env, module, "cold")
        warm = [run(args, env, module, "warm") for _ in range(args.trials)]
        run(args, env, module, "edited")
        print(f"Median setup after startup: baseline {statistics.median(baseline):.3f}s,"
              f" warm {statistics.median(warm):.3f}s")


if __name__ == "__main__":
    main()
