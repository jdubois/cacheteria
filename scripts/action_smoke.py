"""Run the same small Maven workload on both sides of an Actions snapshot."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from benchmark import assert_parity, fingerprint_outputs, generate_synthetic_reactor, goal_counts


def build(root, *options, expect_failure=False):
    start = time.monotonic()
    result = subprocess.run(
        [os.environ.get("MVN", "mvn"), "-B", "-ntp", "-pl", "core", "-am", "clean", "package", *options],
        cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    print(f"{root.name}: {time.monotonic() - start:.2f}s, {goal_counts(result.stdout)}")
    if expect_failure:
        if result.returncode == 0 or "Failures: 1" not in result.stdout or "HIT  core surefire:test" in result.stdout:
            raise RuntimeError(result.stdout)
    elif result.returncode:
        raise RuntimeError(result.stdout)
    return result.stdout


def main(mode):
    root = Path("action-smoke")
    control = root / "control"
    (control / ".mvn").mkdir(parents=True)
    generate_synthetic_reactor(control)
    sample = root / "sample"
    shutil.copytree(control, sample)
    build(control, "-Dcacheteria.enabled=false")
    reference = fingerprint_outputs(control)
    if not all(any(k.startswith(kind) for k in reference) for kind in ("class:", "jar:", "surefire:")):
        raise RuntimeError("Incomplete control build")
    log = build(sample)
    assert_parity(mode, reference, fingerprint_outputs(sample))
    if mode == "reader":
        if "HIT  core surefire:test" not in log or goal_counts(log)["hits"] != 4:
            raise RuntimeError(log)
        changed = root / "changed"
        shutil.copytree(control, changed, ignore=shutil.ignore_patterns("target"))
        test = changed / "core/src/test/java/bench/core/SvcTest.java"
        test.write_text(test.read_text().replace("assertNotEquals(0, sum);", "assertNotEquals(sum, sum);"))
        build(changed, expect_failure=True)
    elif not goal_counts(log)["misses"] and not goal_counts(log)["hits"]:
        raise RuntimeError(log)


if __name__ == "__main__":
    main(sys.argv[1])
