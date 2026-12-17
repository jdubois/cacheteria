//! Long-lived, single-instance engine that Maven clients reach over a Unix domain socket.
//!
//! The socket, lock and log live in a private (0700) `run/` directory of the store, so only
//! the owning user can connect. An exclusive lock on `run/daemon.lock` enforces one instance
//! per store; the kernel releases it if the process dies, so a crash never leaves a stale lock.

mod console;
mod dashboard;

use crate::hash::SharedMemo;
use crate::server::Server;
use crate::store::Store;
use anyhow::{Context, Result, anyhow, bail};
use console::Console;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub fn run_dir(root: &Path) -> PathBuf {
    root.join("run")
}

pub fn socket_path(root: &Path) -> PathBuf {
    run_dir(root).join("daemon.sock")
}

pub fn lock_path(root: &Path) -> PathBuf {
    run_dir(root).join("daemon.lock")
}

pub fn log_path(root: &Path) -> PathBuf {
    run_dir(root).join("daemon.log")
}

fn private_run_dir(root: &Path) -> Result<PathBuf> {
    let dir = run_dir(root);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("restricting {}", dir.display()))?;
    Ok(dir)
}

/// Holds the per-store instance lock for as long as it lives.
pub struct Instance {
    _lock: File,
}

impl Instance {
    pub fn acquire(root: &Path) -> Result<Self> {
        private_run_dir(root)?;
        let path = lock_path(root);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let pid = fs::read_to_string(&path).unwrap_or_default();
                bail!(
                    "cacheteria is already running for {} (pid {}); stop it with `cacheteria stop`",
                    root.display(),
                    pid.trim()
                );
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        file.set_len(0)?;
        write!(file, "{}", std::process::id())?;
        Ok(Instance { _lock: file })
    }
}

/// True while some process holds the instance lock for this store.
pub fn is_locked(root: &Path) -> bool {
    match OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path(root))
    {
        Ok(f) => matches!(f.try_lock(), Err(TryLockError::WouldBlock)),
        Err(_) => false,
    }
}

/// Sends one JSON request to the running instance and returns its one-line response.
pub fn request(root: &Path, req: &Value) -> Result<Value> {
    let path = socket_path(root);
    let mut stream =
        UnixStream::connect(&path).with_context(|| format!("connecting to {}", path.display()))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{req}")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        bail!("instance closed the connection without answering");
    }
    Ok(serde_json::from_str(&line)?)
}

/// Starts a detached instance logging to `run/daemon.log`, and waits until it accepts clients.
pub fn spawn_detached(
    root: &Path,
    status_interval: u64,
    verbose: bool,
    no_dashboard: bool,
    live_settings: bool,
) -> Result<()> {
    if let Ok(st) = request(root, &json!({"op":"status"})) {
        println!("cacheteria is already running (pid {})", st["pid"]);
        print_dashboard(&st);
        return Ok(());
    }
    private_run_dir(root)?;
    let log = log_path(root);
    let out = OpenOptions::new().create(true).append(true).open(&log)?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--dir")
        .arg(root)
        .arg("start")
        .arg("--daemon-child")
        .args(no_dashboard.then_some("--no-dashboard"))
        .args((!no_dashboard && !live_settings).then_some("--no-live-settings"))
        .args(verbose.then_some("--verbose"))
        .arg("--status-interval")
        .arg(status_interval.to_string())
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        // Own process group: Ctrl-C in the launching terminal must not stop the daemon.
        .process_group(0)
        .spawn()
        .context("starting the daemon process")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            bail!("daemon exited early ({status}); see {}", log.display());
        }
        if let Ok(st) = request(root, &json!({"op":"status"})) {
            println!(
                "cacheteria started in the background (pid {}), log: {}",
                st["pid"],
                log.display()
            );
            print_dashboard(&st);
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("daemon did not become ready in 10s; see {}", log.display());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[derive(Default)]
struct Counters {
    clients_total: AtomicU64,
    clients_active: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    saves: AtomicU64,
    files_restored: AtomicU64,
    files_stored: AtomicU64,
    errors: AtomicU64,
}

impl Counters {
    /// Everything except the connection gauge, to detect activity between status lines.
    fn activity(&self) -> [u64; 8] {
        [
            self.clients_total.load(Relaxed),
            self.clients_active.load(Relaxed),
            self.hits.load(Relaxed),
            self.misses.load(Relaxed),
            self.saves.load(Relaxed),
            self.files_restored.load(Relaxed),
            self.files_stored.load(Relaxed),
            self.errors.load(Relaxed),
        ]
    }

    fn summary(&self) -> String {
        let (hits, misses) = (self.hits.load(Relaxed), self.misses.load(Relaxed));
        let rate = (100 * hits)
            .checked_div(hits + misses)
            .map(|r| format!(" ({r}% hit rate)"))
            .unwrap_or_default();
        format!(
            "{} clients | {hits} hits, {misses} misses{rate} | {} files restored, {} stored | {} errors",
            self.clients_active.load(Relaxed),
            self.files_restored.load(Relaxed),
            self.files_stored.load(Relaxed),
            self.errors.load(Relaxed),
        )
    }
}

struct Shared {
    root: PathBuf,
    dashboard: Option<dashboard::Dashboard>,
    started: Instant,
    counters: Counters,
    shutdown: AtomicBool,
    memo: Arc<SharedMemo>,
    verbose: bool,
    console: Mutex<Console>,
}

impl Shared {
    fn emit(&self, message: &str) {
        self.console.lock().unwrap().emit(message);
    }

    fn status(&self) -> Value {
        let c = &self.counters;
        json!({
            "running": true,
            "dashboard": self.dashboard.as_ref().map(|d| &d.url),
            "pid": std::process::id(),
            "version": env!("CARGO_PKG_VERSION"),
            "dir": self.root,
            "uptime_secs": self.started.elapsed().as_secs(),
            "clients": c.clients_active.load(Relaxed),
            "clients_total": c.clients_total.load(Relaxed),
            "hits": c.hits.load(Relaxed),
            "misses": c.misses.load(Relaxed),
            "saves": c.saves.load(Relaxed),
            "files_restored": c.files_restored.load(Relaxed),
            "files_stored": c.files_stored.load(Relaxed),
            "errors": c.errors.load(Relaxed),
        })
    }
}

/// Request fields come from clients; keep control characters out of the terminal.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

pub fn format_duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m{:02}s", secs / 3600, secs / 60 % 60, secs % 60),
    }
}

/// Runs in the foreground until a `shutdown` request (or the process is killed).
/// `status_interval` of zero disables the periodic status line.
pub fn run(
    root: PathBuf,
    status_interval: Duration,
    verbose: bool,
    detached: bool,
    no_dashboard: bool,
    live_settings: bool,
) -> Result<()> {
    let store = Store::open(root.clone())?.with_remote_env();
    let _instance = Instance::acquire(&root)?;
    let sock = socket_path(&root);
    match fs::remove_file(&sock) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing stale {}", sock.display())),
    }
    let listener = UnixListener::bind(&sock).with_context(|| {
        format!(
            "binding {} (a socket path is limited to about 100 bytes; use a shorter --dir)",
            sock.display()
        )
    })?;
    let console = Console::new(&root, verbose, detached);
    let live = console.live;
    let dashboard = dashboard::start(&store, no_dashboard, live_settings).unwrap_or_else(|e| {
        eprintln!("cacheteria: dashboard unavailable: {e:#}; continuing without it");
        None
    });
    let shared = Arc::new(Shared {
        root: root.clone(),
        dashboard,
        started: Instant::now(),
        counters: Counters::default(),
        shutdown: AtomicBool::new(false),
        memo: Arc::new(SharedMemo::default()),
        verbose,
        console: Mutex::new(console),
    });
    shared.emit(&format!(
        "cacheteria {} ready (pid {}), store {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        clean(&root.to_string_lossy())
    ));
    if !detached && let Some(dashboard) = &shared.dashboard {
        shared.emit(&format!("Dashboard: {}", dashboard.url));
        if let Some(port) = dashboard.docker_port {
            shared.emit(&format!(
                "Docker: this private link requires -p 127.0.0.1:{port}:{port} before the image name. Open the full link, including the # fragment."
            ));
            shared.emit(
                "This dashboard only shows builds connected to this engine. For Maven on your host, run Cacheteria there.",
            );
        }
    }
    if verbose {
        shared.emit(&format!("listening on {}", clean(&sock.to_string_lossy())));
    }

    if live || !status_interval.is_zero() {
        let shared = Arc::clone(&shared);
        thread::spawn(move || status_loop(&shared, status_interval));
    }

    for stream in listener.incoming() {
        if shared.shutdown.load(Acquire) {
            break;
        }
        match stream {
            Ok(stream) => {
                if shared.shutdown.load(Acquire) {
                    break;
                }
                let id = shared.counters.clients_total.fetch_add(1, Relaxed) + 1;
                shared.counters.clients_active.fetch_add(1, Relaxed);
                let (shared, store) = (Arc::clone(&shared), store.clone());
                thread::spawn(move || {
                    let started = Instant::now();
                    if verbose {
                        shared.emit(&format!(
                            "client #{id} connected ({} active)",
                            shared.counters.clients_active.load(Relaxed)
                        ));
                    }
                    let mut build = None;
                    let result = serve_client(stream, id, &shared, store, &mut build);
                    let mut console = shared.console.lock().unwrap();
                    if let Err(e) = result {
                        shared.counters.errors.fetch_add(1, Relaxed);
                        console.error(build.as_deref(), &format!("client #{id}: {e:#}"));
                    }
                    if let Some(key) = build {
                        console.leave(&key);
                    }
                    if verbose {
                        console.emit(&format!(
                            "client #{id} disconnected after {}",
                            format_duration(started.elapsed().as_secs())
                        ));
                    }
                    shared.counters.clients_active.fetch_sub(1, Relaxed);
                });
            }
            Err(e) => shared.emit(&format!("ERROR accept failed: {e}")),
        }
    }

    // Refuse new clients right away, but let running builds finish their work.
    let _ = fs::remove_file(&sock);
    let mut announced = false;
    loop {
        let active = shared.counters.clients_active.load(Relaxed);
        if active == 0 {
            break;
        }
        if !announced {
            shared.emit(&format!("stopping: waiting for {active} active client(s)"));
            announced = true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    shared.emit(&format!("stopped. {}", shared.counters.summary()));
    Ok(())
}

fn status_loop(shared: &Shared, interval: Duration) {
    let mut last = shared.counters.activity();
    let mut previous = Instant::now();
    while !shared.shutdown.load(Acquire) {
        thread::sleep(Duration::from_millis(125));
        shared.console.lock().unwrap().refresh();
        if interval.is_zero() || previous.elapsed() < interval {
            continue;
        }
        previous = Instant::now();
        let now = shared.counters.activity();
        if now != last {
            last = now;
            shared.emit(&format!(
                "status: up {} | {}",
                format_duration(shared.started.elapsed().as_secs()),
                shared.counters.summary()
            ));
        }
    }
}

fn serve_client(
    stream: UnixStream,
    id: u64,
    shared: &Shared,
    store: Store,
    build: &mut Option<String>,
) -> Result<()> {
    // Lookups and snapshots are scoped to this connection; non-racy file/jar digests are shared.
    let mut server = Server::with_shared_memo(store, Arc::clone(&shared.memo));
    let mut out = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let started = Instant::now();
        let resp = match req["op"].as_str() {
            Some("hello") => {
                let key = req["build"].as_str().filter(|k| !k.trim().is_empty());
                let project = req["project"].as_str().filter(|s| !s.trim().is_empty());
                let mut console = shared.console.lock().unwrap();
                if let (None, Some(key), Some(project)) = (build.as_ref(), key, project) {
                    let key = format!("build:{key}");
                    console.join(&key, project);
                    *build = Some(key);
                    json!({"ok":true})
                } else {
                    let message = "hello requires a new connection and non-empty build and project";
                    shared.counters.errors.fetch_add(1, Relaxed);
                    console.error(build.as_deref(), message);
                    json!({"error":message})
                }
            }
            Some("status") => shared.status(),
            Some("shutdown") => {
                shared.shutdown.store(true, Release);
                let others = shared
                    .counters
                    .clients_active
                    .load(Relaxed)
                    .saturating_sub(1);
                shared.emit(&format!("shutdown requested by client #{id}"));
                // Wake the accept loop so it notices the flag.
                let _ = UnixStream::connect(socket_path(&shared.root));
                json!({ "ok": true, "clients": others })
            }
            _ => {
                let resp = server.handle(&line);
                record(shared, id, build, &req, &resp, started.elapsed());
                resp
            }
        };
        writeln!(out, "{resp}")?;
        out.flush()?;
    }
    Ok(())
}

fn record(
    shared: &Shared,
    id: u64,
    build: &mut Option<String>,
    req: &Value,
    resp: &Value,
    took: Duration,
) {
    let c = &shared.counters;
    let op = req["op"].as_str().unwrap_or("?");
    let members = resp["results"].as_array().map_or(0, Vec::len);
    if resp["error"].is_null()
        && !matches!(
            op,
            "lookup" | "lookup_staged" | "verify_outputs" | "save" | "repo_promote"
        )
        && !(op == "lookup_module" && members > 0)
    {
        return;
    }
    let action = req["id"].as_str().unwrap_or("-");
    let mut console = shared.console.lock().unwrap();
    // Older clients have no build ID. Only cache work, never a status probe, starts a summary.
    if build.is_none()
        && matches!(
            op,
            "lookup" | "lookup_staged" | "lookup_module" | "verify_outputs" | "save"
        )
    {
        let key = format!("client:{id}");
        console.join(&key, &format!("client #{id}"));
        *build = Some(key);
    }
    let ms = took.as_secs_f64() * 1000.0;
    if let Some(err) = resp["error"].as_str() {
        c.errors.fetch_add(1, Relaxed);
        console.error(
            build.as_deref(),
            &format!("#{id} {} {}: {}", clean(op), clean(action), clean(err)),
        );
        return;
    }
    let key = || {
        resp["key"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(12)
            .collect::<String>()
    };
    let build = build.as_ref().and_then(|k| console.builds.get_mut(k));
    match op {
        "lookup" | "lookup_staged" | "lookup_module" | "verify_outputs"
            if resp["hit"] == true || members > 0 =>
        {
            let files = resp["files"].as_u64().unwrap_or(0);
            let hits = members.max(1) as u64;
            c.hits.fetch_add(hits, Relaxed);
            c.files_restored.fetch_add(files, Relaxed);
            if let Some(build) = build {
                build.hits += hits;
                build.hit_time += took;
            }
            if shared.verbose {
                let detail = match resp["verified"].as_u64() {
                    Some(count) => format!("{count} files verified in place"),
                    None => format!("{files} files restored"),
                };
                console.emit(&format!(
                    "#{id} HIT  {} key={} {detail} ({ms:.0}ms)",
                    clean(action),
                    key()
                ));
            }
        }
        "lookup" | "lookup_staged" | "verify_outputs" => {
            c.misses.fetch_add(1, Relaxed);
            if let Some(build) = build {
                build.miss(action, resp);
            }
            if shared.verbose {
                console.emit(&format!(
                    "#{id} MISS {} key={} {} ({ms:.0}ms)",
                    clean(action),
                    key(),
                    miss_detail(resp)
                ));
            }
        }
        "save" => {
            let files = resp["stored"].as_u64().unwrap_or(0);
            c.saves.fetch_add(1, Relaxed);
            c.files_stored.fetch_add(files, Relaxed);
            if let Some(build) = build {
                build.saves += 1;
            }
            if shared.verbose {
                console.emit(&format!(
                    "#{id} SAVE {} {files} files stored ({ms:.0}ms)",
                    clean(action)
                ));
            }
        }
        "repo_promote" => {
            let promoted = resp["promoted"].as_u64().unwrap_or(0);
            let conflicts = resp["conflicts"].as_u64().unwrap_or(0);
            if conflicts > 0 || (shared.verbose && promoted > 0) {
                console.emit(&format!(
                    "#{id} POOL promoted {promoted} release files ({conflicts} conflicts) ({ms:.0}ms)"
                ));
            }
        }
        _ => {}
    }
}

fn miss_detail(resp: &Value) -> String {
    if resp["first"] == true {
        return "first build".to_string();
    }
    let Some(changed) = resp["changed"].as_array().filter(|a| !a.is_empty()) else {
        return "no changed component".to_string();
    };
    let shown = changed
        .iter()
        .take(5)
        .filter_map(Value::as_str)
        .map(clean)
        .collect::<Vec<_>>()
        .join(", ");
    match changed.len().saturating_sub(5) {
        0 => format!("changed: {shown}"),
        more => format!("changed: {shown} (+{more} more)"),
    }
}

fn print_dashboard(status: &Value) {
    if let Some(url) = status["dashboard"].as_str() {
        println!("Dashboard: {url}");
    }
}

/// `cacheteria status`: prints the running instance's live counters.
pub fn print_status(root: &Path) -> Result<bool> {
    let st = match request(root, &json!({"op":"status"})) {
        Ok(st) => st,
        Err(_) => {
            println!("cacheteria is not running for {}", root.display());
            return Ok(false);
        }
    };
    let n = |k: &str| st[k].as_u64().unwrap_or(0);
    println!(
        "running:  pid {}\nstore:    {}\nuptime:   {}\nclients:  {} connected, {} served\ncache:    {} hits, {} misses, {} saves\nfiles:    {} restored, {} stored\nerrors:   {}",
        st["pid"],
        st["dir"].as_str().unwrap_or("?"),
        format_duration(n("uptime_secs")),
        n("clients"),
        n("clients_total"),
        n("hits"),
        n("misses"),
        n("saves"),
        n("files_restored"),
        n("files_stored"),
        n("errors"),
    );
    print_dashboard(&st);
    Ok(true)
}

/// `cacheteria stop`: asks the instance to stop and waits for it to release the store.
pub fn stop(root: &Path, wait: Duration) -> Result<()> {
    let resp = match request(root, &json!({"op":"shutdown"})) {
        Ok(r) => r,
        Err(_) => {
            println!("cacheteria is not running for {}", root.display());
            return Ok(());
        }
    };
    let waiting = resp["clients"].as_u64().unwrap_or(0);
    let deadline = Instant::now() + wait;
    while is_locked(root) {
        if Instant::now() > deadline {
            println!(
                "stop requested; still waiting for {waiting} active client(s), it exits when they finish"
            );
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    println!("cacheteria stopped");
    Ok(())
}

/// Used by destructive commands to avoid pulling the store out from under a running instance.
pub fn ensure_not_running(root: &Path, what: &str) -> Result<()> {
    if is_locked(root) {
        return Err(anyhow!(
            "cacheteria is running for {}; run `cacheteria stop` before `{what}`",
            root.display()
        ));
    }
    Ok(())
}
