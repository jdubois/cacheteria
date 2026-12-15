"use strict";

const $ = id => document.getElementById(id);
const labels = {
  hit: "Hit", miss: "Miss", bypass: "Bypass", unsupported: "Unsupported",
  disabled: "Disabled", unsaved: "Unsaved", failed: "Failed", running: "Running",
  passed: "Passed", interrupted: "Interrupted"
};
const clock = new Intl.DateTimeFormat(undefined, { timeStyle: "medium" });
const token = location.hash.slice(1);
let snapshot, selected = 0, expanded = null, paused = false, timer, request;

function node(tag, className, text) {
  const el = document.createElement(tag);
  el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

function button(className, action, text) {
  const el = node("button", className, text);
  el.onclick = action;
  return el;
}

function status(state, label = labels[state]) {
  return node("span", `status ${state}`, label);
}

function goalLabel(goal) {
  if (["surefire:test", "failsafe:integration-test"].includes(goal.goal)) {
    if (goal.outcome === "hit") return "Reports hit";
    if (goal.outcome === "disabled") return "Cache off";
  }
  return labels[outcome(goal)];
}

function duration(ns) {
  if (ns >= 60e9) return `${Math.floor(ns / 60e9)}m ${Math.floor(ns / 1e9) % 60}s`;
  if (ns >= 1e9) return `${(ns / 1e9).toFixed(2)} s`;
  return `${Math.round(ns / 1e6)} ms`;
}

function outcome(goal) {
  return goal.outcome || (snapshot.current.state === "running" ? "running" : "interrupted");
}

function elapsed(goal) {
  return goal.duration_ns ?? Math.max(0, snapshot.current.elapsed_ns - goal.start_ns);
}

function selectBuild(id) {
  selected = id;
  $("follow").setAttribute("aria-pressed", !id);
  showAll(false);
  if (!paused || id !== snapshot?.selected) refresh();
}

function showAll(all) {
  $("show-all").setAttribute("aria-expanded", all);
  $("show-all").textContent = all ? "Show fewer" : "Show all";
}

function buildRow(build) {
  const item = button("build", () => selectBuild(build.id));
  item.id = `build-${build.id}`;
  item.setAttribute("aria-current", build.id === snapshot.selected);
  item.title = `${build.project} · ${build.worktree}`;
  const title = node("div", "build-line");
  title.append(node("strong", "", build.worktree), status(build.state));
  const detail = node("div", "build-line");
  detail.append(node("span", "", `${build.project} · #${build.id}`), node("span", "", duration(build.elapsed_ns)));
  item.append(title, detail);
  return item;
}

function renderBuilds() {
  const list = $("builds");
  $("show-all").hidden = snapshot.builds.length < 3;
  const children = [];
  for (const running of [true, false]) {
    const group = snapshot.builds.filter(b => (b.state === "running") === running);
    if (group.length) {
      children.push(node("h3", "", `${running ? "Running" : "Recent"} · ${group.length}`), ...group.map(buildRow));
    }
  }
  list.replaceChildren(...(children.length ? children : [node("p", "", "No builds in this session yet.")]));
}

function expand(id) {
  if (id && !selected) selectBuild(snapshot.selected);
  if (expanded) $(`bar-${expanded}`)?.setAttribute("aria-pressed", false);
  expanded = id;
  if (id) $(`bar-${id}`).setAttribute("aria-pressed", true);
  renderGoals();
}

function inspect(id) {
  resetFilters();
  expand(id);
  const row = $(`goal-${id}`);
  row.focus({ preventScroll: true });
  row.parentElement.scrollIntoView({ block: "nearest" });
}

function renderTimeline(build, goals) {
  const total = Math.max(1, build.elapsed_ns, ...goals.map(g => g.start_ns + elapsed(g)));
  const keys = [];
  for (const [key, label] of [["hit", "Hits"], ["miss", "Misses"], ["other", "Not cached"], ["failed", "Failed"]]) {
    const count = key === "other"
      ? ["disabled", "unsupported", "bypass", "unsaved"].reduce((sum, k) => sum + (build.counts[k] || 0), 0)
      : build.counts[key] || 0;
    if (count || key !== "failed") keys.push(node("span", `key ${key}`, `${label} ${count}`));
  }
  if (build.state === "running") keys.push(node("span", "key running", "Running"));
  $("legend").replaceChildren(...keys);
  $("axis").replaceChildren(...[0, 25, 50, 75, 100].map(percent => {
    const tick = node("span", "", percent ? duration(total * percent / 100) : "0");
    tick.style.left = `${percent}%`;
    return tick;
  }));
  const lanes = new Map();
  for (const goal of goals) {
    if (!lanes.has(goal.module)) {
      const lane = node("div", "lane");
      const module = button("module", () => {
        resetFilters();
        $("query").value = goal.module;
        renderGoals();
        $("query").focus();
      }, goal.module);
      module.id = `module-${goal.id}`;
      module.title = `Find goals in ${goal.module}`;
      lane.append(module, node("div", "track"));
      lanes.set(goal.module, lane);
    }
    const bar = button(`bar ${outcome(goal)}`, () => inspect(goal.id));
    bar.id = `bar-${goal.id}`;
    bar.title = `${goal.module} · ${goal.goal} · ${goalLabel(goal)} · ${duration(elapsed(goal))}`;
    bar.setAttribute("aria-label", bar.title);
    bar.setAttribute("aria-pressed", expanded === goal.id);
    bar.style.left = `${goal.start_ns / total * 100}%`;
    bar.style.width = `${elapsed(goal) / total * 100}%`;
    lanes.get(goal.module).lastChild.append(bar);
  }
  $("lanes").replaceChildren(...lanes.values());
  if (!goals.length) $("lanes").append(node("p", "", build.state === "running" ? "Waiting for the first goal…" : "No goals recorded."));
}

function chevron() {
  const arrow = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  arrow.setAttribute("aria-hidden", true);
  const use = document.createElementNS(arrow.namespaceURI, "use");
  use.setAttribute("href", "#chevron");
  arrow.append(use);
  return arrow;
}

function renderOpportunities(goals) {
  const hits = goals.filter(g => g.outcome === "hit");
  const timed = hits.filter(g => g.original_execution_ns != null);
  const delta = timed.reduce((sum, g) => sum + g.original_execution_ns - g.duration_ns, 0);
  const reviews = goals.filter(g => g.advice).sort((a, b) => b.duration_ns - a.duration_ns).slice(0, 5);
  $("opportunities").hidden = !hits.length && !reviews.length;
  $("estimate").textContent = timed.length
    ? `Estimated goal time ${delta < 0 ? "added" : "saved"}: ${duration(Math.abs(delta))}`
    : "No hits with original timings";
  const note = timed.length
    ? `Original execution minus hit cost for ${timed.length} of ${hits.length} visible hits. Parallel goals can overlap. ` : "";
  $("opportunity-note").textContent = note + (reviews.length
    ? "Slowest goals that ran, up to five. Durations are measured costs, not potential savings."
    : "No uncached work to review.");
  $("opportunity-list").replaceChildren(...reviews.map(g => {
    const item = button("opportunity", () => inspect(g.id));
    item.id = `opportunity-${g.id}`;
    const text = node("span", "", `${g.module} · ${g.goal} (${g.execution})`);
    text.append(node("small", "", g.advice));
    item.append(text, status(g.outcome, goalLabel(g)), node("span", "duration", duration(g.duration_ns)), chevron());
    return item;
  }));
}

function goalReason(goal) {
  return goal.reason || (goal.outcome ? "No additional details." :
    outcome(goal) === "running" ? "Waiting for the goal to finish." : "The event stream ended before this goal finished.");
}

function decision(goal) {
  const detail = node("div", "explain", goalReason(goal));
  if (goal.advice) detail.append(node("small", "", goal.advice));
  return detail;
}

function goalRow(goal) {
  const entry = node("div", "entry");
  const open = expanded === goal.id;
  const row = button("row", () => {
    expand(open ? null : goal.id);
    $(row.id).focus({ preventScroll: true });
  });
  row.id = `goal-${goal.id}`;
  row.setAttribute("aria-expanded", open);
  row.append(node("span", "", goal.module), node("strong", "", goal.goal),
    status(outcome(goal), goalLabel(goal)), node("span", "duration", duration(elapsed(goal))), chevron());
  entry.append(row);
  if (open) {
    const detail = decision(goal);
    if (goal.outcome === "hit" && ["surefire:test", "failsafe:integration-test"].includes(goal.goal)) {
      detail.prepend("Test goal skipped. Cached reports are not a fresh test run. ");
    }
    if (goal.original_execution_ns != null) {
      detail.append(` Original execution: ${duration(goal.original_execution_ns)}.`);
    }
    detail.append(node("small", "", `Execution: ${goal.execution} · Started at ${duration(goal.start_ns)}`));
    entry.append(detail);
  }
  return entry;
}

function renderGoals() {
  const query = $("query").value.trim().toLowerCase();
  const filter = $("filter").value;
  const goals = snapshot.goals.filter(g => (!filter || filter === outcome(g)) &&
    `${g.module} ${g.goal} ${g.execution} ${g.reason || ""}`.toLowerCase().includes(query));
  if ($("order").value === "duration") goals.sort((a, b) => elapsed(b) - elapsed(a));
  $("count").textContent = `${goals.length} of ${snapshot.current.total}`;
  $("goals").replaceChildren(...goals.map(goalRow));
  $("no-match").hidden = goals.length || !snapshot.goals.length;
}

function resetFilters() {
  $("filter").value = $("query").value = "";
}

function render(data) {
  const focus = document.activeElement.id;
  const build = data.builds.find(b => b.id === data.selected);
  const changed = data.selected !== snapshot?.selected;
  if (changed) {
    expanded = null;
    $("opportunities").open = false;
    $("test-goals").replaceChildren();
    $("show-tests").setAttribute("aria-expanded", false);
    $("apply-status").textContent = "";
    resetFilters();
  }
  const idle = snapshot && !changed && snapshot.builds[0]?.id === data.builds[0]?.id &&
    !snapshot.builds.some(b => b.state === "running");
  snapshot = { ...data, current: build, goals: data.goals ?? snapshot?.goals ?? [] };
  if (!idle) renderBuilds();
  $("empty").hidden = !!build;
  $("detail").hidden = !build;
  if (!$("settings-view").hidden && (!idle || data.goals)) renderSettings();
  if (build && data.goals) {
    $("project").textContent = build.project;
    $("worktree").textContent = build.worktree;
    $("state").replaceChildren(status(build.state));
    $("time").textContent = duration(build.elapsed_ns);
    $("started").textContent = `#${build.id} · Started ${clock.format(build.started_ms)}`;
    $("notice").hidden = build.total === data.goals.length;
    $("notice").textContent = `Showing the latest ${data.goals.length} of ${build.total} goals. Counts cover the whole build.`;
    renderTimeline(build, data.goals);
    renderOpportunities(data.goals);
    renderGoals();
  }
  if (focus && document.activeElement === document.body && (!changed || focus.startsWith("build-"))) {
    $(focus)?.focus({ preventScroll: true });
  }
}

function connection(text, warning = "") {
  $("connection").textContent = text;
  $("connection").classList.toggle("live", text === "Live");
  $("warning").textContent = warning;
  $("warning").hidden = !warning;
  if (!$("settings-view").hidden) renderQueue();
}

function cancelRefresh() {
  clearTimeout(timer);
  request?.abort();
  request = null;
}

async function refresh() {
  cancelRefresh();
  const controller = request = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 5000);
  try {
    const headers = { "X-Cacheteria": token };
    if (snapshot?.current && snapshot.current.state !== "running") {
      headers["X-Cacheteria-Completed"] = snapshot.selected;
    }
    const response = await fetch(`/builds/${selected}`, { headers, signal: controller.signal });
    if (request !== controller) return;
    if (response.status === 404) {
      connection("Disconnected", "This link has expired. Run cacheteria status and open the current dashboard link.");
      return;
    }
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    if (request !== controller) return;
    if (selected && data.selected !== selected) {
      // Don't redirect an editable selection to another checkout when history expires.
      if (!$("settings-view").hidden || draft.length) copyOnly = true;
      selected = 0;
      $("follow").setAttribute("aria-pressed", true);
    }
    render(data);
    $("pause").disabled = false;
    connection(paused ? "Paused" : "Live");
  } catch {
    if (request !== controller) return;
    connection("Offline", "Cannot reach Cacheteria. Retrying… If you restarted it, open the new link from cacheteria status.");
  } finally {
    clearTimeout(timeout);
  }
  if (!paused && !document.hidden) timer = setTimeout(refresh, 1000);
}

const pageSize = 50;
let entries = [], largest = 0, fileRequest;
let inventory, category = "outputs", scope = "", allTrees = false;
const treeLimit = 8;
const categories = {
  outputs: {
    title: "Cached goals", label: "Entries", name: "Module", detail: "Goal",
    search: "Find module or goal",
    note: "Output size is before compression. Storage counts each stored file once, even when several goals use it.",
    empty: "No cached goals yet. Run mvn clean verify with Cacheteria enabled, then refresh."
  },
  pool: {
    title: "Shared dependencies", label: "Versions", name: "Artifact", detail: "Version",
    search: "Find group, artifact or version",
    note: "Worktrees share verified Maven releases in m2/. Expand a version to see its files and sizes, including checksums and tracking files.",
    empty: "No shared releases yet. Build with repository isolation enabled or import verified releases with cacheteria seed-pool, then refresh."
  },
  overlays: {
    title: "Private worktrees", label: "Repositories", name: "Worktree", detail: "Repository ID",
    search: "Find worktree, ID or file",
    note: "Each checkout keeps its own installs, snapshots and unverified downloads. Expand a private repository to see its Maven files and worktree metadata.",
    empty: "No private repositories yet. Build with repository isolation enabled, then refresh.",
    scoped: "This checkout keeps its own installs, snapshots and unverified downloads. Select Private worktrees to compare every checkout."
  }
};

function size(bytes) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit++;
  }
  return `${bytes.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[unit]}`;
}

function renderStorage(data) {
  const cache = data.output_bytes + data.metadata_bytes;
  const repos = data.pool_bytes + data.worktree_bytes;
  const total = cache + repos;
  $("total-size").textContent = size(total);
  $("distribution").replaceChildren();
  $("breakdown").replaceChildren();
  let group;
  function line(label, bytes, kind) {
    const row = node(categories[kind] ? "button" : "div", "storage-line");
    const value = node("span", "", size(bytes));
    if (categories[kind]) {
      row.dataset.kind = kind;
      row.setAttribute("aria-controls", "cache-detail");
      row.onclick = () => selectCategory(kind);
      value.append(chevron());
    }
    if (!kind) {
      group = node("div", "storage-group");
      $("breakdown").append(group);
    }
    row.append(node("span", kind ? `key ${kind}` : "", label), value);
    group.append(row);
    if (kind && bytes) {
      const segment = node("span", kind);
      segment.style.width = `${100 * bytes / total}%`;
      $("distribution").append(segment);
    }
  }
  line("Build cache", cache);
  line(`Stored outputs (${data.blobs.toLocaleString()})`, data.output_bytes, "outputs");
  line("Metadata & indexes", data.metadata_bytes, "indexes");
  line("Maven repositories", repos);
  line(categories.pool.title, data.pool_bytes, "pool");
  line(`${categories.overlays.title} (${data.overlays.toLocaleString()})`, data.worktree_bytes, "overlays");
  group.append(worktreeList(data));
  $("storage").hidden = false;
}

function worktreeName(tree) {
  return tree.name || "Unknown checkout";
}

function worktreeList(data) {
  const trees = Object.entries(data.worktrees).map(([id, tree]) => ({
    id, name: worktreeName(tree), bytes: tree.files.reduce((sum, file) => sum + file.size, 0)
  })).sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  const names = new Map();
  for (const tree of trees) names.set(tree.name, (names.get(tree.name) || 0) + 1);
  const list = node("div", "storage-tree");
  list.setAttribute("role", "group");
  list.setAttribute("aria-label", categories.overlays.title);
  const open = allTrees;
  const shown = open ? trees : trees.filter((tree, index) => index < treeLimit || tree.id === scope);
  for (const tree of shown) {
    const label = names.get(tree.name) > 1 ? `${tree.name} · ${tree.id.slice(0, 8)}` : tree.name;
    const row = button("storage-line child", () => selectCategory("overlays", tree.id));
    row.dataset.kind = "overlays";
    row.dataset.id = tree.id;
    row.title = `${tree.name} · ${tree.id}`;
    row.setAttribute("aria-controls", "cache-detail");
    row.append(node("span", "", label), node("span", "", size(tree.bytes)));
    list.append(row);
  }
  if (trees.length > treeLimit) {
    const toggle = button("more", () => {
      allTrees = !open;
      list.replaceWith(worktreeList(data));
      markSelection();
      $("breakdown").querySelector(".storage-tree .more").focus();
    }, open ? "Show fewer" : `Show all ${trees.length.toLocaleString()}`);
    toggle.setAttribute("aria-expanded", open);
    list.append(toggle);
  }
  return list;
}

function selectCategory(kind, id = "") {
  if (category !== kind || scope !== id) {
    category = kind;
    scope = id;
    $("cache-query").value = "";
    $("cache-order").value = "bytes";
    showInventory();
  }
  $("cache-title").focus();
}

function appendPage(list, items, renderItem, more, start = 0) {
  const page = items.slice(start, start + pageSize);
  const end = start + page.length;
  list.append(...page.map(renderItem));
  more.hidden = end === items.length;
  more.onclick = () => {
    appendPage(list, items, renderItem, more, end);
    const first = list.children[end];
    (first.querySelector("button") || first).focus();
  };
}

function listFiles(detail, files) {
  const list = node("ul", "files");
  const more = button("more", null, "Show more files");
  detail.append(list, more);
  appendPage(list, files, file => {
    const line = node("li", "");
    line.tabIndex = -1;
    line.append(node("span", "", file.path), node("span", "", size(file.size)));
    return line;
  }, more);
}

async function inspectEntry(row, item) {
  fileRequest?.abort();
  const open = row.getAttribute("aria-expanded") === "true";
  const previous = $("entries").querySelector('[aria-expanded="true"]');
  if (previous) {
    previous.setAttribute("aria-expanded", false);
    previous.nextElementSibling.remove();
  }
  if (open) return;
  row.setAttribute("aria-expanded", true);
  const detail = node("div", "explain");
  row.after(detail);
  if (item.contents) {
    const query = $("cache-query").value.trim().toLowerCase();
    const files = item.search.includes(query) ? item.contents
      : item.contents.filter(file => file.path.toLowerCase().includes(query));
    detail.append(node("small", "", item.directory));
    const count = files.length.toLocaleString();
    detail.append(node("p", "", files.length === item.files
      ? `Files (${count})` : `Matching files (${count} of ${item.files.toLocaleString()})`));
    listFiles(detail, files.sort((a, b) => b.size - a.size || a.path.localeCompare(b.path)));
    return;
  }
  const message = node("p", "", item.files ? "Reading outputs…" : "This goal saved no output files.");
  message.setAttribute("role", "status");
  detail.append(node("small", "", `Key: ${item.key}`), message);
  if (!item.files) return;
  const controller = fileRequest = new AbortController();
  try {
    const response = await fetch(`/cache/${item.key}`, {
      headers: { "X-Cacheteria": token }, signal: controller.signal
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const files = await response.json();
    if (controller.signal.aborted) return;
    message.textContent = `Output files (${files.length.toLocaleString()})`;
    listFiles(detail, files);
  } catch {
    if (!controller.signal.aborted) message.textContent = "Cannot read this entry. It may have been removed. Refresh the cache view.";
  }
}

function cacheRow(item) {
  const entry = node("div", "entry");
  const row = button("row cache-row", () => inspectEntry(row, item));
  row.setAttribute("aria-expanded", false);
  const name = node(item.contents ? "strong" : "span", "", item.name);
  const detail = node(item.contents ? "span" : "strong", "", item.detail);
  if (item.group) name.append(node("small", "", item.group));
  if (item.execution) detail.append(node("small", "", item.execution));
  if (item.contents) detail.prepend(node("span", "detail-label", `${categories[category].detail}: `));
  const count = node("span", "file-count", item.files.toLocaleString());
  count.append(node("span", "", item.files === 1 ? " file" : " files"));
  const bytes = node("span", "output-size", size(item.bytes));
  const bar = node("span", `size-bar ${category}`);
  bar.style.width = `${largest ? item.bytes / largest * 100 : 0}%`;
  bytes.append(bar);
  row.append(name, detail, count, bytes, chevron());
  entry.append(row);
  return entry;
}

function renderEntries() {
  fileRequest?.abort();
  const query = $("cache-query").value.trim().toLowerCase();
  const order = $("cache-order").value;
  const matches = entries.filter(item => item.search.includes(query) ||
    item.contents?.some(file => file.path.toLowerCase().includes(query)));
  matches.sort((a, b) => (order === "name" ? 0 : b[order] - a[order]) ||
    a.name.localeCompare(b.name) || a.id.localeCompare(b.id) || a.key.localeCompare(b.key));
  const count = entries.length.toLocaleString();
  $("entry-count").textContent = query ? `${matches.length.toLocaleString()} of ${count}` : count;
  $("entries").replaceChildren();
  $("no-entries").hidden = matches.length > 0;
  appendPage($("entries"), matches, cacheRow, $("more-entries"));
  if (scope) $("entries").querySelector(".row")?.click();
}

function repositoryEntry(directory, name, detail, contents, group = "") {
  return { id: directory, key: "", directory, name, detail, group, contents,
    files: contents.length, bytes: contents.reduce((sum, file) => sum + file.size, 0),
    search: `${group}:${name}:${detail} ${directory}`.toLowerCase() };
}

function inventoryEntries(data) {
  if (category === "pool") {
    return Object.entries(data.pool).map(([path, files]) => {
      const parts = path.split("/");
      const directory = path ? `m2/${path}/` : "m2/";
      if (parts.length < 3) return repositoryEntry(directory, path || "Other files", "Unknown", files);
      const version = parts.pop();
      const artifact = parts.pop();
      return repositoryEntry(directory, artifact, version, files, parts.join("."));
    });
  }
  if (category === "overlays") {
    return Object.entries(data.worktrees).filter(([id]) => !scope || id === scope).map(([id, tree]) =>
      repositoryEntry(`worktrees/${id}/`, worktreeName(tree), id, tree.files));
  }
  return data.entries.map(item => {
    const [group, module, plugin, name, ...execution] = item.id.split(":");
    const goal = name ? `${plugin.replace(/^maven-|-plugin$/g, "")}:${name}` : item.id;
    return { ...item, name: module || item.id, group: module ? group : "", detail: goal,
      execution: execution.join(":"), search: `${module} ${goal} ${item.id} ${item.key}`.toLowerCase() };
  });
}

function markSelection() {
  for (const row of $("breakdown").querySelectorAll("button[data-kind]")) {
    row.setAttribute("aria-pressed", row.dataset.kind === category && (row.dataset.id || "") === scope);
  }
}

function showInventory() {
  const view = categories[category];
  markSelection();
  $("cache-title").textContent = scope ? worktreeName(inventory.worktrees[scope]) : view.title;
  $("cache-note").textContent = scope ? view.scoped +
    (inventory.writable ? "" : " This dashboard is read-only; use the CLI to purge a private repository.") : view.note;
  $("purge-controls").hidden = category !== "overlays" || !scope || !inventory.writable;
  $("entry-label").textContent = view.label;
  $("name-label").textContent = view.name;
  $("detail-label").textContent = view.detail;
  $("size-label").textContent = category === "outputs" ? "Output size" : "Stored size";
  $("name-order").textContent = `${view.name} name`;
  $("cache-query").placeholder = view.search;
  $("cache-query").setAttribute("aria-label", view.search);
  entries = inventoryEntries(inventory);
  largest = entries.reduce((max, item) => Math.max(max, item.bytes), 0);
  $("inventory").hidden = !entries.length;
  $("scan-message").textContent = entries.length ? "" : inventory.skipped
    ? "No readable entries. Refresh after the current build finishes." : view.empty;
  renderEntries();
}

function renderCache(data) {
  inventory = data;
  if (scope && !data.worktrees[scope]) scope = "";
  renderStorage(data);
  showInventory();
  if (data.skipped) {
    $("warning").textContent = `Incomplete snapshot: ${data.skipped} items could not be read. Refresh to try again.`;
    $("warning").hidden = false;
  }
}

async function purgeSelectedWorktree() {
  const id = scope;
  const tree = inventory?.worktrees[id];
  if (!id || !tree || !inventory.writable) return;
  const name = worktreeName(tree);
  if (!window.confirm(`Purge the private Maven repository for ${name} (${id})?\n\nThe Git checkout and shared cached results will remain. A later build will recreate the private repository.`)) return;
  const action = $("purge-worktree");
  action.disabled = true;
  $("purge-status").textContent = "Purging private repository…";
  try {
    const response = await fetch(`/worktrees/${id}/purge`, {
      method: "POST",
      headers: { "X-Cacheteria": token }
    });
    if (!response.ok) {
      const message = response.status === 409 ? "A build is using this repository. Try again after it finishes."
        : response.status === 404 ? "This repository was already removed. Refresh the cache view."
        : response.status === 403 ? "Purge is not allowed by this dashboard link."
        : "Purge failed. Check the engine log and try again.";
      throw new Error(message);
    }
    if (scope === id) scope = "";
    await scanCache();
    $("purge-status").textContent = `Purged ${name}'s private repository. Shared cache unchanged.`;
    $("cache-title").focus();
  } catch (error) {
    $("purge-status").textContent = error instanceof TypeError
      ? "Cannot reach Cacheteria. Check the connection and refresh before retrying."
      : error.message;
  } finally {
    action.disabled = false;
  }
}

async function scanCache() {
  cancelRefresh();
  const controller = request = new AbortController();
  $("refresh-cache").disabled = true;
  $("scan-time").textContent = "Scanning…";
  $("warning").hidden = true;
  if ($("storage").hidden) $("scan-message").textContent = "Reading the local cache…";
  try {
    const response = await fetch("/cache", { headers: { "X-Cacheteria": token }, signal: controller.signal });
    if (request !== controller) return;
    if (response.status === 404) {
      connection("Disconnected", "This link has expired. Run cacheteria status and open the current dashboard link.");
      $("scan-time").textContent = "Disconnected";
      return;
    }
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    if (request !== controller) return;
    renderCache(data);
    $("scan-time").textContent = `Scanned ${clock.format(Date.now())}`;
  } catch {
    if (request !== controller) return;
    $("scan-time").textContent = "Scan failed";
    $("warning").textContent = $("storage").hidden
      ? "Cannot read the cache. Refresh to retry." : "Showing the previous snapshot. Refresh to retry.";
    $("warning").hidden = false;
  } finally {
    if (request === controller) {
      $("refresh-cache").disabled = false;
      if ($("storage").hidden) $("scan-message").textContent = "";
    }
  }
}

const picker = $("build-picker");
const popover = $("build-popover");
const search = $("build-search");
const results = $("build-results");
let page = "draft", copyOnly = false;

function chooseBuild(build) {
  popover.hidePopover();
  copyOnly = !build;
  $("apply-status").textContent = "";
  if (build) selectBuild(build.id);
  renderSettings();
  picker.focus({ preventScroll: true });
}

function filterBuilds() {
  const query = search.value.trim().toLowerCase();
  const builds = snapshot.builds;
  const matches = builds.filter(b => query.startsWith("#")
    ? `#${b.id}`.startsWith(query)
    : `${b.id} ${b.worktree} ${b.project}`.toLowerCase().includes(query));
  const exact = matches.findIndex(b => String(b.id) === query || `#${b.id}` === query);
  if (exact > 0) matches.unshift(...matches.splice(exact, 1));
  const count = matches.length;
  $("build-count").textContent = query ? `${count} of ${builds.length}` : count === 1 ? "1 build" : `${count} builds`;
  results.replaceChildren(...matches.map(b => {
    const row = button("build-option", () => chooseBuild(b));
    const name = node("span", "option-name");
    name.append(node("strong", "", b.worktree), node("small", "", `${b.project} · ${clock.format(b.started_ms)} · ${labels[b.state]}`));
    row.append(node("span", "option-id", `#${b.id}`), name);
    if (b.id === buildContext()?.id) {
      row.setAttribute("aria-current", "true");
      row.append(node("span", "current-mark", "Selected"));
    }
    return row;
  }));
  if (!count) results.append(node("p", "", "No matching builds. Try a different number or checkout."));
  results.scrollTop = 0;
}

function placePicker() {
  const rect = picker.getBoundingClientRect();
  const above = rect.top > innerHeight - rect.bottom && innerHeight - rect.bottom < 320;
  const width = Math.min(rect.width, 480);
  popover.style.left = `${rect.right - width}px`;
  popover.style.width = `${width}px`;
  popover.style.top = above ? "auto" : `${rect.bottom + 5}px`;
  popover.style.bottom = above ? `${innerHeight - rect.top + 5}px` : "auto";
  popover.style.maxHeight = `${Math.max(160, (above ? rect.top : innerHeight - rect.bottom) - 16)}px`;
}
popover.addEventListener("beforetoggle", event => {
  if (event.newState !== "open") return;
  search.value = "";
  filterBuilds();
  placePicker();
});
window.addEventListener("resize", () => {
  if (popover.matches(":popover-open")) placePicker();
});
for (const area of [window, $("settings-view")]) {
  area.addEventListener("scroll", () => {
    if (popover.matches(":popover-open")) popover.hidePopover();
  });
}
search.oninput = filterBuilds;
popover.onkeydown = event => {
  const active = document.activeElement;
  if (active === search && event.key === "Enter") {
    results.querySelector("button")?.click();
  } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    const choices = [search, ...results.querySelectorAll("button"), $("copy-only")];
    const next = choices.indexOf(active) + (event.key === "ArrowDown" ? 1 : -1);
    choices[next]?.focus();
  }
};
$("copy-only").onclick = () => chooseBuild(null);

function buildContext() {
  return copyOnly ? null : snapshot?.current;
}

for (const item of document.querySelectorAll("#section-list button")) {
  item.onclick = () => {
    $("section-list").querySelector("[aria-current]").removeAttribute("aria-current");
    item.setAttribute("aria-current", "page");
    $(page).hidden = true;
    page = item.getAttribute("aria-controls");
    $("page-title").textContent = item.querySelector("span").firstChild.textContent;
    renderSettings();
    $("settings-view").scrollTop = 0;
  };
}

function describeChanges(flags) {
  return flags.map(flag => {
    const [key, value] = flag.split("=");
    return `${switches[key][0]}: ${values[value]}`;
  }).join(" · ");
}

const switches = {
  enabled: ["Build cache", "Reuse eligible goals and allow worktree repositories."],
  tests: ["Test results", "Reuse Surefire and eligible Failsafe reports instead of running tests."],
  checks: ["Verification checks", "Cache supported Enforcer, Spotless, Checkstyle and PMD checks."],
  analyze: ["Build analysis", "Write goal timings and cache decisions to cacheteria-analysis.json."],
  repo: ["Worktree repository", "Isolate local installs. An explicit maven.repo.local takes priority."],
  daemon: ["Shared engine", "Connect to a running instance when available."],
  extended: ["Extended rules", "Allow eligible Quarkus fast JARs and Failsafe integration tests."],
  failsafe: ["Failsafe", "Override the extended rule for integration tests. Verify always runs."],
  testcontainers: ["Testcontainers", "Auto (default) checks the Docker engine and all local images. Skips block reuse unless the test and reason match cacheteria.expectedSkips. Strict runs tests fresh. Off removes these checks."]
};
const values = { true: "On", false: "Off", auto: "Auto", strict: "Strict", off: "Off", invalid: "Invalid" };

function settingRow(key) {
  const [title, hint] = switches[key];
  const row = node("div", "setting-grid setting");
  const description = node("div", "description");
  description.id = `description-${key}`;
  description.append(node("strong", "", title), node("small", "", hint));
  const choices = node("div", "choices");
  choices.setAttribute("role", "radiogroup");
  choices.setAttribute("aria-label", `Next build: ${title} (cacheteria.${key})`);
  choices.setAttribute("aria-describedby", description.id);
  for (const value of key === "testcontainers" ? ["", "auto", "strict", "off"] : ["", "true", "false"]) {
    const label = node("label", "");
    const input = node("input", "");
    input.type = "radio";
    input.name = key;
    input.value = value;
    input.checked = !value;
    input.onchange = editFlags;
    label.title = value ? `-Dcacheteria.${key}=${value}` : "Leave this flag out";
    label.append(input, node("span", "", values[value] || "Inherit"));
    choices.append(label);
  }
  row.append(description, choices);
  return row;
}

let saving = false, draft = [];
function editFlags() {
  if (!copyOnly && snapshot?.can_apply && !selected) selectBuild(snapshot.selected);
  if (!saving) $("apply-status").textContent = "";
  updateFlags();
}

function updateFlags() {
  const overrides = new Map(Array.from($("switches").querySelectorAll("input:checked:not([value=''])"), el => [el.name, el.value]));
  draft = Array.from(overrides, ([key, value]) => `${key}=${value}`);
  $("changes").textContent = describeChanges(draft) || "Choose a preset or change an override below.";
  $("flags").textContent = draft.map(flag => `-Dcacheteria.${flag}`).join(" ");
  $("flags").parentElement.hidden = $("reset-flags").disabled = !draft.length;
  if (!draft.length) $("show-flags").setAttribute("aria-expanded", "false");
  for (const [id, flag] of [["fresh-tests", "tests=false"], ["uncached", "enabled=false"], ["record-analysis", "analyze=true"]]) {
    $(id).setAttribute("aria-pressed", draft.length === 1 && draft[0] === flag);
  }
  $("copy-status").textContent = "";
  renderQueue();
  const warnings = [];
  if (overrides.get("enabled") === "false" || overrides.get("daemon") === "false") {
    warnings.push("If you use these overrides, the build won’t appear on the dashboard.");
  }
  if (overrides.get("enabled") === "false") {
    warnings.push("They also disable build caching and repository isolation.");
  } else if (overrides.get("tests") === "false") {
    warnings.push("With test caching off, Maven decides which tests run. Cacheteria won’t reuse or save their results.");
  } else if (overrides.get("testcontainers") === "off") {
    warnings.push("Only turn off the Testcontainers check for self-contained tests. Cached reports can hide a failure.");
  } else if (overrides.get("testcontainers") === "auto") {
    warnings.push("Auto checks local image IDs and tags, not the registry or running services. Choose Strict for live checks.");
  }
  $("flag-warning").hidden = !warnings.length;
  $("flag-warning").textContent = warnings.join(" ");
}

function preset(key, value) {
  for (const input of $("switches").querySelectorAll("input")) {
    input.checked = input.value === (input.name === key ? value : "");
  }
  editFlags();
}

function renderQueue() {
  const build = buildContext();
  const pending = build && snapshot.pending;
  const live = $("connection").classList.contains("live");
  const switching = selected !== 0 && selected !== snapshot?.selected;
  $("draft-hint").textContent = !snapshot ? "Waiting for build data. You can still prepare flags."
    : !snapshot.live_settings ? "Read-only dashboard. Copy flags or restart Cacheteria without --no-live-settings to queue settings."
    : !snapshot.builds.length ? "Run Maven once to select a checkout. You can still prepare flags."
    : !build ? "Copy flags for your terminal, or choose a build to target its checkout."
    : switching ? "Loading the selected build…"
    : !snapshot.can_apply ? "This build didn’t report a checkout. You can still copy flags."
    : !live ? "Live settings require a connected dashboard with updates running."
    : pending ? `Editing this selection won’t change the queue for ${build.worktree}. Cancel the queued settings to replace them.`
    : draft.length ? `Queue once in ${build.worktree}, or copy flags for your terminal. Neither starts Maven.` : "";
  $("apply-flags").hidden = !build || !snapshot.can_apply || !!pending;
  $("apply-flags").disabled = !live || saving || switching || !draft.length;
  if (pending) {
    const title = `Queued for ${build.worktree}`;
    const summary = describeChanges(pending.overrides);
    if ($("queue-title").textContent !== title) $("queue-title").textContent = title;
    if ($("queued-flags").textContent !== summary) $("queued-flags").textContent = summary;
  }
  $("queued").hidden = !pending;
  $("cancel-flags").disabled = !live || saving || switching;
}

async function changeQueue(cancel) {
  const id = snapshot.selected;
  const change = cancel ? { cancel: snapshot.pending.id } : { apply: draft };
  if (!selected) selectBuild(id);
  saving = true;
  renderQueue();
  const status = $("apply-status");
  let confirmed = false;
  status.classList.remove("error");
  status.textContent = cancel ? "Canceling…" : "Queuing settings…";
  try {
    const response = await fetch(`/settings/${id}`, {
      method: "POST", headers: { "X-Cacheteria": token, "Content-Type": "application/json" },
      body: JSON.stringify(change), signal: AbortSignal.timeout(5000)
    });
    if (snapshot.selected !== id) return;
    if (!response.ok) {
      status.classList.add("error");
      status.textContent = response.status === 409 ? "The build or queue changed. Check the current settings."
        : "Settings rejected. Check the dashboard link and try again.";
    } else {
      confirmed = true;
      status.textContent = cancel ? "Queued settings canceled." : "";
    }
  } catch {
    if (snapshot.selected === id) {
      status.classList.add("error");
      status.textContent = "Couldn’t confirm the change. Check the queue before trying again.";
    }
  } finally {
    if (!paused && !$("build-view").hidden) await refresh();
    saving = false;
    renderQueue();
    if (confirmed && buildContext()?.id === id && page === "draft" && !$("settings-view").hidden && !$("build-view").hidden &&
        document.activeElement === document.body) {
      const target = snapshot.pending ? $("queued") : draft.length && !$("apply-flags").disabled ? $("apply-flags") : $("draft-label");
      target.focus();
    }
  }
}

async function copyFlags() {
  const flags = $("flags").textContent;
  try {
    await navigator.clipboard.writeText(flags);
    if (flags === $("flags").textContent) $("copy-status").textContent = "Copied. Paste the flags after mvn.";
  } catch {
    if (flags !== $("flags").textContent) return;
    $("show-flags").setAttribute("aria-expanded", "true");
    $("flags").focus();
    window.getSelection().selectAllChildren($("flags"));
    $("copy-status").textContent = "Clipboard unavailable. Copy the selected flags manually.";
  }
}

function testRow(goal) {
  const entry = node("details", "entry");
  const row = node("summary", "test-row");
  row.id = `test-${goal.id}`;
  entry.open = $(row.id)?.parentElement.open ?? false;
  const label = goal.outcome === "hit" ? "Reports reused" : goal.outcome === "miss" ? "Cache miss" : goalLabel(goal);
  row.append(node("strong", "", goal.module), node("span", "", `${goal.goal} (${goal.execution})`),
    status(outcome(goal), label), chevron());
  const detail = decision(goal);
  const policy = node("div", "test-policy");
  const keys = goal.goal === "surefire:test" ? ["tests", "testcontainers"] : ["tests", "failsafe", "testcontainers"];
  for (const key of keys) {
    const setting = goal.settings[key];
    if (!setting) continue;
    const item = node("span", "");
    item.append(node("strong", "", `${switches[key][0]}: ${values[setting.value]}`), ` · ${setting.source}`);
    policy.append(item);
  }
  detail.append(policy);
  entry.append(row, detail);
  return entry;
}

function renderTests() {
  const tests = snapshot.goals.filter(g => g.settings);
  const toggle = $("show-tests");
  const all = toggle.getAttribute("aria-expanded") === "true";
  const limit = 5;
  toggle.hidden = tests.length <= limit;
  toggle.textContent = all ? "Show fewer" : `Show all ${tests.length} test goals`;
  $("test-goals").replaceChildren(...(all ? tests : tests.slice(0, limit)).map(testRow));
  if (!tests.length) $("test-goals").append(node("p", "", "No test goals have reported settings for this build."));
}

function renderSettings() {
  renderQueue();
  const build = buildContext();
  picker.disabled = !snapshot?.builds.length;
  $("checkout-name").textContent = build ? build.worktree : "No build selected";
  $("build-reference").textContent = build ? `Build #${build.id} · ${build.project}` : "Copy flags only";
  $("change-build").firstElementChild.textContent = build ? "Change build" : "Choose build";
  const context = $("context");
  context.hidden = page === "draft";
  $(page).hidden = !build && page !== "draft";
  if (page === "draft") return;
  if (!build) {
    context.textContent = picker.disabled ? "Run Maven to see reported settings." : "Choose a build to see what Maven reported.";
  } else if (page === "observations") {
    context.textContent = snapshot.settings ? `Build #${build.id} reported these project settings. Test goals can override them.`
      : "This extension didn’t report project settings.";
    $("readings").replaceChildren(...Object.entries(switches).map(([key, [title]]) => {
      const row = node("div", "reading setting");
      const name = node("div", "");
      name.append(node("strong", "", title), node("code", "", `cacheteria.${key}`));
      const setting = snapshot.settings?.[key];
      row.append(name, node("strong", "", setting ? values[setting.value] : "Not reported"), node("span", "", setting?.source || ""));
      return row;
    }));
  } else {
    context.textContent = "Reused reports mean the tests didn’t run. Expand a row for the reason, advice and settings.";
    renderTests();
  }
}

function showView(view) {
  if ($(`${view}-tab`).getAttribute("aria-pressed") === "true") return;
  for (const tab of document.querySelectorAll("nav button")) {
    tab.setAttribute("aria-pressed", tab.id === `${view}-tab`);
  }
  const cache = view === "cache";
  $("build-view").hidden = $("connection").hidden = $("pause").hidden = cache;
  $("trace").hidden = view !== "build";
  $("build-rail").hidden = view !== "build";
  $("sections").hidden = $("settings-view").hidden = view !== "settings";
  if (view === "build") copyOnly = false;
  $("cache-view").hidden = $("scan-time").hidden = $("refresh-cache").hidden = !cache;
  $("warning").hidden = true;
  document.title = `Cacheteria · ${$(`${view}-tab`).textContent}`;
  if (view === "settings") renderSettings();
  if (cache) scanCache();
  else if (!paused) refresh();
  else {
    cancelRefresh();
    connection("Paused");
  }
}

$("switches").append(...Object.keys(switches).map(settingRow));
$("reset-flags").onclick = () => {
  preset();
  $("draft-label").focus({ preventScroll: true });
};
$("show-flags").onclick = () => {
  const toggle = $("show-flags");
  toggle.setAttribute("aria-expanded", toggle.getAttribute("aria-expanded") !== "true");
};
const preview = document.querySelector(".preview");
function pinSummary() {
  preview.classList.toggle("pinned", preview.offsetHeight <= innerHeight * .4);
}
new ResizeObserver(pinSummary).observe(preview);
window.addEventListener("resize", pinSummary);

$("fresh-tests").onclick = () => preset("tests", "false");
$("uncached").onclick = () => preset("enabled", "false");
$("record-analysis").onclick = () => preset("analyze", "true");
$("copy-flags").onclick = copyFlags;
$("apply-flags").onclick = () => changeQueue(false);
$("cancel-flags").onclick = () => changeQueue(true);
$("show-tests").onclick = () => {
  const toggle = $("show-tests");
  toggle.setAttribute("aria-expanded", toggle.getAttribute("aria-expanded") !== "true");
  renderTests();
};
updateFlags();
for (const view of ["build", "cache", "settings"]) $(`${view}-tab`).onclick = () => showView(view);
$("refresh-cache").onclick = scanCache;
$("purge-worktree").onclick = purgeSelectedWorktree;
$("cache-query").oninput = $("cache-order").onchange = renderEntries;
$("clear-cache-query").onclick = () => { $("cache-query").value = ""; renderEntries(); $("cache-query").focus(); };

for (const [value, label] of Object.entries(labels)) {
  if (value !== "passed") $("filter").add(new Option(label, value));
}
document.querySelector(".skip").onclick = () => $("query").focus();
$("follow").onclick = () => selectBuild(0);
$("show-all").onclick = () => showAll($("show-all").getAttribute("aria-expanded") !== "true");
$("pause").onclick = () => {
  paused = !paused;
  $("pause").textContent = paused ? "Resume updates" : "Pause updates";
  if (!paused) return refresh();
  cancelRefresh();
  connection("Paused");
};
$("clear").onclick = () => { resetFilters(); renderGoals(); $("query").focus(); };
$("query").oninput = $("filter").onchange = $("order").onchange = renderGoals;
document.addEventListener("visibilitychange", () => {
  if (document.hidden) clearTimeout(timer);
  else if (!paused && !$("build-view").hidden) refresh();
});
refresh();
