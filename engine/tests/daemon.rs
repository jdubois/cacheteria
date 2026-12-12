#![cfg(unix)]

use cacheteria::daemon::{request, socket_path};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_cacheteria");
const ID: &str = "g:a:compiler:compile:default";

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--dir")
        .arg(dir)
        .args(args)
        .output()
        .unwrap()
}

/// A foreground `start` process whose console lines can be awaited.
struct Foreground {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Foreground {
    fn start(dir: &Path, extra: &[&str]) -> Self {
        let mut child = Command::new(BIN)
            .arg("--dir")
            .arg(dir)
            .arg("start")
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut fg = Foreground {
            child,
            lines,
            seen: vec![],
        };
        fg.wait_for("listening on");
        fg
    }

    fn wait_for(&mut self, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(needle) => {
                    self.seen.push(line.clone());
                    return line;
                }
                Ok(line) => self.seen.push(line),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    panic!(
                        "no console line containing {needle:?}; saw {:#?}",
                        self.seen
                    )
                }
            }
        }
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client {
    out: UnixStream,
    input: BufReader<UnixStream>,
}

impl Client {
    fn connect(dir: &Path) -> Self {
        let out = UnixStream::connect(socket_path(dir)).unwrap();
        let input = BufReader::new(out.try_clone().unwrap());
        Client { out, input }
    }

    fn call(&mut self, req: Value) -> Value {
        writeln!(self.out, "{req}").unwrap();
        let mut line = String::new();
        self.input.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// Simulates one mojo execution: lookup, then snapshot + save on a miss.
    fn build(&mut self, base: &Path, output: &str) -> Value {
        let lookup = self.call(json!({"op":"lookup","id":ID,"base":base,"components":[
            {"kind":"text","name":"config","value":"release=21"},
            {"kind":"files","name":"sources","paths":[base.join("src")]}]}));
        if lookup["hit"] == true {
            return lookup;
        }
        let snap = self.call(json!({"op":"snapshot","dirs":[base.join("target/classes")]}));
        fs::create_dir_all(base.join("target/classes")).unwrap();
        fs::write(base.join("target/classes/A.class"), output).unwrap();
        let saved = self.call(
            json!({"op":"save","id":ID,"key":lookup["key"],"base":base,"snapshot":snap["snapshot"]}),
        );
        assert_eq!(saved["stored"], 1, "{saved}");
        lookup
    }
}

fn worktree() -> tempfile::TempDir {
    let wt = tempfile::tempdir().unwrap();
    fs::create_dir_all(wt.path().join("src")).unwrap();
    fs::write(wt.path().join("src/A.java"), "class A {}").unwrap();
    wt
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn foreground_prints_live_events_and_serves_clients() {
    let cache = tempfile::tempdir().unwrap();
    let (wt1, wt2) = (worktree(), worktree());
    let mut fg = Foreground::start(cache.path(), &["--status-interval", "1"]);

    let mut client = Client::connect(cache.path());
    fg.wait_for("client #1 connected (1 active)");
    assert_eq!(client.build(wt1.path(), "bytecode")["hit"], false);
    fg.wait_for("#1 MISS g:a:compiler:compile:default");
    assert!(fg.wait_for("#1 SAVE").contains("1 files stored"));

    // A second checkout of the same sources hits and gets the stored output.
    assert_eq!(client.build(wt2.path(), "unused")["hit"], true);
    assert!(fg.wait_for("#1 HIT").contains("1 files restored"));
    assert_eq!(
        fs::read_to_string(wt2.path().join("target/classes/A.class")).unwrap(),
        "bytecode"
    );

    let line = fg.wait_for("status:");
    assert!(line.contains("1 hits, 1 misses (50% hit rate)"), "{line}");

    let status = cli(cache.path(), &["status"]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(status.status.success(), "{text}");
    assert!(text.contains("1 hits, 1 misses, 1 saves"), "{text}");

    drop(client);
    fg.wait_for("client #1 disconnected");
}

#[test]
fn only_one_instance_per_store() {
    let cache = tempfile::tempdir().unwrap();
    let fg = Foreground::start(cache.path(), &[]);
    let pid = fg.child.id().to_string();

    let second = cli(cache.path(), &["start"]);
    assert!(!second.status.success());
    let err = String::from_utf8_lossy(&second.stderr);
    assert!(
        err.contains("already running") && err.contains(&pid),
        "{err}"
    );

    // The detached variant is idempotent and reports the running instance.
    let detached = cli(cache.path(), &["start", "--daemon"]);
    assert!(detached.status.success());
    assert!(String::from_utf8_lossy(&detached.stdout).contains(&format!("pid {pid}")));

    let refused = cli(cache.path(), &["clear"]);
    assert!(!refused.status.success());
    assert!(cache.path().join("cas").exists());

    // Another store is independent.
    let other = tempfile::tempdir().unwrap();
    let _other = Foreground::start(other.path(), &[]);

    let run = cache.path().join("run");
    assert_eq!(
        fs::metadata(&run).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn concurrent_clients_share_one_store() {
    let cache = tempfile::tempdir().unwrap();
    let _fg = Foreground::start(cache.path(), &[]);
    let dir = cache.path().to_path_buf();
    let workers: Vec<_> = (0..4)
        .map(|i| {
            let dir = dir.clone();
            thread::spawn(move || {
                let wt = worktree();
                // Different sources per worker, so every worker saves its own entry.
                fs::write(wt.path().join("src/A.java"), format!("class A{i} {{}}")).unwrap();
                let mut c = Client::connect(&dir);
                assert_eq!(c.build(wt.path(), &format!("out{i}"))["hit"], false);
                assert_eq!(c.build(wt.path(), "unused")["hit"], true);
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    let st = request(cache.path(), &json!({"op":"status"})).unwrap();
    assert_eq!(
        (st["hits"].as_u64(), st["misses"].as_u64()),
        (Some(4), Some(4))
    );
}

#[test]
fn daemon_mode_runs_in_background_and_stops_after_clients_finish() {
    let cache = tempfile::tempdir().unwrap();
    let wt = worktree();
    let started = cli(cache.path(), &["start", "--daemon"]);
    assert!(started.status.success(), "{started:?}");
    assert!(String::from_utf8_lossy(&started.stdout).contains("started in the background"));

    let mut client = Client::connect(cache.path());
    assert_eq!(client.build(wt.path(), "bytecode")["hit"], false);

    // The instance drains: it refuses new clients but lets this build finish.
    let stop = cli(cache.path(), &["stop", "--wait-secs", "1"]);
    let text = String::from_utf8_lossy(&stop.stdout);
    assert!(text.contains("still waiting for 1 active client"), "{text}");
    assert!(UnixStream::connect(socket_path(cache.path())).is_err());
    assert_eq!(client.build(wt.path(), "unused")["hit"], true);

    drop(client);
    wait_until("the daemon to exit", || {
        !cacheteria::daemon::is_locked(cache.path())
    });
    let log = fs::read_to_string(cacheteria::daemon::log_path(cache.path())).unwrap();
    for expected in ["MISS", "SAVE", "HIT", "shutdown requested", "stopped."] {
        assert!(log.contains(expected), "{expected} missing from {log}");
    }
    assert_eq!(cli(cache.path(), &["status"]).status.code(), Some(1));

    // A stale socket from a crashed instance does not block a new one.
    fs::write(socket_path(cache.path()), "").unwrap();
    let again = cli(cache.path(), &["start", "--daemon"]);
    assert!(again.status.success(), "{again:?}");
    let stop = cli(cache.path(), &["stop"]);
    assert!(String::from_utf8_lossy(&stop.stdout).contains("cacheteria stopped"));
}
