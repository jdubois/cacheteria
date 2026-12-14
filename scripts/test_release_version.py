import shutil
import tempfile
import unittest
from pathlib import Path

from scripts import release_version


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
