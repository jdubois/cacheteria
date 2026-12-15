import os
import shutil
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from scripts import central_bundle, release_version


class ReleaseVersionTest(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)
        for name in release_version.REFERENCES:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(release_version.ROOT / name, path)

    def test_release_and_next_snapshot(self):
        release_version.sync(self.root, new_version="1.2.3")
        self.assertEqual("1.2.3", release_version.sync(self.root, tag="v1.2.3"))
        for tag in ("v1.2.4", "1.2.3", "v1.2.3-rc1"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release_version.sync(self.root, tag=tag)
        release_version.sync(self.root, new_version="1.2.4-SNAPSHOT")
        self.assertEqual("1.2.4-SNAPSHOT", release_version.sync(self.root))
        with self.assertRaises(ValueError):
            release_version.sync(self.root, tag="v1.2.4-SNAPSHOT")

    def test_refuse_drift_before_writing_any_files(self):
        lock = self.root / "engine/Cargo.lock"
        version = release_version.sync(self.root)
        crate = 'name = "cacheteria"\nversion = "{}"'
        lock.write_text(lock.read_text().replace(crate.format(version), crate.format("99.0.1")))
        before = {name: (self.root / name).read_bytes() for name in release_version.REFERENCES}
        with self.assertRaisesRegex(ValueError, "Cargo.lock"):
            release_version.sync(self.root, new_version="1.2.3")
        self.assertEqual(before, {name: (self.root / name).read_bytes() for name in before})

    def test_prepare_only_advances_to_a_stable_release(self):
        release_version.sync(self.root, new_version="1.9.0-SNAPSHOT")
        release_version.prepare(self.root, "1.9.0")
        for invalid in ("1.9.0", "1.8.9", "1.9.1-SNAPSHOT", "v1.9.1"):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                release_version.prepare(self.root, invalid)
        self.assertEqual("1.9.0", release_version.sync(self.root))
        release_version.prepare(self.root, "1.10.0")
        self.assertEqual("1.10.0", release_version.sync(self.root))

    def test_recovery_requires_matching_signed_run_and_fresh_review(self):
        revision = "a" * 40
        directory = self.root / "recovery"
        directory.mkdir()
        (directory / "COMMIT").write_text(revision)
        with zipfile.ZipFile(directory / "central-bundle.zip", "w") as bundle:
            for suffix in ("jar", "pom"):
                bundle.writestr(f"demo/cacheteria-maven-extension-1.2.3.{suffix}", suffix)
                (directory / f"cacheteria-maven-extension.{suffix}").write_text(suffix)
        mock = r"""
            git() { [[ "$1" == ls-remote ]] && echo "$REVISION refs/tags/v1.2.3^{}"; }
            curl() {
                if [[ "$*" == *hub.docker.com* && -n "${PUBLISHED_IMAGE_DIGEST:-}" ]]; then
                    printf '{"digest":"%s"}' "${HUB_DIGEST:-$PUBLISHED_IMAGE_DIGEST}"
                else
                    echo "${HTTP_STATUS:-404}"
                fi
            }
            docker() {
                [[ "$*" == "buildx imagetools inspect jdubois/cacheteria@$PUBLISHED_IMAGE_DIGEST "* ]] || return 1
                printf '{"linux/amd64":{"config":{"Labels":{"org.opencontainers.image.revision":"%s","org.opencontainers.image.version":"1.2.3"}}},
                         "linux/arm64":{"config":{"Labels":{"org.opencontainers.image.revision":"%s","org.opencontainers.image.version":"1.2.3"}}}}' \
                    "$REVISION" "${ARM_REVISION:-$REVISION}"
            }
            gh() {
                case "$2" in
                    */commits/main) echo "$GITHUB_SHA" ;;
                    */commits/*) echo parent ;;
                    */workflows/ci.yml/runs*) echo success ;;
                    */runs/1/approvals|*/runs/2/approvals) echo "$REVIEWS" ;;
                    */runs/1) printf '{"path":".github/workflows/release.yml","event":"workflow_dispatch",
                      "head_branch":"main","head_sha":"%s","conclusion":"failure","run_attempt":1}' "${SOURCE:-parent}" ;;
                    */runs/1/jobs*) printf '{"jobs":[
                      {"name":"Approve and sign v1.2.3","conclusion":"success"},
                      {"name":"Publish v1.2.3","conclusion":"success"},
                      {"name":"Release engine container / Publish multi-platform image","conclusion":"skipped"},
                      {"name":"Publish extension","conclusion":"%s"}]}' "${CENTRAL:-skipped}" ;;
                    download) : ;;
                    *) return 1 ;;
                esac
            }
            source "$0"
        """
        env = {
            "PATH": os.environ["PATH"], "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/main",
            "GITHUB_REPOSITORY": "demo/cacheteria", "GITHUB_RUN_ID": "2", "GITHUB_SHA": "main",
            "GITHUB_OUTPUT": str(self.root / "output"), "GITHUB_STEP_SUMMARY": str(self.root / "summary"),
            "RUNNER_TEMP": str(self.root), "VERSION": "1.2.3", "REVISION": revision, "RESUME_RUN": "1",
            "REVIEWS": '[{"user":{"login":"jdubois"},"state":"approved","environments":[{"name":"release"}]}]',
        }

        def run(step, **overrides):
            return subprocess.run(
                ["bash", "-c", mock, str(Path(__file__).with_name("release.sh").resolve()), step],
                cwd=self.root, env={**env, **overrides}, capture_output=True, text=True, timeout=10,
            )

        for invalid in ({"REVIEWS": "[]"}, {"SOURCE": "unrelated"}, {"CENTRAL": "failure"}, {"HTTP_STATUS": "200"}):
            with self.subTest(invalid=invalid):
                self.assertNotEqual(0, run("recover", **invalid).returncode)
        result = run("recover")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual(f"revision={revision}", (self.root / "output").read_text().strip())
        self.assertNotEqual(0, run("resume", REVIEWS="[]").returncode)
        self.assertNotEqual(0, run("resume", HTTP_STATUS="200").returncode)
        self.assertEqual(0, run("resume").returncode)
        env["PUBLISHED_IMAGE_DIGEST"] = "sha256:" + "b" * 64
        for invalid in ({"HUB_DIGEST": "other"}, {"ARM_REVISION": "other"}, {"HTTP_STATUS": "200"}, {"REVIEWS": "[]"}):
            with self.subTest(central_only=invalid):
                self.assertNotEqual(0, run("recover", **invalid).returncode)
                self.assertNotEqual(0, run("resume", **invalid).returncode)
        result = run("recover")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("Maven Central only", (self.root / "summary").read_text())
        self.assertEqual(0, run("resume").returncode)
        (directory / "cacheteria-maven-extension.jar").write_text("different")
        self.assertNotEqual(0, run("recover").returncode)

    def test_release_requires_green_ci_and_owner_review_before_atomic_tag_push(self):
        release_version.sync(self.root, new_version="1.2.3-SNAPSHOT")
        shutil.copyfile(release_version.__file__, self.root / "scripts/release_version.py")
        remote = self.root / "remote.git"
        home = self.root / "gnupg"
        home.mkdir(mode=0o700)
        env = {
            **os.environ, "GNUPGHOME": str(home), "GIT_CONFIG_GLOBAL": os.devnull,
            "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/main",
            "GITHUB_REPOSITORY": "demo/cacheteria", "GITHUB_RUN_ID": "1", "VERSION": "1.2.3",
            "GITHUB_OUTPUT": str(self.root / "output"), "GITHUB_STEP_SUMMARY": str(self.root / "summary"),
            "MAVEN_GPG_PASSPHRASE": "",
        }

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.root, env=env, text=True).strip()

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Test")
        git("config", "user.email", "test@example.invalid")
        git("add", "engine", "scripts", "maven-extension", "docs")
        git("commit", "-qm", "Initial")
        env["GITHUB_SHA"] = git("rev-parse", "HEAD")
        git("init", "--bare", "-q", str(remote))
        git("remote", "add", "origin", str(remote))
        git("push", "-q", "origin", "main")
        mock = r"""
            gh() {
                case "$2" in
                    */commits/main) echo "${SOURCE:-$GITHUB_SHA}" ;;
                    */workflows/ci.yml/runs*) echo "${CI_RESULT:-success}" ;;
                    */approvals) echo "$REVIEWS" ;;
                    *) return 1 ;;
                esac
            }
            source "$0"
        """

        def run(step, **overrides):
            return subprocess.run(
                ["bash", "-c", mock, str(Path(__file__).with_name("release.sh").resolve()), step],
                cwd=self.root, env={**env, **overrides}, capture_output=True, text=True, timeout=15,
            )

        env["REVIEWS"] = '[{"user":{"login":"jdubois"},"state":"approved","environments":[{"name":"release"}]}]'
        for denied in (
            {"CI_RESULT": "failure"}, {"REVIEWS": "[]"}, {"REVIEWS": env["REVIEWS"].replace("jdubois", "other")},
            {"GITHUB_REF": "refs/tags/v1.2.3"}, {"SOURCE": "different"},
        ):
            with self.subTest(denied=denied):
                self.assertNotEqual(0, run("prepare", **denied).returncode)
                self.assertEqual(env["GITHUB_SHA"], git("rev-parse", "HEAD"))
        result = run("prepare")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual("1.2.3", release_version.sync(self.root))
        with patch.dict(os.environ, env, GIT_DIR=str(self.root / ".git"), GIT_WORK_TREE=str(self.root)):
            central_bundle.sign_tag("v1.2.3", central_bundle.disposable_key(), home)
        self.assertNotEqual(0, run("push", SOURCE="changed").returncode)
        self.assertEqual("", git("ls-remote", "--tags", "origin"))
        result = run("push")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertEqual(git("rev-parse", "HEAD"), git("ls-remote", "origin", "refs/heads/main").split()[0])
        self.assertEqual(git("rev-parse", "v1.2.3"), git("ls-remote", "origin", "refs/tags/v1.2.3").split()[0])
        result = run("verify")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertNotEqual(0, run("verify", REVIEWS="[]").returncode)
        self.assertNotEqual(0, run("push").returncode)
