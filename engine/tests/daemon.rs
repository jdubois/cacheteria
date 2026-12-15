#![cfg(unix)]

use cacheteria::daemon::{request, socket_path};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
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
        fg.wait_for("ready (pid");
        if !extra.contains(&"--no-dashboard") {
            fg.wait_for("Dashboard: ");
        }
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

    fn join(&mut self, build: &str, project: &str) {
        assert_eq!(
            self.call(json!({"op":"hello","build":build,"project":project})),
            json!({"ok":true})
        );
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

fn get(host: &str, path: &str, key: &str) -> (String, String) {
    let mut http = TcpStream::connect(host).unwrap();
    write!(
        http,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nX-Cacheteria: {key}\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    http.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (headers.to_string(), body.to_string())
}

fn post_settings(host: &str, token: &str, origin: &str, id: u64, change: Value) -> u16 {
    let mut http = TcpStream::connect(host).unwrap();
    let body = change.to_string();
    // Send headers and body together: a read-only dashboard rejects the headers immediately.
    let request = format!(
        "POST /settings/{id} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\n\
         X-Cacheteria: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    http.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    http.read_to_string(&mut response).unwrap();
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn post_purge(host: &str, token: &str, origin: &str, id: &str) -> u16 {
    let mut http = TcpStream::connect(host).unwrap();
    write!(
        http,
        "POST /worktrees/{id}/purge HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\n\
         X-Cacheteria: {token}\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    http.read_to_string(&mut response).unwrap();
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn dashboard_and_cli_purge_only_selected_idle_worktree() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let _fg = Foreground::start(dir, &[]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let (host, token) = status["dashboard"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let checkout = worktree();
    let opened = cacheteria::pool::open_repo(dir, checkout.path()).unwrap();
    let id = opened.id.clone();
    fs::write(opened.overlay.join("private.jar"), "local").unwrap();
    let listed = cli(dir, &["worktrees"]);
    assert!(listed.status.success());
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&id));
    assert!(!cli(dir, &["purge-worktree", &id]).status.success());
    assert_eq!(post_purge(host, token, host, &id), 409);
    drop(opened);
    assert_eq!(post_purge(host, "wrong", host, &id), 403);
    assert_eq!(post_purge(host, token, "untrusted.invalid", &id), 403);
    assert_eq!(post_purge(host, token, host, "../m2"), 400);
    assert_eq!(post_purge(host, token, host, &id), 204);
    assert_eq!(post_purge(host, token, host, &id), 404);
    assert!(checkout.path().exists());
    let (_, body) = get(host, "/cache", token);
    let inventory: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(inventory["writable"], true);
    assert_eq!(inventory["overlays"], 0);

    let repo = cacheteria::pool::open_repo(dir, checkout.path()).unwrap();
    drop(repo);
    let purged = cli(dir, &["purge-worktree", &id]);
    assert!(purged.status.success(), "{purged:?}");
    assert!(cli(dir, &["worktrees"]).stdout.is_empty());
}

#[test]
fn read_only_dashboard_rejects_worktree_purge() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let _fg = Foreground::start(dir, &["--no-live-settings"]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let (host, token) = status["dashboard"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let checkout = worktree();
    let repo = cacheteria::pool::open_repo(dir, checkout.path()).unwrap();
    let id = repo.id.clone();
    let overlay = repo.overlay.clone();
    drop(repo);
    assert_eq!(post_purge(host, token, host, &id), 403);
    assert!(overlay.exists());
    let (_, body) = get(host, "/cache", token);
    let inventory: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(inventory["writable"], false);
}

#[test]
fn dashboard_lists_saved_outputs_without_counting_shared_blobs_twice_or_touching_entries() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let _fg = Foreground::start(dir, &[]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let (host, token) = status["dashboard"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    assert!(get(host, "/cache", "").0.contains("404"));
    let scan = || -> Value {
        let (headers, body) = get(host, "/cache", token);
        assert!(headers.contains("200 OK") && headers.contains("Cache-Control: no-store"));
        serde_json::from_str(&body).unwrap()
    };
    assert_eq!(scan()["entries"], json!([]));

    let mut client = Client::connect(dir);
    let a = worktree();
    let b = worktree();
    fs::write(b.path().join("src/A.java"), "class A { /* changed */ }").unwrap();
    let first = client.build(a.path(), "same");
    let second = client.build(b.path(), "same");
    assert_ne!(first["key"], second["key"]);
    let key = first["key"].as_str().unwrap();
    let manifest = dir.join(format!("ac/{}/{key}.json", &key[..2]));
    fs::File::open(&manifest)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let before = manifest.metadata().unwrap().modified().unwrap();
    fs::create_dir_all(dir.join("m2")).unwrap();
    fs::write(dir.join("m2/shared.jar"), "shared").unwrap();
    fs::create_dir_all(dir.join("worktrees/tree/m2")).unwrap();
    fs::write(dir.join("worktrees/tree/m2/local.jar"), "local").unwrap();
    fs::write(dir.join("ac/broken.json"), "{").unwrap();
    let data = scan();
    assert_eq!(data["skipped"], 1);
    assert_eq!(data["blobs"], 1);
    assert_eq!(data["pool_bytes"], 6);
    assert_eq!(data["overlays"], 1);
    assert_eq!(data["worktree_bytes"], 5);
    let store = cacheteria::store::Store::open(dir.into()).unwrap();
    assert_eq!(
        data["output_bytes"],
        cacheteria::store::dir_size(&dir.join("cas"))
    );
    assert_eq!(
        data["output_bytes"].as_u64().unwrap() + data["metadata_bytes"].as_u64().unwrap(),
        store.stats().unwrap().2
    );
    let entries = data["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.contains(&json!({"key":key, "id":ID, "files":1, "bytes":4})));
    let path = format!("/cache/{key}");
    assert!(get(host, &path, "").0.contains("404"));
    let files: Value = serde_json::from_str(&get(host, &path, token).1).unwrap();
    assert_eq!(files, json!([{"path":"target/classes/A.class","size":4}]));
    assert_eq!(manifest.metadata().unwrap().modified().unwrap(), before);
    fs::remove_file(manifest).unwrap();
    assert!(get(host, &path, token).0.contains("404"));
}

#[test]
fn dashboard_groups_shared_versions_and_keeps_private_files_with_their_checkout() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let _fg = Foreground::start(dir, &[]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let (host, token) = status["dashboard"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let pool = dir.join("m2/org/example/lib");
    for version in ["1", "2"] {
        fs::create_dir_all(pool.join(version)).unwrap();
        fs::write(pool.join(format!("{version}/lib-{version}.jar")), "shared").unwrap();
    }
    fs::write(pool.join("1/lib-1.pom"), "pom").unwrap();
    let checkout = worktree();
    let repo = cacheteria::pool::open_repo(dir, checkout.path()).unwrap();
    fs::create_dir_all(repo.overlay.join("org/example/lib/1")).unwrap();
    fs::write(repo.overlay.join("org/example/lib/1/lib-1.jar"), "local").unwrap();
    let other = dir.join("worktrees/other");
    fs::create_dir_all(other.join("m2")).unwrap();
    fs::write(other.join("meta.json"), "{").unwrap();
    std::os::unix::fs::symlink(&pool, other.join("m2/link")).unwrap();

    let (headers, body) = get(host, "/cache", token);
    assert!(headers.contains("200 OK"));
    assert!(!body.contains(checkout.path().to_str().unwrap()));
    let data: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(data["entries"], json!([]));
    assert_eq!(data["pool_bytes"], 15);
    let files = data["pool"]["org/example/lib/1"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.contains(&json!({"path":"lib-1.jar","size":6})));
    assert!(files.contains(&json!({"path":"lib-1.pom","size":3})));
    assert_eq!(
        data["pool"]["org/example/lib/2"],
        json!([{"path":"lib-2.jar","size":6}])
    );
    assert_eq!(data["overlays"], 2);
    let trees = data["worktrees"].as_object().unwrap();
    assert_eq!(trees.len(), 2);
    let tree = &trees[&repo.id];
    assert_eq!(
        tree["name"],
        checkout.path().file_name().unwrap().to_str().unwrap()
    );
    assert!(
        tree["files"]
            .as_array()
            .unwrap()
            .contains(&json!({"path":"m2/org/example/lib/1/lib-1.jar","size":5}))
    );
    assert_eq!(
        trees["other"],
        json!({"name":null,"files":[{"path":"meta.json","size":1}]})
    );
    assert_eq!(data["skipped"], 1);
}

#[test]
fn dashboard_tracks_overlapping_sessions_without_counting_cache_clients() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let fg = Foreground::start(dir, &["--no-live-settings"]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let url = status["dashboard"].as_str().unwrap();
    assert!(
        url.starts_with("http://127.0.0.1:") && fg.seen[1].ends_with(&format!(" Dashboard: {url}"))
    );
    let (host, key) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let page = get(host, "/", "").1;
    assert!(page.contains("Module timeline"));
    for path in ["/cacheteria.svg", "/cacheteria-dark.svg"] {
        assert!(page.contains(path));
        let (headers, logo) = get(host, path, "");
        assert!(headers.contains("200 OK"));
        assert!(headers.contains("Content-Type: image/svg+xml"));
        assert!(logo.starts_with("<svg"));
    }
    assert!(get(host, "/builds/0", "").0.contains("404"));
    let snapshot = || -> Value { serde_json::from_str(&get(host, "/builds/1", key).1).unwrap() };
    let open = |project: Value| {
        let mut stream = UnixStream::connect(dir.join("run/live.sock")).unwrap();
        writeln!(stream, "{project}").unwrap();
        stream
    };
    let settings = json!({"tests":{"value":"true","source":"Default"}});
    let mut a = open(json!({"project":"demo","worktree":"alpha","settings":settings}));
    writeln!(
        a,
        "{}",
        json!({"id":1,"start_ns":100,"module":"core","goal":"surefire:test","execution":"test",
            "settings":{"tests":{"value":"false","source":"POM / profile"}}})
    )
    .unwrap();
    wait_until("live goal", || {
        snapshot()["goals"][0]["goal"] == "surefire:test"
    });
    let b = open(json!({"project":"demo","worktree":"beta"}));
    wait_until("two worktrees", || {
        snapshot()["builds"][0]["worktree"] == "beta"
    });
    assert!(snapshot()["goals"][0]["outcome"].is_null());
    assert_eq!(snapshot()["settings"], settings);
    assert_eq!(snapshot()["live_settings"], false);
    assert_eq!(
        post_settings(host, key, host, 1, json!({"apply":["tests=false"]})),
        403
    );
    assert_eq!(
        snapshot()["goals"][0]["settings"]["tests"]["value"],
        "false"
    );
    let legacy: Value = serde_json::from_str(&get(host, "/builds/2", key).1).unwrap();
    assert!(legacy["settings"].is_null());
    drop(b);
    writeln!(
        a,
        "{}",
        json!({"id":2,"start_ns":200,"module":"lib","goal":"surefire:test","execution":"unit"})
    )
    .unwrap();
    writeln!(a, "{}", json!({"id":2,"duration_ns":300,"outcome":"unsaved","reason":"Testcontainers auto mode - 1 unexpected skip (demo.Suite#optional)"})).unwrap();
    writeln!(
        a,
        "{}",
        json!({"id":1,"duration_ns":800,"outcome":"failed","reason":"Maven execution failed"})
    )
    .unwrap();
    writeln!(a, "{}", json!({"elapsed_ns":1000,"failed":true})).unwrap();
    wait_until("distinct verdicts", || {
        let data = snapshot();
        data["builds"][0]["state"] == "interrupted" && data["builds"][1]["state"] == "failed"
    });
    assert_eq!(snapshot()["goals"][0]["duration_ns"], 800);
    let diagnostics = &snapshot()["goals"][1];
    assert!(
        diagnostics["reason"]
            .as_str()
            .unwrap()
            .contains("demo.Suite#optional")
    );
    assert!(
        diagnostics["advice"]
            .as_str()
            .unwrap()
            .contains("cacheteria.expectedSkips")
    );
    assert_eq!(snapshot()["goals"][0]["outcome"], "failed");
    assert_eq!(request(dir, &json!({"op":"status"})).unwrap()["hits"], 0);
}

#[test]
fn default_live_settings_are_validated_cancelable_and_claimed_once_per_checkout() {
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path();
    let _fg = Foreground::start(dir, &[]);
    let status = request(dir, &json!({"op":"status"})).unwrap();
    let (host, token) = status["dashboard"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let socket = dir.join("run/edit.sock");
    let snapshot = || -> Value { serde_json::from_str(&get(host, "/builds/1", token).1).unwrap() };
    let checkout = "a".repeat(64);
    let mut events = UnixStream::connect(&socket).unwrap();
    writeln!(
        events,
        "{}",
        json!({"project":"demo","worktree":"main","checkout":checkout})
    )
    .unwrap();
    wait_until("editable build", || snapshot()["can_apply"] == true);
    assert_eq!(snapshot()["live_settings"], true);
    let post = |change| post_settings(host, token, host, 1, change);
    let apply = json!({"apply":["tests=false","testcontainers=strict"]});
    assert_eq!(post_settings(host, "", host, 1, apply.clone()), 403);
    assert_eq!(post_settings(host, token, "other", 1, apply.clone()), 403);
    assert_eq!(post_settings(host, token, host, 999, apply.clone()), 409);
    for flags in [
        json!([]),
        json!(["bin=anything"]),
        json!(["tests=off"]),
        json!(["tests=false", "tests=true"]),
        json!(["testcontainers=false"]),
    ] {
        assert_eq!(post(json!({"apply":flags})), 400);
    }
    assert!(snapshot()["pending"].is_null());
    assert_eq!(post(apply.clone()), 204);
    let cancel = json!({"cancel":snapshot()["pending"]["id"]});
    assert_eq!(post(apply.clone()), 409);
    assert_eq!(post(cancel.clone()), 204);
    assert!(snapshot()["pending"].is_null());
    let apply = json!({"apply":["testcontainers=auto"]});
    assert_eq!(post(apply.clone()), 204);
    assert_eq!(post(cancel), 409);
    let claim = |key: &str| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        writeln!(stream, "{}", json!({"claim":key})).unwrap();
        serde_json::from_reader::<_, Value>(stream).unwrap()["overrides"].clone()
    };
    assert_eq!(claim(&"b".repeat(64)), json!([]));
    assert_eq!(snapshot()["pending"]["overrides"], apply["apply"]);
    thread::scope(|scope| {
        let first = scope.spawn(|| claim(&checkout));
        let second = claim(&checkout);
        let responses = [first.join().unwrap(), second];
        assert!(responses.contains(&apply["apply"]) && responses.contains(&json!([])));
    });
    assert!(snapshot()["pending"].is_null());
}

#[test]
fn detached_daemon_preserves_dashboard_mode() {
    for (flag, socket) in [
        (None, Some("edit.sock")),
        (Some("--live-settings"), Some("edit.sock")),
        (Some("--no-live-settings"), Some("live.sock")),
        (Some("--no-dashboard"), None),
    ] {
        let cache = tempfile::tempdir().unwrap();
        let dir = cache.path();
        let mut args = vec!["start", "--daemon"];
        args.extend(flag);
        assert!(cli(dir, &args).status.success(), "{args:?}");
        let status = request(dir, &json!({"op":"status"})).unwrap();
        let sockets: Vec<_> = ["live.sock", "edit.sock"]
            .into_iter()
            .filter(|name| dir.join("run").join(name).exists())
            .collect();
        assert!(cli(dir, &["stop"]).status.success());
        assert_eq!(
            status["dashboard"].is_string(),
            socket.is_some(),
            "{args:?}"
        );
        assert_eq!(sockets, socket.as_slice(), "{args:?}");
    }
}

#[test]
fn verbose_foreground_prints_live_events_and_serves_clients() {
    let cache = tempfile::tempdir().unwrap();
    let (wt1, wt2) = (worktree(), worktree());
    let mut fg = Foreground::start(cache.path(), &["--verbose", "--status-interval", "1"]);
    assert!(!fg.seen[0].contains("Dashboard"), "{:?}", fg.seen);
    assert!(
        fg.seen[1].contains("Dashboard: http://127.0.0.1:"),
        "{:?}",
        fg.seen
    );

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
fn compact_output_groups_workers_but_not_concurrent_builds_or_status_probes() {
    let cache = tempfile::tempdir().unwrap();
    let (wt1, wt2) = (worktree(), worktree());
    let mut fg = Foreground::start(cache.path(), &[]);
    let mut repo = Client::connect(cache.path());
    repo.join("one", "checkout");
    let mut worker = Client::connect(cache.path());
    worker.join("one", "parent");
    assert_eq!(worker.build(wt1.path(), "bytecode")["hit"], false);
    drop(worker);
    assert!(cli(cache.path(), &["status"]).status.success());
    let mut other = Client::connect(cache.path());
    other.join("two", "parent");
    assert_eq!(other.build(wt2.path(), "unused")["hit"], true);
    assert_eq!(
        fs::read(wt2.path().join("target/classes/A.class")).unwrap(),
        b"bytecode"
    );
    drop(other);
    fg.wait_for("build #2 parent | 1 step | 1 hit (100%), 0 misses");
    assert_eq!(fg.seen.len(), 3, "{:?}", fg.seen);
    let mut second = Client::connect(cache.path());
    second.join("one", "parent");
    assert_eq!(second.build(wt2.path(), "unused")["hit"], true);
    drop(second);
    drop(repo);
    fg.wait_for("build #1 parent | 2 steps | 1 hit (50%), 1 miss, 1 save");
    fg.wait_for("misses: first build in a (1)");
    assert_eq!(fg.seen.len(), 5, "{:?}", fg.seen);
    fs::write(wt2.path().join("src/A.java"), "class Edited {}").unwrap();
    fs::write(wt2.path().join("src/B.java"), "class B {}").unwrap();
    let mut edited = Client::connect(cache.path());
    edited.join("three", "parent");
    assert_eq!(edited.build(wt2.path(), "new bytecode")["hit"], false);
    drop(edited);
    fg.wait_for("build #3 parent | 1 step | 0 hits (0%), 1 miss, 1 save");
    assert!(fg.wait_for("misses:").ends_with("sources changed in a (1)"));
    assert!(!fg.seen.join("").contains(['\r', '\x1b']));
}

#[test]
fn compact_errors_are_immediate_and_miss_groups_are_bounded() {
    let cache = tempfile::tempdir().unwrap();
    let wt = worktree();
    let mut fg = Foreground::start(cache.path(), &[]);
    let mut client = Client::connect(cache.path());
    client.join("one", "demo\n\x1b");
    let invalid = client.call(json!({"op":"hello","build":"other","project":"oops"}));
    assert!(invalid["error"].is_string());
    fg.wait_for("build #1 demo?? ERROR hello");
    for module in ["api", "core", "util", "web", "web", "web"] {
        let resp = client.call(
            json!({"op":"lookup","id":format!("g:{module}:plugin:goal:id"),
            "base":wt.path(),"components":[]}),
        );
        assert_eq!(resp["first"], true);
    }
    drop(client);
    let summary = fg.wait_for("6 misses");
    assert!(summary.contains("1 error"), "{summary}");
    let reasons = fg.wait_for("misses:");
    assert!(
        reasons.contains("first build in web (3), api (1), core (1), +1 more"),
        "{reasons}"
    );
    assert_eq!(fg.seen.len(), 5);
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
    let started = cli(cache.path(), &["start", "--daemon", "--verbose"]);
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

#[test]
fn compact_daemon_rotates_its_open_log_and_keeps_one_backup() {
    let cache = tempfile::tempdir().unwrap();
    let wt = worktree();
    let dir = cache.path();
    let started = cli(dir, &["start", "--daemon"]);
    assert!(started.status.success(), "{started:?}");
    let log = cacheteria::daemon::log_path(dir);
    let backup = log.with_extension("log.1");
    let mut client = Client::connect(dir);
    client.join("one", "demo");
    assert_eq!(client.build(wt.path(), "bytecode")["hit"], false);
    fs::write(&backup, "previous backup").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&log)
        .unwrap()
        .set_len(5 << 20)
        .unwrap();
    drop(client);
    assert!(cli(dir, &["stop"]).status.success());
    assert_eq!(fs::metadata(&backup).unwrap().len(), 5 << 20);
    let output = fs::read_to_string(log).unwrap();
    assert!(
        output.contains("build #1 demo") && output.contains("stopped."),
        "{output}"
    );
    for noise in ["connected", " MISS ", " SAVE ", "status:", "\x1b", "\r"] {
        assert!(!output.contains(noise), "{output}");
    }
}
