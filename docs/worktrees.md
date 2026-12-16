# AI agents and Git worktrees

Give each agent a checkout and a writable Maven repository of its own. Share
the results of **completed, matching goals** across those checkouts. This works
for people switching branches, too. No agent integration or daemon is required.

## Why not just share `~/.m2`?

Suppose two agents edit different parts of an application. Both build
`core:2.7.0` from source. Agent A runs `mvn install`, then agent B installs
different bytes under the same coordinates. With a shared writable repository,
A's next partial build can resolve B's JAR. Git worktrees separate the source
files, but they don't change Maven's default install location.

| Setup | What happens when another agent builds? |
|---|---|
| Same checkout | Edits collide. One `clean` can delete another build's outputs. |
| Separate worktrees, ordinary shared `~/.m2` | Separate `target/` trees, but local installs can overwrite one another. Each clean build still runs its own goals. |
| Separate worktrees and a full Maven repository per agent | Installs are isolated, but every repository may download and store the same third-party releases. |
| Separate worktrees, one Cacheteria store with isolation enabled | Each worktree owns its installs. Verified releases and matching build results are shared. Each build still has its own `target/`. |

The last option is most useful for agents that branch from a common commit
and make small, independent edits. A brand-new worktree has no incremental
compiler state, but it can still reuse results from the base revision.

## Set up two agents

Use a trusted project with the [extension installed](README.md#enable-the-extension)
and `.mvn/extensions.xml` **tracked in the base commit**. A local, untracked
file won't appear in new worktrees. Alternatively, pass the same absolute
`-Dmaven.ext.class.path=/path/to/extension.jar` to every invocation instead
of using XML. Don't use `-Dcacheteria.repo=false` for concurrent installs
unless you already give each checkout a separate writable repository.

From the project root, set an absolute store path outside the worktrees.
Make sure every agent, including those started by an IDE, finds the same
`cacheteria` on `PATH` and inherits `CACHETERIA_DIR` and `CACHETERIA_REPO`.
Use the same JDK, Maven version, profiles and build flags where possible.

```sh
export CACHETERIA_DIR="$HOME/.cache/cacheteria-my-app"
export CACHETERIA_REPO=true

# Prime once on the shared base before the agents start.
mvn -B -ntp clean verify
git worktree add -b task-a ../my-app-a HEAD
git worktree add -b task-b ../my-app-b HEAD
```

To watch both agents on Unix, optionally run `cacheteria start`
in another terminal with the same store. Open the printed
[dashboard link](dashboard.md) and select `my-app-a` or
`my-app-b` to inspect that checkout's goals. No additional agent flags
are needed.

Give each agent one directory. After editing, each runs its own command,
in parallel if desired:

```sh
# Agent A
(cd ../my-app-a && mvn -B -ntp clean verify)
```

```sh
# Agent B
(cd ../my-app-b && mvn -B -ntp clean verify)
```

Look for `[cacheteria] worktree repo` with **different** `worktrees/<id>/m2`
paths and the **same** shared pool. If isolation is missing, resolve that
before concurrent `install` runs: the extension can fall back to ordinary
Maven when the engine is unavailable. An explicit `-Dmaven.repo.local`
always wins. See [repository selection](reference.md#repository-selection).

In **Cache → Private worktrees**, select a checkout and search for an
installed JAR. Compare it with the other checkout's files, then check
**Shared dependencies** for third-party releases.
[See both views](dashboard.md#where-did-maven-put-that-jar).

## What is shared?

| Location | Scope | Example |
|---|---|---|
| `target/` in each module | One checkout | Classes, reports and JARs produced or restored here |
| `worktrees/<id>/m2` under the store | One worktree | `mvn install` results, snapshots and unverified downloads |
| `m2/` under the store | Shared, read by Maven | Eligible checksum-verified third-party releases |
| `ac/` and `cas/` under the store | Shared | Goal manifests and output files addressed by content |

If A edits the CLI and B edits the engine, A may restore the engine test
reports while B must run that suite. Neither agent reads the other's live
`target/`. If two agents miss at once, both can do the work. Atomic publication
protects readers from partial files; it doesn't schedule builds or guarantee
that only one copy of a goal runs.

### Avoiding duplicate test work

Prefer priming the shared base once. If two agents often start with an empty
store, try `-Dcacheteria.testWaitMillis=60000` in **both** Maven commands.
This is experimental and off by default. Only eligible Surefire executions
with the exact same key coordinate. Different test inputs never share a
result. The second process waits at most the configured interval for the
lock, then checks its own inputs and the cache again. A failed producer
does not provide a result. If locking times out or inputs change, tests run
independently. Fresh-test policies take precedence.

Waiting can reduce CPU use without reducing elapsed time. In the
[OpenFeign experiment](performance.md#concurrent-test-experiment) it also
added overhead on some edits. A wait shorter than the suite can cost both
the wait and a full run: in a BootUI diagnostic pair the shared Engine
tests ran in both worktrees after the 60-second wait expired.
Use a local filesystem with reliable locks.
The small lock files remain under `run/tests/`; don't remove them while
builds are active. No shared engine is required.

For a partial build, prefer `mvn -pl module-name -am test` to build required
modules from the same checkout. If Maven resolves a reactor release from the
pool, Cacheteria warns for known reactor coordinates but cannot change what a
standalone build requested. An alternative is to install the matching sources
in **that worktree** first.

## How much faster?

In the [BootUI study](performance.md#working-in-parallel), two fresh worktrees
with different CLI edits finished in **33.80 s rather than 177.59 s**.
Both reused the expensive
engine tests. That was one concurrent pair per mode, timed until both finished,
not a prediction for an entire AI task. The study kept repository isolation
off to measure build-output reuse alone; it did not measure dependency pooling.

Independent machines with empty stores won't see one another's local hits.
Use [GitHub Actions snapshots](github-actions.md) or a
[trusted read-only remote](reference.md#read-only-remote-snapshots) to seed
fresh hosts. For the cost of keeping several worktrees, see [disk usage](storage.md).

## Finish a task

Require a fresh `mvn -Dcacheteria.enabled=false clean verify` before sign-off
when tests must actually run. This also disables repository isolation, so use
a full reactor build rather than relying on an agent's private installs.
Never share a writable store with untrusted agents or code.

After saving the work and stopping the builds, remove finished worktrees
normally (for example `git worktree remove ../my-app-a`). The next
[garbage collection](storage.md#reclaim-space) can prune abandoned overlays
without discarding all reusable results.

Removing a Git worktree does not immediately remove its private Maven repository
from Cacheteria. `cacheteria gc` prunes that overlay once its grace period has
elapsed (600 seconds by default) and no build holds a lease. Until GC and a
dashboard refresh, the deleted checkout may still appear under **Private
worktrees**. Live worktrees are not automatically pruned.

To reclaim one private repository explicitly, use **Cache → Private worktrees**
in the writable dashboard, select the checkout and confirm **Purge private
repository**, or run:

```sh
cacheteria worktrees
cacheteria purge-worktree ID  # Use the exact ID listed above
```

Purge works for either a live or deleted checkout, but refuses an active build.
It deletes only that checkout's isolated Maven installs, snapshots and
unverified downloads; it does not delete the Git checkout, shared verified
releases or reusable goal outputs. A later build in a surviving checkout
recreates its private repository and may need to download or reinstall artifacts.
