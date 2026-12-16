"""Publish only the managed snapshot; diagnostic reports stay in the checkout."""

from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "setup-cacheteria"))
from managed import emit, load, snapshot, trusted


def check(root, state):
    if os.environ["JOB_STATUS"] != "success":
        return "job not successful"
    if state["mode"] != "write" or not trusted():
        return "read-only"
    if state["status"] == "exact":
        return "exact hit"
    mib, limit = int(os.environ["MAX_MIB"]), int(os.environ["MAX_BYTES"])
    if not 0 < mib < 2**44 or limit <= 0:
        raise ValueError("Expected positive max-size (MiB) and max-bytes")
    tools = root / "tools"
    store = tools / "store"
    if not snapshot(store):
        return "empty"
    engine = tools / ("cacheteria.exe" if os.name == "nt" else "cacheteria")
    subprocess.run([engine, "--dir", store, "gc", "--max-size", f"{mib}M", "--grace-secs", "0"], check=True)
    state["candidate"] = snapshot(store)
    if not (store / "cas").is_dir() or not any((store / "ac").rglob("*.json")):
        return "empty"
    if state["candidate"] > limit:
        print(f"::warning::Snapshot exceeds {limit} bytes; not uploading")
        return "oversized"
    state["saving"] = time.time_ns()
    emit("GITHUB_OUTPUT", save="true", key=state["key"])
    return "requested"


def category(reason):
    for token, label in (("jacoco", "JaCoCo configuration"), ("jvm", "JVM or locale"),
                         ("classpath", "classpath"), ("first build", "no prior entry"),
                         ("config", "configuration"), ("inputs changed", "inputs changed during build")):
        if token in reason.lower():
            return label
    return "other"


def analysis(state):
    base = Path.cwd().resolve()
    counts, tests, reasons = Counter(), Counter(), Counter()
    seen = set()
    reports = missing = 0
    for name in os.environ["REPORTS"].splitlines():
        if not name.strip():
            continue
        try:
            path = (base / name.strip()).resolve()
            if path in seen:
                continue
            seen.add(path)
            if not path.is_relative_to(base) or path.name != "cacheteria-analysis.json" or not path.is_file():
                raise ValueError("Expected a report in the checkout")
            stat = path.stat()
            if stat.st_mtime_ns < state["started"] or stat.st_size > 32 * 1024 * 1024:
                raise ValueError("Stale or oversized report")
            doc = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(doc, dict) or doc.get("version") != 1 or not isinstance(doc.get("goals"), list):
                raise ValueError("Unsupported report")
            goals = doc["goals"]
            if not all(isinstance(g, dict) and all(isinstance(g.get(k), str) for k in ("goal", "outcome", "reason"))
                       for g in goals):
                raise ValueError("Malformed goal")
        except (OSError, ValueError, RecursionError):
            missing += 1
            continue
        reports += 1
        for g in goals:
            outcome = g["outcome"]
            counts[outcome] += 1
            if outcome == "hit" and g["goal"] in ("surefire:test", "failsafe:integration-test"):
                match = re.fullmatch(r"([0-9]+) files? restored", g["reason"])
                tests["unknown" if not match else "empty" if match[1] == "0" else "nonempty"] += 1
            if outcome in ("miss", "bypass", "unsaved"):
                reasons[category(g["reason"])] += 1
    if missing or not reports:
        print("::warning::Missing, stale or invalid Cacheteria analysis; check reports paths and Maven logs")
    if not reports:
        return ["Maven analysis unavailable; no current reports."]
    lines = [
        f"Maven: **{counts['hit']} of {sum(counts.values())} goals reused** "
        f"({reports} report{'s' if reports != 1 else ''}, latest per path; {missing} unavailable).",
        " · ".join(f"{name}: {counts[name]}" for name in
                   ("hit", "miss", "bypass", "unsupported", "disabled", "unsaved", "failed")),
        f"Test goals restored: {tests['nonempty']} with files, {tests['empty']} empty, "
        f"{tests['unknown']} unknown. Restored reports are not fresh tests.",
    ]
    if reasons:
        lines.append("Top miss/bypass/unsaved reasons: " +
                     ", ".join(f"{label} ({n})" for label, n in reasons.most_common(4)))
    return lines


def report(state):
    end = time.time_ns()
    status = state["save"]
    if status == "requested":
        status = {"success": "attempted", "failure": "failed", "cancelled": "cancelled"}.get(
            os.environ["SAVE_OUTCOME"], "skipped")
    emit("GITHUB_OUTPUT", status=status)
    lines = [
        "### Cacheteria",
        f"Archive: **{state['status']}** · {state['mode']} · {state['restored_bytes']:,} restored bytes on disk",
        f"Setup: {(state['prepared'] - state['started']) / 1e9:.2f}s · "
        f"Restore: {(state['restored'] - state['prepared']) / 1e9:.2f}s",
        f"Upload: **{status}**" + (f" · {state['candidate']:,} bytes before compression" if "candidate" in state else ""),
    ]
    if "candidate" in state:
        lines.append(f"Trim and size checks: {(state['saving'] - state['checking']) / 1e9:.2f}s")
    if status == "attempted":
        lines.append(f"Save step: {(end - state['saving']) / 1e9:.2f}s (see cache logs for confirmation).")
    if state["analyze"]:
        lines.extend(analysis(state))
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as output:
        print("\n\n".join(lines), file=output)


def main(command):
    root = Path(os.environ["RUNNER_TEMP"]) / "cacheteria-managed"
    state = load(root)
    if "status" not in state:
        raise ValueError("Managed restore did not finish")
    if command == "check":
        if "save" in state:
            raise ValueError("Already finished this Cacheteria job")
        state["checking"] = time.time_ns()
        state["save"] = check(root, state)
        state.setdefault("saving", time.time_ns())
        (root / "state.json").write_text(json.dumps(state), encoding="utf-8")
    else:
        report(state)


if __name__ == "__main__":
    main(sys.argv[1])
