# GitHub Actions

Use [the example workflow](../examples/github-workflow.yml) in a Maven
project to reuse build results on fresh runners. It uses the
[setup-cacheteria composite action](../.github/actions/setup-cacheteria/action.yml)
and GitHub's cache service. You don't need a daemon, an external server or
a `CACHETERIA_REMOTE` endpoint.

## Managed caching: one writer, many readers

Copy [examples/github-workflow.yml](../examples/github-workflow.yml) to the
consumer's `.github/workflows/`. Set the repository variable
`CACHETERIA_ACTION_SHA` to a reviewed, published **full commit SHA containing
both actions**. The example checks out `.github/actions` at that revision
under `.cacheteria/`. `release` selects the tools, **not** the action revision:
the original `v0.1.0` tag does not contain the finish action. Adjust `main` to
your default branch. Keep your existing Maven dependency cache.

After checkout and Java setup, use this pair once per job:

```yaml
- id: cacheteria
  uses: ./.cacheteria/.github/actions/setup-cacheteria
  with:
    release: v0.1.0
    activation: direct
    workload: verify
    cache-mode: write # Omit for readers, including parallel matrix legs.
    analyze: "true"
- run: ./mvnw -B -ntp clean verify
- uses: ./.cacheteria/.github/actions/finish-cacheteria
  if: always() && steps.cacheteria.outcome == 'success'
  with:
    max-size: "128"
    max-bytes: "200000000"
```

`workload` enables managed caching. Give compatible builds the same short
label (letters, digits, `.`, `_`, `-`, up to 80 characters). Separate
`coverage`, `unit-tests` and incompatible profiles: a coverage job that
cannot cache test reports isn't a good producer for ordinary tests.
Choose **one writer per group**. Readers restore the latest compatible
archive already available; don't serialize your matrix to wait for a save.
On a cold start they build normally. Run again on a clean runner to check
reuse in the summary and Maven logs.

Managed jobs default to `read`: the local engine can populate its private
store, but the action doesn't upload outputs or tools. `write` is effective
only for default-branch pushes, schedules and manual dispatches in the event
repository. Keep your own repository and event gates. GitHub's branch scope
still applies. Never execute untrusted code in a trusted writer.

The new key is `key-prefix:managed2:OS:arch:distribution-major:workload:tool-digest:commit`.
The tool digest uses the actual engine and, when supplied, extension JAR.
Changing binaries starts a new group, including changes under moving tags.
Setup tries the commit first, then the same group without the commit.
It exposes `cache-key`, `matched-key`, `restore-status` (`exact`, `fallback`,
`miss`), effective `cache-mode`, `tools-dir`, `cache-dir` and `cache-hit`.
This selects an archive, not permission to skip any Maven goal.

### Activation and requirements

Managed mode needs Bash, Python 3.9+, a fresh runner temp directory and
`JAVA_HOME` from Java setup for host jobs. Use the same revision for both
actions. No Node build or additional Maven plugin is required.

* **Direct:** for projects without a Cacheteria XML entry, `activation: direct`
  downloads the verified release JAR and appends `-Dmaven.ext.class.path` to
  `MAVEN_OPTS`. No install step or project edit. Don't combine it with another
  extension classpath or `install-extension`. The runner temp path must not
  contain whitespace. Other XML extensions stay in place.
* **XML (default):** for projects using `cacheteria init`, omit `activation`
  and set `install-extension: "true"` to install the matching version outside
  the checkout, or let Maven resolve it. Maven must resolve XML entries even
  when caching is disabled. Don't mix tool versions.
* **Docker:** use `activation: seed`, `release` and `seed-jdk: temurin-21`
  for a matching Linux builder on the same architecture. Mount `tools-dir`
  as a build-only context containing `cacheteria`, `extension.jar` and, on a
  restore, `store/`. No host Maven options or engine environment are exported.
  Copy restored data to a private writable build mount and point Maven's
  `CACHETERIA_BIN`, `CACHETERIA_DIR` and `maven.ext.class.path` there or at
  the mounted tools. Never ship the context in a runtime layer. Match the
  producer's actual JDK, locale and timezone; inspect `changed: jvm` rather
  than suppressing checks. See [Linux requirements](README.md#prebuilt-tools).

Releases require `gh` and are always checked against `SHA256SUMS`. For
independent pins pass `checksums` as multiline `sha256sum` output containing
every selected binary and extension asset by its release filename. Missing
or conflicting pins fail setup. Managed XML can also build from source;
use a full checkout and expect a fresh tool build, not a tools-cache upload.

### Finish, size limits and results

Run [finish-cacheteria](../.github/actions/finish-cacheteria/action.yml) last,
after Maven and other required gates. It uses setup's job-local state.
`always()` permits diagnostics on failure, **not** uploads. Don't mask build
failures with `continue-on-error`. Readers, failed/cancelled jobs and exact
hits skip upload. No finish means no managed save. New commits are immutable
snapshots; a racing writer can lose a reservation. `save-status: attempted`
doesn't prove an upload: confirm in the cache action log.

Writers trim the private, idle store to `max-size` MiB of referenced blobs
(default 128) with zero orphan grace. Don't share this directory or leave
Maven running when finishing. Managed mode rejects `cache-dir` overrides.
The separate `max-bytes` limit (default 200,000,000) applies to uncompressed
files under `ac`, `cas`, `idx`, `jar` together. Empty or oversized snapshots
are skipped. These are not network byte counts or account-wide retention
limits. The actions never delete remote caches.

The job summary reports setup and restore durations, restored bytes on disk,
and save decisions. `analyze: "true"` also enables [Maven analysis](performance.md#analyze-a-local-build).
Finish reads the latest fresh report at `target/cacheteria-analysis.json`;
override `reports` with newline-separated checkout-relative paths for
`-f`, `-pl` or multiple modules. For multiple Maven invocations writing the
same file, copy each report to a separate directory before the next build
and list those copies instead. Missing, stale or invalid reports produce
warnings, not a build failure. Don't use host analysis in seed mode.

Compare **goals reused out of all goals**, not just eligible hits. A restored
test execution with files isn't a new test run or an individual test count;
zero-file hits may be skipped tests. The action groups reasons without
printing raw build inputs. Parallel durations can overlap: compare actual
workflow elapsed time and summed runner time separately.

## Existing single-step setup

Without managed inputs the old automatic post-job save is unchanged.
Use a full pinned Cacheteria checkout in `.cacheteria/` and a matching
[extension entry](README.md#enable-the-extension) in the consumer:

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

Host setup exports `CACHETERIA_BIN` and `CACHETERIA_DIR` to later steps.
The original store defaults to `$RUNNER_TEMP/cacheteria`. Worktree overlays, the
release pool, Unix stat indexes, sockets and live `target/` directories are
not archived by the setup action. Repository isolation defaults **off**
in CI, so Maven keeps the repository restored by `setup-java`.

### Why can `cache-hit` be false when Maven logs hits?

The action's `cache-hit` output means **exact archive key match**, not
successful goal reuse. The original archive key combines `key-prefix` (default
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

For the original source setup on GitHub-hosted runners,
an exact tools-cache hit skips the Rust build and reinstalls the cached JAR
if requested. The key includes the source commit, OS/image, architecture
and, for the extension, Maven and Java versions. It has no fallback keys.
Dirty or non-Git checkouts, custom `engine-path` and self-hosted runners
skip tools caching. Use `cache-tools: "false"` for custom flags or toolchains.

To use [prebuilt tools](README.md#prebuilt-tools), set `release` and,
for private assets, `github-token`. Select an existing tag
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
