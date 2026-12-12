use crate::hash::{Component, Hasher, SharedMemo};
use crate::store::{
    FileEntry, Manifest, Snapshot, Store, changed_files, par_map_init, snapshot, validate_rel_path,
};
use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// One request per line on stdin, one JSON response per line on stdout.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Request {
    /// Compute the key for an action and try to restore its outputs under `base`.
    Lookup {
        id: String,
        base: PathBuf,
        #[serde(default)]
        outputs: Vec<PathBuf>,
        components: Vec<Component>,
    },
    /// Record the state of output dirs before running the mojo.
    Snapshot { dirs: Vec<PathBuf> },
    /// Store the files the mojo produced since `snapshot`, under `key`.
    Save {
        id: String,
        key: String,
        base: PathBuf,
        snapshot: u64,
        #[serde(default)]
        state: Vec<String>,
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

    fn dispatch(&mut self, req: Request) -> Result<Value> {
        match req {
            Request::Lookup {
                id,
                base,
                outputs,
                components,
            } => {
                let (key, parts) = self
                    .hasher
                    .key_excluding(&id, &base, &components, &outputs)?;
                if let Some(m) = self.store.get_manifest(&key)
                    && self.store.restore(&m, &base)?
                {
                    self.hasher.invalidate_under(&base);
                    return Ok(json!({
                        "hit": true,
                        "key": key,
                        "files": m.files.len(),
                        "state": m.state,
                    }));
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
                self.keys.insert(
                    key.clone(),
                    PendingLookup {
                        id,
                        base,
                        outputs,
                        components,
                        parts,
                    },
                );
                Ok(json!({ "hit": false, "key": key, "changed": changed, "first": first }))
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
                        let data = std::fs::read(abs)?;
                        let meta = std::fs::metadata(abs)?;
                        let hash = blake3::hash(&data).to_hex().to_string();
                        store.put_blob_bytes(&hash, &data, comp)?;
                        #[cfg(unix)]
                        let executable = {
                            use std::os::unix::fs::PermissionsExt;
                            meta.permissions().mode() & 0o111 != 0
                        };
                        #[cfg(not(unix))]
                        let executable = false;
                        Ok(FileEntry {
                            path: rel.clone(),
                            hash,
                            size: data.len() as u64,
                            executable,
                        })
                    },
                )?;
                let n = files.len();
                self.store.put_manifest(&Manifest {
                    id,
                    key,
                    components,
                    files,
                    state,
                })?;
                self.hasher.invalidate_under(&base);
                Ok(json!({ "stored": n }))
            }
        }
    }

    pub fn run(&mut self, input: impl BufRead, mut output: impl Write) -> Result<()> {
        let trace = std::env::var_os("CACHETERIA_TRACE").is_some();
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
