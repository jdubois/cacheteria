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
- Hidden inputs can produce false hits. See README limitations before enabling
  caching in correctness-sensitive builds; use `-Dcacheteria.enabled=false` for
  an uncached reference build.

Report suspected vulnerabilities privately through
[GitHub private vulnerability reporting](https://github.com/jdubois/cacheteria/security/advisories/new)
when available. If unavailable, contact the repository owner privately rather
than opening a public issue with sensitive details. Include the affected commit,
reproduction, impact and relevant logs with secrets removed.

No stable release or security support window is currently promised.
