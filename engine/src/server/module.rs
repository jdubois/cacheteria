use super::{Lookup, Server};
use crate::hash::{Component, Hasher};
use crate::store::{Manifest, Store, snapshot, validate_rel_path};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) struct Goal {
    lookup: Lookup,
    input: String,
    /// Leading entries supplied by earlier goals, in consumer order.
    #[serde(default)]
    edges: Vec<usize>,
}

/// An accelerator, not another owner of blobs. Pin the exact manifests seen by this
/// build: another writer can replace an action with different bytes under the same key.
#[derive(Serialize, Deserialize)]
struct Index {
    key: String,
    members: Vec<(String, String)>,
}

pub(super) struct Module {
    path: PathBuf,
    goals: Vec<Goal>,
    index: Index,
    produced: HashMap<PathBuf, String>,
}

fn fingerprint(m: &Manifest) -> String {
    blake3::hash(&serde_json::to_vec(m).expect("serializable manifest"))
        .to_hex()
        .to_string()
}

fn module_key(hasher: &mut Hasher, base: &Path, goals: &[Goal]) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"cacheteria-module-v1\0");
    for (i, member) in goals.iter().enumerate() {
        let goal = &member.lookup;
        let input = &member.input;
        let edges = &member.edges;
        ensure!(
            goal.base == base
                && !goal.outputs.is_empty()
                && !goal
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::Local)),
            "invalid module goal"
        );
        let mut inputs = goal.components.clone();
        for component in &mut inputs {
            if let Component::Classpath { compile_only, .. } = component {
                // A module hit also reuses runtime results, never just the javac ABI.
                *compile_only = false;
            }
        }
        if !edges.is_empty() {
            let paths = inputs
                .iter_mut()
                .find_map(|component| match component {
                    Component::Classpath { name, entries, .. } if name == input => Some(entries),
                    Component::Ordered { name, paths } if name == input => Some(paths),
                    _ => None,
                })
                .context("missing module inputs")?;
            for (n, &producer) in edges.iter().enumerate() {
                ensure!(
                    producer < i && paths.get(n) == Some(&goals[producer].lookup.outputs[0]),
                    "nonstandard module inputs"
                );
            }
            paths.drain(..edges.len());
        }
        hash.update(&serde_json::to_vec(&(input, edges))?);
        let (key, _) = hasher.key(&goal.id, base, &inputs)?;
        hash.update(key.as_bytes());
        for output in &goal.outputs {
            let relative = output
                .strip_prefix(base)?
                .to_str()
                .context("invalid module output")?;
            validate_rel_path(relative)?;
            hash.update(relative.as_bytes());
            hash.update(&[0]);
        }
    }
    Ok(hash.finalize().to_hex().to_string())
}

impl Module {
    pub(super) fn record(&mut self, m: &Manifest, outputs: &[PathBuf], components: &[Component]) {
        if let Some(goal) = self.goals.get(self.index.members.len())
            && goal.lookup.id == m.id
            && goal.lookup.outputs == outputs
            && goal.lookup.components == components
        {
            self.index.members.push((m.key.clone(), fingerprint(m)));
            for file in &m.files {
                let path = goal.lookup.base.join(&file.path);
                if path.starts_with(&outputs[0]) {
                    self.produced.insert(path, file.hash.clone());
                }
            }
        }
    }

    // Internal inputs are omitted from the module key. Do not learn a shortcut if
    // a later mojo (or a test) added, deleted or rewrote a producer's files.
    fn verify_edges(&self, hasher: &mut Hasher) -> Result<()> {
        let producers: HashSet<_> = self.goals.iter().flat_map(|g| &g.edges).collect();
        for &i in producers {
            let goal = &self.goals[i].lookup;
            let root = &goal.outputs[0];
            let mut remaining = snapshot(std::slice::from_ref(root))?;
            for component in &goal.components {
                if let Component::Ordered { name, paths } = component
                    && name == "output-resources"
                {
                    for path in paths {
                        remaining.remove(path);
                    }
                }
            }
            for (path, digest) in &self.produced {
                if path.starts_with(root) {
                    ensure!(
                        remaining.remove(path).is_some() && hasher.file(path)? == *digest,
                        "module producer output changed"
                    );
                }
            }
            ensure!(remaining.is_empty(), "unexpected module producer output");
        }
        Ok(())
    }

    fn restore(&self, store: &Store, stage: &Path) -> Result<Option<(Vec<String>, usize)>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let Ok(index) = serde_json::from_slice::<Index>(&bytes) else {
            return Ok(None);
        };
        if index.key != self.index.key || index.members.len() != self.goals.len() {
            return Ok(None);
        }
        let mut results = Vec::new();
        let mut files = Vec::new();
        for (member, (key, digest)) in self.goals.iter().zip(index.members) {
            let goal = &member.lookup;
            let Some(m) = store.get_manifest(&key) else {
                return Ok(None);
            };
            if m.id != goal.id
                || m.key != key
                || fingerprint(&m) != digest
                || m.components.contains_key("location > base")
            {
                return Ok(None);
            }
            let mut result = json!({"hit":true, "key":key, "files":m.files.len(), "state":m.state});
            if let Some(ns) = m.execution_ns.filter(|&ns| ns <= i64::MAX as u64) {
                result["execution_ns"] = json!(ns);
            }
            results.push(result.to_string());
            for file in m.files {
                validate_rel_path(&file.path)?;
                let dest = goal.base.join(&file.path);
                ensure!(
                    goal.outputs.iter().any(|out| dest.starts_with(out)),
                    "unexpected module output"
                );
                files.push(file);
            }
        }
        Ok(store
            .restore_files(&files, stage, true)?
            .then_some((results, files.len())))
    }
}

impl Server {
    pub(super) fn lookup_module(
        &mut self,
        stage: PathBuf,
        id: String,
        base: PathBuf,
        goals: Vec<Goal>,
    ) -> Result<Value> {
        self.modules.remove(&base);
        ensure!(
            base.is_absolute()
                && stage.is_absolute()
                && stage != base
                && fs::read_dir(&stage)?.next().is_none()
                && goals.len() >= 2,
            "expected a fresh module stage and multiple goals"
        );
        let key = module_key(&mut self.hasher, &base, &goals)?;
        let module = Module {
            path: self.store.module_path(&id)?,
            goals,
            produced: HashMap::new(),
            index: Index {
                key: key.clone(),
                members: vec![],
            },
        };
        if let Some((results, files)) = module.restore(&self.store, &stage)? {
            self.hasher.invalidate_under(&base);
            Ok(json!({"key":key,"results":results,"files":files}))
        } else {
            self.modules.insert(base, module);
            Ok(json!({"key":key,"results":[],"files":0}))
        }
    }

    pub(super) fn save_module(&mut self, base: PathBuf, key: String) -> Result<Value> {
        let module = self.modules.remove(&base).context("no pending module")?;
        ensure!(
            module.index.key == key && module.index.members.len() == module.goals.len(),
            "incomplete module"
        );
        ensure!(
            module_key(&mut self.hasher, &base, &module.goals)? == key,
            "module inputs changed during execution"
        );
        module.verify_edges(&mut self.hasher)?;
        self.store
            .atomic_write(&module.path, &serde_json::to_vec(&module.index)?)?;
        Ok(json!({"stored":module.goals.len()}))
    }
}
