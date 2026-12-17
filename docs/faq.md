# Cacheteria FAQ

## How does Cacheteria differ from the Apache Maven Build Cache Extension?

The [Apache Maven Build Cache Extension](https://maven.apache.org/extensions/maven-build-cache-extension/concepts.html)
computes a cache key per **module** and supports local and remote caches.
Cacheteria stores each **goal execution** separately. Its
[module fast path](reference.md#module-fast-path) can restore several goals
in one lookup without making the whole module the unit of invalidation.
If you change only a test, Maven can restore the module's main classes,
recompile the tests and run them again. Unsupported goals run normally.
See the [six-module comparison](README.md#how-does-this-compare-with-module-level-caching).

## Is Cacheteria like using git-cow and mvnd together?

[git-cow](https://github.com/gabrielkoerich/git-cow) uses copy-on-write to
share files between worktrees. [Maven Daemon (`mvnd`)](https://maven.apache.org/tools/mvnd.html)
keeps the Maven JVM warm between builds. Neither decides which Maven goals
can reuse earlier results. Cacheteria checks the inputs of each
[supported goal](reference.md#supported-goals) and can restore matching
outputs even after `mvn clean` removes `target/`.
You can use Cacheteria with `mvnd`.

## Does Cacheteria work with Gradle?

No. Cacheteria is a Maven core extension. Gradle has its own
[build cache](https://docs.gradle.org/current/userguide/build_cache.html)
that reuses outputs of cacheable tasks. Try `./gradlew build --build-cache`.
