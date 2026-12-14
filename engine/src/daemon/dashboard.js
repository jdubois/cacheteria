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

function status(state) {
  return node("span", `status ${state}`, labels[state]);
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
    bar.title = `${goal.module} · ${goal.goal} · ${labels[outcome(goal)]} · ${duration(elapsed(goal))}`;
    bar.setAttribute("aria-label", bar.title);
    bar.setAttribute("aria-pressed", expanded === goal.id);
    bar.style.left = `${goal.start_ns / total * 100}%`;
    bar.style.width = `${elapsed(goal) / total * 100}%`;
    lanes.get(goal.module).lastChild.append(bar);
  }
  $("lanes").replaceChildren(...lanes.values());
  if (!goals.length) $("lanes").append(node("p", "", build.state === "running" ? "Waiting for the first goal…" : "No goals recorded."));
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
  const arrow = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  arrow.setAttribute("aria-hidden", true);
  const use = document.createElementNS(arrow.namespaceURI, "use");
  use.setAttribute("href", "#chevron");
  arrow.append(use);
  row.append(node("span", "", goal.module), node("strong", "", goal.goal),
    status(outcome(goal)), node("span", "duration", duration(elapsed(goal))), arrow);
  entry.append(row);
  if (open) {
    const reason = goal.reason || (goal.outcome ? "No additional details." :
      outcome(goal) === "running" ? "Waiting for the goal to finish." : "The event stream ended before this goal finished.");
    const detail = node("div", "explain", reason);
    detail.append(node("small", "", `Execution: ${goal.execution} · Started at ${duration(goal.start_ns)}`));
    entry.append(detail);
  }
  return entry;
}

function renderGoals() {
  const query = $("query").value.trim().toLowerCase();
  const filter = $("filter").value;
  const goals = snapshot.goals.filter(g => (!filter || filter === outcome(g)) &&
    `${g.module} ${g.goal} ${g.execution}`.toLowerCase().includes(query));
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
    resetFilters();
  }
  const idle = snapshot && !changed && snapshot.builds[0]?.id === data.builds[0]?.id &&
    !snapshot.builds.some(b => b.state === "running");
  snapshot = { ...data, current: build, goals: data.goals ?? snapshot?.goals ?? [] };
  if (!idle) renderBuilds();
  $("empty").hidden = !!build;
  $("detail").hidden = !build;
  if (build && data.goals) {
    $("project").textContent = build.project;
    $("worktree").textContent = build.worktree;
    $("state").replaceChildren(status(build.state));
    $("time").textContent = duration(build.elapsed_ns);
    $("started").textContent = `#${build.id} · Started ${clock.format(build.started_ms)}`;
    $("notice").hidden = build.total === data.goals.length;
    $("notice").textContent = `Showing the latest ${data.goals.length} of ${build.total} goals. Counts cover the whole build.`;
    renderTimeline(build, data.goals);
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
}

async function refresh() {
  clearTimeout(timer);
  request?.abort();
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
  clearTimeout(timer);
  request?.abort();
  request = null;
  connection("Paused");
};
$("clear").onclick = () => { resetFilters(); renderGoals(); $("query").focus(); };
$("query").oninput = $("filter").onchange = $("order").onchange = renderGoals;
document.addEventListener("visibilitychange", () => {
  if (document.hidden) clearTimeout(timer);
  else if (!paused) refresh();
});
refresh();
