---
version: 1
slug: "engine-src-daemon-dashboard-html"
primary_target: "engine/src/daemon/dashboard.html"
related_targets: ["engine/src/daemon/dashboard.css","engine/src/daemon/dashboard.js"]
---

Scope: The embedded shared-instance dashboard (Operate).

Developers following concurrent Maven worktrees need to tell which build is
running and why a goal ran. A build rail sits beside one selected reactor's
module timeline. Clicking a bar pins the build and opens its matching goal
and reason; Follow latest resumes automatic selection. Keep the equivalent
goal list searchable and keyboard accessible on narrow screens.

Cache pairs a storage breakdown with searchable saved goals across sessions.
Expand an entry to inspect its output paths and sizes. Distinguish the
on-demand store snapshot from live builds, and stored bytes from original
file sizes before compression and sharing. A writable dashboard may purge
one selected private worktree repository after confirmation; active builds
and shared cache files remain protected. Read-only mode offers no purge action.

Settings has its own navigation for Next build, Observed settings and
Test caching. Use a searchable build picker to identify the checkout.
Keep editable Selected overrides separate from queued settings. Only
explicit overrides are copied as Maven flags. Unless --no-live-settings
is set, let the user explicitly queue or cancel one set of overrides for
the selected checkout. Never change a running build or write project configuration.

Show real session events and local store data only. Distinguish interrupted
observation from Maven failure and cache hits from newly executed tests.
No remote assets, unconfirmed cache mutations, persisted browser history of
build data or frontend build step.
