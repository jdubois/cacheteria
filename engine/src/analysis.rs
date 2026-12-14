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

#[derive(Deserialize)]
struct Goal {
    module: String,
    goal: String,
    execution: String,
    outcome: String,
    reason: String,
    duration_ns: u64,
    stored_execution_ns: u64,
    #[serde(default)]
    containers: Vec<ContainerTiming>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ContainerTiming {
    database: String,
    outcome: String,
    startup_ns: u64,
    lookup_ns: u64,
    migration_ns: u64,
    save_ns: u64,
    restore_ns: u64,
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

impl Report {
    fn prepare(&mut self) -> Result<()> {
        ensure!(
            self.version == 1,
            "unsupported analysis version {}",
            self.version
        );
        for g in &mut self.goals {
            ensure!(
                matches!(
                    g.outcome.as_str(),
                    "hit" | "miss" | "bypass" | "disabled" | "unsupported" | "failed" | "unsaved"
                ) && g.stored_execution_ns <= g.duration_ns
                    && (g.outcome == "miss" || g.stored_execution_ns == 0),
                "invalid goal in analysis"
            );
            for timing in &g.containers {
                write!(g.reason, "; {} fixture {} (start {:.3}s, lookup {:.3}s, migrate {:.3}s, save {:.3}s, restore {:.3}s)",
                    timing.database, timing.outcome, seconds(timing.startup_ns), seconds(timing.lookup_ns),
                    seconds(timing.migration_ns), seconds(timing.save_ns), seconds(timing.restore_ns)).unwrap();
            }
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
            let (count, duration) = totals.entry(g.outcome.as_str()).or_insert((0, 0.0));
            *count += 1;
            *duration += seconds(g.duration_ns);
        }
        totals
            .into_iter()
            .map(|(name, (count, duration))| format!("{name}: {count} ({duration:.2} s)"))
            .collect::<Vec<_>>()
            .join(" · ")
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
<table><caption>Goals by duration, slowest first</caption>
<thead><tr><th>Time</th><th>Module and goal</th><th>Outcome</th><th>Why</th></tr></thead><tbody>"#,
            include_str!("../assets/cacheteria.svg"),
            self.summary(),
            self.breakdown()
        );
        for g in &self.goals {
            write!(page, r#"<tr><td>{:.3} s</td><td>{} · {}<small>{}</small></td><td class="{}">{}</td><td>{}</td></tr>"#,
                seconds(g.duration_ns), escape(&g.module), escape(&g.goal), escape(&g.execution),
                g.outcome, g.outcome, escape(&g.reason)).unwrap();
        }
        page.push_str("</tbody></table></html>\n");
        page
    }
}

pub fn analyze(path: &Path, html: Option<&Path>) -> Result<()> {
    let data = fs::read(path).with_context(|| format!(
        "cannot read {}; record a build with mvn -Dcacheteria.analyze=true and the extension enabled", path.display()
    ))?;
    let mut report: Report =
        serde_json::from_slice(&data).context("invalid Cacheteria analysis JSON")?;
    report.prepare()?;
    println!("{}\n{}\n{NOTE}\n", report.summary(), report.breakdown());
    for g in &report.goals {
        println!(
            "{:8.3} s  {:11} {} {} ({})  {}",
            seconds(g.duration_ns),
            g.outcome,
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
            {"module":"b","goal":"surefire:test","execution":"y","outcome":"miss","reason":"<new> & changed","duration_ns":1800000000,"stored_execution_ns":1200000000,
             "containers":[{"database":"PostgreSQL","outcome":"hit","startup_ns":300000000,"lookup_ns":1000,"migration_ns":0,"save_ns":0,"restore_ns":200000000}]}
        ]}"#).unwrap();
        report.prepare().unwrap();
        let page = report.html();
        assert!(page.contains("Build failed · 2.00 s elapsed · 2 goals · 1.20 s stored work"));
        assert!(page.contains("hit: 1 (0.90 s) · miss: 1 (1.80 s)"));
        assert!(page.find("surefire:test").unwrap() < page.find("jar:jar").unwrap());
        assert!(page.contains("&lt;new&gt; &amp; changed"));
        assert!(page.contains("PostgreSQL fixture hit"));
        assert!(page.contains("restore 0.200s"));
        report.goals[0].outcome = "hit".into();
        assert!(report.prepare().is_err());
    }
}
