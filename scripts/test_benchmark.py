import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from scripts import benchmark
from scripts import benchmark_workflows as workflows


class BenchmarkTest(unittest.TestCase):
    def test_cli_selects_default_extended_and_explicit_projects(self):
        default = ["jhipster", "feign", "maven", "boot-ui"]
        extended = ["petclinic", "spring-data-jpa", "quarkus", "camel"]
        with patch.object(benchmark, "find_mvn", return_value="mvn"), \
                patch.object(benchmark, "detect_jdk", return_value=(None, 21)), \
                patch.object(benchmark, "run_single_checkout") as run:
            for options, expected in [
                ([], default),
                (["--projects", "extended"], extended),
                (["--projects", "all"], default + extended),
                (["--projects", "camel, feign"], ["camel", "feign"]),
            ]:
                with self.subTest(options=options), patch("sys.argv", ["benchmark.py", "--suite", "oss", *options]):
                    benchmark.main()
                    self.assertEqual(expected, run.call_args.args[1].projects)
        self.assertCountEqual(benchmark.PINNED_OSS, default + extended)

    def test_ab_uses_distinct_working_tree_and_revision_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            baseline, candidate = root / "baseline", root / "candidate"
            for path in (baseline, candidate):
                path.mkdir()
                (path / "engine").write_bytes(path.name.encode())
                (path / "extension").write_bytes(b"unchanged")
            builds = [(p / "engine", p / "extension") for p in (baseline, candidate)]
            with patch.object(workflows, "runtime_sources", side_effect=["old", "new"]), \
                    patch.object(benchmark, "build_cacheteria", side_effect=builds), \
                    patch.object(subprocess, "check_output", return_value="revision"):
                runners, ids = workflows.build_pair(root, baseline, candidate, "mvn", None, False)
            self.assertEqual(baseline / "engine", runners["baseline"].engine_bin)
            self.assertEqual(candidate / "extension", runners["current"].ext_jar)
            self.assertNotEqual(ids["baseline"]["engine_sha256"], ids["current"]["engine_sha256"])
            with patch.object(workflows, "runtime_sources", return_value="same"):
                with self.assertRaisesRegex(ValueError, "identical"):
                    workflows.build_pair(root, baseline, candidate, "mvn", None, False)

    def test_paired_deltas_keep_round_order_and_missing_cpu(self):
        trials = [{"baseline": {"warm": {"wall_s": a, "cpu_s": None}},
                   "current": {"warm": {"wall_s": b, "cpu_s": None}}} for a, b in [(5, 3), (1, 2)]]
        self.assertEqual([-2, 1], workflows.paired_stats(trials, "warm", "wall_s")["delta"])
        self.assertIsNone(workflows.paired_stats(trials, "warm", "cpu_s"))

    def test_diagnostics_keep_distinct_plugin_versions_and_engine_phases(self):
        log = """[cacheteria-trace] phase key 42 us
[cacheteria-trace] phase key_files 37 us
[cacheteria-trace] restore files=5 bytes=75 rereads=0 decode_worker_us=12
[INFO] [cacheteria-trace] plugin g:compiler:1:compile prepare_us=42 realm_us=31
[INFO] [cacheteria-trace] plugin g:compiler:1:testCompile prepare_us=1 realm_us=3
[INFO] [cacheteria-trace] plugin g:compiler:2:compile prepare_us=2 realm_us=20"""
        trace = workflows.trace_details(log)
        self.assertEqual(34, trace["plugins"]["g:compiler:1"]["realm_us"])
        self.assertEqual(42, trace["phases_us"]["key"])
        self.assertEqual(75, trace["restore"]["bytes"])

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

    def test_workflow_checks_loose_resources_and_sbom(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            resource = root / "core/target/classes/core.properties"
            sbom = root / "target/classes/META-INF/sbom/application.cdx.json"
            for path in (resource, sbom):
                path.parent.mkdir(parents=True)
                path.write_bytes(b"original")
            reference = workflows.outputs(root)
            resource.write_bytes(b"edited")
            sbom.unlink()
            self.assertEqual(["resource:core/target/classes/core.properties",
                              "resource:target/classes/META-INF/sbom/application.cdx.json"],
                             workflows.differences(reference, workflows.outputs(root)))

    def test_compiler_parity_includes_generated_sources_and_indexes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "target/generated-sources/annotations/User_.java"
            index = root / "target/generated-test-sources/test-annotations/entity/index/Wrapper"
            for path in (source, index):
                path.parent.mkdir(parents=True)
                path.write_bytes(b"original")
            reference = benchmark.fingerprint_outputs(root, generated=True)
            self.assertEqual(reference, workflows.outputs(root, "jhipster"))
            source.write_bytes(b"changed")
            index.unlink()
            self.assertEqual(["generated:target/generated-sources/annotations/User_.java",
                              "generated:target/generated-test-sources/test-annotations/entity/index/Wrapper"],
                             workflows.differences(reference, benchmark.fingerprint_outputs(root, generated=True)))

    def test_jhipster_control_rejects_compile_only_or_unpackaged_builds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "target/generated-sources/annotations/User_.java"
            source.parent.mkdir(parents=True)
            source.write_text("class User_ {}")
            with self.assertRaisesRegex(RuntimeError, "Surefire"):
                benchmark.oss_reference(root, generated=True)
            report = root / "target/surefire-reports/TEST-UserTest.xml"
            report.parent.mkdir()
            report.write_text('<testsuite><testcase name="user"/></testsuite>')
            with self.assertRaisesRegex(RuntimeError, "backend JAR"):
                benchmark.oss_reference(root, generated=True)
            with zipfile.ZipFile(root / "target/app.jar", "w") as jar:
                jar.writestr("BOOT-INF/classes/User.class", b"original")
            reference = benchmark.oss_reference(root, generated=True)
            report.write_text('<testsuite><testcase name="user"><skipped/></testcase></testsuite>')
            with self.assertRaisesRegex(RuntimeError, "TEST-UserTest.xml"):
                benchmark.assert_parity("repeat", reference, benchmark.oss_reference(root, generated=True))

    def test_jhipster_incremental_and_edit_results_are_both_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runner = benchmark.Runner("mvn", root / "engine", root / "extension.jar", None)
            with patch.object(benchmark, "ensure_pinned_clone", return_value=(root, None)), \
                    patch.object(benchmark, "oss_reference", return_value={"class:User": "a"}), \
                    patch.object(runner, "run_mvn", return_value={"wall_s": 1, "hit_pct": 0, "goals": None}), \
                    patch.object(runner, "start_daemon"), patch.object(runner, "stop_daemon"), \
                    patch.object(benchmark.time, "sleep"), patch.object(benchmark.subprocess, "run"), \
                    patch.object(benchmark, "run_relocated_edits", return_value={"relocated": {}, "leaf_edit": {}}):
                result = benchmark.run_oss_suite(runner, ["jhipster"], root, 1, 21)
            metrics = benchmark.flatten_metrics({"oss": result})
            for label in ("incremental", "incremental_verify", "relocated", "leaf_edit"):
                self.assertIn(f"oss.jhipster.{label}", metrics)

    def test_workflow_withholds_medians_for_invalid_or_diagnostic_rounds(self):
        agent = dict(different_outputs=[], different_from_clean=[], write_failures=0)
        first = {"current": {"warm": {"wall_s": 2, "agents": [agent]}}}
        doc = {"requested_trials": 2, "diagnostics": False, "trials": [first]}
        workflows.summarize(doc)
        self.assertNotIn("median_loop_s", doc)
        for problem in (dict(write_failures=1), dict(different_from_clean=["jar:test.jar"]),
                        dict(different_outputs=["class:Old.class"]), {}):
            second = {"current": {"warm": {"wall_s": 1, "agents": [dict(agent, **problem)]}}}
            invalid = dict(doc, diagnostics=not problem, trials=[first, second])
            workflows.summarize(invalid)
            self.assertNotIn("median_loop_s", invalid)
        doc["trials"].append(first)
        workflows.summarize(doc)
        self.assertEqual({"current": 2}, doc["median_loop_s"])

    def test_preparation_distinguishes_first_use_from_repeated_work(self):
        log = "\n".join(f"[INFO] [cacheteria-trace] {module} {goal}: dependency preparation 3 us, lookup inputs {us} us"
                        for module, goal, us in [("a", "compiler:compile", 100), ("b", "compiler:compile", 5),
                                                 ("b", "jar:jar", 200)])
        self.assertEqual({"dependency_us": 6, "inputs_us": 205, "first_goal_inputs_us": 200},
                         workflows.preparation(log)["b"])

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

    def test_module_probe_and_fallback_costs_are_both_counted(self):
        row = benchmark.trace_timings(
            "[cacheteria-trace] lookup_module: 2 calls, 5ms\n"
            "[cacheteria-trace] lookup_staged: 4 calls, 2ms\n"
            "[cacheteria-trace] save_module: 1 calls, 500us\n"
        )
        self.assertEqual((7, 0.5), (row["lookup_ms"], row["save_ms"]))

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
