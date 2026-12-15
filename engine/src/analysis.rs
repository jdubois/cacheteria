use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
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
