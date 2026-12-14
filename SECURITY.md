# Security

Cacheteria is experimental. Use it only with trusted projects and cache writers.

- A restored cache contains compiled code and test reports. A content hash detects
  corruption; it does not authenticate the producer.
- Do not share stores between mutually untrusted repositories, users or CI jobs.
  Worktrees of a trusted project may share a store.
- Never restore caches produced by untrusted pull requests into a privileged
  workflow. Do not use `pull_request_target` to execute pull-request code.
- Do not cache secrets. Generated outputs, manifests and miss diagnostics can
  contain project information.
- Keep the [live dashboard](docs/reference.md#live-dashboard) link private.
  Anyone with access to the dashboard and the full link can read project,
  worktree and goal names, timings, diagnostic labels, cached output paths and Maven
  repository file names and sizes until the shared instance stops.
  [Settings](docs/dashboard.md#prepare-the-next-build) also shows the selected
  build's cache switches, where their values came from and the policy for
  individual test executions. The dashboard is read-only by default.
  With `start --live-settings`, anyone with the link can also queue or
  cancel cache switches for a checkout's next build, including test reuse
  and worktree isolation. Enable this only for trusted local use.
  Redact the link from terminal logs and review screenshots before sharing.
  The [Docker image](docs/docker.md#open-the-dashboard) listens on all container
  interfaces. Use a trusted Docker network, publish only to `127.0.0.1` and
  leave `CACHETERIA_DOCKER_DASHBOARD_PORT` unset outside containers.
  Use `start --no-dashboard` to disable the listener.
- Pin a remote snapshot only from a trusted build via an independent channel.
  The engine sends object identifiers to the configured endpoint, not source
  files. HTTP exposes those identifiers and downloaded outputs in transit.
  Disabling the remote does not remove imported entries from the local store.
- Hidden inputs can produce false hits. See
  [when reuse is unsafe](docs/reference.md#when-reuse-is-unsafe) before enabling
  caching in correctness-sensitive builds; use `-Dcacheteria.enabled=false` for
  an uncached reference build.

Report suspected vulnerabilities privately through
[GitHub private vulnerability reporting](https://github.com/jdubois/cacheteria/security/advisories/new)
when available. If unavailable, contact the repository owner privately rather
than opening a public issue with sensitive details. Include the affected commit,
reproduction, impact and relevant logs with secrets removed.

No stable release or security support window is currently promised.
