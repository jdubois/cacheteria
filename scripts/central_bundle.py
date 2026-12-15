"""Build a signed Maven Central bundle for the extension without uploading it."""

import argparse
import hashlib
import os
import re
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

EXTENSION = Path(__file__).resolve().parents[1] / "maven-extension"
GROUP = "com.julien-dubois.cacheteria"
ARTIFACT = "cacheteria-maven-extension"
NAMESPACE = {"": "http://maven.apache.org/POM/4.0.0"}


def coordinates(pom: Path, release_ref: str | None) -> tuple[str, str]:
    project = ET.parse(pom).getroot()
    group = project.findtext("groupId", namespaces=NAMESPACE)
    artifact = project.findtext("artifactId", namespaces=NAMESPACE)
    if (group, artifact) != (GROUP, ARTIFACT):
        raise ValueError("Unexpected Maven extension coordinates")
    version = project.findtext("version", namespaces=NAMESPACE) or ""
    if not re.fullmatch(r"\d+\.\d+\.\d+(-SNAPSHOT)?", version):
        raise ValueError(f"Invalid extension version: {version}")
    if release_ref is not None and (version.endswith("-SNAPSHOT") or release_ref != f"refs/tags/v{version}"):
        raise ValueError(f"Staging requires a non-SNAPSHOT POM matching the selected tag: {version} vs {release_ref}")
    fingerprint = project.findtext("profiles/profile[id='release']/properties/gpg.keyname", namespaces=NAMESPACE)
    if not fingerprint or not re.fullmatch(r"[0-9A-F]{40}", fingerprint):
        raise ValueError("Missing or invalid Cacheteria signing fingerprint in the release profile")
    return version, fingerprint


def disposable_key() -> str:
    subprocess.run(
        [
            "gpg", "--batch", "--pinentry-mode", "loopback", "--passphrase", "",
            "--quick-generate-key", "Cacheteria Dry Run <dry-run@example.invalid>", "ed25519", "sign", "1d",
        ],
        check=True,
    )
    keys = subprocess.check_output(["gpg", "--batch", "--with-colons", "--list-keys"], text=True)
    return next(line.split(":")[9] for line in keys.splitlines() if line.startswith("fpr:"))


def check_signer(status: str, fingerprint: str, name: str) -> None:
    # VALIDSIG ends with the primary fingerprint even when a signing subkey was used.
    signers = [line.split()[-1] for line in status.splitlines() if line.startswith("[GNUPG:] VALIDSIG ")]
    if signers != [fingerprint] or re.search(r"^\[GNUPG:\] (EXPKEYSIG|EXPSIG|REVKEYSIG) ", status, re.M):
        raise ValueError(f"Expected one valid signature from {fingerprint} for {name}")


def sign_tag(tag: str, fingerprint: str, home: Path) -> None:
    # Git streams the tag on stdin, so supply the passphrase on a separate descriptor.
    signer = home / "sign-tag"
    signer.write_text(
        '#!/bin/bash\nexec gpg --batch --pinentry-mode loopback --passphrase-fd 3 "$@" '
        '3<<< "$MAVEN_GPG_PASSPHRASE"\n'
    )
    signer.chmod(0o700)
    subprocess.run(
        ["git", "-c", f"gpg.program={signer}", "tag", "-s", "-u", fingerprint, "-m", f"Release {tag}", tag],
        check=True,
    )
    verification = subprocess.run(["git", "verify-tag", "--raw", tag], check=True, text=True, stderr=subprocess.PIPE)
    check_signer(verification.stderr, fingerprint, tag)


def assemble(bundle: Path, version: str, fingerprint: str) -> None:
    target = bundle.parent
    base = f"{ARTIFACT}-{version}"
    prefix = f"{GROUP.replace('.', '/')}/{ARTIFACT}/{version}/"
    # Only include the four distribution artifacts, never local Resolver metadata.
    files = {}
    for suffix in (".pom", ".jar", "-sources.jar", "-javadoc.jar"):
        name = base + suffix
        path = target.parent / "pom.xml" if suffix == ".pom" else target / name
        signature = target / (name + ".asc")
        status = subprocess.check_output(
            ["gpg", "--batch", "--status-fd=1", "--verify", signature, path], text=True
        )
        check_signer(status, fingerprint, path.name)
        files[name] = (path, signature)

    with zipfile.ZipFile(bundle, "x", zipfile.ZIP_DEFLATED) as archive:
        for name, (path, signature) in files.items():
            content = path.read_bytes()
            archive.writestr(prefix + name, content)
            archive.write(signature, prefix + name + ".asc")
            for algorithm in ("md5", "sha1", "sha256", "sha512"):
                digest = hashlib.new(algorithm, content, usedforsecurity=False).hexdigest()
                archive.writestr(prefix + name + "." + algorithm, digest)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sign-tag", metavar="vX.Y.Z", help="Sign the bundle and matching local Git tag with the pinned key")
    args = parser.parse_args()
    ref = f"refs/tags/{args.sign_tag}" if args.sign_tag is not None else None
    version, fingerprint = coordinates(EXTENSION / "pom.xml", ref)
    bundle = EXTENSION / "target" / ("central-bundle.zip" if ref else "central-dry-run.zip")
    with tempfile.TemporaryDirectory(prefix="cacheteria-gpg-") as home:
        os.environ["GNUPGHOME"] = home
        if ref:
            key = os.environ.pop("GPG_PRIVATE_KEY", "")
            if not key or not os.environ.get("MAVEN_GPG_PASSPHRASE"):
                raise ValueError("The release environment requires GPG_PRIVATE_KEY and MAVEN_GPG_PASSPHRASE")
            subprocess.run(["gpg", "--batch", "--import"], input=key, text=True, check=True)
        else:
            os.environ.pop("GPG_PRIVATE_KEY", None)
            os.environ.pop("MAVEN_GPG_PASSPHRASE", None)
            fingerprint = disposable_key()
        subprocess.run(
            ["mvn", "-B", "-ntp", "-Prelease", f"-Dgpg.keyname={fingerprint}", "clean", "verify"],
            cwd=EXTENSION,
            check=True,
        )
        assemble(bundle, version, fingerprint)
        if ref:
            sign_tag(args.sign_tag, fingerprint, Path(home))
        print(f"Verified {bundle} ({GROUP}:{ARTIFACT}:{version})")


if __name__ == "__main__":
    main()
