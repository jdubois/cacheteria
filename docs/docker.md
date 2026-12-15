# Docker engine image

[Installation](README.md#install-the-tools) · [Architecture](architecture.md)

To **build your project**, follow [Install and run with Docker](../README.md#install-and-run-with-docker).
It mounts the released engine inside a Maven container. Running the engine
image on its own gives you the dashboard and CLI, not Maven or a JDK.

## Pull a release

Choose a [Docker Hub tag](https://hub.docker.com/r/jdubois/cacheteria/tags)
for **linux/amd64** or **linux/arm64**. Replace `X.Y.Z` with the version
number without a leading `v`. There is no `latest` or `edge` image.

```sh
IMAGE=jdubois/cacheteria:X.Y.Z
docker pull "$IMAGE"
docker run --rm "$IMAGE" --version
```

Keep `IMAGE` set for the commands below. If you need an unreleased revision,
see [Build the Docker images from source](build-from-source.md#docker-images).

## Open the dashboard

After [pulling the image](#pull-a-release), publish the dashboard port on
your machine's loopback interface:

```sh
docker run --rm --init --name cacheteria-demo -p 127.0.0.1:7878:7878 "$IMAGE"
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

### If the link doesn't open

- **Connection refused:** recreate the container with `-p 127.0.0.1:7878:7878`
  **before** the image name. Docker doesn't publish ports automatically.
  Use the new link after each restart, not a bookmark or just the port.
- **Port already in use:** change the port in all three places, for example
  `docker run --rm --init -e CACHETERIA_DOCKER_DASHBOARD_PORT=8787 -p 127.0.0.1:8787:8787 "$IMAGE"`.
  Keep `127.0.0.1` and use the same port on both sides so the printed address
  matches the browser's Host header.
- **The container exits immediately:** use the default command, not
  `start --daemon`. Docker needs the foreground process.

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
docker run --rm --read-only --network=none \
  --cap-drop=ALL --security-opt=no-new-privileges \
  --mount type=volume,src=cacheteria-data,dst=/cache \
  "$IMAGE" stats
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

If you maintain your own build image or can't use Docker image mounts,
copy the released executable into your Maven image. Replace `X.Y.Z` with
the version of the [extension in your project](README.md#enable-the-extension):

```dockerfile
FROM maven:3.10.2-eclipse-temurin-21
COPY --from=jdubois/cacheteria:X.Y.Z /cacheteria /usr/local/bin/cacheteria
```

Use your resulting image in the [Docker quick start](../README.md#install-and-run-with-docker)
instead of `maven:3.10.2-eclipse-temurin-21`. Omit the `--mount` and
`-e CACHETERIA_BIN` lines: the engine is already on `PATH`. Copying the
binary doesn't change the Maven image's user, environment or entrypoint.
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
