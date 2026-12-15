# Docker engine image

[Installation](README.md#install-the-tools) · [Architecture](architecture.md)

## Open the dashboard

With Docker running, try this from the Cacheteria checkout. You don't need
Rust, Java or Maven on your machine.

```sh
docker build -t cacheteria:local .
docker run --rm --init --name cacheteria-demo -p 127.0.0.1:7878:7878 cacheteria:local
```

The image runs `start` in the foreground. **Open the full `Dashboard:` link
from the console**, including the private token after `#`. Leave the terminal
open. Press Ctrl-C to stop the container and expire the link. To see the link
again from a second terminal:

```sh
docker exec cacheteria-demo /cacheteria status
```

To run in the background, add `-d` after `docker run`, read the link with
`docker logs cacheteria-demo` and stop with `docker stop cacheteria-demo`.

**Why is Builds empty?** Port `7878` connects your browser to the dashboard.
Maven sends build events and cache requests over private Unix sockets, not
that port. The command above shares neither the sockets nor the files the
engine needs to read and restore. Docker Desktop on macOS also runs the
container inside a Linux VM.

If you run `mvn` on your laptop, [start Cacheteria on the laptop](../README.md#watch-live-builds)
with `cacheteria start --daemon` and open **that instance's** dashboard link.
You can still use Docker Desktop for [Testcontainers](reference.md#testcontainers).
If Maven runs in a container, [put the engine in the Maven image](#add-the-engine-to-a-maven-build-image).

For a published release, skip `docker build` and replace `cacheteria:local`
with `jdubois/cacheteria:X.Y.Z` using the matching Maven extension version
without the Git tag's `v` prefix. Docker Hub releases support **linux/amd64
and linux/arm64**. There is no `latest` or `edge` tag.

### If the link doesn't open

- **Connection refused:** recreate the container with `-p 127.0.0.1:7878:7878`
  **before** the image name. Docker doesn't publish ports automatically.
  Use the new link after each restart, not a bookmark or just the port.
- **Port already in use:** change the port in all three places, for example
  `docker run --rm --init -e CACHETERIA_DOCKER_DASHBOARD_PORT=8787 -p 127.0.0.1:8787:8787 cacheteria:local`.
  Keep `127.0.0.1` and use the same port on both sides so the printed address
  matches the browser's Host header.
- **Help appears and the container exits:** older images defaulted to `--help`
  and didn't support publishing the dashboard. Rebuild from this checkout.
  Don't pass `start --daemon`: Docker needs the foreground process.

The image listens on all interfaces **inside the container** so Docker can
forward the port. Publish only to host loopback, use a trusted Docker network,
and keep the console link and logs private. Anyone with the link can queue
settings for the next build by default. Append `start --no-live-settings`
after the image name for a read-only dashboard. Don't use host networking
or `-P`. To run without HTTP, omit `-p` and append `start --no-dashboard`.

## Run a command

Commands like `--help`, `--version` and `stats` replace `start`, print their
result and exit. Mount a named volume at `/cache` to keep data between runs:

```sh
docker run --rm cacheteria:local --version
docker run --rm --read-only --network=none \
  --cap-drop=ALL --security-opt=no-new-privileges \
  --mount type=volume,src=cacheteria-data,dst=/cache \
  cacheteria:local stats
```

The default store is `/cache` (`CACHETERIA_DIR`). A new named volume inherits
the image's non-root ownership. For existing volumes or bind mounts, arrange
write access for UID/GID 65532, or use `--user "$(id -u):$(id -g)"` on Linux.
Do not mount the Docker socket or use `--privileged`.

The engine can use a read-only root filesystem when its store and requested
output directories are writable mounts. Omit `--network=none` when publishing
the dashboard or using remote read-through. Mount reports
read-only when using `analyze`; writing `--html` needs a separate writable path.
Commands that invoke external tools, such as `exec` or Git-backed worktree
discovery during GC, need a fuller image containing those tools.

## Add the engine to a Maven build image

The simplest Maven integration is to copy the static executable into the
Linux image that already runs Maven. For example:

```dockerfile
ARG CACHETERIA_VERSION
FROM jdubois/cacheteria:${CACHETERIA_VERSION} AS cacheteria
FROM maven:3.10.3-eclipse-temurin-21
COPY --from=cacheteria /cacheteria /usr/local/bin/cacheteria
```

Build with `--build-arg CACHETERIA_VERSION=X.Y.Z`, then
[enable the matching Maven extension](README.md#enable-the-extension).
The engine uses that build image's normal user, home and default store;
the source image's `USER`, `ENV` and `ENTRYPOINT` are not copied.
Docker selects the matching engine architecture automatically. A Linux
musl binary is not a native macOS or Windows executable.

**This is engine packaging, not a network cache server.** `serve` still uses
JSON lines on stdin/stdout (`docker run -i`, without `-t`), and the shared
instance still uses a private Unix socket. A separate engine container must
see every requested project, dependency, staging and store path at exactly
the same absolute path as Maven, with compatible ownership. Merely sharing
`/cache` is insufficient. To open the dashboard from a Maven image, set
`CACHETERIA_DOCKER_DASHBOARD_PORT=7878` in that container, publish the same
loopback port as above and run `cacheteria start` before building.

Only mount trusted projects and stores. The engine can read inputs and write
outputs through those mounts; a container is not a boundary between mutually
untrusted cache writers. See the [trust model](../SECURITY.md).

## Build and check locally

The final image is `scratch` plus one stripped, statically linked musl engine,
its license and empty working/cache directories. It has no shell, package
manager, Git, JDK or Maven, runs as UID/GID **65532:65532** and exposes only
the dashboard port. The Rust builder is digest-pinned and stays outside the
runtime image. Thin LTO reduces binary overhead. CI enforces a **12 MiB
uncompressed runtime filesystem** budget (separate from registry attestations
and Docker's local storage overhead). The store directory is private (0700).
Rustls uses the engine's compiled-in public TLS roots; there is no system CA bundle.

From the repository root, with Docker, Python 3 and host port 7878 free:

```sh
docker build --tag cacheteria:local .
python3 scripts/test_docker.py cacheteria:local
```

The smoke test opens the printed dashboard link through Docker's loopback
mapping and checks access to live data. It also checks the size budget,
default non-root configuration and read-only, network-disabled CLI operation,
then verifies a miss, save, byte-identical staged restore of compressed and
raw outputs in a fresh container, and invalidation after changing a mounted
source file. It uses temporary bind mounts, never the developer's real store.
CI runs it natively on both supported architectures without registry credentials.

## Release publishing

The existing [Release workflow](../.github/workflows/release.yml) calls the
[container workflow](../.github/workflows/docker.yml) only for `vX.Y.Z`
pushes, after the GitHub release downloads pass verification. It does not
publish images for pushes to `main`, rolling `edge` prereleases or manual
`edge` releases. GitHub release creation uses `GITHUB_TOKEN`, so publishing
is called directly rather than relying on a downstream `release` event.

Configure these repository secrets, following boot-ui's Docker Hub convention:

| Secret | Value |
|---|---|
| `DOCKERHUB_USERNAME` | Docker Hub account used as the image namespace (`jdubois`) |
| `DOCKERHUB_TOKEN` | Scoped Docker Hub access token with Read and Write access to `cacheteria` |

No Delete permission, Docker Hub password or GitHub package-write permission
is needed. Create the Docker Hub repository with the intended visibility
before the first release.

Enable Docker Hub's immutable tags for version tags matching
`^[0-9]+\.[0-9]+\.[0-9]+$`, so a workflow retry cannot replace an already
published release. Check the existing tag before retrying a partial release.

Each native runner builds and smoke-tests its platform image before pushing
by digest, reusing the same local build cache with SBOM and maximum-mode
BuildKit provenance attestations and OCI version/source-revision labels.
The SBOM scan includes separate runtime, builder and restricted-context
inventories. It explicitly enables Cargo lockfile cataloging: the default
image catalogers cannot identify the crates inside a stripped static binary.
The context inventory includes build, development and platform-specific
dependencies from `Cargo.lock`, not only crates linked into this platform's
executable.

Each runner then pulls and tests the exact published digest, so correctness
does not depend on a cache hit during the push step. Only after both jobs
succeed is the versioned multi-platform tag created. A failed platform can
leave an untagged digest, but no version tag is created by that run. No rolling
tag is moved; older release lines cannot overwrite a `latest` tag. These
attestations describe the build; they are not a separate image signature or
vulnerability scan. Rebuilding with patched Rust dependencies requires another
release.
