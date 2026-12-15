# Contributing

Start with [AGENTS.md](AGENTS.md) for the architecture map, commands and correctness
invariants. Those rules apply equally to people and coding agents.

## Local setup

Install Rust 1.100.1 (including rustfmt and Clippy), JDK 21 and Maven 3.10.3 or
4.0.0-rc-7. Maven compiles the extension for Java 17. Commit `engine/Cargo.lock`;
use Cargo's `--locked` flag for validation.

Keep one task per branch/worktree. Several builds may share `CACHETERIA_DIR`,
but every worktree needs its own build outputs. Development tests should use a
temporary cache rather than `~/.cache/cacheteria`.

Follow [Building from source](docs/build-from-source.md) for the native tools
and Docker images. After installing the engine and extension, run
`scripts/scenarios.sh` for generated reactors, worktree isolation and concurrent
writers, and `scripts/plugin-scenarios.sh` for optional plugin rules. Set
`MVN=/absolute/path/to/mvn` to select a Maven release. With `mvnd` on `PATH`,
`scripts/mvnd-scenarios.sh` checks repeated requests, failure recovery and
store switching in a private daemon registry. See the
[performance guide](docs/performance.md#other-reproducible-benchmarks) for
the synthetic and pinned open-source audits.

## Formatting

Use JDK 21 to run `mvn -B -ntp -f maven-extension/pom.xml spotless:apply`.
The pinned Palantir Java Format does not run on JDK 27. Spotless also normalizes
trailing whitespace and final newlines in the extension's POM and structured text
files. CI checks formatting explicitly before building the extension. Format
Rust separately with `cargo fmt --manifest-path engine/Cargo.toml`.

## Changes and pull requests

1. Describe the behavior and scope before making a substantial change.
2. Keep patches focused and update directly related documentation.
3. Add a regression test for behavior changes. For cache changes, exercise a hit,
   an invalidating change and relevant failure or concurrency cases.
4. Run the relevant commands in AGENTS.md; state what was and was not checked.
5. Explain compatibility implications, particularly keys, protocol and Maven APIs.

Use descriptive, imperative commit subjects. Never commit generated `target/`
directories, local caches, credentials, or downloaded tool distributions.
Dependency upgrades should update the lockfile and explain compatibility changes.

## Compatibility

Pin the latest Maven 3.x release and the latest Maven 4.x release (currently a
release candidate) for CI scenarios. Use the same Maven 3.x version for the
cross-platform checks and the extension's Maven API dependencies. Passing those
versions does not establish support for every release or plugin.

## Releases

### Publish a version

1. Wait for CI to pass on `main`. In **Actions → [Release](.github/workflows/release.yml)
   → Run workflow**, select `main` and enter a new version such as `0.1.0`
   (no `v` or `-SNAPSHOT`). Do not bump versions or push a tag by hand.
2. Review the source SHA, version diff and candidate checks. As `@jdubois`,
   choose **Review deployments → release → Approve and deploy**. This one
   approval authorizes **all three** publications, including Maven Central.

Before approval, the workflow checks the proposed version against the Rust
manifest and lockfile, Maven POM, scenario scripts and source-install example.
It runs the CI matrix on the versioned sources, including both Maven scenario
suites, plugin scenarios and both container platforms, without publishing.
After approval it checks the reviewer and `main` again, prepares the release
commit, signs the Maven bundle and annotated tag with the pinned key, then
pushes `main` and `vX.Y.Z` atomically. If `main` moves, review the new commit
and dispatch again. `main` stays at the released version, not a new snapshot.

Release publishes the GitHub assets with generated notes, verifies downloads,
publishes Docker Hub, then publishes the extension to Maven Central. A fresh
consumer checks public downloads, matching JARs and identical uncached, cold and
warm output. Check the run summary before announcing. A later job can fail
after earlier artifacts are public: inspect the tag, release, Docker digests and
[Central deployment](https://central.sonatype.com/publishing/deployments) before
recovery. Never move a published tag, overwrite a version or blindly repeat an
upload. Use a new patch release for corrected artifacts.

### Resume before a Central upload

Leave `resume_run` and `published_image_digest` empty for normal releases.
If GitHub assets were published but the Central upload never started, check
every attempt and [Central Portal](https://central.sonatype.com/publishing/deployments)
first. Do not use recovery if an upload succeeded, is pending or is uncertain.
After the workflow fix passes CI on `main`, dispatch Release on `main` with the
same version and the **original** failed run's numeric ID in `resume_run`,
not the ID of a later recovery.

- If the Docker manifest was skipped and the tag is unused, leave
  `published_image_digest` empty to resume Docker Hub and Central.
- If Docker Hub already has the release, set `published_image_digest` to
  the `sha256:...` manifest digest from `docker buildx imagetools inspect
  jdubois/cacheteria:X.Y.Z`. Recovery checks the digest and both platforms'
  version and revision labels, then skips Docker publication entirely.

Recovery requires the original single-attempt run's `central-bundle` artifact
before it expires (seven days). Preflight checks the original approval, tag
lineage and published JAR/POM against the retained bundle. Review the fresh
deployment in GitHub. It rechecks the downloads and publishes the original
signed bundle without changing the tag, GitHub release or project version.

### One-time repository setup

Make the repository public separately before releasing: public download
checks and the review gate must work. Allow the workflow's `GITHUB_TOKEN` to
push the version commit and tag under the repository's branch and tag rules.
Keep the signing key and Portal credentials separate in **Settings → Environments**:

| Environment | Deployment policy | Environment secrets |
|---|---|---|
| `release` | Branch `main` only. Require `@jdubois` as sole reviewer, allow self-review and disable administrator bypass. | `GPG_PRIVATE_KEY` (ASCII-armored, matching `gpg.keyname` in the release profile) and `MAVEN_GPG_PASSPHRASE` |
| `central` | Branch `main` only, no second reviewer. The approved run uses this only after GitHub and Docker verification. | `MAVEN_CENTRAL_USERNAME` and `MAVEN_CENTRAL_PASSWORD` (Central Portal token for the verified namespace) |

These rules are configured outside YAML. Move any existing Portal credentials
from `release` to `central`; both jobs run from `main`, not the new tag.
Ensure the public signing key is discoverable and configure [Docker Hub](#docker-hub)
before the first dispatch. `python3 scripts/release_version.py` prints the
current synchronized version; `--tag vX.Y.Z` checks a non-snapshot tag match.

### Extension packaging

To preview the Maven extension artifacts locally with JDK 21, run:

```sh
mvn -B -ntp -f maven-extension/pom.xml -Prelease clean package
```

This builds the extension, sources and Javadoc JARs without signing or
uploading them. With `-Prelease`, `verify` also signs the POM and all three
JARs using the Cacheteria key selected by `gpg.keyname`. Ordinary builds
do not require GPG or attach extra JARs.

### Maven Central

Running [Maven Central](.github/workflows/maven-central.yml) manually is
always a dry run: it uses a disposable GPG key and uploads nothing.
To run the same dry run locally
with JDK 21, Maven, Python 3.10+ and GnuPG, use `python3 scripts/central_bundle.py`.
Inspect `maven-extension/target/central-dry-run.zip` for the extension POM,
three JARs, their signatures and checksums. The dry run accepts snapshots;
it does not validate credentials or contact the Central Portal.

Only the versioned Release caller supplies a revision and the signed bundle.
It must explicitly pass both Portal secret names to the reusable workflow.
The `central` environment supplies the values; no repository-level copies are needed.
It verifies the remote tag, requests `AUTOMATIC` publication and waits for
`PUBLISHED`. No Portal click is needed. The upload step refuses to repeat
on a rerun; check the deployment ID in the run summary if interrupted.

### GitHub Releases

`.github/workflows/release.yml` publishes binaries; nothing is uploaded by hand.
After CI passes for a push to `main`, it replaces the rolling `edge` prerelease
(skipping commits that are no longer the tip of `main`). A tag push alone
does not trigger publication. Each release holds every platform's engine,
the extension JAR/POM, `install.sh` and `install.ps1` (pinned to that
release's tag and repository), `COMMIT`
and `SHA256SUMS`, plus build-provenance attestations when the repository is
public. The verify job runs the published installers on every OS. Do not
rename or remove these assets: README one-liners use
`releases/latest/download/install.sh`. Do not enable immutable releases while `edge` is used: an immutable
release's tag can never be reused, so `edge` could not be replaced.

### Docker Hub

The [release workflow](.github/workflows/release.yml) calls the
[container workflow](.github/workflows/docker.yml) directly after verifying
the GitHub release downloads for an approved release. CI runs the same
[image checks](docs/build-from-source.md#check-the-engine-image) without
publishing. Neither ordinary `main` pushes nor `edge` publish images.

Before the first release, create the Docker Hub repository with the intended
visibility. Set the repository secrets `DOCKERHUB_USERNAME` to the image namespace (`jdubois`) and
`DOCKERHUB_TOKEN` to a scoped token with Read and Write access to `cacheteria`.
No Delete permission, Docker Hub password or GitHub package-write permission
is needed. Enable immutable tags matching `^[0-9]+\.[0-9]+\.[0-9]+$` and
check for an existing tag before retrying a partial release.

Native Linux amd64 and arm64 runners build and smoke-test the engine image,
push by digest, then pull and retest the published digest. Only after both
succeed does the workflow create `jdubois/cacheteria:X.Y.Z`. A failed run
can leave an untagged digest. There is no rolling `latest` tag.

Each image carries OCI version and source revision labels, maximum-mode
BuildKit provenance and SBOM attestations. The SBOM covers the runtime,
builder and restricted build context. Cargo lockfile cataloging includes
development and platform-specific dependencies, not just the crates linked
into the stripped executable. These attestations aren't an image signature
or vulnerability scan. Shipping patched dependencies requires a new release.

## License

Contributions are provided under the project's Apache-2.0 license.
