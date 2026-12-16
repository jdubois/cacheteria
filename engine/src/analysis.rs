use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Deserialize)]
struct Report {
    version: u32,
    elapsed_ns: u64,
    failed: bool,
    goals: Vec<Goal>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Hit,
    Miss,
    Bypass,
    Disabled,
    Unsupported,
    Unsaved,
    Failed,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Bypass => "bypass",
            Self::Disabled => "disabled",
            Self::Unsupported => "unsupported",
            Self::Unsaved => "unsaved",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn advice(self, goal: &str, reason: &str) -> Option<&'static str> {
        Some(match self {
            Self::Hit | Self::Failed => return None,
            Self::Miss if reason == "first build" => {
                "Stored for reuse. Repeat with unchanged inputs."
            }
            Self::Miss if reason.contains("docker-images-v1") => {
                "The local Docker image list changed. Even an unrelated pull or retag invalidates Auto results."
            }
            Self::Miss if reason.contains("testcontainers-expected-skips-v1") => {
                "The expected skips changed. Check the active profile and execution-specific declarations."
            }
            Self::Miss if reason.contains("testcontainers-docker-v1") => {
                "Check the Docker engine, context and Testcontainers environment used for this build."
            }
            Self::Miss if reason.contains("spring-boot-original-v1") => {
                "The plain JAR changed. Check its contents and set project.build.outputTimestamp for reproducible builds."
            }
            Self::Miss if reason.contains("target/test-classes") => {
                "Test bytecode or resources changed. Maven reran the whole test execution."
            }
            Self::Miss => "Review the changed inputs before expecting a hit.",
            Self::Bypass if reason.starts_with("Overlapping test outputs") => {
                "Check inherited test bindings. Remove duplicates or separate reports and coverage."
            }
            Self::Bypass if reason.starts_with("Testcontainers strict") => {
                "Keep container tests fresh. Isolate self-contained tests in a separate execution."
            }
            Self::Bypass if reason.starts_with("Testcontainers auto") => {
                "Check docker info and docker image ls in Maven's environment. Auto needs both commands."
            }
            Self::Bypass
                if reason.starts_with("compiler execution already")
                    || reason.starts_with("compiler output already") =>
            {
                "Maven is compiling incrementally. Run clean verify to check whether a clean compilation can be restored."
            }
            Self::Bypass if reason.starts_with("Compiler source root") => {
                "Keep shared source directories inside the same Maven checkout and declare them as source roots."
            }
            Self::Unsaved if reason.contains("unexpected skip") => {
                "Inspect the skipped cases in TEST-*.xml. Declare only deterministic skips in cacheteria.expectedSkips."
            }
            Self::Unsaved if reason.contains("Docker images changed") => {
                "An image changed during the run. Repeat with a stable local image inventory."
            }
            Self::Unsaved if reason.contains("test reports") || reason.contains("XML reports") => {
                "Run clean verify and check that Maven writes fresh XML reports and executes at least one test."
            }
            Self::Disabled if reason.starts_with("Test result caching disabled") => {
                "Keep fresh as requested by the test policy."
            }
            Self::Disabled if reason == "Benchmark miss: store disabled" => {
                "Maven ran normally. Read-only benchmarks do not publish new results."
            }
            Self::Bypass if reason.starts_with("JaCoCo needs a fresh") => {
                "Check for prior coverage data and separate destinations. Do not discard existing coverage."
            }
            Self::Disabled
                if goal == "failsafe:integration-test" && reason == "Optional rule off" =>
            {
                "Keep external tests fresh. Consider cacheteria.failsafe=true only for self-contained tests."
            }
            Self::Disabled => "Check whether caching is enabled for this goal.",
            Self::Unsupported => "Maven runs this goal normally.",
            Self::Unsaved => "Check the Maven log. No result was saved for reuse.",
            Self::Bypass => "Review the bypass reason. Keep untracked inputs fresh.",
        })
    }
}

#[derive(Deserialize)]
struct Goal {
    module: String,
    module_path: Option<String>,
    plugin: Option<String>,
    plugin_version: Option<String>,
    key: Option<String>,
    inputs: Option<Vec<String>>,
    resources: Option<BTreeMap<String, String>>,
    #[serde(default)]
    modified: Vec<String>,
    goal: String,
    execution: String,
    outcome: Outcome,
    reason: String,
    duration_ns: u64,
    stored_execution_ns: u64,
    original_execution_ns: Option<u64>,
}

fn seconds(ns: u64) -> f64 {
    Duration::from_nanos(ns).as_secs_f64()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const NOTE: &str = "Stored work is the time Maven spent running goals whose results were saved for reuse. It is not time saved. Goal durations include cache overhead and can overlap.";
const REVIEW_NOTE: &str =
    "Up to five slowest uncached goals. Durations are measured costs, not promised savings.";

impl Report {
    fn prepare(&mut self) -> Result<()> {
        ensure!(
            self.version == 1,
            "unsupported analysis version {}",
            self.version
        );
        for g in &mut self.goals {
            ensure!(
                g.stored_execution_ns <= g.duration_ns
                    && (g.outcome == Outcome::Miss || g.stored_execution_ns == 0)
                    && (g.original_execution_ns.is_none() || g.outcome == Outcome::Hit),
                "invalid goal in analysis"
            );
            for value in [&mut g.module, &mut g.goal, &mut g.execution, &mut g.reason] {
                value.retain(|c| !c.is_control());
            }
            ensure!(
                g.inputs.as_ref().is_none_or(|items| items.len() % 2 == 0),
                "invalid input fingerprints"
            );
            for value in g
                .module_path
                .iter_mut()
                .chain(&mut g.plugin)
                .chain(&mut g.plugin_version)
                .chain(g.inputs.iter_mut().flatten())
                .chain(&mut g.modified)
            {
                value.retain(|c| !c.is_control());
            }
        }
        self.goals.sort_by_key(|g| std::cmp::Reverse(g.duration_ns));
        Ok(())
    }

    fn summary(&self) -> String {
        let stored: f64 = self
            .goals
            .iter()
            .map(|g| seconds(g.stored_execution_ns))
            .sum();
        format!(
            "{} · {:.2} s elapsed · {} {} · {stored:.2} s stored work",
            if self.failed {
                "Build failed"
            } else {
                "Build completed"
            },
            seconds(self.elapsed_ns),
            self.goals.len(),
            if self.goals.len() == 1 {
                "goal"
            } else {
                "goals"
            }
        )
    }

    fn breakdown(&self) -> String {
        let mut totals = std::collections::BTreeMap::new();
        for g in &self.goals {
            let (count, duration) = totals.entry(g.outcome.label()).or_insert((0, 0.0));
            *count += 1;
            *duration += seconds(g.duration_ns);
        }
        totals
            .into_iter()
            .map(|(name, (count, duration))| format!("{name}: {count} ({duration:.2} s)"))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn estimate(&self) -> String {
        let hits = self.goals.iter().filter(|g| g.outcome == Outcome::Hit);
        let total = hits.clone().count();
        let mut timed = 0;
        let mut delta = 0.0;
        for g in hits {
            if let Some(ns) = g.original_execution_ns {
                timed += 1;
                delta += seconds(ns) - seconds(g.duration_ns);
            }
        }
        if timed == 0 {
            return "No hits with original execution timings.".into();
        }
        let effect = if delta < 0.0 { "added" } else { "saved" };
        format!(
            "Estimated goal time {effect}: {:.2} s ({timed} of {total} hits timed). Original execution minus current hit cost, not wall time.",
            delta.abs()
        )
    }

    fn opportunities(&self) -> impl Iterator<Item = String> + '_ {
        self.goals
            .iter()
            .filter_map(|g| {
                let advice = g.outcome.advice(&g.goal, &g.reason)?;
                Some(format!(
                    "{:.3} s  {} {} ({}) · {} · {}. {advice}",
                    seconds(g.duration_ns),
                    g.module,
                    g.goal,
                    g.execution,
                    g.outcome.label(),
                    g.reason
                ))
            })
            .take(5)
    }

    fn html(&self) -> String {
        let mut page = format!(
            r#"<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Cacheteria build analysis</title>
<style>
body{{margin:clamp(1rem,5vw,4rem) auto;padding:0 1rem;max-width:72rem;color:#182b42;font:1rem/1.5 system-ui,sans-serif}}
h1{{display:flex;align-items:center;gap:.45em;font-size:clamp(1.5rem,4vw,2.3rem);margin:0;letter-spacing:-.03em}}
h1 svg{{width:1.5em;flex:none}}
p{{max-width:72ch;color:#465a70}}strong{{color:#006b60}}
table{{width:100%;border-collapse:collapse;text-align:left;font-size:.93rem}}
caption{{text-align:left;font-weight:650;padding:1rem 0 .5rem}}
th,td{{padding:.65rem;border-bottom:1px solid #d1dae4;overflow-wrap:anywhere}}
th{{background:#182b42;color:white}}td:first-child{{text-align:right;white-space:nowrap;font-variant-numeric:tabular-nums}}
td small{{display:block;color:#465a70}}td:nth-child(3){{font-weight:600}}
tr:hover{{background:#f6f8fa}}.hit{{color:#006b60}}.failed,.unsaved{{color:#a12620}}
@media screen and (max-width:38rem){{
table,caption,tbody{{display:block}}thead{{position:absolute;clip-path:inset(50%)}}
tr{{display:grid;grid-template-columns:minmax(0,1fr) auto;border-top:1px solid #b7c4d3;padding:.6rem 0}}
td{{padding:.1rem 0;border:0}}td:first-child{{grid-area:1/2;padding-left:.6rem}}
td:nth-child(2){{grid-area:1/1;font-weight:600}}td small{{font-weight:400}}
td:nth-child(3),td:last-child{{grid-column:1/-1}}
}}
@media print{{tr{{break-inside:avoid}}th{{color:#182b42}}}}
</style>
<h1>{}Cacheteria build analysis</h1><p><strong>{}</strong></p><p>{}</p><p>{NOTE}</p>
<h2>Cache opportunities</h2><p>{}</p><p>{REVIEW_NOTE}</p>"#,
            include_str!("../assets/cacheteria.svg"),
            self.summary(),
            self.breakdown(),
            self.estimate()
        );
        for row in self.opportunities() {
            write!(page, "<p>{}</p>", escape(&row)).unwrap();
        }
        page.push_str(
            "<table><caption>Goals by duration, slowest first</caption>
<thead><tr><th>Time</th><th>Module and goal</th><th>Outcome</th><th>Why</th></tr></thead><tbody>",
        );
        for g in &self.goals {
            write!(page, r#"<tr><td>{:.3} s</td><td>{} · {}<small>{}</small></td><td class="{}">{}</td><td>{}</td></tr>"#,
                seconds(g.duration_ns), escape(&g.module), escape(&g.goal), escape(&g.execution),
                g.outcome.label(), g.outcome.label(), escape(&g.reason)).unwrap();
        }
        page.push_str("</tbody></table></html>\n");
        page
    }
}

fn load(path: &Path) -> Result<Report> {
    let data = fs::read(path).with_context(|| format!(
        "cannot read {}; record a build with mvn -Dcacheteria.analyze=true and the extension enabled", path.display()
    ))?;
    let mut report: Report =
        serde_json::from_slice(&data).context("invalid Cacheteria analysis JSON")?;
    report.prepare()?;
    Ok(report)
}

#[derive(Serialize)]
struct Difference<'a> {
    module: &'a str,
    module_path: Option<&'a str>,
    plugin: Option<&'a str>,
    goal: &'a str,
    execution: &'a str,
    status: &'static str,
    before: Option<Outcome>,
    after: Option<Outcome>,
    before_duration_ns: Option<u64>,
    duration_ns: u64,
    changes: Vec<String>,
    advice: Option<&'static str>,
}

fn differences<'a>(before: &'a Report, after: &'a Report) -> Vec<Difference<'a>> {
    let mut pairs = BTreeMap::new();
    for (index, report) in [before, after].iter().enumerate() {
        for g in &report.goals {
            let id = (&g.module_path, &g.module, &g.plugin, &g.goal, &g.execution);
            let entries = pairs.entry(id).or_insert_with(|| [Vec::new(), Vec::new()]);
            entries[index].push(g);
        }
    }
    let mut rows = Vec::new();
    for [left, right] in pairs.into_values() {
        let g = right.first().or_else(|| left.first()).unwrap();
        let previous = match left.as_slice() {
            [one] => Some(*one),
            _ => None,
        };
        let current = match right.as_slice() {
            [one] => Some(*one),
            _ => None,
        };
        let mut changes = Vec::new();
        let status = match (left.as_slice(), right.as_slice()) {
            ([], [_]) => "added",
            ([_], []) => "removed",
            ([old], [new]) => {
                if old.plugin_version != new.plugin_version {
                    changes.push("plugin version".into());
                }
                let mut status = "inputs unknown";
                if let (Some(a), Some(b)) = (&old.inputs, &new.inputs)
                    && !a.is_empty()
                    && !b.is_empty()
                {
                    let unpack = |items: &'a [String]| {
                        items
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|[label, digest]| (label, digest))
                            .collect::<BTreeMap<_, _>>()
                    };
                    let (a, b) = (unpack(a), unpack(b));
                    let mut partial = false;
                    for k in a.keys().chain(b.keys()).copied().collect::<BTreeSet<_>>() {
                        if k == "[truncated]" {
                            partial = true;
                        } else if a.get(k) != b.get(k) {
                            changes.push(k.clone());
                        }
                    }
                    if old.key != new.key && changes.is_empty() {
                        changes.push("other or redacted input".into());
                        partial = true;
                    }
                    status = if partial {
                        "partial inputs"
                    } else {
                        "compared"
                    };
                }
                // Do not blame an unrelated resource for an earlier bypass or an
                // unrelated goal just because it happened to exist at that point.
                if let (Some(a), Some(b)) = (&old.resources, &new.resources) {
                    for path in [
                        "META-INF/MANIFEST.MF",
                        "git.properties",
                        "META-INF/build-info.properties",
                    ] {
                        let (Some(x), Some(y)) = (a.get(path), b.get(path)) else {
                            continue;
                        };
                        if !new.modified.iter().any(|p| p == path)
                            && !changes.iter().any(|c| c.contains("target/classes"))
                        {
                            continue;
                        }
                        if x == "unknown" || y == "unknown" {
                            status = "partial inputs";
                        } else if x != y {
                            let mut writers = after.goals.iter().filter(|other| {
                                other.module_path == new.module_path
                                    && other.module == new.module
                                    && other.modified.iter().any(|p| p == path)
                                    && other.resources.as_ref().and_then(|r| r.get(path)) == Some(y)
                            });
                            let writer = match (writers.next(), writers.next()) {
                                (Some(writer), None) => format!("observed during {}", writer.goal),
                                _ => "writer unknown".to_string(),
                            };
                            changes.push(format!("generated {path} ({writer})"));
                        }
                    }
                }
                status
            }
            _ => "ambiguous",
        };
        let advice = if changes
            .iter()
            .any(|s| s.starts_with("generated META-INF/MANIFEST.MF"))
        {
            Some(
                "Compare generated manifest headers. Check if the producer merges a previous manifest before changing cache rules.",
            )
        } else if changes
            .iter()
            .any(|s| s.starts_with("generated git.properties"))
        {
            Some(
                "Check Git revision and dirty status. Tests can read this resource even if the bytecode is identical.",
            )
        } else if changes.iter().any(|s| s.starts_with("generated ")) {
            Some(
                "Compare generated resources across repeated builds before changing the cache policy.",
            )
        } else if changes.iter().any(|s| s == "classpath")
            && !changes.iter().any(|s| s.starts_with("classpath > "))
        {
            Some(
                "Check classpath order and whether reactor dependencies resolved to class directories or JARs.",
            )
        } else if right.len() == 1 {
            g.outcome.advice(&g.goal, &g.reason)
        } else {
            None
        };
        rows.push(Difference {
            module: &g.module,
            module_path: g.module_path.as_deref(),
            plugin: g.plugin.as_deref(),
            goal: &g.goal,
            execution: &g.execution,
            status,
            before: previous.map(|g| g.outcome),
            after: current.map(|g| g.outcome),
            before_duration_ns: previous.map(|g| g.duration_ns),
            duration_ns: current.map_or(0, |g| g.duration_ns),
            changes,
            advice,
        });
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.duration_ns));
    rows
}

pub fn compare(before: &Path, after: &Path, json: bool) -> Result<()> {
    let (a, b) = (load(before)?, load(after)?);
    let rows = differences(&a, &b);
    let mut related = BTreeMap::<_, Vec<_>>::new();
    for row in &rows {
        for change in row.changes.iter().filter(|s| s.starts_with("generated ")) {
            related
                .entry(change)
                .or_default()
                .push(format!("{} {} ({})", row.module, row.goal, row.execution));
        }
    }
    related.retain(|_, goals| goals.len() > 1);
    if json {
        println!(
            "{}",
            serde_json::json!({"version":1,"before_failed":a.failed,"after_failed":b.failed,"related_observations":related,
            "before_elapsed_ns":a.elapsed_ns,"after_elapsed_ns":b.elapsed_ns,"goals":rows})
        );
    } else {
        println!("Before: {}\nAfter: {}\n{NOTE}", a.summary(), b.summary());
        for (change, goals) in related {
            println!("Related observations: {change}: {}", goals.join(", "));
        }
        for r in rows {
            if r.status == "compared" && r.changes.is_empty() && r.before == r.after {
                continue;
            }
            println!(
                "{:.3} s  {} {} ({})  {} -> {}  {}",
                seconds(r.duration_ns),
                r.module,
                r.goal,
                r.execution,
                r.before.map_or("-", Outcome::label),
                r.after.map_or("-", Outcome::label),
                r.status
            );
            if !r.changes.is_empty() {
                println!("  {}", r.changes.join(", "));
            }
            if let Some(advice) = r.advice {
                println!("  {advice}");
            }
        }
    }
    Ok(())
}

/// Summarize the slowest cache bypasses without dumping the full report or settings.
pub fn diagnose(path: &Path) -> Result<()> {
    let report = load(path)?;
    for goal in report
        .goals
        .iter()
        .filter(|g| matches!(g.outcome, Outcome::Unsaved | Outcome::Bypass))
        .take(5)
    {
        println!(
            "Last analysis: {} {} ({}): {}",
            goal.module,
            goal.goal,
            goal.outcome.label(),
            goal.reason
        );
    }
    Ok(())
}

pub fn analyze(path: &Path, html: Option<&Path>) -> Result<()> {
    let report = load(path)?;
    println!("{}\n{}\n{NOTE}\n", report.summary(), report.breakdown());
    println!("Cache opportunities\n{}\n{REVIEW_NOTE}", report.estimate());
    for row in report.opportunities() {
        println!("{row}");
    }
    println!("\nGoals by duration, slowest first");
    for g in &report.goals {
        println!(
            "{:8.3} s  {:11} {} {} ({})  {}",
            seconds(g.duration_ns),
            g.outcome.label(),
            g.module,
            g.goal,
            g.execution,
            g.reason
        );
    }
    if let Some(output) = html {
        ensure!(
            output.extension().is_some_and(|ext| ext == "html"),
            "use an .html output path"
        );
        fs::write(output, report.html())
            .with_context(|| format!("cannot write {}", output.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_selected_reports_not_the_last_store_reason() {
        let mut old: Report = serde_json::from_str(r#"{"version":1,"elapsed_ns":8,"failed":false,"goals":[
            {"module":"a","goal":"surefire:test","execution":"x","outcome":"hit","reason":"restored","duration_ns":3,"stored_execution_ns":0,
             "inputs":["classpath > target/classes","old"],"resources":{"git.properties":"old"}},
            {"module":"a","goal":"legacy","execution":"y","outcome":"disabled","reason":"off","duration_ns":2,"stored_execution_ns":0}]}"#).unwrap();
        let mut new: Report = serde_json::from_str(r#"{"version":1,"elapsed_ns":9,"failed":false,"goals":[
            {"module":"a","goal":"git-commit-id:revision","execution":"default","outcome":"unsupported","reason":"uncached","duration_ns":1,"stored_execution_ns":0,
             "resources":{"git.properties":"new"},"modified":["git.properties"]},
            {"module":"a","goal":"legacy","execution":"y","outcome":"disabled","reason":"off","duration_ns":2,"stored_execution_ns":0},
            {"module":"a","goal":"surefire:test","execution":"x","outcome":"miss","reason":"first build","duration_ns":5,"stored_execution_ns":4,
             "inputs":["classpath > target/classes","new"],"resources":{"git.properties":"new"}}]}"#).unwrap();
        old.prepare().unwrap();
        new.prepare().unwrap();
        let d = differences(&old, &new);
        assert_eq!(
            d[0].changes,
            [
                "classpath > target/classes",
                "generated git.properties (observed during git-commit-id:revision)"
            ]
        );
        assert_eq!(d[1].status, "inputs unknown");
        assert_eq!(d[2].status, "added");
        let duplicate = new.goals.pop().unwrap();
        new.goals.push(Goal {
            goal: "legacy".into(),
            execution: "y".into(),
            ..duplicate
        });
        assert!(
            differences(&old, &new)
                .iter()
                .any(|g| g.status == "ambiguous")
        );
    }

    #[test]
    fn separates_stored_execution_from_overhead_and_restores() {
        let mut report: Report = serde_json::from_str(r#"{"version":1,"failed":true,"elapsed_ns":2000000000,"goals":[
            {"module":"a","goal":"jar:jar","execution":"x","outcome":"hit","reason":"restore","duration_ns":900000000,"stored_execution_ns":0},
            {"module":"b","goal":"surefire:test","execution":"y","outcome":"miss","reason":"<new> & changed","duration_ns":1800000000,"stored_execution_ns":1200000000}
        ]}"#).unwrap();
        report.prepare().unwrap();
        let page = report.html();
        assert!(page.contains("Build failed · 2.00 s elapsed · 2 goals · 1.20 s stored work"));
        assert!(page.contains("hit: 1 (0.90 s) · miss: 1 (1.80 s)"));
        assert!(page.find("surefire:test").unwrap() < page.find("jar:jar").unwrap());
        assert!(page.contains("&lt;new&gt; &amp; changed"));
        assert!(page.contains("No hits with original execution timings"));
        report.goals[1].original_execution_ns = Some(400_000_000);
        assert!(report.estimate().contains("added: 0.50 s"));
        report.goals[1].original_execution_ns = Some(2_000_000_000);
        assert!(report.html().contains("saved: 1.10 s (1 of 1 hits timed)"));
        report.goals[0].outcome = Outcome::Hit;
        assert!(report.prepare().is_err());
    }
}
