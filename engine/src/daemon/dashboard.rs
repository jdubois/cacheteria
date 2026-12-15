//! Neither dashboard listener shares a lock or transport with cache operations.
use super::run_dir;
use crate::analysis::Outcome;
use crate::pool::{purge_worktree, valid_worktree_id};
use crate::store::Store;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::num::NonZeroU16;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod inventory;

const BUILDS: usize = 50;
const GOALS: usize = 2000;

pub(super) struct Dashboard {
    pub url: String,
    pub docker_port: Option<NonZeroU16>,
    socket: PathBuf,
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

#[derive(Deserialize)]
struct Project {
    project: String,
    worktree: String,
    checkout: Option<String>,
    settings: Option<Settings>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Opening {
    Build(Project),
    Claim { claim: String },
}

#[derive(Clone, Serialize)]
struct Pending {
    id: u64,
    overrides: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Apply(Vec<String>),
    Cancel(u64),
}

fn valid_overrides(flags: &[String]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    !flags.is_empty()
        && flags.iter().all(|flag| {
            let Some((key, value)) = flag.split_once('=') else {
                return false;
            };
            seen.insert(key)
                && match key {
                    "enabled" | "tests" | "checks" | "analyze" | "repo" | "daemon" | "extended"
                    | "failsafe" => matches!(value, "true" | "false"),
                    "testcontainers" => matches!(value, "auto" | "strict" | "off"),
                    _ => false,
                }
        })
}

type Settings = BTreeMap<String, Setting>;

#[derive(Deserialize, Serialize, Clone)]
struct Setting {
    value: String,
    source: String,
}

#[derive(Deserialize, Serialize, Clone)]
struct Goal {
    id: u64,
    module: String,
    goal: String,
    execution: String,
    start_ns: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Settings>,
    #[serde(skip_deserializing)]
    duration_ns: Option<u64>,
    #[serde(skip_deserializing)]
    outcome: Option<Outcome>,
    #[serde(skip_deserializing)]
    reason: String,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    original_execution_ns: Option<u64>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    advice: Option<&'static str>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Event {
    Start(Goal),
    End {
        id: u64,
        duration_ns: u64,
        outcome: Outcome,
        reason: String,
        original_execution_ns: Option<u64>,
    },
    Finish {
        elapsed_ns: u64,
        failed: bool,
    },
}

#[derive(Serialize, Clone)]
struct Summary {
    id: u64,
    project: String,
    worktree: String,
    started_ms: u128,
    elapsed_ns: u128,
    state: &'static str,
    counts: BTreeMap<Outcome, usize>,
    total: usize,
}

struct Build {
    summary: Summary,
    checkout: Option<String>,
    settings: Option<Settings>,
    started: Instant,
    goals: BTreeMap<u64, Goal>,
}

#[derive(Default)]
struct History {
    next: u64,
    builds: VecDeque<Build>,
    live_settings: bool,
    revision: u64,
    pending: BTreeMap<String, Pending>,
}

#[derive(Serialize)]
struct Snapshot {
    builds: Vec<Summary>,
    selected: Option<u64>,
    settings: Option<Settings>,
    live_settings: bool,
    can_apply: bool,
    pending: Option<Pending>,
    goals: Option<Vec<Goal>>,
}

impl History {
    fn change(&mut self, id: u64, change: Change) -> bool {
        let Some(checkout) = self
            .builds
            .iter()
            .find(|b| b.summary.id == id)
            .and_then(|b| b.checkout.as_ref())
        else {
            return false;
        };
        match change {
            Change::Apply(overrides) if !self.pending.contains_key(checkout) => {
                self.revision += 1;
                self.pending.insert(
                    checkout.clone(),
                    Pending {
                        id: self.revision,
                        overrides,
                    },
                );
            }
            Change::Cancel(id) if self.pending.get(checkout).is_some_and(|p| p.id == id) => {
                self.pending.remove(checkout);
            }
            _ => return false,
        }
        true
    }

    fn begin(&mut self, project: Project) -> Result<u64> {
        if self.builds.len() == BUILDS {
            let oldest = self
                .builds
                .iter()
                .rposition(|b| b.summary.state != "running")
                .context("too many concurrent builds")?;
            // Never leave a queued change behind after its last visible checkout disappears.
            if let Some(checkout) = self.builds.remove(oldest).unwrap().checkout
                && !self
                    .builds
                    .iter()
                    .any(|b| b.checkout.as_ref() == Some(&checkout))
            {
                self.pending.remove(&checkout);
            }
        }
        self.next += 1;
        self.builds.push_front(Build {
            started: Instant::now(),
            checkout: project.checkout.filter(|key| {
                self.live_settings && key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
            }),
            settings: project.settings,
            goals: BTreeMap::new(),
            summary: Summary {
                id: self.next,
                project: project.project,
                worktree: project.worktree,
                started_ms: SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
                state: "running",
                elapsed_ns: 0,
                counts: BTreeMap::new(),
                total: 0,
            },
        });
        Ok(self.next)
    }

    fn update(&mut self, id: u64, event: Option<Event>) -> bool {
        let Some(b) = self.builds.iter_mut().find(|b| b.summary.id == id) else {
            return false;
        };
        match event {
            Some(Event::Start(goal)) => {
                b.summary.total += 1;
                b.goals.insert(goal.id, goal);
                if b.goals.len() > GOALS {
                    b.goals.pop_first();
                }
            }
            Some(Event::End {
                id,
                duration_ns,
                outcome,
                reason,
                original_execution_ns,
            }) => {
                *b.summary.counts.entry(outcome).or_default() += 1;
                if let Some(goal) = b.goals.get_mut(&id) {
                    goal.duration_ns = Some(duration_ns);
                    goal.original_execution_ns = original_execution_ns;
                    goal.advice = outcome.advice(&goal.goal, &reason);
                    goal.reason = reason;
                    goal.outcome = Some(outcome);
                }
            }
            Some(Event::Finish { elapsed_ns, failed }) => {
                b.summary.elapsed_ns = elapsed_ns.into();
                b.summary.state = if failed { "failed" } else { "passed" };
                return false;
            }
            None => {
                b.summary.elapsed_ns = b.started.elapsed().as_nanos();
                b.summary.state = "interrupted";
                return false;
            }
        }
        true
    }

    fn snapshot(&self, selected: u64, completed: Option<u64>) -> Snapshot {
        let builds = self
            .builds
            .iter()
            .map(|b| {
                let mut summary = b.summary.clone();
                if summary.state == "running" {
                    summary.elapsed_ns = b.started.elapsed().as_nanos();
                }
                summary
            })
            .collect();
        let current = self
            .builds
            .iter()
            .find(|b| b.summary.id == selected)
            .or_else(|| self.builds.iter().find(|b| b.summary.state == "running"))
            .or_else(|| self.builds.front());
        // Finished traces are immutable. Poll only summaries if the browser already has this one.
        let goals = current
            .filter(|b| b.summary.state == "running" || Some(b.summary.id) != completed)
            .map(|b| b.goals.values().cloned().collect());
        let checkout = current.and_then(|b| b.checkout.as_ref());
        Snapshot {
            builds,
            selected: current.map(|b| b.summary.id),
            settings: current.and_then(|b| b.settings.clone()),
            live_settings: self.live_settings,
            can_apply: checkout.is_some(),
            pending: checkout.and_then(|key| self.pending.get(key).cloned()),
            goals,
        }
    }
}

fn read_event<T: serde::de::DeserializeOwned>(input: &mut impl BufRead) -> Result<Option<T>> {
    let mut line = String::new();
    if input.take(16384).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    ensure!(
        line.ends_with('\n'),
        "incomplete or oversized dashboard event"
    );
    Ok(Some(serde_json::from_str(&line)?))
}

// A claim is a separate, short exchange before Maven configures its repository.
// The subsequent session event stream stays one-way, including all parallel workers.
fn observe(stream: UnixStream, history: &Mutex<History>) -> Result<()> {
    let mut input = BufReader::new(stream);
    let project = match read_event(&mut input)?.context("missing dashboard session")? {
        Opening::Build(project) => project,
        Opening::Claim { claim } => {
            let pending = history.lock().unwrap().pending.remove(&claim);
            let overrides = pending.map(|p| p.overrides).unwrap_or_default();
            writeln!(
                input.get_mut(),
                "{}",
                serde_json::json!({"overrides": overrides})
            )?;
            return Ok(());
        }
    };
    let id = history.lock().unwrap().begin(project)?;
    loop {
        match read_event(&mut input) {
            Ok(event) => {
                if !history.lock().unwrap().update(id, event) {
                    return Ok(());
                }
            }
            Err(e) => {
                history.lock().unwrap().update(id, None);
                return Err(e);
            }
        }
    }
}

pub(super) fn start(
    store: &Store,
    disabled: bool,
    live_settings: bool,
) -> Result<Option<Dashboard>> {
    let run = run_dir(&store.root);
    for name in ["live.sock", "edit.sock"] {
        match fs::remove_file(run.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if disabled {
        return Ok(None);
    }
    let mut random = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let token = format!("{:032x}", u128::from_be_bytes(random));
    let docker_port = std::env::var_os("CACHETERIA_DOCKER_DASHBOARD_PORT")
        .map(|value| {
            value
                .to_string_lossy()
                .parse::<NonZeroU16>()
                .context("CACHETERIA_DOCKER_DASHBOARD_PORT must be a port from 1 to 65535")
        })
        .transpose()?;
    let bind = match docker_port {
        Some(port) => (Ipv4Addr::UNSPECIFIED, port.get()),
        None => (Ipv4Addr::LOCALHOST, 0),
    };
    let http = TcpListener::bind(bind)?;
    // Docker forwards to the container interface, but the browser uses host loopback.
    let host = format!("127.0.0.1:{}", http.local_addr()?.port());
    // Socket discovery keeps read-only builds free of a synchronous round trip.
    let socket = run.join(if live_settings {
        "edit.sock"
    } else {
        "live.sock"
    });
    let events = UnixListener::bind(&socket)?;
    let dashboard = Dashboard {
        url: format!("http://{host}/#{token}"),
        docker_port,
        socket,
    };
    let history = Arc::new(Mutex::new(History {
        live_settings,
        ..History::default()
    }));
    let view = history.clone();
    let store = store.clone();
    thread::Builder::new()
        .name("dashboard-http".into())
        .spawn(move || {
            let mut scan = None;
            for stream in http.incoming() {
                match stream {
                    Ok(stream) => {
                        // A browser may cancel requests during navigation.
                        let _ = respond(stream, &host, &token, &view, &store, &mut scan);
                    }
                    Err(e) => eprintln!("cacheteria: dashboard accept failed: {e}"),
                }
            }
        })?;
    thread::Builder::new()
        .name("dashboard-events".into())
        .spawn(move || {
            for stream in events.incoming() {
                match stream {
                    Ok(stream) => {
                        let history = history.clone();
                        if let Err(e) = thread::Builder::new().spawn(move || {
                            if let Err(e) = observe(stream, &history) {
                                eprintln!("cacheteria: dashboard stream interrupted: {e}");
                            }
                        }) {
                            eprintln!("cacheteria: dashboard worker unavailable: {e}");
                        }
                    }
                    Err(e) => eprintln!("cacheteria: dashboard listener failed: {e}"),
                }
            }
        })?;
    Ok(Some(dashboard))
}

fn respond(
    mut stream: TcpStream,
    host: &str,
    token: &str,
    history: &Mutex<History>,
    store: &Store,
    scan: &mut Option<thread::JoinHandle<()>>,
) -> Result<()> {
    let timeout = Duration::from_secs(2);
    stream.set_write_timeout(Some(timeout))?;
    let deadline = Instant::now() + timeout;
    let mut buf = [0; 8192];
    let mut used = 0;
    loop {
        stream.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let n = stream.read(&mut buf[used..])?;
        if n == 0 {
            return Ok(());
        }
        used += n;
        if buf[..used].windows(4).any(|s| s == b"\r\n\r\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut req = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(offset) = req.parse(&buf[..used])? else {
        anyhow::bail!("incomplete request");
    };
    let header = |name: &str| {
        req.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value)
    };
    if req.method == Some("POST")
        && let Some(id) = req
            .path
            .and_then(|path| path.strip_prefix("/settings/"))
            .and_then(|id| id.parse::<u64>().ok())
    {
        if header("host") != Some(host.as_bytes())
            || header("origin") != Some(format!("http://{host}").as_bytes())
            || header("x-cacheteria") != Some(token.as_bytes())
            || !history.lock().unwrap().live_settings
        {
            return send(stream, "403 Forbidden", "text/plain", "Forbidden");
        }
        let length =
            header("content-length").and_then(|v| str::from_utf8(v).ok()?.parse::<usize>().ok());
        let Some(length @ 1..=512) = length.filter(|_| {
            header("content-type") == Some(b"application/json")
                && header("transfer-encoding").is_none()
        }) else {
            return send(
                stream,
                "400 Bad Request",
                "text/plain",
                "Expected a small JSON request",
            );
        };
        let mut body = [0; 512];
        let mut read = (used - offset).min(length);
        body[..read].copy_from_slice(&buf[offset..offset + read]);
        while read < length {
            stream.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
            let n = stream.read(&mut body[read..length])?;
            ensure!(n > 0, "incomplete settings request");
            read += n;
        }
        let change = match serde_json::from_slice(&body[..length]) {
            Ok(Change::Apply(flags)) if valid_overrides(&flags) => Change::Apply(flags),
            Ok(cancel @ Change::Cancel(_)) => cancel,
            _ => return send(stream, "400 Bad Request", "text/plain", "Invalid settings"),
        };
        return if history.lock().unwrap().change(id, change) {
            send(stream, "204 No Content", "text/plain", "")
        } else {
            send(
                stream,
                "409 Conflict",
                "text/plain",
                "Build or queued settings changed",
            )
        };
    }
    if req.method == Some("POST")
        && let Some(id) = req
            .path
            .and_then(|path| path.strip_prefix("/worktrees/"))
            .and_then(|path| path.strip_suffix("/purge"))
    {
        if header("host") != Some(host.as_bytes())
            || header("origin") != Some(format!("http://{host}").as_bytes())
            || header("x-cacheteria") != Some(token.as_bytes())
            || !history.lock().unwrap().live_settings
        {
            return send(stream, "403 Forbidden", "text/plain", "Forbidden");
        }
        if !valid_worktree_id(id)
            || header("content-length") != Some(b"0")
            || header("transfer-encoding").is_some()
        {
            return send(
                stream,
                "400 Bad Request",
                "text/plain",
                "Invalid purge request",
            );
        }
        let store = store.clone();
        let id = id.to_owned();
        thread::Builder::new()
            .name("dashboard-purge".into())
            .spawn(move || {
                if let Err(e) = match purge_worktree(&store.root, &id) {
                    Ok(true) => send(stream, "204 No Content", "text/plain", ""),
                    Ok(false) => send(
                        stream,
                        "409 Conflict",
                        "text/plain",
                        "Worktree has an active build",
                    ),
                    Err(e)
                        if e.downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        send(stream, "404 Not Found", "text/plain", "Worktree not found")
                    }
                    Err(e) => {
                        eprintln!("cacheteria: worktree purge failed: {e:#}");
                        send(
                            stream,
                            "500 Internal Server Error",
                            "text/plain",
                            "Worktree purge failed",
                        )
                    }
                } {
                    eprintln!("cacheteria: dashboard purge response failed: {e:#}");
                }
            })?;
        return Ok(());
    }
    let data;
    let (status, mime, body) = match req.path {
        _ if req.method != Some("GET") || header("host") != Some(host.as_bytes()) => {
            ("403 Forbidden", "text/plain", "Forbidden")
        }
        Some("/") => ("200 OK", "text/html", include_str!("dashboard.html")),
        Some("/cacheteria.svg") => (
            "200 OK",
            "image/svg+xml",
            include_str!("../../assets/cacheteria.svg"),
        ),
        Some("/cacheteria-dark.svg") => (
            "200 OK",
            "image/svg+xml",
            include_str!("../../assets/cacheteria-dark.svg"),
        ),
        Some("/dashboard.css") => ("200 OK", "text/css", include_str!("dashboard.css")),
        Some("/dashboard.js") => ("200 OK", "text/javascript", include_str!("dashboard.js")),
        _ if header("x-cacheteria") != Some(token.as_bytes()) => {
            ("404 Not Found", "text/plain", "Not found")
        }
        Some("/cache") => {
            // Only one disk walk at a time, off the listener so live traces stay responsive.
            if scan.as_ref().is_some_and(|worker| !worker.is_finished()) {
                return send(
                    stream,
                    "503 Service Unavailable",
                    "text/plain",
                    "Scan in progress",
                );
            }
            let store = store.clone();
            let writable = history.lock().unwrap().live_settings;
            *scan = Some(
                thread::Builder::new()
                    .name("dashboard-cache".into())
                    .spawn(move || match inventory::scan(&store, writable) {
                        Ok(body) => {
                            let _ = send(stream, "200 OK", "application/json", &body);
                        }
                        Err(e) => {
                            eprintln!("cacheteria: dashboard scan failed: {e:#}");
                            let _ = send(
                                stream,
                                "500 Internal Server Error",
                                "text/plain",
                                "Scan failed",
                            );
                        }
                    })?,
            );
            return Ok(());
        }
        Some(path) if let Some(key) = path.strip_prefix("/cache/") => {
            match inventory::outputs(store, key) {
                Ok(files) => {
                    data = files;
                    ("200 OK", "application/json", data.as_str())
                }
                Err(_) => ("404 Not Found", "text/plain", "Entry unavailable"),
            }
        }
        Some(path)
            if let Some(id) = path
                .strip_prefix("/builds/")
                .and_then(|s| s.parse::<u64>().ok()) =>
        {
            let completed =
                header("x-cacheteria-completed").and_then(|v| str::from_utf8(v).ok()?.parse().ok());
            let snapshot = history.lock().unwrap().snapshot(id, completed);
            data = serde_json::to_string(&snapshot)?;
            ("200 OK", "application/json", data.as_str())
        }
        _ => ("404 Not Found", "text/plain", "Not found"),
    };
    send(stream, status, mime, body)
}

fn send(mut stream: TcpStream, status: &str, mime: &str, body: &str) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {mime}; charset=utf-8\r\nContent-Length: {}\r\n\
        Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
        X-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\n\
        Content-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_history_preserves_active_builds_and_counts_of_evicted_goals() {
        let mut history = History::default();
        let project = || Project {
            project: "demo".into(),
            worktree: "main".into(),
            checkout: None,
            settings: None,
        };
        let active = history.begin(project()).unwrap();
        for _ in 0..BUILDS {
            let id = history.begin(project()).unwrap();
            history.update(id, None);
        }
        for id in 0..=GOALS as u64 {
            let start = serde_json::json!({"id":id,"module":"core","goal":"test","execution":"test","start_ns":id});
            history.update(active, Some(serde_json::from_value(start).unwrap()));
            history.update(
                active,
                Some(Event::End {
                    id,
                    duration_ns: 1,
                    outcome: Outcome::Hit,
                    reason: String::new(),
                    original_execution_ns: Some(50),
                }),
            );
        }
        let snapshot = history.snapshot(0, None);
        assert_eq!(snapshot.selected, Some(active));
        assert_eq!(snapshot.builds.len(), BUILDS);
        assert_eq!(
            snapshot.builds.last().unwrap().counts[&Outcome::Hit],
            GOALS + 1
        );
        let goals = snapshot.goals.unwrap();
        assert_eq!(goals.len(), GOALS);
        assert_eq!(goals[0].id, 1);
        history.update(active, None);
        assert!(history.snapshot(active, Some(active)).goals.is_none());
    }
}
