# Working on Cacheteria

Cacheteria is an experimental, local Maven build cache. A small Java core extension
coordinates Maven; a Rust engine fingerprints inputs and persists outputs.
Correctness matters more than cache hit rate or speed. Read `README.md` and
`docs/architecture.md` before changing cache behavior.

## Repository map

- `engine/`: Rust binary/library, hashing, storage, JSON-lines server and tests.
- `maven-extension/`: Java 17 extension, explicit mojo rules and Maven integration.
- `scripts/scenarios.sh`: generated multi-module fixtures and concurrent worktree scenarios.
- `scripts/benchmark.py` and `benchmarks/baseline.json`: reproducible synthetic + pinned OSS performance/parity audit and A/B comparator.
- `scripts/petclinic-study.py`: Spring Petclinic plain-vs-cached study behind `docs/reproduce-petclinic.md` (needs Docker).
- `.github/`: CI, prebuilt-binary releases, dependency updates, issue templates, repository skills (`perf-audit`) and the setup action.
- `examples/`: consumer configuration, not the project's own CI.

## Commands

Run from the repository root. CI uses Rust 1.100.1, JDK 21, Maven 3.10.3
and Maven 4.0.0-rc-7. Java bytecode targets Java 17.

```sh
cargo fmt --manifest-path engine/Cargo.toml -- --check
cargo clippy --locked --manifest-path engine/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml spotless:check
mvn -B -ntp -f maven-extension/pom.xml verify
```

For changes affecting keys, restore, Java integration, packaging or the protocol:

```sh
cargo build --locked --release --manifest-path engine/Cargo.toml
mvn -B -ntp -f maven-extension/pom.xml install
scripts/scenarios.sh
```

Set `MVN=/absolute/path/to/mvn` to exercise a second Maven release. The scenario
runner creates an isolated temporary directory and prints its location; inspect
it on failure. It never uses the developer's default Cacheteria store.
Use `cargo fmt --manifest-path engine/Cargo.toml` and
`mvn -B -ntp -f maven-extension/pom.xml spotless:apply` to format changed code.

## Cache correctness invariants

- An uncertain input or unsupported mojo must run normally, not yield a hit.
  Keep bypasses observable in logs. Never cache a failing execution.
- Keys must capture inputs that affect outputs, preserve classpath order and
  remain independent of checkout paths. Do not normalize semantic differences away.
- Add a cached mojo only with explicit inputs, outputs, side effects and
  invalidation tests. Restoring files is not enough when Maven state also changes.
- Keep protocol changes synchronized across Java, Rust, tests and
  `docs/architecture.md`. Stdout belongs exclusively to JSON responses in `serve`;
  diagnostics go to stderr.
- Cache schema/key changes need explicit invalidation or a migration strategy.
  Never reinterpret old entries under changed semantics.
- Keep writes atomic and test shared-store concurrency. Cache cleanup must not
  silently make an active build incorrect.
- Treat restored files as build outputs, not trusted evidence that tests passed.
  Document hidden inputs and unsupported configurations.

## Working safely with other agents

- Use a separate git worktree per task. Never change another worktree's branch,
  reset its changes, or depend on its uncommitted outputs.
- Share the cache store, not `target/` directories. Do not run `clear` or GC against
  a developer's real cache during tests; use a temporary store.
- Make focused changes. Do not add a daemon, service, dependency or abstraction
  without a concrete need. Never put credentials or local absolute paths in code.
- Add focused regression cases for changed behavior. A cache-hit assertion alone
  is insufficient for correctness: compare outputs or demonstrate invalidation
  and propagate genuine Maven failures.
- Use the smallest relevant checks first, then the end-to-end scenarios when
  required above. Report commands actually run and material gaps; do not claim
  CI or another platform passed without observing it.
- Before handing off, inspect `git diff --check`, the final diff and repository
  status. Summarize the behavior change, evidence and remaining risks.

## Boundaries

This is a prototype, not a transparent replacement for every Maven build.
Do not silently expand the allow-list or hide known limitations to improve a
benchmark. Never publish releases, upload caches, change repository visibility,
or merge pull requests without the user's authorization.
