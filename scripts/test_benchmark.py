import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import benchmark
from scripts import benchmark_workflows as workflows


class BenchmarkTest(unittest.TestCase):
    def test_matching_misses_require_identical_keys_success_and_overlap(self):
        miss = dict(module="core", goal="surefire:test", outcome="miss", key="a", lookup_ms=10, finished_ms=30)
        other = [dict(miss, key="b"), dict(miss, outcome="unsaved"), dict(miss, lookup_ms=30, finished_ms=40),
                 dict(miss, lookup_ms=18, finished_ms=45)]
        self.assertEqual([dict(module="core", goal="surefire:test", overlap_ms=12)],
                         workflows.overlap([miss], other))

    def test_workflow_flags_retained_deleted_and_different_outputs(self):
        reference = {"jar:a.jar": "old", "class:A.class": "same", "surefire:X": "pass"}
        actual = {"jar:a.jar": "new", "class:A.class": "same", "class:Old.class": "stale"}
        self.assertEqual(["class:Old.class", "jar:a.jar", "surefire:X"], workflows.differences(reference, actual))
        with self.assertRaisesRegex(RuntimeError, "reference"):
            workflows.differences({}, {})

    def test_build_picks_the_pom_version_with_stale_jars_present(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(benchmark.subprocess, "run"):
            root = Path(tmp)
            engine = root / "engine/target/release"
            engine.mkdir(parents=True)
            (engine / ("cacheteria.exe" if benchmark.os.name == "nt" else "cacheteria")).touch()
            module = root / "maven-extension"
            (module / "target").mkdir(parents=True)
            (module / "pom.xml").write_text("<project><version>1.2.3</version></project>")
            for version in ("1.2.2-SNAPSHOT", "1.2.3", "1.2.3-sources"):
                (module / "target" / f"cacheteria-maven-extension-{version}.jar").touch()
            _, jar = benchmark.build_cacheteria(root, "mvn", None)
            self.assertEqual("cacheteria-maven-extension-1.2.3.jar", jar.name)

    def test_reuse_includes_goals_outside_the_hit_rate(self):
        row = benchmark.goal_counts(
            "[cacheteria] 5 hits, 0 misses, 2 bypassed (100% hit rate), 98 files restored, "
            "8 unsupported, 1 disabled, 5 of 16 goals reused"
        )
        self.assertEqual(100, row["hit_pct"])
        self.assertEqual("5/16", benchmark.reuse(row))
        self.assertEqual((8, 1, 2), (row["unsupported"], row["disabled"], row["bypassed"]))
        old = benchmark.goal_counts("[cacheteria] 0 hits, 0 misses, 3 bypassed")
        self.assertEqual(3, old["bypassed"])
        self.assertIsNone(old["goals"])

    def test_historical_baseline_does_not_hide_new_scenarios(self):
        row = {"wall_s": 2.0, "cpu_s": None, "hits": 5, "hit_pct": 100, "goals": 16}
        current = {"oss": {"petclinic": {"relocated": row}}}
        report = benchmark.format_comparison_markdown({"schema_version": 1}, current)
        self.assertIn("`oss.petclinic.relocated` | — | 2.000s | — | — | — | 100% | 5/16", report)

    def test_absent_trace_is_not_a_zero_duration(self):
        row = benchmark.trace_timings(
            "[cacheteria-trace] lookup_staged: 1 calls, 0ns\n"
            "[cacheteria-trace] core compiler:compile: publication 1200 us\n"
            "[cacheteria-trace] core jar:jar: publication 800 us\n"
        )
        self.assertEqual(2, row["publish_ms"])
        self.assertEqual("0.0ms", benchmark.timing(row, "lookup_ms"))
        self.assertIsNone(row["restore_ms"])
        self.assertEqual("—", benchmark.timing(row, "restore_ms"))

    def test_first_bad_trial_cannot_be_hidden_by_a_later_good_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            output = repo / "target/classes/Example.class"
            output.parent.mkdir(parents=True)
            output.write_bytes(b"correct")
            expected = benchmark.fingerprint_outputs(repo)
            runner = benchmark.Runner("mvn", repo / "engine", repo / "extension.jar", None)
            contents = iter((b"wrong", b"correct"))

            def build(cmd, **kwargs):
                output.write_bytes(next(contents))
                return subprocess.CompletedProcess(cmd, 0, "", "")

            with patch.object(benchmark.subprocess, "run", side_effect=build):
                with self.assertRaisesRegex(RuntimeError, "Example.class"):
                    runner.run_median(2, lambda: runner.run_mvn(repo, ["clean", "test"], repo / "store", expected=expected))
