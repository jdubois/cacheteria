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

Show real session events only. Distinguish interrupted observation from
Maven failure and cache hits from newly executed tests. No remote assets,
cache controls, persisted browser history of build data or frontend build step.
