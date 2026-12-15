import hashlib
import os
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from scripts import central_bundle as central


class CentralBundleTest(unittest.TestCase):
    def test_staging_requires_matching_version_tag_and_release_pom(self):
        with tempfile.TemporaryDirectory() as tmp:
            pom = Path(tmp) / "pom.xml"
            source = (central.EXTENSION / "pom.xml").read_text()
            version, _ = central.coordinates(central.EXTENSION / "pom.xml", None)
            pom.write_text(source.replace(f"<version>{version}</version>", "<version>1.2.3-SNAPSHOT</version>", 1))
            with self.assertRaises(ValueError):
                central.coordinates(pom, "refs/tags/v1.2.3-SNAPSHOT")
            pom.write_text(source.replace(f"<version>{version}</version>", "<version>1.2.3</version>", 1))
            for ref in ("refs/heads/v1.2.3", "refs/tags/edge", "refs/tags/v1.2.4"):
                with self.subTest(ref=ref), self.assertRaises(ValueError):
                    central.coordinates(pom, ref)
            self.assertEqual("1.2.3", central.coordinates(pom, "refs/tags/v1.2.3")[0])

    def test_bundle_only_contains_verified_distribution_files(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, GNUPGHOME=tmp):
            fingerprint = central.disposable_key()
            target = Path(tmp) / "target"
            target.mkdir()
            bundle = target / "central-bundle.zip"
            (target / "maven-metadata-local.xml").write_text("not for distribution")
            prefix = "com/julien-dubois/cacheteria/cacheteria-maven-extension/1.2.3/"
            expected = {}
            for suffix in (".pom", ".jar", "-sources.jar", "-javadoc.jar"):
                name = "cacheteria-maven-extension-1.2.3" + suffix
                path = Path(tmp) / "pom.xml" if suffix == ".pom" else target / name
                path.write_bytes(name.encode())
                signature = target / (name + ".asc")
                subprocess.run(["gpg", "--batch", "--armor", "--detach-sign", "--output", signature, path], check=True)
                expected[prefix + name] = path.read_bytes()
                expected[prefix + name + ".asc"] = signature.read_bytes()
                for algorithm in ("md5", "sha1", "sha256", "sha512"):
                    digest = hashlib.new(algorithm, path.read_bytes(), usedforsecurity=False).hexdigest()
                    expected[prefix + name + "." + algorithm] = digest.encode()

            with self.assertRaises(ValueError):
                central.assemble(bundle, "1.2.3", "0" * 40)
            central.assemble(bundle, "1.2.3", fingerprint)
            with zipfile.ZipFile(bundle) as archive:
                self.assertEqual(expected, {name: archive.read(name) for name in archive.namelist()})

            bundle.unlink()
            (Path(tmp) / "pom.xml").write_text("tampered")
            with self.assertRaises(subprocess.CalledProcessError):
                central.assemble(bundle, "1.2.3", fingerprint)
            self.assertFalse(bundle.exists())

    def test_automatic_publication_waits_for_published_and_does_not_repeat_upload(self):
        script = Path(__file__).with_name("publish-central.sh").resolve()
        mock = r"""
            sleep() { :; }
            gh() {
                printf '[{"jobs":[{"steps":[{"name":"Publish the verified bundle once","conclusion":"%s"}]}]}]' "$PRIOR"
            }
            curl() {
                cat >/dev/null
                echo "$*" >> requests
                case "$*" in
                    *"/upload?"*) echo 28570f16-da32-4c14-bd2e-c1acc0782365 ;;
                    *"/status?"*)
                        if [[ ! -f validating ]]; then touch validating; STATE=VALIDATED; fi
                        printf '{"deploymentId":"28570f16-da32-4c14-bd2e-c1acc0782365","deploymentState":"%s"}' "$STATE" ;;
                    *) return 1 ;;
                esac
            }
            source "$1"
        """
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundle = root / "maven-extension/target/central-bundle.zip"
            bundle.parent.mkdir(parents=True)
            bundle.write_bytes(b"test")
            for state, prior in (("FAILED", ""), ("PUBLISHED", ""), ("UNKNOWN", ""),
                                 ("PUBLISHED", "failure"), ("PUBLISHED", "skipped")):
                with self.subTest(state=state, prior=prior):
                    requests = root / "requests"
                    requests.write_text("")
                    (root / "validating").unlink(missing_ok=True)
                    result = subprocess.run(
                        ["bash", "-c", mock, "test", script],
                        cwd=root,
                        env={
                            "PATH": os.environ["PATH"],
                            "GITHUB_REF": "refs/heads/main",
                            "GITHUB_EVENT_NAME": "workflow_dispatch",
                            "GITHUB_STEP_SUMMARY": str(root / "summary"),
                            "GITHUB_RUN_ATTEMPT": "2" if prior else "1",
                            "GITHUB_RUN_ID": "1",
                            "GITHUB_REPOSITORY": "demo/cacheteria",
                            "PRIOR": prior,
                            "VERSION": "1.2.3",
                            "MAVEN_CENTRAL_USERNAME": "test",
                            "MAVEN_CENTRAL_PASSWORD": "test",
                            "STATE": state,
                        },
                        capture_output=True,
                        timeout=5,
                    )
                    self.assertEqual(state == "PUBLISHED" and prior != "failure", result.returncode == 0, result.stderr)
                    if prior == "failure":
                        self.assertEqual("", requests.read_text())
                        continue
                    upload, validating, status = requests.read_text().splitlines()
                    self.assertIn("publishingType=AUTOMATIC", upload)
                    self.assertEqual(validating, status)
                    self.assertIn("/status?id=28570f16-da32-4c14-bd2e-c1acc0782365", status)
