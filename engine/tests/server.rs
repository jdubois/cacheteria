use cacheteria::server::Server;
use cacheteria::store::{FileEntry, Manifest, Store};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::Duration;

fn call(s: &mut Server, v: Value) -> Value {
    let r = s.handle(&v.to_string());
    assert!(r.get("error").is_none(), "{r}");
    r
}

fn lookup(s: &mut Server, base: &Path, src: &str) -> Value {
    call(
        s,
        json!({"op":"lookup","id":"g:a:compiler:compile:default","base":base,"components":[
        {"kind":"text","name":"config","value":"release=21"},
        {"kind":"files","name":"sources","paths":[base.join(src)]}]}),
    )
}

/// Simulate a mojo run: lookup, snapshot, produce output, save.
fn build(s: &mut Server, base: &Path, out: &str) -> Value {
    let l = lookup(s, base, "src");
    if l["hit"] == true {
        return l;
    }
    let snap = call(
        s,
        json!({"op":"snapshot","dirs":[base.join("target/classes")]}),
    );
    fs::create_dir_all(base.join("target/classes")).unwrap();
    fs::write(base.join("target/classes/A.class"), out).unwrap();
    call(
        s,
        json!({"op":"save","id":"g:a:compiler:compile:default","key":l["key"],"base":base,"snapshot":snap["snapshot"]}),
    );
    l
}

#[test]
fn corrupt_small_action_leaves_existing_outputs_untouched() {
    let cache = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let mut files = vec![];
    for (name, bytes) in [("A", b"a"), ("B", b"b")] {
        let src = cache.path().join(name);
        fs::write(&src, bytes).unwrap();
        let hash = blake3::hash(bytes).to_hex().to_string();
        store.put_blob(&hash, &src).unwrap();
        files.push(FileEntry {
            path: name.into(),
            hash,
            size: 1,
            executable: false,
        });
    }
    let manifest = Manifest {
        id: "action".into(),
        key: "key".into(),
        components: Default::default(),
        files,
    };
    let hash = &manifest.files[1].hash;
    let blob = cache
        .path()
        .join("cas")
        .join(&hash[..2])
        .join(format!("{hash}.zst"));
    fs::write(dst.path().join("A"), "original").unwrap();
    fs::write(&blob, zstd::bulk::compress(b"x", 3).unwrap()).unwrap();
    assert!(store.restore(&manifest, dst.path()).is_err());
    assert_eq!(fs::read(dst.path().join("A")).unwrap(), b"original");
    assert!(!dst.path().join("B").exists());
    assert!(!store.restore(&manifest, dst.path()).unwrap());
    assert_eq!(fs::read(dst.path().join("A")).unwrap(), b"original");
}

#[test]
fn relocatable_hits_explained_misses_and_gc() {
    let cache = tempfile::tempdir().unwrap();
    let wt1 = tempfile::tempdir().unwrap();
    let wt2 = tempfile::tempdir().unwrap();
    for wt in [&wt1, &wt2] {
        fs::create_dir_all(wt.path().join("src")).unwrap();
        fs::write(wt.path().join("src/A.java"), "class A {}").unwrap();
    }
    // Pre-existing file in the output dir must not be captured as an output.
    fs::create_dir_all(wt1.path().join("target/classes")).unwrap();
    fs::write(wt1.path().join("target/classes/app.properties"), "x=1").unwrap();

    let mut s = Server::new(Store::open(cache.path().into()).unwrap());
    let first = build(&mut s, wt1.path(), "bytecode-v1");
    assert_eq!(first["hit"], false);
    assert_eq!(first["first"], true);

    // Same sources at a different path (another git worktree) -> hit, outputs restored.
    let second = build(&mut s, wt2.path(), "should-not-run");
    assert_eq!(second["hit"], true);
    assert_eq!(second["files"], 1);
    assert_eq!(
        fs::read_to_string(wt2.path().join("target/classes/A.class")).unwrap(),
        "bytecode-v1"
    );
    assert!(!wt2.path().join("target/classes/app.properties").exists());

    // Source change -> miss, explained by the component that changed.
    fs::write(wt2.path().join("src/A.java"), "class A { int x; }").unwrap();
    let third = lookup(&mut s, wt2.path(), "src");
    assert_eq!(third["hit"], false);
    assert_eq!(third["changed"], json!(["sources", "sources > src"]));

    // Missing blobs must be treated as a miss, never a partial restore.
    let wt3 = tempfile::tempdir().unwrap();
    fs::create_dir_all(wt3.path().join("src")).unwrap();
    fs::write(wt3.path().join("src/A.java"), "class A {}").unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let (removed, _) = store.gc(0, Duration::ZERO).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(lookup(&mut s, wt3.path(), "src")["hit"], false);
    assert!(!wt3.path().join("target").exists());
}
