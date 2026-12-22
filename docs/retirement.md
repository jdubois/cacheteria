# From Cacheteria to BootUI: understanding and improving Maven builds

**22 December 2026** · [Check your setup](#check-your-setup) · [Read a build timeline](#read-a-build-timeline) · [Compare two builds](#compare-two-builds)

We're retiring Cacheteria and continuing our work on the Maven developer
experience in [BootUI](https://github.com/jdubois/boot-ui). The goal is
the same: spend less time waiting for Maven and have confidence in the
result. What changed is where we start.

Cacheteria asked which work Maven could safely reuse. BootUI helps you
answer a question that comes first: **what is Maven doing in my project,
and what should I change?**

Imagine a `verify` build that suddenly finishes a minute earlier. Perhaps
two modules now run in parallel. Perhaps the integration tests no longer
run. A stopwatch can't tell you which. BootUI gives you two ways to
investigate: **Maven Build** checks what the project declares, and
**Maven Dashboard** shows what happened when you built it.

## Why the work moved to BootUI

Reusing a compiler result can help when compilation dominates a build.
It won't fix a test suite that starts a new JVM for every class, a
dependency update check on every invocation, or two worktrees installing
different versions of the same artifact into one repository.

We want developers to see those problems in the same place they diagnose
their Spring Boot or Quarkus applications. We also want them to be able to
check a project **before the application can start**. That's why the
[BootUI Maven tools][implementation] work both from the terminal and in
the console. You don't need to install a Maven extension, run a separate
engine or edit your POM to start investigating.

BootUI takes over the job of helping you improve your build. It doesn't
store compiled classes, replay test reports or change your Maven settings
for you.

> [!NOTE]
> These features were unreleased when they merged on 22 December 2026.
> Check `bootui maven --help` for `doctor` and `observe` in your CLI.
> See the [BootUI CLI guide][cli] for current availability and usage.

## Check your setup

From a Maven checkout, run:

```sh
bootui maven doctor
```

Or open [**Maven Build**][advisor] in BootUI and select **Run build checks**.
Expand **Maven project** to confirm the checkout. Each finding points to
the affected file and explains what to review. You can copy a suggested
fix and adapt it to your project. **Performance tips** are separate:
they're experiments worth trying, not errors to clear.

| What you notice | What BootUI can point out | What to do next |
|---|---|---|
| CI is green even though an integration test failed | Failsafe runs `integration-test` without a corresponding `verify` binding | Check the CI command and inherited configuration. Make sure failures reach the build result. |
| Tests take a long time to start | `reuseForks=false` can start a JVM for each test class | Find out whether the tests require isolation before changing the setting. |
| A small change rebuilds the whole project | A multi-module build may support a smaller selection | Try `./mvnw -pl :your-module -am verify` for the module and its dependencies. Include consumers with `-amd` when needed. |
| Two branches appear to use each other's artifacts | Worktree repository paths are shared, relative or overlapping | Give each checkout a distinct absolute install path and check what it can read from shared repositories. |

The [checks][checks] read local declarations. They don't run Maven,
resolve external parents, activate profiles or inspect user settings.
If a parent supplies the missing `verify` binding, the right response may
be to confirm it rather than add a duplicate. A skipped check isn't a pass.

For a coding agent, `bootui maven doctor --json` includes the checkout ID,
projects scanned, limitations and individual rules. Findings are advice
and don't cause a nonzero exit. Read the report rather than treating a
successful command as proof that the build is correct.

## Read a build timeline

Run the command you normally use, prefixed with `bootui maven observe --`:

```sh
bootui maven observe -- ./mvnw verify
```

Unlike `doctor`, this **executes the project**. Use a trusted checkout.
You still see Maven's output and get its exit status. Use `mvn` without
a wrapper or `mvnw.cmd` on Windows.

Open [**Maven Dashboard**][dashboard] in BootUI and select the recording.
Start with **Slowest goals**, then expand a module in **Module timeline**.
The bars use the same time scale across modules, so you can see whether
two long tasks ran one after the other or at the same time. Overlapping
work is why adding up goal or download durations can give a larger number
than the time you spent waiting.

The dashboard shows test counts and cache decisions when Maven provides
evidence. A skipped goal isn't necessarily a cache hit. Missing test counts
don't mean zero tests ran. Check Maven's output and test reports when the
distinction matters.

## Compare two builds

Suppose the advisor suggests trying a second Maven worker. The timeline
shows two independent modules spending most of their time in tests.
Can they run together without competing for memory or the same server port?

In a multi-module project, keep the checkout, JDK, profiles and test
selection fixed. Warm up dependency downloads first and turn off any
output caching for this experiment. Then record both builds:

```sh
bootui maven observe -- ./mvnw -T1 clean verify
bootui maven observe -- ./mvnw -T2 clean verify
```

In **Maven Dashboard**, select the second build and choose the first under
**Compare with**. BootUI offers successful runs with matching recorded
modules and goals.

1. **Check the work first.** Review **Recorded work differs** for missing
   executions, skips or cache changes. Compare test counts and outcomes.
   If one build did less, you haven't isolated the effect of parallelism.
2. **Look for overlap.** If the same tests took about as long per module
   but the bars now overlap, that explains how the build could finish
   earlier. **Largest goal change** helps identify a goal that got slower.
3. **Repeat before adopting the change.** Check elapsed time across several
   runs. If tests become flaky or the machine runs out of memory, keep one
   worker and investigate the expensive goal instead.

The same approach works for other changes: pick one suggestion, record
the before and after, and check that the build still does the work you need.

## If a build is missing

Plain Maven and IDE builds aren't recorded automatically. Run `observe`
from the intended project, or configure it as an IDE external tool. The
dashboard reads up to ten recent recordings per checkout. Expand
**Maven project** and compare the IDs with the recorder's output:

- **Different checkout IDs:** check the application's working directory.
  If necessary, point `BOOTUI_MAVEN_ROOT` at the project and restart the app.
- **Different history IDs:** make sure the CLI and the application share
  the same `BOOTUI_HOME` and can access the same files.

See [choosing a Maven project][project] for nested modules, IDEs and containers.

## If you already use Cacheteria

You don't need to import anything into BootUI. Start with a new recording.
If you relied on Cacheteria to separate worktree installs, configure
[a distinct Maven repository per checkout][worktrees] before removing it.
The advisor can flag suspicious paths, but it doesn't create or isolate
repositories.

Remove the `cacheteria-maven-extension` entry from `.mvn/extensions.xml`
or `~/.m2/extensions.xml` if you enabled it globally. Keep unrelated
extensions. Remove Cacheteria-specific setup and flags from CI, then
record a clean verification as your new baseline. Check that the expected
tests ran and that downstream modules can resolve the artifacts they need.

[implementation]: https://github.com/jdubois/boot-ui/pull/1931
[cli]: https://github.com/jdubois/boot-ui/blob/main/docs/CLI.md#maven-builds
[advisor]: https://github.com/jdubois/boot-ui/blob/main/docs/features/advisors.md#maven-build
[checks]: https://github.com/jdubois/boot-ui/blob/main/docs/BUILD-CHECKS.md
[dashboard]: https://github.com/jdubois/boot-ui/blob/main/docs/features/developer-tools.md#maven-dashboard
[project]: https://github.com/jdubois/boot-ui/blob/main/docs/CLI.md#choosing-a-maven-project
[worktrees]: https://github.com/jdubois/boot-ui/blob/main/docs/BUILD-CHECKS.md#reactor-and-performance
