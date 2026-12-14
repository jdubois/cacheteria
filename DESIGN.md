---
name: Cacheteria
description: A local workbench for following concurrent Maven builds and inspecting cache decisions.
colors:
  teal: "#006b60"
  selected: "#dcf3ed"
  hit-mark: "#008272"
  running: "#1d5da4"
  running-mark: "#347bd0"
  miss: "#924500"
  miss-mark: "#d6751e"
  failed: "#a12b30"
  failed-mark: "#c74147"
  ink: "#182b42"
  muted: "#51647a"
  other-mark: "#8194a9"
  line: "#d5dfe7"
  paper: "#f5f8fa"
  white: "#ffffff"
typography:
  headline:
    fontFamily: "system-ui, sans-serif"
    fontSize: "1.75rem"
    fontWeight: 700
    lineHeight: 1.25
    letterSpacing: "-.035em"
  title:
    fontFamily: "system-ui, sans-serif"
    fontSize: "1.08rem"
    fontWeight: 700
    lineHeight: 1.5
    letterSpacing: "-.02em"
  body:
    fontFamily: "system-ui, sans-serif"
    fontSize: "1rem"
    fontWeight: 400
    lineHeight: 1.5
  detail:
    fontFamily: "system-ui, sans-serif"
    fontSize: ".85rem"
    fontWeight: 400
    lineHeight: 1.5
  label:
    fontFamily: "system-ui, sans-serif"
    fontSize: ".84rem"
    fontWeight: 600
    lineHeight: 1.5
rounded:
  control: "6px"
  bar: "3px"
  dot: "50%"
spacing:
  compact: ".4rem"
  inline: ".6rem"
  group: "1rem"
  gutter: "1.5rem"
components:
  pause:
    textColor: "{colors.white}"
    rounded: "{rounded.control}"
    padding: ".4rem .75rem"
  action:
    textColor: "{colors.teal}"
    typography: "{typography.label}"
    padding: ".35rem"
  build:
    textColor: "{colors.ink}"
    width: "100%"
    padding: ".95rem 1.4rem"
  build-current:
    backgroundColor: "{colors.selected}"
  search:
    backgroundColor: "{colors.white}"
    typography: "{typography.detail}"
    rounded: "{rounded.control}"
    height: "2.4rem"
    width: "13rem"
    padding: "0 .6rem 0 2.1rem"
  select:
    backgroundColor: "{colors.white}"
    typography: "{typography.detail}"
    rounded: "{rounded.control}"
    height: "2.4rem"
    padding: "0 .6rem"
  status-hit:
    textColor: "{colors.teal}"
    typography: "{typography.label}"
  status-running:
    textColor: "{colors.running}"
    typography: "{typography.label}"
  bar-hit:
    backgroundColor: "{colors.hit-mark}"
    rounded: "{rounded.bar}"
  goal:
    textColor: "{colors.ink}"
    width: "100%"
    padding: ".77rem .7rem"
---

# Design System: Cacheteria

## Overview

**Creative North Star: "The Build Workbench"**

The checkout list stays beside the trace so developers can watch concurrent builds without losing the one they are inspecting. The selected project and its elapsed time carry equal weight.

Ruled lanes show which modules ran together. The searchable ledger beneath them explains each goal in place, leaving the timeline available for comparison.

**Key Characteristics:**
- A cool worktree rail beside a white trace.
- One elapsed-time scale across modules.
- Labeled outcomes and inline decisions.

## Logo

The open C is the handle of a smiling mug. Use [teal and navy](engine/assets/cacheteria.svg)
on light backgrounds and [mint and white](engine/assets/cacheteria-dark.svg) on dark
backgrounds. Keep the same silhouette and smile in both. The face is part of the
logo, not a build status indicator.

## Colors

### Primary
- **Cache teal** links actions, hits and passed builds. A brighter teal marks hits on the timeline; a pale mint wash identifies the current build.

### Secondary
- **Running blue**, **miss amber** and **failure red** pair darker text with brighter marks. Interrupted work shares failure red. Running bars use blue stripes.

### Neutral
- **Navy ink** anchors the header and body text. **Slate** carries metadata and uncached states. **Cool paper** distinguishes the rail and column headings from the white workspace; fine blue-gray rules align the data.

**The Labeled Outcome Rule.** Pair marks with words in the legend and rows. A miss is not a failure, and a hit is not a fresh execution.

## Typography

System sans uses tabular figures throughout. The project and clock share the headline; section titles step down to just above body size. Compact labels carry more weight than metadata. Goal names use medium weight (550) within rows (.88rem).

**The Steady Clock Rule.** Right-align elapsed time and durations so changing digits keep their place.

## Layout

The sticky, independently scrolling rail occupies 22% (minimum 16rem). The centered detail pane caps at 96rem with 4% side padding. The axis and lanes reserve the same 10rem for module names. Small gaps separate marks from text; larger gaps separate groups.

- At 68rem and below, labels narrow to 7.5rem, columns tighten and goal controls move below the heading.
- At 55rem and below, builds stack above the trace in an expandable list, initially capped at 14rem.
- At 38rem and below, labels narrow to 5.8rem, alternate ticks disappear and search fills the row. Each goal spans two lines, with name and duration above module and outcome.

## Elevation & Depth

Flat surfaces use rules and tints. The only shadow is a white inset edge separating adjacent bars. Focus uses an inset blue outline, white on the header button and navy around the visible bar.

## Shapes

Keep rows square, controls gently rounded and bars tighter. Round dots mark status; small squares key the legend. A broken ring spins for running work. Reduced motion stops the ring and button transitions.

## Components

- **Build directory.** Group Running above Recent. Hover shades a row; selecting it pins the trace. The checked Follow latest action resumes automatic selection. Pause updates affects the view only.
- **Module timeline.** Quarter-width guides register start and duration across lanes. A module name fills search. A bar clears filters and focuses its expanded goal; the matching bar stays outlined. Keyboard users can skip to search.
- **Goal ledger.** Search module, goal or execution, filter by outcome and sort by start or duration. Expand one row to pin the build and reveal the reason, execution and start offset. Rotate the chevron and tint the open entry.
- **Storage rail.** Section rows select a cache category. Private worktrees nests one row per checkout behind a fine rule, sorted by name; names that repeat gain a short ID. Selecting a checkout scopes the list to it and opens its files. Show eight, then offer Show all.
- **Notices.** Amber strips distinguish incomplete history or connection problems from build outcomes. An empty session shows a Maven command; an empty search offers Clear filters.

## Do's and Don'ts

### Do:
- **Do** keep the timeline on the full trace scale while filtering the ledger.
- **Do** distinguish whole-build counts from the goals available to inspect.

### Don't:
- **Don't** replace comparable lanes with a grid of metric cards.
- **Don't** present measured durations as time saved.
