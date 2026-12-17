use cacheteria::pool::{
    gc_worktrees, is_snapshot_version, list_worktrees, open_repo, parse_remote_origins,
    purge_worktree, seed_pool,
};
use cacheteria::server::Server;
use cacheteria::sha::{sha1_file, sha256_file};
use cacheteria::store::{Encoding, FileEntry, Manifest, Store};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn call(s: &mut Server, v: Value) -> Value {
    let r = s.handle(&v.to_string());
    assert!(r.get("error").is_none(), "{r}");
    r
}

#[test]
fn purge_only_one_private_repository_and_refuse_active_builds() {
    let cache = tempfile::tempdir().unwrap();
    let live = tempfile::tempdir().unwrap();
    let dead = tempfile::tempdir().unwrap();
    let opened = open_repo(cache.path(), live.path()).unwrap();
    let dead_repo = open_repo(cache.path(), dead.path()).unwrap();
    let live_id = opened.id.clone();
    let dead_id = dead_repo.id.clone();
    let live_overlay = opened.overlay.clone();
    let dead_overlay = dead_repo.overlay.clone();
    fs::write(live_overlay.join("installed.jar"), "private").unwrap();
    fs::write(dead_overlay.join("installed.jar"), "other").unwrap();
    fs::create_dir_all(cache.path().join("m2")).unwrap();
    fs::write(cache.path().join("m2/shared.jar"), "shared").unwrap();
    fs::create_dir_all(cache.path().join("ac")).unwrap();
    fs::write(cache.path().join("ac/result"), "result").unwrap();
    assert_eq!(list_worktrees(cache.path()).unwrap().len(), 2);
    assert!(!purge_worktree(cache.path(), &live_id).unwrap());
    assert_eq!(
        fs::read(live_overlay.join("installed.jar")).unwrap(),
        b"private"
    );
    drop(opened);
    drop(dead_repo);
    dead.close().unwrap();
    assert!(purge_worktree(cache.path(), &dead_id).unwrap());
    assert!(purge_worktree(cache.path(), &live_id).unwrap());
    assert!(live.path().exists());
    assert!(!live_overlay.exists());
    assert!(!dead_overlay.exists());
    assert!(list_worktrees(cache.path()).unwrap().is_empty());
    assert_eq!(
        fs::read(cache.path().join("m2/shared.jar")).unwrap(),
        b"shared"
    );
    assert_eq!(fs::read(cache.path().join("ac/result")).unwrap(), b"result");
    assert!(purge_worktree(cache.path(), &live_id).is_err());
    assert!(purge_worktree(cache.path(), "../m2").is_err());

    let reopened = open_repo(cache.path(), live.path()).unwrap();
    assert_eq!(reopened.id, live_id);
    assert!(reopened.overlay.exists());
    let metadata = cache
        .path()
        .join("worktrees")
        .join(&live_id)
        .join("meta.json");
    drop(reopened);
    let mut tampered: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    tampered["id"] = json!(dead_id);
    fs::write(&metadata, tampered.to_string()).unwrap();
    assert!(purge_worktree(cache.path(), &live_id).is_err());
    assert!(live_overlay.exists());
}

#[test]
fn parallel_seed_preserves_each_versions_tracking_and_counts() {
    let cache = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for version in 1..=32 {
        let dir = repo.path().join(format!("org/example/lib/{version}"));
        fs::create_dir_all(&dir).unwrap();
        let mut tracking = String::new();
        for ext in ["jar", "pom"] {
            let name = format!("lib-{version}.{ext}");
            let path = dir.join(&name);
            fs::write(&path, b"abc").unwrap();
            fs::write(dir.join(format!("{name}.sha1")), sha1_file(&path).unwrap()).unwrap();
            tracking.push_str(&format!("{name}>central=\n"));
        }
        fs::write(dir.join("_remote.repositories"), tracking).unwrap();
    }
    let stats = seed_pool(cache.path(), repo.path()).unwrap();
    assert_eq!((stats.promoted_files, stats.promoted_bytes), (64, 192));
    for version in 1..=32 {
        let dir = cache.path().join(format!("m2/org/example/lib/{version}"));
        let text = fs::read_to_string(dir.join("_remote.repositories")).unwrap();
        for ext in ["jar", "pom"] {
            let name = format!("lib-{version}.{ext}");
            assert!(text.contains(&format!("{name}>central=")));
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"abc");
        }
    }
    assert_eq!(
        seed_pool(cache.path(), repo.path()).unwrap().promoted_files,
        0
    );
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
        json!({"op":"save","id":"g:a:compiler:compile:default","key":l["key"],"base":base,"snapshot":snap["snapshot"],"execution_ns":5_000_000_000_u64}),
    );
    l
}

fn module_request(base: &Path, stage: &Path) -> Value {
    json!({"op":"lookup_module","id":"app:module","base":base,"stage":stage,"goals":[
        {"input":"classpath","lookup":{"id":"compile","base":base,"outputs":[base.join("classes")],
         "components":[{"kind":"ordered","name":"sources","paths":[base.join("src")]}]}},
        {"input":"classpath","edges":[0],"lookup":{"id":"test","base":base,"outputs":[base.join("reports")],
         "components":[{"kind":"classpath","name":"classpath",
             "entries":[base.join("classes"), base.join("a"), base.join("b")]}]}}
    ]})
}

fn populate_module(s: &mut Server, base: &Path, request: &Value) -> Value {
    let probe = call(s, request.clone());
    assert_eq!(probe["results"], json!([]));
    for (i, output) in ["classes/A.class", "reports/test.xml"].iter().enumerate() {
        let mut goal = request["goals"][i]["lookup"].clone();
        goal["op"] = json!("lookup");
        let lookup = call(s, goal.clone());
        if lookup["hit"] == true {
            continue;
        }
        let snap = call(s, json!({"op":"snapshot","dirs":goal["outputs"]}));
        let path = base.join(output);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, output).unwrap();
        call(
            s,
            json!({"op":"save","id":goal["id"],"base":base,"snapshot":snap["snapshot"],
            "key":lookup["key"],"state":["artifact:classes"],"execution_ns":123}),
        );
    }
    json!({"op":"save_module","base":base,"key":probe["key"]})
}

#[test]
fn module_restore_is_portable_ordered_and_pinned_to_exact_actions() {
    let cache = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let mut s = Server::new(store.clone());
    for dir in [first.path(), other.path()] {
        fs::write(dir.join("a"), "first").unwrap();
        fs::write(dir.join("b"), "second").unwrap();
    }
    let save = populate_module(
        &mut s,
        first.path(),
        &module_request(first.path(), stage.path()),
    );
    assert_eq!(call(&mut s, save)["stored"], 2);
    let request = module_request(other.path(), stage.path());
    let mut swapped = request.clone();
    swapped["goals"][1]["lookup"]["components"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .swap(1, 2);
    assert_eq!(call(&mut s, swapped)["results"], json!([]));
    assert_eq!(fs::read_dir(stage.path()).unwrap().count(), 0);
    let hit = call(&mut s, request);
    assert_eq!(hit["files"], 2);
    let goal: Value = serde_json::from_str(hit["results"][1].as_str().unwrap()).unwrap();
    assert_eq!(goal["state"], json!(["artifact:classes"]));
    assert_eq!(goal["execution_ns"], 123);
    assert!(!other.path().join("classes").exists());
    for output in ["classes/A.class", "reports/test.xml"] {
        assert_eq!(
            fs::read_to_string(stage.path().join(output)).unwrap(),
            output
        );
    }
    let mut replaced = store.get_manifest(goal["key"].as_str().unwrap()).unwrap();
    replaced.state.clear();
    store.put_manifest(&replaced).unwrap();
    let fresh = tempfile::tempdir().unwrap();
    let miss = call(&mut s, module_request(other.path(), fresh.path()));
    assert_eq!(miss["results"], json!([]));
    assert_eq!(fs::read_dir(fresh.path()).unwrap().count(), 0);
}

#[test]
fn module_requires_complete_success_and_stable_inputs_and_intermediates() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let mut s = Server::new(Store::open(cache.path().into()).unwrap());
    let request = module_request(wt.path(), stage.path());
    let probe = call(&mut s, request.clone());
    let save = json!({"op":"save_module","base":wt.path(),"key":probe["key"]});
    assert!(
        s.handle(&save.to_string())["error"]
            .as_str()
            .unwrap()
            .contains("incomplete")
    );
    for file in ["classes/A.class", "classes/untracked.txt", "src"] {
        let save = populate_module(&mut s, wt.path(), &request);
        fs::write(wt.path().join(file), "mutated").unwrap();
        assert!(s.handle(&save.to_string())["error"].is_string());
        fs::remove_file(wt.path().join(file)).unwrap();
        assert_eq!(call(&mut s, request.clone())["results"], json!([]));
    }
}

#[test]
fn read_only_miss_cannot_publish_and_diagnostics_do_not_change_the_key() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(cache.path().into()).unwrap());
    let request = json!({
        "op":"lookup", "base":wt.path(), "id":"g:a:compiler:compile:default",
        "diagnostics":true, "read_only":true,
        "components":[{"kind":"text","name":"config","value":"release=21"},
                      {"kind":"files","name":"sources","paths":[wt.path().join("src")]}]
    });
    let miss = call(&mut server, request.clone());
    assert_eq!(miss["hit"], false);
    assert!(!miss["fingerprints"].to_string().contains("release=21"));
    let snap = call(
        &mut server,
        json!({"op":"snapshot","dirs":[wt.path().join("target/classes")]}),
    );
    let refused = server.handle(
        &json!({"op":"save","id":request["id"],"key":miss["key"],
        "base":wt.path(),"snapshot":snap["snapshot"]})
        .to_string(),
    );
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("save without lookup")
    );
    let normal = build(&mut server, wt.path(), "cached");
    assert_eq!(normal["key"], miss["key"]);
    assert!(normal.get("fingerprints").is_none());
    let hit = call(&mut server, request);
    assert_eq!(hit["hit"], true);
    assert!(hit["fingerprints"].is_array());
    assert_eq!(hit["fingerprints"], miss["fingerprints"]);
}

#[test]
fn waiting_for_a_test_does_not_restore_when_inputs_changed() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(cache.path().into()).unwrap());
    let input = wt.path().join("src");
    fs::write(&input, "first").unwrap();
    let first = build(&mut server, wt.path(), "first");
    fs::write(&input, "second").unwrap();
    build(&mut server, wt.path(), "second");
    let output = wt.path().join("target/classes/A.class");
    fs::remove_file(&output).unwrap();
    let changed = json!({"op":"lookup","base":wt.path(),"id":"g:a:compiler:compile:default",
        "expected_key":first["key"],"components":[{"kind":"text","name":"config","value":"release=21"},
        {"kind":"files","name":"sources","paths":[input]}]});
    let reply = server.handle(&changed.to_string());
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("changed during wait")
    );
    assert!(!output.exists());
}

#[test]
fn raw_tree_ignores_only_the_generated_manifest() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(cache.path().into()).unwrap());
    let classes = wt.path().join("classes");
    let output = classes.join("META-INF/MANIFEST.MF");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let resource = classes.join("META-INF/other");
    fs::write(&resource, "before").unwrap();
    let lookup = json!({"op":"lookup","id":"manifest","base":wt.path(),"outputs":[output],
        "components":[{"kind":"tree","name":"sources","paths":[classes]}]});
    let miss = call(&mut server, lookup.clone());
    let snap = call(&mut server, json!({"op":"snapshot","dirs":[output]}));
    fs::write(&output, "generated").unwrap();
    call(
        &mut server,
        json!({"op":"save","id":"manifest","base":wt.path(),
        "snapshot":snap["snapshot"],"key":miss["key"]}),
    );
    fs::remove_file(&output).unwrap();
    assert_eq!(call(&mut server, lookup.clone())["hit"], true);
    assert_eq!(fs::read(&output).unwrap(), b"generated");
    fs::write(resource, "after").unwrap();
    assert_eq!(call(&mut server, lookup)["hit"], false);
}

#[test]
fn verification_checks_the_exact_live_set_without_restoring_or_reserving_a_save() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let mut server = Server::new(store.clone());
    let first = build(&mut server, wt.path(), "cached");
    let class = "target/classes/A.class";
    let path = wt.path().join(class);
    let mut request = json!({
        "op":"verify_outputs","base":wt.path(),"id":"g:a:compiler:compile:default",
        "outputs":[wt.path().join("target/classes")], "expected":[class],
        "components":[{"kind":"text","name":"config","value":"release=21"},
                      {"kind":"files","name":"sources","paths":[wt.path().join("src")]}]
    });
    // Verification needs the clean manifest, but not the compressed copy of its outputs.
    let manifest = store.get_manifest(first["key"].as_str().unwrap()).unwrap();
    let hash = &manifest.files[0].hash;
    fs::remove_file(
        store
            .root
            .join("cas")
            .join(&hash[..2])
            .join(format!("{hash}.zst")),
    )
    .unwrap();
    let hit = call(&mut server, request.clone());
    assert_eq!(hit["verified"], 1);
    assert!(hit.get("files").is_none());
    assert_eq!(hit["key"], first["key"]);
    request["expected"] = json!(["target/classes/B.class"]);
    assert_eq!(call(&mut server, request.clone())["hit"], false);
    request["expected"] = json!([class]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(call(&mut server, request.clone())["hit"], false);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let parent = path.parent().unwrap();
        let moved = wt.path().join("elsewhere");
        fs::rename(parent, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, parent).unwrap();
        assert_eq!(call(&mut server, request.clone())["hit"], false);
        fs::remove_file(parent).unwrap();
        fs::rename(moved, parent).unwrap();
    }
    let timestamp = path.metadata().unwrap().modified().unwrap();
    fs::write(&path, "edited").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(timestamp)
        .unwrap();
    assert_eq!(call(&mut server, request.clone())["hit"], false);
    assert_eq!(fs::read(&path).unwrap(), b"edited");
    fs::remove_file(&path).unwrap();
    assert_eq!(call(&mut server, request.clone())["hit"], false);
    assert!(!path.exists());
    let snap = call(
        &mut server,
        json!({"op":"snapshot","dirs":request["outputs"]}),
    );
    let save = server.handle(
        &json!({"op":"save","id":request["id"],"key":first["key"],
        "base":wt.path(),"snapshot":snap["snapshot"]})
        .to_string(),
    );
    assert!(
        save["error"]
            .as_str()
            .unwrap()
            .contains("save without lookup")
    );
}

#[test]
fn staged_hit_never_writes_to_the_build_tree() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(cache.path().into()).unwrap());
    fs::create_dir(wt.path().join("src")).unwrap();
    fs::write(wt.path().join("src/A.java"), "class A {}").unwrap();
    assert_eq!(build(&mut server, wt.path(), "cached")["hit"], false);
    let class = "target/classes/A.class";
    fs::write(wt.path().join(class), "from Maven").unwrap();
    let mut request = json!({
        "op":"lookup_staged", "stage":stage.path(), "base":wt.path(), "id":"g:a:compiler:compile:default",
        "components":[{"kind":"text","name":"config","value":"release=21"},
                      {"kind":"files","name":"sources","paths":[wt.path().join("src")]}]
    });
    let reply = call(&mut server, request.clone());
    assert_eq!(reply["hit"], true);
    assert!(reply.get("execution_ns").is_none());
    // A second lookup into a populated stage must replace, not truncate, a hardlink.
    fs::remove_file(stage.path().join(class)).unwrap();
    fs::hard_link(wt.path().join(class), stage.path().join(class)).unwrap();
    request["timing"] = json!(true);
    assert_eq!(
        call(&mut server, request.clone())["execution_ns"],
        5_000_000_000_u64
    );
    request["stage"] = json!("relative");
    assert!(server.handle(&request.to_string())["error"].is_string());
    request.as_object_mut().unwrap().remove("stage");
    assert!(server.handle(&request.to_string())["error"].is_string());
    assert_eq!(
        fs::read_to_string(stage.path().join(class)).unwrap(),
        "cached"
    );
    assert_eq!(
        fs::read_to_string(wt.path().join(class)).unwrap(),
        "from Maven"
    );
}

#[test]
fn large_staged_hit_rolls_back_when_a_later_blob_is_missing_or_corrupt() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let mut server = Server::new(store.clone());
    let request = json!({"op":"lookup_staged", "stage":stage.path(), "base":wt.path(),
                         "id":"large", "components":[], "outputs":[wt.path().join("out")]});
    let lookup = call(&mut server, request.clone());
    let snapshot = call(
        &mut server,
        json!({"op":"snapshot","dirs":[wt.path().join("out")]}),
    );
    let output = wt.path().join("out");
    fs::create_dir(&output).unwrap();
    for i in 0..10 {
        fs::write(output.join(i.to_string()), vec![i; 1024 * 1024]).unwrap();
    }
    call(
        &mut server,
        json!({"op":"save","id":"large","key":lookup["key"],
                             "base":wt.path(),"snapshot":snapshot["snapshot"]}),
    );
    let manifest = store.get_manifest(lookup["key"].as_str().unwrap()).unwrap();
    let last = manifest.files.last().unwrap();
    let blob = cache
        .path()
        .join("cas")
        .join(&last.hash[..2])
        .join(format!("{}.zst", last.hash));
    let compressed = fs::read(&blob).unwrap();
    fs::remove_file(&blob).unwrap();
    assert_eq!(call(&mut server, request.clone())["hit"], false);
    assert!(
        stage
            .path()
            .join("out")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
    fs::remove_dir(stage.path().join("out")).unwrap();
    fs::write(&blob, b"broken").unwrap();
    assert!(server.handle(&request.to_string())["error"].is_string());
    assert!(
        stage
            .path()
            .join("out")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
    fs::remove_dir(stage.path().join("out")).unwrap();
    fs::write(blob, compressed).unwrap();
    assert_eq!(call(&mut server, request)["files"], 10);
    for i in 0..10 {
        assert_eq!(
            fs::read(stage.path().join("out").join(i.to_string())).unwrap(),
            vec![i; 1024 * 1024]
        );
    }
}

#[test]
fn ordered_inputs_preserve_positions_and_missing_entries() {
    let root = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(root.path().join("store")).unwrap());
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::write(&a, "first").unwrap();
    let mut key = |paths: Vec<&Path>| {
        call(
            &mut server,
            json!({
        "op":"lookup","base":root.path(),"id":"packager",
        "components":[{"kind":"ordered","name":"raw","paths":paths}]}),
        )["key"]
            .clone()
    };
    assert_ne!(key(vec![&a, &b]), key(vec![&b, &a]));
    assert_ne!(key(vec![&a, &b]), key(vec![&a]));
    fs::write(&b, "second").unwrap();
    assert_ne!(key(vec![&a, &b]), key(vec![&b, &a]));
}

#[test]
fn checkout_bound_reports_cannot_restore_in_another_worktree() {
    let root = tempfile::tempdir().unwrap();
    let mut server = Server::new(Store::open(root.path().join("store")).unwrap());
    let base = root.path().join("original");
    let request = |dir: &Path| json!({"op":"lookup","id":"report","base":dir,"components":[{"kind":"local"}]});
    let key = call(&mut server, request(&base))["key"].clone();
    let snap = call(&mut server, json!({"op":"snapshot","dirs":[&base]}));
    fs::create_dir_all(&base).unwrap();
    fs::write(base.join("report.xml"), "local").unwrap();
    call(
        &mut server,
        json!({"op":"save","id":"report","key":key,"base":base,"snapshot":snap["snapshot"]}),
    );
    fs::remove_file(base.join("report.xml")).unwrap();
    assert_eq!(call(&mut server, request(&base))["hit"], true);
    assert_eq!(fs::read(base.join("report.xml")).unwrap(), b"local");
    let other = root.path().join("other");
    assert_eq!(call(&mut server, request(&other))["hit"], false);
    assert!(!other.exists());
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
            encoding: Encoding::Zstd,
        });
    }
    let manifest = Manifest {
        id: "action".into(),
        key: "key".into(),
        components: Default::default(),
        files,
        state: vec![],
        execution_ns: None,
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
    let mut evictions = vec![];
    store
        .gc_with_evictions(u64::MAX, Duration::ZERO, |_, _| panic!("entry fits"))
        .unwrap();
    let (removed, _) = store
        .gc_with_evictions(0, Duration::ZERO, |entry, bytes| {
            evictions.push((entry.key.clone(), entry.execution_ns, bytes));
        })
        .unwrap();
    assert_eq!(removed, 1);
    assert_eq!(evictions.len(), 1);
    assert_eq!(evictions[0].0, first["key"]);
    assert_eq!(evictions[0].1, Some(5_000_000_000));
    assert!(evictions[0].2 > 0);
    assert_eq!(lookup(&mut s, wt3.path(), "src")["hit"], false);
    assert!(!wt3.path().join("target").exists());
}

#[test]
fn raw_jar_cow_restore_and_hardlink_isolation() {
    let cache = tempfile::tempdir().unwrap();
    let wt1 = tempfile::tempdir().unwrap();
    let wt2 = tempfile::tempdir().unwrap();
    for wt in [&wt1, &wt2] {
        fs::create_dir_all(wt.path().join("target/classes")).unwrap();
        fs::write(wt.path().join("target/classes/A.class"), b"bytecode").unwrap();
    }

    let mut s = Server::new(Store::open(cache.path().into()).unwrap());
    let jar_id = "g:a:maven-jar-plugin:jar:default-jar";
    let l1 = call(
        &mut s,
        json!({"op":"lookup","id":jar_id,"base":wt1.path(),"components":[
            {"kind":"files","name":"sources","paths":[wt1.path().join("target/classes")]}]}),
    );
    assert_eq!(l1["hit"], false);
    let jar1 = wt1.path().join("target/a-1.0.jar");
    let snap = call(&mut s, json!({"op":"snapshot","dirs":[&jar1]}));
    fs::write(&jar1, b"PK\x03\x04jar-bytes-v1").unwrap();
    let saved = call(
        &mut s,
        json!({"op":"save","id":jar_id,"key":l1["key"],"base":wt1.path(),"snapshot":snap["snapshot"]}),
    );
    assert_eq!(saved["stored"], 1);

    // Pre-create a hardlinked JAR in wt2 to simulate Resolver 2.0.25+ `aether.installer.hardLink`:
    // atomic restore must replace the directory entry, never truncate the linked inode in place.
    fs::create_dir_all(wt2.path().join("target")).unwrap();
    let jar2 = wt2.path().join("target/a-1.0.jar");
    let installed_link = wt2.path().join("installed-a-1.0.jar");
    fs::write(&jar2, b"old-installed-bytes").unwrap();
    fs::hard_link(&jar2, &installed_link).unwrap();

    let l2 = call(
        &mut s,
        json!({"op":"lookup","id":jar_id,"base":wt2.path(),"components":[
            {"kind":"files","name":"sources","paths":[wt2.path().join("target/classes")]}]}),
    );
    assert_eq!(l2["hit"], true);
    assert_eq!(fs::read(&jar2).unwrap(), b"PK\x03\x04jar-bytes-v1");
    assert_eq!(
        fs::read(&installed_link).unwrap(),
        b"old-installed-bytes",
        "hardlinked peer must not be mutated in place"
    );
}

#[test]
fn worktree_pool_promotion_provenance_and_gc() {
    let cache = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let main_wt = workspace.path().join("main");
    let dead_wt = workspace.path().join("wt-dead");
    fs::create_dir_all(&main_wt).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&main_wt)
            .status()
            .unwrap()
            .success()
    );
    fs::write(main_wt.join("README"), "hi").unwrap();
    assert!(
        Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t", "add", "README"])
            .current_dir(&main_wt)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "init"
            ])
            .current_dir(&main_wt)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args([
                "worktree",
                "add",
                "-q",
                dead_wt.to_str().unwrap(),
                "-b",
                "wt-dead"
            ])
            .current_dir(&main_wt)
            .status()
            .unwrap()
            .success()
    );

    let mut s1 = Server::new(Store::open(cache.path().into()).unwrap());
    let opened = call(&mut s1, json!({"op":"repo_open","worktree":&main_wt}));
    let overlay = Path::new(opened["overlay"].as_str().unwrap()).to_path_buf();
    let pool = Path::new(opened["pool"].as_str().unwrap()).to_path_buf();

    // 1. Valid remote release with Resolver 2.x hashed repository key + valid SHA-1 & SHA-256.
    let lib_dir = overlay.join("org/example/lib/1.2.0");
    fs::create_dir_all(&lib_dir).unwrap();
    let jar_path = lib_dir.join("lib-1.2.0.jar");
    fs::write(&jar_path, b"verified-remote-jar").unwrap();
    let sha1 = sha1_file(&jar_path).unwrap();
    let sha256 = sha256_file(&jar_path).unwrap();
    fs::write(
        lib_dir.join("lib-1.2.0.jar.sha1"),
        format!("{sha1}  lib-1.2.0.jar\n"),
    )
    .unwrap();
    fs::write(lib_dir.join("lib-1.2.0.jar.sha256"), &sha256).unwrap();
    fs::write(
        lib_dir.join("_remote.repositories"),
        "lib-1.2.0.jar>central-8fac3ebd6edbaca3c794783fa38088af0aa128e7=\n",
    )
    .unwrap();

    // 2. Non-SNAPSHOT reactor module (`com.julien-dubois.bootui:*:2.7.0`) -> MUST NEVER be pooled!
    let reactor_dir = overlay.join("com/julien-dubois/bootui/engine/2.7.0");
    fs::create_dir_all(&reactor_dir).unwrap();
    let rjar = reactor_dir.join("engine-2.7.0.jar");
    fs::write(&rjar, b"worktree-local-2.7.0").unwrap();
    let rsha1 = sha1_file(&rjar).unwrap();
    fs::write(reactor_dir.join("engine-2.7.0.jar.sha1"), rsha1).unwrap();
    fs::write(
        reactor_dir.join("_remote.repositories"),
        "engine-2.7.0.jar>central=\n",
    )
    .unwrap();

    // 3. Locally installed non-reactor artifact (`local-only>=` empty origin) -> MUST NEVER be pooled!
    let local_dir = overlay.join("org/other/local-only/1.0.0");
    fs::create_dir_all(&local_dir).unwrap();
    let ljar = local_dir.join("local-only-1.0.0.jar");
    fs::write(&ljar, b"locally-installed").unwrap();
    fs::write(
        local_dir.join("local-only-1.0.0.jar.sha1"),
        sha1_file(&ljar).unwrap(),
    )
    .unwrap();
    fs::write(
        local_dir.join("_remote.repositories"),
        "local-only-1.0.0.jar>=\n",
    )
    .unwrap();

    // 4. Corrupt checksum remote artifact -> MUST NEVER be pooled!
    let bad_dir = overlay.join("org/bad/corrupt/1.0.0");
    fs::create_dir_all(&bad_dir).unwrap();
    fs::write(bad_dir.join("corrupt-1.0.0.jar"), b"tampered").unwrap();
    fs::write(
        bad_dir.join("corrupt-1.0.0.jar.sha1"),
        "0000000000000000000000000000000000000000",
    )
    .unwrap();
    fs::write(
        bad_dir.join("_remote.repositories"),
        "corrupt-1.0.0.jar>central=\n",
    )
    .unwrap();

    // 5. SNAPSHOT variants (classic, bare, timestamped) -> MUST NEVER be pooled!
    assert!(is_snapshot_version("1.0-SNAPSHOT"));
    assert!(is_snapshot_version("SNAPSHOT"));
    assert!(is_snapshot_version("1.0-20261212.120000-4"));
    assert!(!is_snapshot_version("2.7.0"));
    let snap_dir = overlay.join("org/snap/mod/SNAPSHOT");
    fs::create_dir_all(&snap_dir).unwrap();
    let sjar = snap_dir.join("mod-SNAPSHOT.jar");
    fs::write(&sjar, b"snap").unwrap();
    fs::write(
        snap_dir.join("mod-SNAPSHOT.jar.sha1"),
        sha1_file(&sjar).unwrap(),
    )
    .unwrap();
    fs::write(
        snap_dir.join("_remote.repositories"),
        "mod-SNAPSHOT.jar>snapshots=\n",
    )
    .unwrap();

    // 6. Malformed .sha256 alongside valid .sha1 -> MUST NOT silently downgrade to SHA-1!
    let downgrade_dir = overlay.join("org/bad/downgrade/1.0.0");
    fs::create_dir_all(&downgrade_dir).unwrap();
    let djar = downgrade_dir.join("downgrade-1.0.0.jar");
    fs::write(&djar, b"payload").unwrap();
    fs::write(
        downgrade_dir.join("downgrade-1.0.0.jar.sha1"),
        sha1_file(&djar).unwrap(),
    )
    .unwrap();
    fs::write(
        downgrade_dir.join("downgrade-1.0.0.jar.sha256"),
        "not-a-valid-sha256",
    )
    .unwrap();
    fs::write(
        downgrade_dir.join("_remote.repositories"),
        "downgrade-1.0.0.jar>central=\n",
    )
    .unwrap();

    // While a second concurrent session holds a lease on the same worktree, promotion must defer
    // rather than racing an active writer.
    let mut s_concurrent = Server::new(Store::open(cache.path().into()).unwrap());
    call(
        &mut s_concurrent,
        json!({"op":"repo_open","worktree":&main_wt}),
    );
    let deferred = call(
        &mut s1,
        json!({
            "op": "repo_promote",
            "reactor_groups": ["com.julien-dubois.bootui"],
            "remote_repos": ["corp=https://corp.example/maven2"]
        }),
    );
    assert_eq!(deferred["promoted"], 0);
    assert!(
        overlay
            .join("org/example/lib/1.2.0/lib-1.2.0.jar")
            .is_file()
    );

    // Once the second session finishes, promotion runs cleanly.
    let promoted = call(
        &mut s_concurrent,
        json!({
            "op": "repo_promote",
            "reactor_groups": ["com.julien-dubois.bootui"],
            "remote_repos": ["corp=https://corp.example/maven2"]
        }),
    );
    assert_eq!(promoted["promoted"], 1);
    assert_eq!(promoted["reclaimed"], 1);
    assert_eq!(promoted["conflicts"], 0);

    // Pool contains ONLY the verified remote release, with BOTH Resolver 2.x and 1.x tracking keys.
    assert!(pool.join("org/example/lib/1.2.0/lib-1.2.0.jar").is_file());
    assert!(!overlay.join("org/example/lib/1.2.0/lib-1.2.0.jar").exists());
    let pool_tracking =
        fs::read_to_string(pool.join("org/example/lib/1.2.0/_remote.repositories")).unwrap();
    let parsed = parse_remote_origins(&pool_tracking, &BTreeMap::new());
    let repos = &parsed["lib-1.2.0.jar"];
    assert!(repos.contains("central"), "{pool_tracking}");
    assert!(
        repos.contains("central-8fac3ebd6edbaca3c794783fa38088af0aa128e7"),
        "{pool_tracking}"
    );

    // Excluded artifacts stayed out of the shared pool and remained untouched in the worktree overlay.
    assert!(!pool.join("com/julien-dubois").exists());
    assert!(reactor_dir.join("engine-2.7.0.jar").is_file());
    assert!(!pool.join("org/other/local-only").exists());
    assert!(local_dir.join("local-only-1.0.0.jar").is_file());
    assert!(!pool.join("org/bad/corrupt").exists());
    assert!(!pool.join("org/bad/downgrade").exists());
    assert!(!pool.join("org/snap").exists());

    // Conflicting bytes for an already-pooled coordinate must NOT overwrite the pool, merge origins,
    // or delete the worktree's verified local copy!
    let mut s2 = Server::new(Store::open(cache.path().into()).unwrap());
    let opened2 = call(&mut s2, json!({"op":"repo_open","worktree":&dead_wt}));
    let overlay2 = Path::new(opened2["overlay"].as_str().unwrap()).to_path_buf();
    let conflict_dir = overlay2.join("org/example/lib/1.2.0");
    fs::create_dir_all(&conflict_dir).unwrap();
    let cjar = conflict_dir.join("lib-1.2.0.jar");
    fs::write(&cjar, b"different-repo-bytes").unwrap();
    fs::write(
        conflict_dir.join("lib-1.2.0.jar.sha1"),
        sha1_file(&cjar).unwrap(),
    )
    .unwrap();
    fs::write(
        conflict_dir.join("_remote.repositories"),
        "lib-1.2.0.jar>other-repo=\n",
    )
    .unwrap();

    // While `s2` holds the lease on `dead_wt`, `gc_worktrees` must NOT delete `overlay2` even if
    // the checkout directory is removed!
    assert!(
        Command::new("git")
            .args(["worktree", "remove", "--force", dead_wt.to_str().unwrap()])
            .current_dir(&main_wt)
            .status()
            .unwrap()
            .success()
    );
    let (removed_while_leased, _) = gc_worktrees(cache.path(), Duration::ZERO).unwrap();
    assert_eq!(removed_while_leased, 0);
    assert!(overlay2.exists());

    // Promoting `s2` detects the byte conflict and preserves both the pool's original bytes and
    // `overlay2`'s copy without merging `other-repo` into the pool's `_remote.repositories`.
    let conflict_res = call(&mut s2, json!({"op":"repo_promote","reactor_groups":[]}));
    assert_eq!(conflict_res["conflicts"], 1);
    assert_eq!(
        fs::read(pool.join("org/example/lib/1.2.0/lib-1.2.0.jar")).unwrap(),
        b"verified-remote-jar"
    );
    assert!(cjar.is_file());
    let pool_tracking_after =
        fs::read_to_string(pool.join("org/example/lib/1.2.0/_remote.repositories")).unwrap();
    assert!(!pool_tracking_after.contains("other-repo"));

    // Once `s2` finishes (dropping the lease), `gc_worktrees` prunes `dead_wt`'s overlay while keeping `main_wt`.
    drop(s2);
    let (removed_after_drop, _) = gc_worktrees(cache.path(), Duration::ZERO).unwrap();
    assert_eq!(removed_after_drop, 1);
    assert!(!overlay2.exists());
    assert!(overlay.exists());

    // `seed_pool` imports verified releases without deleting the source repository.
    let cache2 = tempfile::tempdir().unwrap();
    let seeded = seed_pool(cache2.path(), &pool).unwrap();
    assert_eq!(seeded.promoted_files, 1);
    assert!(
        cache2
            .path()
            .join("m2/org/example/lib/1.2.0/lib-1.2.0.jar")
            .is_file()
    );
    assert!(pool.join("org/example/lib/1.2.0/lib-1.2.0.jar").is_file());
}

#[test]
fn corrupt_large_action_leaves_existing_outputs_untouched_and_heals_truncated_zstd() {
    let cache = tempfile::tempdir().unwrap();
    let dst = tempfile::tempdir().unwrap();
    let store = Store::open(cache.path().into()).unwrap();
    let big = vec![b'a'; 5 * 1024 * 1024]; // 2 files x 5 MiB = 10 MiB > 8 MiB PREFETCH_LIMIT
    let mut files = vec![];
    for (i, name) in ["first.bin", "second.bin"].into_iter().enumerate() {
        let mut bytes = big.clone();
        bytes[0] = b'0' + i as u8;
        let src = cache.path().join(name);
        fs::write(&src, &bytes).unwrap();
        let hash = blake3::hash(&bytes).to_hex().to_string();
        store.put_blob(&hash, &src).unwrap();
        files.push(FileEntry {
            path: name.into(),
            hash,
            size: bytes.len() as u64,
            executable: false,
            encoding: Encoding::Zstd,
        });
    }
    let manifest = Manifest {
        id: "large-action".into(),
        key: "large-key".into(),
        components: Default::default(),
        files,
        state: vec![],
        execution_ns: None,
    };
    let hash2 = &manifest.files[1].hash;
    let blob2 = cache
        .path()
        .join("cas")
        .join(&hash2[..2])
        .join(format!("{hash2}.zst"));
    fs::write(dst.path().join("first.bin"), "untouched").unwrap();
    // Write invalid zstd bytes to second blob; preflight must catch it, delete it, and leave dst clean.
    fs::write(&blob2, b"not-valid-zstd").unwrap();
    assert!(store.restore(&manifest, dst.path()).is_err());
    assert_eq!(
        fs::read(dst.path().join("first.bin")).unwrap(),
        b"untouched"
    );
    assert!(!dst.path().join("second.bin").exists());
    // Truncated zstd blob was unlinked on error, so subsequent restore cleanly misses (`Ok(false)`).
    assert!(!store.restore(&manifest, dst.path()).unwrap());
}

#[test]
fn rejects_traversal_paths_and_input_mutation_during_save_and_replays_state() {
    let cache = tempfile::tempdir().unwrap();
    let wt = tempfile::tempdir().unwrap();
    fs::create_dir_all(wt.path().join("src")).unwrap();
    fs::write(wt.path().join("src/A.java"), "class A {}").unwrap();

    let store = Store::open(cache.path().into()).unwrap();
    let bad_manifest = Manifest {
        id: "bad".into(),
        key: "bad".into(),
        components: Default::default(),
        files: vec![FileEntry {
            path: "../escape.txt".into(),
            hash: "00".repeat(32),
            size: 0,
            executable: false,
            encoding: Encoding::Zstd,
        }],
        state: vec![],
        execution_ns: None,
    };
    assert!(store.restore(&bad_manifest, wt.path()).is_err());

    let mut s = Server::new(store);
    let l = lookup(&mut s, wt.path(), "src");
    let snap = call(
        &mut s,
        json!({"op":"snapshot","dirs":[wt.path().join("target/classes")]}),
    );
    // Simulate concurrent edit to A.java while compiler is running -> save must refuse to poison cache.
    fs::write(wt.path().join("src/A.java"), "class A { int mutated; }").unwrap();
    fs::create_dir_all(wt.path().join("target/classes")).unwrap();
    fs::write(wt.path().join("target/classes/A.class"), "mutated-bytecode").unwrap();
    let save_err = s.handle(
        &json!({
            "op":"save",
            "id":"g:a:compiler:compile:default",
            "key":l["key"],
            "base":wt.path(),
            "snapshot":snap["snapshot"]
        })
        .to_string(),
    );
    assert!(save_err.get("error").is_some(), "{save_err}");

    // Restore original source: must still be a cache miss, then save with recorded Maven state.
    fs::write(wt.path().join("src/A.java"), "class A {}").unwrap();
    let l2 = lookup(&mut s, wt.path(), "src");
    assert_eq!(l2["hit"], false);
    let snap2 = call(
        &mut s,
        json!({"op":"snapshot","dirs":[wt.path().join("target/classes")]}),
    );
    fs::write(wt.path().join("target/classes/A.class"), "clean-bytecode").unwrap();
    call(
        &mut s,
        json!({
            "op":"save",
            "id":"g:a:compiler:compile:default",
            "key":l2["key"],
            "base":wt.path(),
            "snapshot":snap2["snapshot"],
            "state":["artifact:target/classes","compile_root:target/generated-sources/annotations"]
        }),
    );

    let wt_clean = tempfile::tempdir().unwrap();
    fs::create_dir_all(wt_clean.path().join("src")).unwrap();
    fs::write(wt_clean.path().join("src/A.java"), "class A {}").unwrap();
    let hit = lookup(&mut s, wt_clean.path(), "src");
    assert_eq!(hit["hit"], true);
    assert_eq!(
        hit["state"],
        json!([
            "artifact:target/classes",
            "compile_root:target/generated-sources/annotations"
        ])
    );
}
