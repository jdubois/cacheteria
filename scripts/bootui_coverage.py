"""Compare the pinned BootUI coverage reactor in three isolated CI jobs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import xml.etree.ElementTree as ET

from benchmark import REPO_ROOT, Runner, extension_jar


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def evidence(module):
    target = module / "target"
    outcomes = []
    for report in sorted((target / "surefire-reports").glob("TEST-*.xml")):
        for case in ET.parse(report).iter("testcase"):
            status = next((tag for tag in ("skipped", "failure", "error") if case.find(tag) is not None), "pass")
            outcomes.append((case.get("classname"), case.get("name"), status))
    if not outcomes or any(row[2] in ("error", "failure") for row in outcomes):
        raise RuntimeError(f"Missing or failed test results: {module.name}")
    report = ET.parse(target / "site/jacoco/jacoco.xml")
    lines = sorted((package.get("name"), source.get("name"), sorted(line.attrib.items()))
                   for package in report.iter("package") for source in package.findall("sourcefile")
                   for line in source.findall("line"))
    # The bridge compiles with debuglevel=source and has no line-number table.
    def counts(node):
        return sorted((c.get("type"), c.get("missed"), c.get("covered")) for c in node.findall("counter"))

    classes = sorted((c.get("name"), counts(c), sorted((m.get("name"), m.get("desc"), counts(m))
                     for m in c.findall("method"))) for c in report.iter("class"))
    counters = counts(report)
    forks = sorted(hashlib.sha256(p.read_bytes()).hexdigest() for p in target.glob("jacoco-*.exec"))
    if (not classes or not counters or (module.name == "bootui-engine" and not lines)
            or len(forks) != 2 or not (target / "jacoco.exec").stat().st_size):
        raise RuntimeError(f"Incomplete fork or merged coverage: {module.name}")
    print(module.name, len(outcomes), "tests,", sum(r[2] == "skipped" for r in outcomes), "skips,", counters)
    return dict(outcomes=digest(sorted(outcomes)), coverage=digest([classes, lines, counters]), forks=digest(forks))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("seed", "fresh", "restore"))
    parser.add_argument("checkout", type=Path)
    parser.add_argument("store", type=Path)
    args = parser.parse_args()
    repo = args.checkout.resolve()
    if (repo / ".mvn/extensions.xml").exists():
        raise RuntimeError("Use a disposable checkout with the release extension removed")
    runner = Runner(str(repo / "mvnw"), REPO_ROOT / "engine/target/release/cacheteria",
                    extension_jar(REPO_ROOT), None)
    command = runner.command(args.store.resolve()) + [
        "-T", "1C", "-Pcoverage", "-pl", "bootui-engine", "-am", "-Dbootui.ci.freshLiveTests=true",
        "-Dcacheteria.checks=false", "-Dcacheteria.daemon=false", "-Dcacheteria.analyze=true",
        "-Dcacheteria.forkCoverage=true", "-Dcacheteria.tests=" + str(args.mode != "fresh").lower(),
        "clean", "verify",
    ]
    start = time.monotonic()
    subprocess.run(command, cwd=repo, check=True)
    print(f"{args.mode} clean verify: {time.monotonic() - start:.3f} s")
    analysis = json.loads((repo / "target/cacheteria-analysis.json").read_text())
    modules = ["bootui-agent-bridge", "bootui-engine"]
    results = {name: evidence(repo / name) for name in modules}
    for name in modules:
        goals = [g for g in analysis["goals"] if g["module"] == name]
        tests = [g["outcome"] for g in goals if g["goal"] == "surefire:test"]
        expected = {"seed": "miss", "fresh": "disabled", "restore": "hit"}[args.mode]
        if tests != [expected] or not {"jacoco:merge", "jacoco:check", "jacoco:report"} <= {g["goal"] for g in goals}:
            raise RuntimeError(f"{name}: expected {expected} and all coverage goals, got {tests}")
    print("evidence", json.dumps(results, sort_keys=True))
    if args.mode == "seed":
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print("evidence=" + json.dumps(results, sort_keys=True), file=out)
    else:
        reference = json.loads(os.environ["SEED_EVIDENCE"])
        fields = ["outcomes", "coverage"] + (["forks"] if args.mode == "restore" else [])
        differences = [(m, field) for m in modules for field in fields if results[m][field] != reference[m][field]]
        if differences:
            raise RuntimeError(f"Different from seed: {differences}")


if __name__ == "__main__":
    main()
