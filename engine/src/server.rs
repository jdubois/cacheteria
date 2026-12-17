use crate::hash::{Component, Hasher, SharedMemo};
use crate::pool::{open_repo, promote_overlay};
use crate::store::{
    Encoding, FileEntry, LookupMode, Manifest, Snapshot, Store, changed_files, encoding_for,
    executable, par_map_init, snapshot, validate_rel_path,
};
use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

mod module;
use module::{Goal, Module};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: String,
    base: PathBuf,
    #[serde(default)]
    outputs: Vec<PathBuf>,
    #[serde(default)]
    timing: bool,
    #[serde(default)]
    diagnostics: bool,
    #[serde(default)]
    read_only: bool,
    expected_key: Option<String>,
    components: Vec<Component>,
}

/// One request per line on stdin, one JSON response per line on stdout.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Lookup(Lookup),
    /// Older engines must reject this request instead of restoring directly to `base`.
    LookupStaged {
        stage: PathBuf,
        #[serde(flatten)]
        lookup: Lookup,
    },
    LookupModule {
        stage: PathBuf,
        id: String,
        base: PathBuf,
        goals: Vec<Goal>,
    },
    SaveModule {
        base: PathBuf,
        key: String,
    },
    /// A distinct operation makes older engines fail closed rather than restore to live outputs.
    VerifyOutputs {
        expected: Vec<String>,
        #[serde(flatten)]
        lookup: Lookup,
    },
    /// Record the state of output dirs before running the mojo.
    Snapshot {
        dirs: Vec<PathBuf>,
    },
    /// Store the files the mojo produced since `snapshot`, under `key`.
    Save {
        id: String,
        key: String,
        base: PathBuf,
        snapshot: u64,
        #[serde(default)]
        state: Vec<String>,
        execution_ns: Option<u64>,
    },
    /// Initialize the worktree-isolated Maven local repository overlay + shared tail pool.
    RepoOpen {
        worktree: PathBuf,
    },
    /// Promote checksum-verified remote releases from the opened overlay into `<store>/m2`.
    RepoPromote {
        #[serde(default)]
        reactor_groups: Vec<String>,
        #[serde(default)]
        remote_repos: Vec<String>,
    },
}

struct PendingLookup {
    id: String,
    base: PathBuf,
    outputs: Vec<PathBuf>,
    components: Vec<Component>,
    parts: BTreeMap<String, String>,
}

pub struct Server {
    store: Store,
    hasher: Hasher,
    snapshots: HashMap<u64, (Vec<PathBuf>, Snapshot)>,
    keys: HashMap<String, PendingLookup>,
    modules: HashMap<PathBuf, Module>,
    repo_session: Option<(String, File)>,
    next: u64,
}

impl Server {
    pub fn new(store: Store) -> Self {
        let hasher = Hasher::with_store(store.clone());
        Server {
            store,
            hasher,
            snapshots: HashMap::new(),
            keys: HashMap::new(),
            modules: HashMap::new(),
            repo_session: None,
            next: 1,
        }
    }

    pub fn with_shared_memo(store: Store, shared: Arc<SharedMemo>) -> Self {
        let hasher = Hasher::with_store_and_shared(store.clone(), shared);
        Server {
            store,
            hasher,
            snapshots: HashMap::new(),
            keys: HashMap::new(),
            modules: HashMap::new(),
            repo_session: None,
            next: 1,
        }
    }

    pub fn handle(&mut self, line: &str) -> Value {
        match serde_json::from_str::<Request>(line)
            .map_err(|e| anyhow!(e))
            .and_then(|r| self.dispatch(r))
        {
            Ok(v) => v,
            Err(e) => json!({ "error": format!("{e:#}") }),
        }
    }

    fn lookup(&mut self, lookup: Lookup, mode: LookupMode) -> Result<Value> {
        let Lookup {
            id,
            base,
            outputs,
            timing,
            diagnostics,
            read_only,
            expected_key,
            components,
        } = lookup;
        let start = crate::trace::start();
        let (key, parts) = self
            .hasher
            .key_excluding(&id, &base, &components, &outputs)?;
        crate::trace::finish(start, "key");
        if expected_key.is_some_and(|expected| expected != key) {
            bail!("test inputs changed during wait");
        }
        // Diagnostic fields never participate in a key or a stored manifest. Keep the
        // flat wire format and only expose digests, not input values or external paths.
        let mut reply = json!({ "key": key });
        if diagnostics {
            let mut inputs = Vec::new();
            for c in &components {
                let name = c.name();
                if !name.starts_with("test-env-") {
                    inputs.extend([name.to_owned(), parts[name].clone()]);
                }
            }
            const LIMIT: usize = 256;
            for (name, hash) in parts.iter().filter(|(name, _)| {
                name.starts_with("classpath > ") || name.starts_with("sources > ")
            }) {
                if inputs.len() >= LIMIT * 2 {
                    inputs.extend(["[truncated]".to_owned(), "true".to_owned()]);
                    break;
                }
                inputs.extend([name.clone(), hash.clone()]);
            }
            reply["fingerprints"] = json!(inputs);
        }
        let verify = matches!(mode, LookupMode::Verify(_));
        if let Some(m) = self
            .store
            .lookup(&id, &key, &parts, &base, &outputs, &mode)?
        {
            if !verify && let Some(module) = self.modules.get_mut(&base) {
                module.record(&m, &outputs, &components);
            }
            self.hasher.invalidate_under(&base);
            reply["hit"] = json!(true);
            reply[if verify { "verified" } else { "files" }] = json!(m.files.len());
            reply["state"] = json!(m.state);
            if timing && let Some(ns) = m.execution_ns.filter(|&ns| ns <= i64::MAX as u64) {
                reply["execution_ns"] = json!(ns);
            }
            return Ok(reply);
        }
        let prev = self.store.latest(&id);
        let first = prev.is_none();
        let changed: Vec<String> = match prev {
            Some(prev) => parts
                .iter()
                .filter(|(k, v)| prev.components.get(*k) != Some(*v))
                .map(|(k, _)| k.clone())
                .chain(
                    prev.components
                        .keys()
                        .filter(|k| !parts.contains_key(*k))
                        .cloned(),
                )
                .collect(),
            None => vec![],
        };
        if !read_only && !verify {
            self.keys.insert(
                key,
                PendingLookup {
                    id,
                    base,
                    outputs,
                    components,
                    parts,
                },
            );
        }
        reply["hit"] = json!(false);
        reply["changed"] = json!(changed);
        reply["first"] = json!(first);
        Ok(reply)
    }

    fn dispatch(&mut self, req: Request) -> Result<Value> {
        match req {
            Request::LookupModule {
                stage,
                id,
                base,
                goals,
            } => self.lookup_module(stage, id, base, goals),
            Request::SaveModule { base, key } => self.save_module(base, key),
            Request::Lookup(lookup) => self.lookup(lookup, LookupMode::Restore),
            Request::LookupStaged { stage, lookup } => {
                if !stage.is_absolute() || !stage.is_dir() || stage == lookup.base {
                    bail!("expected a separate absolute staging directory");
                }
                self.lookup(lookup, LookupMode::Staged(stage))
            }
            Request::VerifyOutputs { expected, lookup } => {
                if !lookup.base.is_absolute() || lookup.outputs.is_empty() || expected.is_empty() {
                    bail!("verification requires an absolute base, outputs and expected files");
                }
                self.lookup(lookup, LookupMode::Verify(expected))
            }
            Request::Snapshot { dirs } => {
                let id = self.next;
                self.next += 1;
                let snap = snapshot(&dirs)?;
                self.snapshots.insert(id, (dirs, snap));
                Ok(json!({ "snapshot": id }))
            }
            Request::Save {
                id,
                key,
                base,
                snapshot,
                state,
                execution_ns,
            } => {
                let (dirs, before) = self
                    .snapshots
                    .remove(&snapshot)
                    .ok_or_else(|| anyhow!("unknown snapshot {snapshot}"))?;
                let pending = self
                    .keys
                    .remove(&key)
                    .ok_or_else(|| anyhow!("save without lookup for {key}"))?;
                if pending.id != id || pending.base != base {
                    bail!("save metadata mismatch for {key}");
                }
                for entry in &state {
                    let Some((_, rel)) = entry.split_once(':') else {
                        bail!("invalid state entry: {entry}");
                    };
                    validate_rel_path(rel)?;
                }
                let pending_id = pending.id.clone();
                let pending_base = pending.base.clone();
                let pending_outputs = pending.outputs.clone();
                let pending_components = pending.components.clone();
                let components = pending.parts.clone();
                // Re-verify that inputs did not mutate while the mojo was executing.
                let (recomputed, _) = self.hasher.key_excluding(
                    &pending_id,
                    &pending_base,
                    &pending_components,
                    &pending_outputs,
                )?;
                if recomputed != key {
                    bail!("inputs changed during execution of {id}; refusing to cache");
                }
                let changed = changed_files(&dirs, &before, &base)?;
                let store = &self.store;
                let files = par_map_init(
                    &changed,
                    || Ok(zstd::bulk::Compressor::new(3)?),
                    |comp, (abs, rel)| {
                        let meta = std::fs::metadata(abs)?;
                        let encoding = encoding_for(abs, meta.len());
                        let hash = match encoding {
                            Encoding::Zstd => {
                                let data = std::fs::read(abs)?;
                                let h = blake3::hash(&data).to_hex().to_string();
                                store.put_blob_bytes(&h, &data, comp)?;
                                h
                            }
                            Encoding::Raw => {
                                let mut h = blake3::Hasher::new();
                                h.update_mmap(abs)?;
                                let hex = h.finalize().to_hex().to_string();
                                store.put_raw_blob(&hex, abs)?;
                                hex
                            }
                        };
                        Ok(FileEntry {
                            path: rel.clone(),
                            hash,
                            size: meta.len(),
                            executable: executable(&meta),
                            encoding,
                        })
                    },
                )?;
                let n = files.len();
                let manifest = Manifest {
                    id,
                    key,
                    components,
                    files,
                    state,
                    execution_ns,
                };
                self.store.put_manifest(&manifest)?;
                if let Some(module) = self.modules.get_mut(&base) {
                    module.record(&manifest, &pending_outputs, &pending_components);
                }
                self.hasher.invalidate_under(&base);
                Ok(json!({ "stored": n }))
            }
            Request::RepoOpen { worktree } => {
                let opened = open_repo(&self.store.root, &worktree)?;
                let id = opened.id;
                let overlay = opened.overlay;
                let pool = opened.pool;
                self.repo_session = Some((id.clone(), opened.lease));
                Ok(json!({
                    "worktree_id": id,
                    "overlay": overlay,
                    "pool": pool,
                }))
            }
            Request::RepoPromote {
                reactor_groups,
                remote_repos,
            } => {
                let Some((wt_id, lease)) = self.repo_session.take() else {
                    return Ok(json!({
                        "promoted": 0,
                        "promoted_bytes": 0,
                        "reclaimed": 0,
                        "conflicts": 0,
                    }));
                };
                let st = promote_overlay(
                    &self.store.root,
                    &wt_id,
                    &reactor_groups,
                    &remote_repos,
                    Some(lease),
                )?;
                Ok(json!({
                    "promoted": st.promoted_files,
                    "promoted_bytes": st.promoted_bytes,
                    "reclaimed": st.reclaimed_files,
                    "conflicts": st.conflicts,
                }))
            }
        }
    }

    pub fn run(&mut self, input: impl BufRead, mut output: impl Write) -> Result<()> {
        let trace = *crate::trace::ENABLED;
        let mut timings: BTreeMap<String, (u32, std::time::Duration)> = BTreeMap::new();
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let start = std::time::Instant::now();
            let resp = self.handle(&line);
            if trace {
                let op = line.split('"').nth(3).unwrap_or("?").to_string();
                let t = timings.entry(op).or_default();
                t.0 += 1;
                t.1 += start.elapsed();
            }
            writeln!(output, "{resp}")?;
            output.flush()?;
        }
        for (op, (n, d)) in timings {
            eprintln!("[cacheteria-trace] {op}: {n} calls, {d:?}");
        }
        Ok(())
    }
}
