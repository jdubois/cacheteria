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

### Project version

Run `python3 scripts/release_version.py` to check and print the current
version. Use `--set X.Y.Z` to prepare a release or `--set X.Y.Z-SNAPSHOT`
to start the next development cycle. The command updates the Rust manifest
and lockfile, the extension POM, scenario scripts and source installation example.
It does not commit, tag or publish anything. Historical reproduction guides
and the pinned consumer workflow stay on their original revisions.

Before tagging, run `python3 scripts/release_version.py --tag vX.Y.Z`.
Both GitHub Releases and Maven Central require an exact tag match for a
versioned release. The rolling `edge` build accepts matching snapshot versions.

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

The [Maven Central workflow](.github/workflows/maven-central.yml) runs only
on manual dispatch. With **Stage** unchecked (the default), it uses a
disposable GPG key and uploads nothing. To run the same dry run locally
with JDK 21, Maven, Python 3.10+ and GnuPG, use `python3 scripts/central_bundle.py`.
Inspect `maven-extension/target/central-dry-run.zip` for the extension POM,
three JARs, their signatures and checksums. The dry run accepts snapshots;
it does not validate credentials or contact the Central Portal.

For staging, restrict the GitHub `release` environment to trusted version
tags and configure `GPG_PRIVATE_KEY` (ASCII-armored), `MAVEN_GPG_PASSPHRASE`,
`MAVEN_CENTRAL_USERNAME` and `MAVEN_CENTRAL_PASSWORD` (Central Portal token
credentials). After CI passes, select the reviewed `vX.Y.Z` tag matching
the non-SNAPSHOT extension POM and enable **Stage**. The workflow verifies
each signature against the release profile's primary fingerprint and sends
only the extension to Central as `USER_MANAGED`. It never publishes automatically.

Review the validated deployment in [Central Portal](https://central.sonatype.com/publishing/deployments)
before manually publishing it. If the workflow fails or times out after
upload, check the deployment there before retrying to avoid a duplicate.

### GitHub Releases

`.github/workflows/release.yml` publishes binaries; nothing is uploaded by hand.
After CI passes for a push to `main`, it replaces the rolling `edge` prerelease
(skipping commits that are no longer the tip of `main`). Pushing a `v*` tag
creates a versioned release from that commit; only maintainers should push such
tags. Each release holds every platform's engine, the extension JAR/POM, `COMMIT`
and `SHA256SUMS`, plus build-provenance attestations when the repository is
public. Do not enable immutable releases while `edge` is used: an immutable
release's tag can never be reused, so `edge` could not be replaced.

### Docker Hub

The [release workflow](.github/workflows/release.yml) calls the
[container workflow](.github/workflows/docker.yml) directly after verifying
the GitHub release downloads for a `vX.Y.Z` push. CI runs the same
[image checks](docs/build-from-source.md#check-the-engine-image) without
publishing. Neither `main` nor a manual `edge` release publishes images.

Before the first release, create the Docker Hub repository with the intended
visibility. Set `DOCKERHUB_USERNAME` to the image namespace (`jdubois`) and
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
