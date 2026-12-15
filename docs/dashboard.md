# Live dashboard

**Builds** answers “Why did Maven run this goal?” **Cache** answers
“What did we save, and which worktrees can use it?” **Settings** shows
the switches Maven used and lets you prepare or queue the next run. The tour
follows a `storefront` project after a change to its `checkout` module and
uses BootUI to illustrate an unexpected test skip.

## Open the dashboard

Using Docker? [Publish the dashboard port and open the console link](docker.md#open-the-dashboard).
The instructions below are for Maven and the engine running on the host.

On Unix, with the [extension enabled](README.md#enable-the-extension),
start the shared instance before building. Use the same `CACHETERIA_DIR`
for the instance and all the builds you want to watch.

```sh
cacheteria start --daemon
# Open the full Dashboard link printed above, then run:
mvn clean verify
mvn clean verify
```

Live updates don't require `-Dcacheteria.analyze=true`. Keep the link
private: its temporary token lets anyone with access to the dashboard
view builds and, by default, queue settings for the next build. Run
`cacheteria status` to see it again. If Maven uses
`-Dcacheteria.dir=/path/to/store`, pass `--dir /path/to/store` to
`start`, `status` and `stop` too.

The **GitHub repository** link at the bottom of the sidebar opens the
Cacheteria project in a new tab without leaving the dashboard.

## Why did this build take longer?

Select a build on the left to keep it in view while other builds start.
The labels are checkout directories, not Git branches. **Follow latest**
switches back to the newest running build. **Pause updates** freezes only
the display.

![Build 5 in cart-discounts: the timeline shows hits in core, catalog and orders, then long misses in checkout and app. The selected checkout test reports a classpath change.](images/dashboard-builds.png)

Each bar is a Maven goal. Select a long bar, or choose **Slowest first**
and expand a row. Here `checkout` spent 507 ms on `surefire:test`. Its
compiled classes changed, so the previous test result no longer matched.
`app` depends on `checkout` and ran its tests too.

The timeline counts **16 hits**, **4 misses** and **22 not cached**.
That's an 80% hit rate, but only 16 of 42 goals were reused. Filter by
**Bypass** to see why a safety check prevented reuse, or **Unsupported**
to find work that has no cache rule.

Expand **Cache opportunities** below the timeline to see up to five of
the slowest goals Maven ran. Select a suggestion to clear the filters and
open that exact execution in **Goals**. For example, if two Failsafe
executions write the same reports, check the parent POM before adding
another binding.

**Estimated goal time saved** compares the original executions with the
cost of the hits. If restoration took longer, it shows **time added**.
Expand a hit to see its original duration when available. [These estimates](performance.md#analyze-a-local-build)
exclude untimed hits and aren't elapsed build time.

## Did the tests run?

Search for `surefire` to compare test goals across modules. Select a
module name in the timeline instead to see all its goals.

![Five Surefire goals sorted by duration: checkout and app missed, while core, catalog and orders restored reports. The expanded core row says two files were restored.](images/dashboard-reports.png)

**Reports hit** means the test goal was skipped. The original `core` test
run took 812 ms. This build spent 106 ms looking up and restoring its
reports instead. To rerun tests while reusing compilation, use
`mvn -Dcacheteria.tests=false clean verify`.

## Prepare the next build

Open **Settings**. The checkout at the top comes from the selected build.
Use **Change build** to search by build number, checkout or project.
The Settings sidebar (a row on small screens) separates the next run
from what happened in the selected build:

- **Next build** lets you prepare one-time overrides.
- **Observed settings** shows the top-level project's switches and their
  sources. Older extensions that don't send settings show **Not reported**.
- **Test caching** lists test goals that reported settings. Expand a row
  for the reason, advice and any module or execution overrides.
  Reused reports mean the tests didn't run.

Under **Next build**, choose **Fresh tests**, then turn **Build analysis**
on to record the new run. Don't select **Record analysis** as a second
preset: each preset replaces the selection.

![Next build for cart-discounts: Selected overrides shows Test results off and Build analysis on, with separate queue and copy actions.](images/dashboard-settings.png)

Select **Copy flags** and paste them after `mvn`. On small screens,
expand **Maven flags** to inspect them first.

```sh
mvn -Dcacheteria.tests=false -Dcacheteria.analyze=true clean verify
```

**Inherit** omits that flag; Maven resolves it again on the next run.
Your selection stays on the page as you switch builds and tabs. You can
copy flags even without a build. **Clear selection** does not cancel
settings already queued for a checkout.

### Choose a Testcontainers policy

In **Settings → Next build → Testcontainers**, **Inherit** keeps any project policy.
Choosing **Auto** explicitly requests the default, `-Dcacheteria.testcontainers=auto`.
Cacheteria checks the Docker engine once per build and fingerprints all
local images for each eligible execution. Even an unrelated image change
can invalidate a result. Expand
a test goal to distinguish **Bypass** (for example, Docker was unavailable)
from **Unsaved** (for example, an unexpected skip). To allow a known skip,
[declare the exact test and reason](reference.md#expected-skips) in Maven.
The dashboard shows the unexpected skip count and up to five ordinary
`Class#method` identifiers, never the skip messages. Dynamic names can
contain private data and are omitted. Search **Builds** by identifier or
reason and expand a goal for advice. The dashboard doesn't edit declarations.

![BootUI in Settings → Test caching: Surefire is marked Unsaved. Auto names the skipped benchmark and recommends inspecting its XML report.](images/dashboard-skips.png)

In this focused BootUI run, four tests passed and one optional benchmark
was skipped. Maven succeeded, but Auto didn't save the suite. Only declare
the skip if the condition that controls it is part of the cache key.

Choose **Strict** to run tests fresh in [Testcontainers modules](reference.md#testcontainers),
especially when images or external services can change. **Off** removes the
Docker and skip checks; it does **not** turn off test caching. Use **Fresh tests**
to prevent result reuse across all modules.

### Apply settings without copying

Live settings are on by default. Use a matching extension and run Maven
once so the dashboard knows which checkout to target. For a read-only
dashboard, start with `cacheteria start --daemon --no-live-settings`.
To switch modes, stop the instance, restart it and open the new private link.

Select a build, choose **Fresh tests**, and click **Queue for next build**.
The confirmation shows the checkout and queued overrides separately
from **Selected overrides**. Neither queueing nor copying starts Maven.
Run `mvn clean verify` in that checkout. The next invocation takes the
queued settings once, even if the browser is closed. Look for **Dashboard**
as the source in the new build. Explicit Maven and JVM properties win.
Other checkouts and builds already in progress are unaffected.

Use **Cancel queued settings** before starting Maven to withdraw the change.
The queue lives in memory only. Stopping the instance or losing the last
build for that checkout from history clears it. To guarantee fresh tests
for a specific invocation, especially with concurrent builds in the same
checkout, use `-Dcacheteria.tests=false` directly.

**Fully uncached** turns off **Build cache**, which also disables worktree
repository isolation. Turning off either **Build cache** or **Shared engine**
keeps that run out of the dashboard.

## What did the cache save?

Open **Cache → Stored outputs**, search for `surefire` and expand a
result. The `app` entry contains an XML report and a text summary. A
module can appear several times because different inputs produce different
keys. This view covers the **whole store**, not just build 5.

![Stored outputs filtered to Surefire. An expanded app entry shows the cache key, two report paths and their original sizes alongside the storage breakdown.](images/dashboard-outputs.png)

**Output size** is before compression. **Storage** counts each stored
file once, even if several keys refer to it. Select **Refresh** after a
build or cleanup to rescan the store. [More on disk usage](storage.md).

## Where did Maven put that JAR?

With [repository isolation](worktrees.md), a downloaded release and a
local install live in different places. Neither list scans your usual
`~/.m2/repository`. Both can be empty if isolation is off.

**Shared dependencies** groups verified releases by Maven coordinates.
Search for `junit-jupiter` and expand a version to see the JAR, POM,
checksums and tracking files that the worktrees share.

![Shared dependencies with JUnit Jupiter Params 5.11.4 expanded to show the five files in the shared Maven pool.](images/dashboard-dependencies.png)

**Private worktrees** compares the repositories. Select `cart-discounts`
underneath it and search for `.jar` to see the five snapshots that
`mvn install` put in that checkout's repository. Another worktree can
install different bytes under the same version without replacing these.

![The cart-discounts child selected under Private worktrees. Searching for .jar shows five local snapshot JARs and their sizes.](images/dashboard-worktrees.png)

A deleted checkout remains in this list until `cacheteria gc` prunes its
private repository and you select **Refresh**. To remove just one repository
now, select its checkout under **Private worktrees** and confirm **Purge
private repository**. This also works for a checkout that still exists,
unless a build is using it. It does not remove the Git checkout, shared
dependencies or stored goal outputs; the next build in a surviving checkout
recreates its private repository. A dashboard started with
`--no-live-settings` is read-only and has no purge action. You can instead
use `cacheteria worktrees` and `cacheteria purge-worktree ID` in the CLI.

## Finish a session

`cacheteria stop` expires the link and clears **Builds** history,
but keeps the files shown in **Cache**. To keep a build report, enable
[`-Dcacheteria.analyze=true`](performance.md#analyze-a-local-build) when
you run Maven. See [dashboard settings and limits](reference.md#live-dashboard)
for retention, visibility and how to disable the dashboard.
