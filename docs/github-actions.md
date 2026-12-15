# GitHub Actions

Use [the example workflow](../examples/github-workflow.yml) in a Maven
project to reuse build results on fresh runners. It uses the
[setup-cacheteria composite action](../.github/actions/setup-cacheteria/action.yml)
and GitHub's cache service. You don't need a daemon, an external server or
a `CACHETERIA_REMOTE` endpoint.

## Set up a consumer repository

1. Add the [extension entry](README.md#enable-the-extension) to the consumer's
   `.mvn/extensions.xml`. Use the version from your [chosen release](#build-from-source-or-download-a-release)
   or, for the pinned source example, the version in that revision's
   `maven-extension/pom.xml`. Developers and other jobs that load that XML also
   need the extension installed, **even if they disable caching**.
2. Copy [examples/github-workflow.yml](../examples/github-workflow.yml)
   to `.github/workflows/build.yml` **in the consumer**. Adjust `main` to
   your trusted branch and the build command to your project. The example
   uses Ubuntu, Temurin 21 and the runner's Maven. Use `./mvnw` for the
   project build if your repository pins a compatible wrapper.
3. For private Cacheteria access, configure the consumer's Actions secret
   `CACHETERIA_READ_TOKEN` with read-only contents access to `jdubois/cacheteria`.
   The consumer's `GITHUB_TOKEN` normally can't read another private repository.
   For public access omit the second checkout's `token` override.
4. Run two trusted pushes with the same build inputs, for example a code
   change followed by a documentation-only change. Check Maven's
   `[cacheteria]` summary on both runs, and the restore and post-job save
   logs. Expect misses on an empty store and hits on unchanged eligible goals.

The second checkout puts a pinned Cacheteria revision in `.cacheteria/`.
If you copied an older example, update its `ref` even if the extension
version in `.mvn/extensions.xml` hasn't changed. To require fresh tests in
[Testcontainers modules](reference.md#testcontainers) regardless of Docker
availability, pass `-Dcacheteria.testcontainers=strict` to Maven.

After checkout and `actions/setup-java`, the essential steps are:

```yaml
- uses: ./.cacheteria/.github/actions/setup-cacheteria
  with:
    install-extension: "true"
- run: mvn -B -ntp clean verify
- name: Trim cached output blobs
  shell: bash
  run: '"$CACHETERIA_BIN" gc --max-size 1G'
```

`install-extension` defaults to `"false"`. When enabled, the action installs
the extension **outside the consumer checkout** so Maven doesn't try to load
it before it exists. Installation alone doesn't activate it: that's what the
XML does. Ensure the installation and project build use the same Maven local
repository for extension resolution.

## What survives a run?

| Cache | What it saves | When it helps |
|---|---|---|
| `actions/setup-java` with `cache: maven` | Maven's local repository | Avoids downloading dependencies and plugins again. It doesn't restore compiled classes into `target/`. |
| Cacheteria tools | Built engine and, if requested, packaged extension | Avoids recompiling the tools on an exact source/toolchain match. |
| Cacheteria store | `ac/` manifests, `cas/` blobs, `idx/` miss diagnostics and `jar/` digest summaries | Lets Maven restore matching goal outputs, even after a different commit. |

The action exports `CACHETERIA_BIN` and `CACHETERIA_DIR` to later steps.
The store defaults to `$RUNNER_TEMP/cacheteria`. Worktree overlays, the
release pool, Unix stat indexes, sockets and live `target/` directories are
not archived by the setup action. Repository isolation defaults **off**
in CI, so Maven keeps the repository restored by `setup-java`.

### Why can `cache-hit` be false when Maven logs hits?

The action's `cache-hit` output means **exact archive key match**, not
successful goal reuse. The archive key combines `key-prefix` (default
`cacheteria-v1`), runner OS, architecture, ref name, commit, run ID and
attempt. Each run normally has a new key. `actions/cache` tries the
branch prefix, then the OS/architecture prefix, subject to GitHub's cache
scope rules. A partial restore can contain many usable goals: the engine
still checks each goal's own [input key](architecture.md#keys-and-portability).

On a successful job with a new key, the cache post-step saves an immutable
snapshot. Trim the store **before** that step. `gc --max-size 1G` budgets
referenced output blobs, not the entire archive or GitHub's repository-wide
quota. Change `key-prefix` to start a new output-cache namespace, for example
after incompatible changes. GitHub controls availability and eviction.

### Build from source or download a release?

The example builds from a pinned source revision. On GitHub-hosted runners
an exact tools-cache hit skips the Rust build and reinstalls the cached JAR
if requested. The key includes the source commit, OS/image, architecture
and, for the extension, Maven and Java versions. It has no fallback keys.
Dirty or non-Git checkouts, custom `engine-path` and self-hosted runners
skip tools caching. Use `cache-tools: "false"` for custom flags or toolchains.

To use [prebuilt tools](README.md#prebuilt-tools), uncomment `release` and,
for private assets, `github-token` in the example. Select an existing tag
from `release-repository` (default `jdubois/cacheteria`). The action uses
`gh` to download matching tools and checks `SHA256SUMS`. Prefer a reviewed
versioned tag over the moving `edge` prerelease. Don't combine `release`
and `engine-path`.

## Trust and performance

Keep privileged builds separate from untrusted PRs. Fork PRs normally lack
the read secret. Never expose it to PR code, run that code under
`pull_request_target`, or restore untrusted caches into privileged jobs.
Cache contents can include executable code, reports and project information.
Don't cache secrets. See [security guidance](../SECURITY.md).

If the XML is present, bootstrap the extension first. To run tests in the
current CI environment while reusing compilation and packaging, use
`mvn -B -ntp -Dcacheteria.tests=false clean verify`. A Surefire hit restores
old reports; it isn't a new test run. For release sign-off, keep a fully
uncached job using `mvn -B -ntp -Dcacheteria.enabled=false clean verify`.

Compare **whole job duration**, including setup, download and post-job
upload. The [BootUI results](performance.md) measured local Maven time only.
If transfer costs dominate, reduce the [blob budget](storage.md#reclaim-space)
or skip caching for that workload.
