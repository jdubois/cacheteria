"""Check or update Cacheteria's version without committing, tagging or publishing."""

import argparse
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
NUMBER = r"(?:0|[1-9][0-9]*)"
VERSION = re.compile(rf"{NUMBER}\.{NUMBER}\.{NUMBER}(?:-SNAPSHOT)?")

# Only update the project's own coordinates. Historical reproduction guides
# and the GitHub Actions example refer to specific, older checkouts.
CRATE = 'name = "cacheteria"\nversion = "{}"'
EXTENSION = "<artifactId>cacheteria-maven-extension</artifactId>"
JAR = "cacheteria-maven-extension-{}.jar"
REFERENCES = {
    "engine/Cargo.toml": CRATE,
    "engine/Cargo.lock": CRATE,
    "maven-extension/pom.xml": EXTENSION + "\n  <version>{}</version>",
    "scripts/scenarios.sh": EXTENSION + "<version>{}</version>",
    "scripts/mvnd-scenarios.sh": JAR,
    "scripts/plugin-scenarios.sh": JAR,
    "docs/build-from-source.md": EXTENSION + "\n    <version>{}</version>",
}


def sync(root: Path, *, new_version: str | None = None, tag: str | None = None) -> str:
    current = ET.parse(root / "maven-extension/pom.xml").findtext("{*}version") or ""
    if not VERSION.fullmatch(current):
        raise ValueError(f"Invalid Maven extension version: {current!r}")
    if new_version is not None and not VERSION.fullmatch(new_version):
        raise ValueError("Expected X.Y.Z or X.Y.Z-SNAPSHOT")
    if tag is not None and (current.endswith("-SNAPSHOT") or tag != f"v{current}"):
        raise ValueError(f"Tag {tag!r} must match a non-SNAPSHOT project version (found {current})")

    # Check every file before making any edits, including the lockfile.
    updates = {}
    for name, template in REFERENCES.items():
        path = root / name
        text = path.read_text(encoding="utf-8")
        expected = template.format(current)
        if text.count(expected) != 1:
            raise ValueError(f"{name}: expected exactly one Cacheteria reference at version {current}")
        if new_version is not None:
            updates[path] = text.replace(expected, template.format(new_version))
    for path, text in updates.items():
        path.write_text(text, encoding="utf-8", newline="\n")
    return new_version or current


def prepare(root: Path, version: str) -> None:
    current = sync(root)
    if not VERSION.fullmatch(version) or version.endswith("-SNAPSHOT"):
        raise ValueError("Expected a stable X.Y.Z release")
    base = current.removesuffix("-SNAPSHOT")
    if tuple(map(int, version.split("."))) < tuple(map(int, base.split("."))) or version == current:
        raise ValueError(f"Release {version} must advance {current}")
    sync(root, new_version=version)
    sync(root, tag=f"v{version}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--set", dest="new_version", metavar="VERSION", help="Update all version references")
    mode.add_argument("--tag", help="Require a matching release tag, for example v0.1.0")
    mode.add_argument("--prepare", metavar="VERSION", help="Prepare and stage only the release version files")
    args = parser.parse_args()
    try:
        if args.prepare is not None:
            prepare(ROOT, args.prepare)
            subprocess.run(["git", "add", "--", *REFERENCES], cwd=ROOT, check=True)
        else:
            print(sync(ROOT, new_version=args.new_version, tag=args.tag))
    except ValueError as error:
        parser.error(str(error))
