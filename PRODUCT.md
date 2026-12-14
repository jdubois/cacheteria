# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Developers running Maven locally, often alongside AI coding agents in
separate Git worktrees. They need to see which builds are still running
and understand what Maven is doing in each checkout.

## Product Purpose

Reuse successful Maven goals across branches and worktrees while keeping
each checkout's installs private. Explain when the cache helps and why
goals still run.

## Operating Context

The browser dashboard accompanies the local Cacheteria shared instance.
It observes concurrent worktrees and a selected build's Maven goals. History
belongs to this instance and disappears when it stops.

## Product Principles

- The dashboard observes builds; it must not determine their outcome.
- Distinguish restored results from fresh execution, and measured durations
  from estimates of time saved.
- Keep data local. Standalone builds require neither a browser nor a server.

## Evidence on Hand

Use live Maven events for the dashboard. The BootUI measurements in
`docs/performance.md` describe specific workloads, not expected results
for other projects.
