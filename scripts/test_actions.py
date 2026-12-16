"""Exercise the composite actions without GitHub writes or a developer store."""

from contextlib import chdir, redirect_stdout
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

actions = Path(__file__).resolve().parents[1] / ".github/actions"
sys.path[:0] = [str(actions / f"{name}-cacheteria") for name in ("setup", "finish")]
import managed
import finish


class ActionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.enterContext(chdir(temp.name))
        self.root = Path.cwd() / "cacheteria-managed"
        self.tools = self.root / "tools"
        self.store = self.tools / "store"
        Path("release").write_text('IMPLEMENTOR="Eclipse Adoptium"\nJAVA_VERSION="21.0.7"\n')
        self.enterContext(patch.dict(os.environ, dict(
            RUNNER_TEMP=str(Path.cwd()), RUNNER_OS="Linux", RUNNER_ARCH="X64", JAVA_HOME=str(Path.cwd()),
            GITHUB_SHA="b"*40, GITHUB_JOB="build", GITHUB_RUN_ID="1", GITHUB_RUN_ATTEMPT="1",
            GITHUB_REPOSITORY="org/repo", EVENT_REPOSITORY="org/repo", DEFAULT_BRANCH="main",
            GITHUB_REF="refs/heads/main", GITHUB_EVENT_NAME="push", JOB_STATUS="success",
            ACTIVATION="direct", RELEASE="v0.1.0", CHECKSUMS="", SEED_JDK="", PREFIX="demo",
            MODE="write", ANALYZE="true", WORKLOAD="tests", CUSTOM_DIR="", INSTALL_EXTENSION="false",
            MAVEN_OPTS="-Xmx1g", MAX_MIB="128", MAX_BYTES="200000000", GITHUB_OUTPUT="output",
            GITHUB_ENV="env", GITHUB_STEP_SUMMARY="summary", REPORTS="target/cacheteria-analysis.json",
            SAVE_OUTCOME="skipped",
        ), clear=True))

    def prepare(self, match=""):
        state = managed.init(self.root)
        self.tools.mkdir()
        (self.tools / "cacheteria").write_bytes(b"engine")
        (self.tools / "extension.jar").write_bytes(b"extension")
        managed.prepare(self.root, state)
        os.environ["MATCHED_KEY"] = state["prefix"] + match if match else ""
        managed.restored(self.root, state)
        return state

    def test_read_by_default_and_fallback(self):
        os.environ["MODE"] = ""
        state = self.prepare("a"*40)
        self.assertEqual(state["status"], "fallback")
        self.assertEqual(finish.check(self.root, state), "read-only")
        self.assertIn("-Xmx1g -Dmaven.ext.class.path=", Path("env").read_text())
        self.assertIn(" -Dcacheteria.analyze=true", Path("env").read_text())
        self.assertNotIn("save=true", Path("output").read_text())

    def test_keys_and_docker_seed(self):
        os.environ.update(ACTIVATION="seed", MODE="read", SEED_JDK="temurin-21", ANALYZE="false")
        seed = self.prepare()
        self.assertFalse(Path("env").exists())
        host = dict(seed, activation="direct", jdk=managed.jdk_label())
        managed.prepare(self.root, host)
        self.assertEqual(seed["key"], host["key"])
        for change in (dict(workload="tests-extra"), dict(jdk="temurin-25"), dict(jdk="zulu-21")):
            other = dict(host, **change)
            managed.prepare(self.root, other)
            self.assertFalse(other["key"].startswith(host["prefix"]))
        (self.tools / "extension.jar").write_bytes(b"changed")
        managed.prepare(self.root, host)
        self.assertNotEqual(seed["key"], host["key"])
        os.environ["MATCHED_KEY"] = "other:"
        with self.assertRaises(ValueError):
            managed.restored(self.root, seed)

    def test_bad_combinations(self):
        for change in (dict(MODE="auto"), dict(PREFIX="prefix\nkey=x"), dict(WORKLOAD=""),
                       dict(WORKLOAD="x"*1000), dict(CUSTOM_DIR="/tmp"), dict(SEED_JDK="temurin-21"),
                       dict(ACTIVATION="seed"), dict(INSTALL_EXTENSION="true"), dict(RELEASE="")):
            with self.subTest(change=change), patch.dict(os.environ, change), self.assertRaises(ValueError):
                managed.init(self.root)

    def test_direct_does_not_override_other_classpath(self):
        os.environ["MAVEN_OPTS"] = "-Dmaven.ext.class.path=custom.jar"
        with self.assertRaisesRegex(ValueError, "Existing maven.ext.class.path"):
            self.prepare()
        self.assertFalse(Path("env").exists())

    def test_state_cannot_cross_job_or_be_finished_twice(self):
        state = self.prepare()
        (self.root / "state.json").write_text(json.dumps(state))
        with patch.dict(os.environ, GITHUB_RUN_ATTEMPT="2"), self.assertRaisesRegex(ValueError, "same job"):
            finish.main("check")
        finish.main("check")
        with self.assertRaisesRegex(ValueError, "Already finished"):
            finish.main("check")

    def test_xml_is_not_overwritten(self):
        xml = Path(".mvn/extensions.xml")
        xml.parent.mkdir()
        extension = ("<extension><groupId>com.julien-dubois.cacheteria</groupId>"
                     "<artifactId>cacheteria-maven-extension</artifactId><version>0.1.0</version></extension>")
        contents = f'<extensions xmlns="urn:maven">{extension}</extensions>'
        xml.write_text(contents)
        with self.assertRaises(ValueError):
            managed.init(self.root)
        managed.check_xml("xml","v0.1.0")
        with self.assertRaises(ValueError):
            managed.check_xml("xml","v1.0.0")
        self.assertEqual(xml.read_text(), contents)
        xml.write_text("<extensions>")
        with self.assertRaises(ET.ParseError):
            managed.init(self.root)

    def test_untrusted_or_failed_jobs_never_save(self):
        state = self.prepare()
        self.assertEqual(finish.check(self.root, state), "empty")
        for change in (dict(GITHUB_EVENT_NAME="pull_request"), dict(GITHUB_EVENT_NAME="pull_request_target"),
                       dict(GITHUB_REF="refs/heads/feature"), dict(EVENT_REPOSITORY="org/other"),
                       dict(JOB_STATUS="failure"), dict(JOB_STATUS="cancelled")):
            with self.subTest(change=change), patch.dict(os.environ, change):
                self.assertIn(finish.check(self.root, state), ("read-only", "job not successful"))
        with patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request"):
            managed.prepare(self.root, state)
        self.assertEqual(state["mode"], "read")
        self.assertNotIn("save=true", Path("output").read_text())

    def test_exact_hit_skips_gc(self):
        state = self.prepare(os.environ["GITHUB_SHA"])
        self.assertEqual(finish.check(self.root, state), "exact hit")
        self.assertNotIn("save=true", Path("output").read_text())

    def test_bound_only_the_archive_paths(self):
        state = self.prepare()
        for d in ("ac", "cas", "idx", "jar", "worktrees"):
            (self.store / d).mkdir(parents=True)
            (self.store / d / "entry.json").write_bytes(b"12345")
        self.assertEqual(managed.snapshot(self.store), 20)
        with patch.object(finish.subprocess, "run") as gc:
            os.environ["MAX_BYTES"] = "19"
            self.assertEqual(finish.check(self.root, state), "oversized")
            self.assertNotIn("save=true", Path("output").read_text())
            os.environ["MAX_BYTES"] = "20"
            self.assertEqual(finish.check(self.root, state), "requested")
            self.assertIn("128M", gc.call_args.args[0])
        self.assertIn("key="+state["key"], Path("output").read_text())
        self.assertIn("save=true", Path("output").read_text())

    @unittest.skipIf(os.name=="nt", "Windows symlinks require developer mode")
    def test_reject_link_before_gc(self):
        state = self.prepare()
        self.store.mkdir()
        (self.store / "ac").symlink_to(Path.cwd(), target_is_directory=True)
        with self.assertRaises(ValueError):
            finish.check(self.root, state)

    def test_summary_reads_only_current_reports_and_never_prints_raw_reasons(self):
        state = self.prepare()
        state["started"] -= 2_000_000_000
        Path("target").mkdir()
        path = Path(os.environ["REPORTS"])
        def goal(outcome,reason):
            return dict(outcome=outcome, goal="surefire:test", reason=reason)
        path.write_text(json.dumps(dict(version=1,goals=[
            goal("hit","3 files restored"),goal("hit","0 files restored"),goal("hit","older format"),
            goal("bypass","ambiguous JaCoCo options /private"),goal("miss","changed: jvm"),
            goal("unsupported","<b>fake</b>"),goal("disabled","off"),
        ])))
        old = Path("cacheteria-analysis.json")
        old.write_bytes(path.read_bytes())
        os.utime(old,(1,1))
        os.environ["REPORTS"] = f"{path}\n{path}\n{old}\nmissing/cacheteria-analysis.json"
        state["save"] = "read-only"
        with redirect_stdout(io.StringIO()) as log:
            finish.report(state)
        self.assertIn("::warning::", log.getvalue())
        text = Path("summary").read_text()
        for expected in ("3 of 7", "1 with files, 1 empty, 1 unknown", "JaCoCo", "JVM or locale", "2 unavailable"):
            self.assertIn(expected,text)
        self.assertNotIn("/private", text)
        self.assertNotIn("<b>", text)
        path.write_text("not json")
        with redirect_stdout(io.StringIO()):
            self.assertIn("unavailable",finish.analysis(state)[0])
