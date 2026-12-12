use crate::hash::{Component, Hasher};
use crate::pool::{open_repo, promote_overlay};
use crate::store::{
    FileEntry, Manifest, Snapshot, Store, changed_files, encoding_for, par_map, snapshot,
};
use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// One request per line on stdin, one JSON response per line on stdout.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    /// Compute the key for an action and try to restore its outputs under `base`.
    Lookup {
        id: String,
        base: PathBuf,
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
    },
    /// Initialize the worktree-isolated Maven local repository overlay + shared tail pool.
    RepoOpen { worktree: PathBuf },
    /// Promote checksum-verified remote releases from the opened overlay into `<store>/m2`.
    RepoPromote {
        #[serde(default)]
        reactor_groups: Vec<String>,
        #[serde(default)]
        remote_repos: Vec<String>,
    },
}

pub struct Server {
    store: Store,
    hasher: Hasher,
    snapshots: HashMap<u64, (Vec<PathBuf>, Snapshot)>,
    keys: HashMap<String, BTreeMap<String, String>>,
    repo_session: Option<(String, File)>,
    next: u64,
}

impl Server {
    pub fn new(store: Store) -> Self {
        Server {
            store,
            hasher: Hasher::default(),
            snapshots: HashMap::new(),
            keys: HashMap::new(),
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

    fn dispatch(&mut self, req: Request) -> Result<Value> {
        match req {
            Request::Lookup {
                id,
                base,
                components,
            } => {
                let (key, parts) = self.hasher.key(&id, &base, &components)?;
                if let Some(m) = self.store.get_manifest(&key)
                    && self.store.restore(&m, &base)?
                {
                    return Ok(json!({ "hit": true, "key": key, "files": m.files.len() }));
                }
                let changed: Vec<String> = match self.store.latest(&id) {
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
                self.keys.insert(key.clone(), parts);
                Ok(
                    json!({ "hit": false, "key": key, "changed": changed, "first": self.store.latest(&id).is_none() }),
                )
            }
            Request::Snapshot { dirs } => {
                let id = self.next;
                self.next += 1;
                let snap = snapshot(&dirs);
                self.snapshots.insert(id, (dirs, snap));
                Ok(json!({ "snapshot": id }))
            }
            Request::Save {
                id,
                key,
                base,
                snapshot,
            } => {
                let (dirs, before) = self
                    .snapshots
                    .remove(&snapshot)
                    .ok_or_else(|| anyhow!("unknown snapshot {snapshot}"))?;
                let components = self
                    .keys
                    .remove(&key)
                    .ok_or_else(|| anyhow!("save without lookup for {key}"))?;
                let changed: Vec<_> = changed_files(&dirs, &before, &base)
                    .into_iter()
                    .filter(|(abs, _)| abs.starts_with(&base))
                    .collect();
                let store = &self.store;
                let files = par_map(&changed, |(abs, rel)| {
                    let meta = std::fs::metadata(abs)?;
                    let encoding = encoding_for(abs, meta.len());
                    let mut h = blake3::Hasher::new();
                    h.update_mmap(abs)?;
                    let hash = h.finalize().to_hex().to_string();
                    store.put_blob_with(&hash, abs, encoding)?;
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
                        size: meta.len(),
                        executable,
                        encoding,
                    })
                })?;
                let n = files.len();
                self.store.put_manifest(&Manifest {
                    id,
                    key,
                    components,
                    files,
                })?;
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
