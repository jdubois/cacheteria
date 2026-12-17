use cacheteria::server::Server;
use cacheteria::sha::sha256_bytes;
use cacheteria::store::Store;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

const BIN: &str = env!("CARGO_BIN_EXE_cacheteria");
const TITLE: &str = "org.opencontainers.image.title";

fn request(base: &Path) -> Value {
    json!({"op":"lookup","base":base,"id":"demo","outputs":[base.join("target")],
           "components":[{"kind":"classpath","name":"cp","entries":[base.join("lib.jar")]},
                         {"kind":"text","name":"compiler-status","value":"target/maven-status"}]})
}

fn snapshot(root: &Path) -> (String, Vec<u8>) {
    let base = root.join("producer");
    fs::create_dir(&base).unwrap();
    let mut jar = zip::ZipWriter::new(fs::File::create(base.join("lib.jar")).unwrap());
    jar.start_file("A.class", zip::write::SimpleFileOptions::default())
        .unwrap();
    jar.write_all(b"upstream").unwrap();
    jar.finish().unwrap();
    let store = Store::open(root.join("store")).unwrap();
    let mut server = Server::new(store.clone());
    let key = server.handle(&request(&base).to_string())["key"].clone();
    let out = base.join("target");
    let before = server.handle(&json!({"op":"snapshot","dirs":[out]}).to_string());
    fs::create_dir(&out).unwrap();
    fs::write(out.join("A.class"), b"class").unwrap();
    fs::write(out.join("app.jar"), b"jar").unwrap();
    let saved = server.handle(
        &json!({"op":"save","id":"demo","key":key,"base":base,
        "snapshot":before["snapshot"], "state":["artifact_file:target/app.jar"]})
        .to_string(),
    );
    assert_eq!(saved["stored"], 2);
    let mut other = store.get_manifest(key.as_str().unwrap()).unwrap();
    other.key = "a".repeat(64);
    store.put_manifest(&other).unwrap();
    other.key = "b".repeat(64);
    other
        .components
        .insert("location > base".into(), "checkout".into());
    store.put_manifest(&other).unwrap();
    let output = Command::new(BIN)
        .arg("--dir")
        .arg(&store.root)
        .arg("remote-index")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (key.as_str().unwrap().to_owned(), output.stdout)
}

fn lookup(
    root: &Path,
    backend: &str,
    index: &[u8],
    fault: &str,
    operation: Option<Value>,
) -> (Value, Vec<String>) {
    let base = root.join("consumer");
    fs::create_dir_all(&base).unwrap();
    fs::copy(root.join("producer/lib.jar"), base.join("lib.jar")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let pin = sha256_bytes(index);
    let (url, prefix) = match backend {
        "s3" => ("s3://bucket/demo".to_owned(), "/bucket/demo"),
        "oci" => (format!("oci://{addr}/cache/demo"), "/v2/cache/demo"),
        _ => (format!("http://{addr}/demo"), "/demo"),
    };
    let mut objects = HashMap::new();
    let inventory: Value = serde_json::from_slice(index).unwrap();
    let layers = inventory["layers"].as_array().unwrap();
    assert_eq!(
        layers.len(),
        5,
        "two portable actions, one summary, two shared blobs"
    );
    for layer in layers {
        let title = layer["annotations"][TITLE].as_str().unwrap();
        let path = if backend == "oci" {
            format!("{prefix}/blobs/{}", layer["digest"].as_str().unwrap())
        } else {
            format!("{prefix}/{title}")
        };
        let mut data = fs::read(root.join("store").join(title)).unwrap();
        if title.ends_with(".raw") {
            match fault {
                "missing" => continue,
                "corrupt" => data[0] ^= 1,
                _ => (),
            }
        }
        objects.insert(path, data);
    }
    let index_path = if backend == "oci" {
        format!("{prefix}/manifests/sha256:{pin}")
    } else {
        format!("{prefix}/index.json")
    };
    objects.insert(index_path, index.to_vec());
    let http = thread::spawn(move || {
        let mut paths = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut input = BufReader::new(&stream);
            let mut line = String::new();
            if input.read_line(&mut line).unwrap() == 0 {
                break;
            }
            assert!(line.starts_with("GET "));
            let path = line.split_whitespace().nth(1).unwrap().to_owned();
            for header in input.lines() {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let (status, body) = match objects.get(&path) {
                Some(data) => ("200 OK", data.as_slice()),
                None => ("404 Not Found", &[][..]),
            };
            paths.push(path);
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
        paths
    });
    let mut child = Command::new(BIN)
        .arg("--dir")
        .arg(root.join("local"))
        .arg("serve")
        .env("CACHETERIA_REMOTE", url)
        .env(
            "CACHETERIA_REMOTE_SHA256",
            if fault == "pin" { "0".repeat(64) } else { pin },
        )
        .env("CACHETERIA_S3_ENDPOINT", format!("http://{addr}"))
        .env("AWS_REGION", "us-east-1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut req = request(&base);
    if let Some(fields) = operation {
        req.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
    }
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    let result = child.wait_with_output().unwrap();
    drop(TcpStream::connect(addr).unwrap());
    let paths = http.join().unwrap();
    assert!(result.status.success());
    (serde_json::from_slice(&result.stdout).unwrap(), paths)
}

#[test]
fn read_through_transports_fetch_only_needed_layers_then_work_offline() {
    for backend in ["http", "s3", "oci"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (_, index) = snapshot(root);
        let (response, paths) = lookup(root, backend, &index, "", None);
        assert_eq!(response["hit"], true, "{backend}: {paths:?} {response}");
        assert_eq!(response["state"], json!(["artifact_file:target/app.jar"]));
        assert_eq!(
            paths.len(),
            5,
            "index, summary, action and two blobs: {paths:?}"
        );
        let base = root.join("consumer");
        assert_eq!(fs::read(base.join("target/A.class")).unwrap(), b"class");
        assert_eq!(fs::read(base.join("target/app.jar")).unwrap(), b"jar");
        fs::remove_file(base.join("target/A.class")).unwrap();
        let mut offline = Server::new(Store::open(root.join("local")).unwrap());
        assert_eq!(offline.handle(&request(&base).to_string())["hit"], true);
        assert_eq!(fs::read(base.join("target/A.class")).unwrap(), b"class");
    }
}

#[test]
fn verify_remote_outputs_reads_the_pinned_manifest_but_no_output_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (_, index) = snapshot(root);
    let target = root.join("consumer/target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("A.class"), b"class").unwrap();
    fs::write(target.join("app.jar"), b"jar").unwrap();
    let op = json!({"op":"verify_outputs", "expected":["target/app.jar","target/A.class"]});
    let (hit, paths) = lookup(root, "http", &index, "", Some(op.clone()));
    assert_eq!(hit["verified"], 2, "{hit}");
    assert!(paths.iter().all(|p| !p.contains("/cas/")), "{paths:?}");
    fs::write(target.join("app.jar"), b"new").unwrap();
    let (miss, paths) = lookup(root, "http", &index, "", Some(op));
    assert_eq!(miss["hit"], false);
    assert!(paths.iter().all(|p| !p.contains("/cas/")), "{paths:?}");
    assert_eq!(fs::read(target.join("app.jar")).unwrap(), b"new");
}

#[test]
fn remote_compiler_hit_checks_inputs_in_checkout_but_restores_only_to_stage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (key, _) = snapshot(root);
    let store = Store::open(root.join("store")).unwrap();
    let mut manifest = store.get_manifest(&key).unwrap();
    manifest.state = vec!["compiler_input:src/A.java".into()];
    store.put_manifest(&manifest).unwrap();
    let index = store.remote_index().unwrap();
    let base = root.join("consumer");
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(base.join("src/A.java"), "class A {}").unwrap();
    let stage = tempfile::tempdir().unwrap();
    let (response, _) = lookup(
        root,
        "http",
        &index,
        "",
        Some(json!({"op":"lookup_staged","stage":stage.path()})),
    );
    assert_eq!(response["hit"], true, "{response}");
    assert_eq!(response["state"], json!(manifest.state));
    assert_eq!(
        fs::read(stage.path().join("target/A.class")).unwrap(),
        b"class"
    );
    assert!(!base.join("target").exists());
}

#[test]
fn bad_snapshots_are_misses_without_output_changes_or_action_publication() {
    for fault in [
        "pin",
        "missing",
        "corrupt",
        "bad content",
        "path",
        "state",
        "missing input",
        "undeclared sibling",
        "identity",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (key, mut index) = snapshot(root);
        let store = Store::open(root.join("store")).unwrap();
        if matches!(
            fault,
            "path" | "state" | "missing input" | "undeclared sibling" | "identity" | "bad content"
        ) {
            let mut m = store.get_manifest(&key).unwrap();
            match fault {
                "path" => m.files[0].path = "pom.xml".into(),
                "state" => m.state = vec!["artifact:../outside".into()],
                "missing input" => m.state = vec!["compiler_input:src/Missing.java".into()],
                "undeclared sibling" => m.state = vec!["compiler_sibling:shared/src/A.java".into()],
                "identity" => m.id = "unrelated".into(),
                _ => {
                    let hash = &m
                        .files
                        .iter()
                        .find(|f| f.path.ends_with(".jar"))
                        .unwrap()
                        .hash;
                    fs::write(
                        store
                            .root
                            .join("cas")
                            .join(&hash[..2])
                            .join(format!("{hash}.raw")),
                        b"bad",
                    )
                    .unwrap();
                }
            }
            store.put_manifest(&m).unwrap();
            index = store.remote_index().unwrap();
        }
        let base = root.join("consumer");
        fs::create_dir_all(base.join("target")).unwrap();
        fs::write(base.join("target/A.class"), b"old").unwrap();
        let (response, paths) = lookup(root, "http", &index, fault, None);
        assert_eq!(response["hit"], false, "{fault}: {paths:?} {response}");
        assert!(!base.join("pom.xml").exists());
        assert!(!base.join("target/app.jar").exists());
        assert_eq!(fs::read(base.join("target/A.class")).unwrap(), b"old");
        assert_eq!(fs::read_dir(root.join("local/ac")).unwrap().count(), 0);
    }
}
