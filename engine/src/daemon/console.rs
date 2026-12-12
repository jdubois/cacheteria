use super::{clean, log_path};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 5 << 20;
const SHOWN_GROUPS: usize = 3;

#[derive(Default)]
pub(super) struct Build {
    number: u64,
    project: String,
    clients: usize,
    pub hits: u64,
    pub hit_time: Duration,
    misses: u64,
    pub saves: u64,
    errors: u64,
    reasons: BTreeMap<(String, String), u64>,
}

fn count(n: u64, noun: &str) -> String {
    let suffix = match (n, noun) {
        (1, _) => "",
        (_, "miss") => "es",
        _ => "s",
    };
    format!("{n} {noun}{suffix}")
}

fn label(text: &str) -> String {
    let mut chars = text.chars();
    let mut short = clean(&chars.by_ref().take(32).collect::<String>());
    if chars.next().is_some() {
        short.push_str("...");
    }
    short
}

impl Build {
    fn name(&self) -> String {
        format!("build #{} {}", self.number, self.project)
    }

    pub fn miss(&mut self, action: &str, resp: &Value) {
        self.misses += 1;
        let module = action.split(':').nth(1).unwrap_or(action);
        // A component and all its changed entries describe just one miss.
        let components: BTreeSet<_> = resp["changed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.split(" > ").next().unwrap_or(s))
            .collect();
        let reason = if resp["first"] == true {
            "first build".to_string()
        } else if components.is_empty() {
            "no changed component".to_string()
        } else {
            let names = components.into_iter().collect::<Vec<_>>().join(" + ");
            format!("{names} changed")
        };
        *self
            .reasons
            .entry((reason, module.to_string()))
            .or_default() += 1;
    }

    fn summary(&self) -> String {
        let steps = self.hits + self.misses;
        let rate = (100 * self.hits)
            .checked_div(steps)
            .map(|p| format!(" ({p}%)"))
            .unwrap_or_default();
        let mut line = format!(
            "{} | {} | {}{rate}, {}, {} | {}ms on hits | {}",
            self.name(),
            count(steps, "step"),
            count(self.hits, "hit"),
            count(self.misses, "miss"),
            count(self.saves, "save"),
            self.hit_time.as_millis(),
            count(self.errors, "error")
        );
        if !self.reasons.is_empty() {
            let mut groups: Vec<_> = self.reasons.iter().collect();
            groups.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
            let mut shown = Vec::new();
            let mut previous = None;
            for ((reason, module), count) in groups.iter().take(SHOWN_GROUPS) {
                let module = format!("{} ({count})", label(module));
                if previous == Some(reason) {
                    shown.push(module);
                } else {
                    shown.push(format!("{} in {module}", label(reason)));
                }
                previous = Some(reason);
            }
            if groups.len() > SHOWN_GROUPS {
                let remaining: u64 = groups[SHOWN_GROUPS..].iter().map(|(_, n)| **n).sum();
                shown.push(format!("+{remaining} more"));
            }
            line.push_str(&format!("\n           misses: {}", shown.join(", ")));
        }
        line
    }
}

// One lock protects the live row, permanent lines and build membership, never engine work.
pub(super) struct Console {
    pub builds: BTreeMap<String, Build>,
    next: u64,
    pub live: bool,
    frame: String,
    log: Option<PathBuf>,
}

impl Console {
    pub fn new(root: &Path, verbose: bool, detached: bool) -> Self {
        Self {
            builds: BTreeMap::new(),
            next: 0,
            live: !verbose
                && !detached
                && io::stdout().is_terminal()
                && std::env::var_os("TERM").is_none_or(|term| term != "dumb"),
            frame: String::new(),
            log: detached.then(|| log_path(root)),
        }
    }

    pub fn join(&mut self, key: &str, project: &str) {
        let build = self.builds.entry(key.to_string()).or_insert_with(|| {
            self.next += 1;
            Build {
                number: self.next,
                ..Build::default()
            }
        });
        build.clients += 1;
        build.project = label(project);
    }

    pub fn leave(&mut self, key: &str) {
        let build = self.builds.get_mut(key).unwrap();
        build.clients -= 1;
        if build.clients == 0 {
            let build = self.builds.remove(key).unwrap();
            self.emit(&build.summary());
        }
    }

    pub fn error(&mut self, key: Option<&str>, message: &str) {
        if let Some(build) = key.and_then(|k| self.builds.get_mut(k)) {
            build.errors += 1;
            let name = build.name();
            self.emit(&format!("{name} ERROR {message}"));
        } else {
            self.emit(&format!("ERROR {message}"));
        }
    }

    fn progress(&self, width: usize) -> String {
        let title = if self.builds.len() == 1 {
            self.builds.values().next().unwrap().name()
        } else {
            format!("{} builds", self.builds.len())
        };
        let hits: u64 = self.builds.values().map(|b| b.hits).sum();
        let misses: u64 = self.builds.values().map(|b| b.misses).sum();
        let clients: usize = self.builds.values().map(|b| b.clients).sum();
        let stats = format!("{}, {}", count(hits, "hit"), count(misses, "miss"));
        let mut text = format!(
            "> {title} | {} | {stats} | {}",
            count(hits + misses, "step"),
            count(clients as u64, "client")
        );
        if text.len() >= width {
            text = format!("> {title} | {stats}");
        }
        if text.len() >= width {
            text = format!("> {stats}");
        }
        // UTF-8 byte length conservatively bounds display width. Avoid the wrap column.
        text.truncate(text.floor_char_boundary(width.saturating_sub(1)));
        text
    }

    pub fn refresh(&mut self) {
        if !self.live || self.builds.is_empty() {
            return;
        }
        let mut out = io::stdout().lock();
        let width = rustix::termios::tcgetwinsize(&out)
            .map(|size| usize::from(size.ws_col))
            .unwrap_or(0);
        let next = self.progress(if width == 0 { 80 } else { width });
        if self.frame != next {
            // Skip transient frames rather than stall Maven behind a paused terminal.
            let mut fds = [PollFd::new(&out, PollFlags::OUT)];
            if poll(&mut fds, Some(&Timespec::default())).is_err()
                || !fds[0].revents().contains(PollFlags::OUT)
            {
                return;
            }
            let _ = write!(out, "\r\x1b[2K{next}").and_then(|_| out.flush());
            self.frame = next;
        }
    }

    pub fn emit(&mut self, message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            % 86400;
        let line = format!(
            "{:02}:{:02}:{:02}Z {message}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        );
        let mut out = io::stdout().lock();
        if let Some(path) = &self.log
            && let Err(e) = rotate(path, line.len() as u64 + 1)
        {
            eprintln!("ERROR rotating {}: {e}", path.display());
        }
        if !self.frame.is_empty() {
            let _ = write!(out, "\r\x1b[2K");
            self.frame.clear();
        }
        let _ = writeln!(out, "{line}");
    }
}

fn rotate(path: &Path, bytes: u64) -> io::Result<()> {
    if fs::metadata(path)?.len() + bytes > MAX_LOG_BYTES {
        fs::rename(path, path.with_extension("log.1"))?;
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        // Renaming alone leaves the inherited descriptors writing into the backup.
        rustix::stdio::dup2_stdout(&file)?;
        rustix::stdio::dup2_stderr(&file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_collapses_overlapping_builds_and_fits_narrow_terminals() {
        let mut console = Console::new(Path::new("."), false, false);
        console.join("a", "demo");
        console.join("a", "demo");
        console.builds.get_mut("a").unwrap().hits = 9;
        assert_eq!(
            console.progress(80),
            "> build #1 demo | 9 steps | 9 hits, 0 misses | 2 clients"
        );
        console.join("b", "demo");
        console.builds.get_mut("b").unwrap().misses = 1;
        assert_eq!(
            console.progress(80),
            "> 2 builds | 10 steps | 9 hits, 1 miss | 3 clients"
        );
        assert_eq!(console.progress(24), "> 9 hits, 1 miss");
        assert!(console.progress(10).len() < 10);
    }
}
