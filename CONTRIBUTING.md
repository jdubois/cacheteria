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

## Formatting

Use JDK 21 to run `mvn -B -ntp -f maven-extension/pom.xml spotless:apply`.
The pinned Palantir Java Format does not run on JDK 27. Spotless also normalizes
trailing whitespace and final newlines in the extension's POM and structured text
files. Maven checks formatting in `validate`, including when CI runs `verify`.
Format Rust separately with
`cargo fmt --manifest-path engine/Cargo.toml`.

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

## License

Contributions are provided under the project's Apache-2.0 license.
