# Building Cacheteria from source

For normal use, choose a [released binary](README.md#prebuilt-tools) or
[Docker image](../README.md#install-and-run-with-docker). Use this guide
to try unreleased changes, build for another platform or contribute.

Start with a single checkout. Build the engine and Maven extension from
the **same revision**: their protocol can change between commits.

```sh
git clone https://github.com/jdubois/cacheteria.git
cd cacheteria
```

Choose **one** of the following setups. The Docker build doesn't require
the native tools.

## Native tools

Use Rust 1.100+ with Cargo, JDK 21 and Maven 3.10.3. From the checkout root
in a POSIX shell:

```sh
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml install
export PATH="$PWD/engine/target/release:$PATH"
cacheteria --version
```

`mvn install` puts the extension in your local Maven repository. The `export`
line puts the engine you just built first on `PATH` for this shell.
If you prefer not to change `PATH`, run
`export CACHETERIA_BIN="$PWD/engine/target/release/cacheteria"` in the
Cacheteria checkout and use `"$CACHETERIA_BIN"` instead of `cacheteria`
for CLI commands.

In the same shell, switch to your Maven project and run `cacheteria init`
and `cacheteria doctor` from its root. For an existing
`.mvn/extensions.xml`, add just the `<extension>` element. This example
matches [the current POM](../maven-extension/pom.xml):

```xml
<extensions>
  <extension>
    <groupId>com.julien-dubois.cacheteria</groupId>
    <artifactId>cacheteria-maven-extension</artifactId>
    <version>0.1.0-SNAPSHOT</version>
  </extension>
</extensions>
```

[Run two builds](../README.md#3-run-two-builds). Every developer and CI
runner loading this XML needs the matching extension installed first.
Rebuild both components after switching revisions, even if the snapshot
version hasn't changed.

### Package without installing

For a benchmark that pins an older checkout, stay on the revision named
in the study. Use `package` instead of `install` so the benchmark doesn't
replace your installed extension:

```sh
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml package
```

For the [BootUI impact study](reproduce-bootui.md), add `-q` and
`-Dspotless.check.skip=true` to the Maven command to match the recorded run.
Return to the study instructions in the same shell without changing directories.

## Docker images

From the checkout root, build the standalone Linux engine image first.
The second command uses it and [the Maven Dockerfile](../examples/Dockerfile.maven)
to package the extension, engine, Maven and JDK together:

```sh
docker build -t cacheteria:local .
docker build -t cacheteria-maven:local -f examples/Dockerfile.maven maven-extension
```

To use the [standalone dashboard or CLI](docker.md#open-the-dashboard),
set `IMAGE=cacheteria:local` instead of pulling a release. To build your
project, use `cacheteria-maven:local`. It loads the extension directly,
so don't also declare Cacheteria in `.mvn/extensions.xml`.

From the root of your Maven project, run twice:

```sh
mkdir -p "$HOME/.cache/cacheteria-docker"
docker run --rm --user "$(id -u):$(id -g)" \
  -v "$PWD:$PWD" -w "$PWD" \
  -v "$HOME/.cache/cacheteria-docker:/data" \
  cacheteria-maven:local mvn clean verify
```

The container writes `target/` in your checkout. The `/data` mount keeps
Maven downloads and cached build outputs between runs. Look for
`[cacheteria] HIT` on the second build.

### Check the engine image

With Python 3 and host port 7878 free, run from the Cacheteria checkout:

```sh
python3 scripts/test_docker.py cacheteria:local
```

The smoke test uses temporary mounts, not your normal cache. It checks
dashboard access, non-root and read-only operation, the 12 MiB uncompressed
runtime filesystem budget, byte-identical restores of compressed and raw
outputs in a fresh container and invalidation after a source change.

The [engine Dockerfile](../Dockerfile) uses a digest-pinned Rust builder
and thin LTO. The final `scratch` image contains the stripped static musl
executable, license and empty work and cache directories. It runs as
65532:65532 with a private store (0700). Rustls uses compiled-in public
TLS roots, not a system CA bundle.
