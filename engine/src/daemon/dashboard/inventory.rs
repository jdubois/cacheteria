//! Inspect local files without touching the modification times used for eviction.
use crate::pool::WorktreeMeta;
use crate::store::{Manifest, Store, validate_rel_path};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

#[derive(Default, Serialize)]
struct Inventory {
    output_bytes: u64,
    metadata_bytes: u64,
    fixture_bytes: u64,
    pool_bytes: u64,
    worktree_bytes: u64,
    blobs: usize,
    overlays: usize,
    skipped: usize,
    entries: Vec<Entry>,
    pool: BTreeMap<String, Vec<FileSize>>,
    worktrees: BTreeMap<String, Worktree>,
}

#[derive(Serialize)]
struct FileSize {
    path: String,
    size: u64,
}

#[derive(Default, Serialize)]
struct Worktree {
    name: Option<String>,
    files: Vec<FileSize>,
}

fn checkout_name(path: &Path, id: &str) -> Result<String> {
    let meta: WorktreeMeta = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(meta.id == id, "misplaced worktree metadata");
    Ok(meta
        .worktree
        .file_name()
        .context("missing checkout name")?
        .to_string_lossy()
        .into_owned())
}

#[derive(Serialize)]
struct Entry {
    id: String,
    key: String,
    files: usize,
    bytes: u64,
}

fn manifest(store: &Store, path: &Path) -> Result<Manifest> {
    // Store::get_manifest marks the entry as used, even for a read.
    let m: Manifest = serde_json::from_slice(&fs::read(path)?)?;
    blake3::Hash::from_hex(&m.key)?;
    ensure!(store.manifest_path(&m.key)? == path, "misplaced manifest");
    for file in &m.files {
        validate_rel_path(&file.path)?;
    }
    Ok(m)
}

fn entry(store: &Store, path: &Path) -> Result<Entry> {
    let m = manifest(store, path)?;
    let bytes = m
        .files
        .iter()
        .try_fold(0u64, |n, f| n.checked_add(f.size))
        .context("invalid output size")?;
    Ok(Entry {
        id: m.id,
        key: m.key,
        files: m.files.len(),
        bytes,
    })
}

pub(super) fn scan(store: &Store) -> Result<String> {
    let mut inventory = Inventory::default();
    for dir in [
        "cas",
        "ac",
        "idx",
        "jar",
        "stat",
        "m2",
        "worktrees",
        "fixtures",
    ] {
        let root = store.root.join(dir);
        if matches!(dir, "m2" | "worktrees" | "fixtures") && !root.try_exists()? {
            continue;
        }
        for item in WalkDir::new(&root).follow_root_links(false) {
            let item = match item {
                Ok(item) => item,
                Err(e) if e.depth() == 0 => return Err(e.into()),
                Err(_) => {
                    inventory.skipped += 1;
                    continue;
                }
            };
            if dir == "worktrees" && item.depth() == 1 && item.file_type().is_dir() {
                let id = item.file_name().to_string_lossy();
                if !id.starts_with('.') {
                    inventory.worktrees.entry(id.into_owned()).or_default();
                }
            }
            if !item.file_type().is_file() {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                inventory.skipped += 1;
                continue;
            };
            match dir {
                "fixtures" => {
                    if matches!(
                        item.path()
                            .strip_prefix(&root)?
                            .iter()
                            .next()
                            .and_then(|s| s.to_str()),
                        Some("cas" | "ac" | "idx" | "jar" | "stat")
                    ) {
                        inventory.fixture_bytes += meta.len();
                    }
                }
                "cas" => {
                    inventory.output_bytes += meta.len();
                    inventory.blobs += 1;
                }
                "m2" => {
                    inventory.pool_bytes += meta.len();
                    let directory = item
                        .path()
                        .strip_prefix(&root)?
                        .parent()
                        .context("missing pool directory")?;
                    inventory
                        .pool
                        .entry(directory.to_string_lossy().into_owned())
                        .or_default()
                        .push(FileSize {
                            path: item.file_name().to_string_lossy().into_owned(),
                            size: meta.len(),
                        });
                }
                "worktrees" => {
                    inventory.worktree_bytes += meta.len();
                    let mut parts = item.path().strip_prefix(&root)?.iter();
                    let Some(id) = parts.next() else {
                        continue;
                    };
                    // Shared bookkeeping such as .locks/ has no checkout.
                    let id = id.to_string_lossy();
                    let Some(tree) = inventory.worktrees.get_mut(id.as_ref()) else {
                        continue;
                    };
                    let path = parts.as_path();
                    if path == Path::new("meta.json") {
                        match checkout_name(item.path(), &id) {
                            Ok(name) => tree.name = Some(name),
                            Err(_) => inventory.skipped += 1,
                        }
                    }
                    tree.files.push(FileSize {
                        path: path.to_string_lossy().into_owned(),
                        size: meta.len(),
                    });
                }
                _ => inventory.metadata_bytes += meta.len(),
            }
            if dir == "ac" {
                match entry(store, item.path()) {
                    Ok(entry) => inventory.entries.push(entry),
                    Err(_) => inventory.skipped += 1,
                }
            }
        }
    }
    inventory.overlays = inventory.worktrees.len();
    Ok(serde_json::to_string(&inventory)?)
}

pub(super) fn outputs(store: &Store, key: &str) -> Result<String> {
    blake3::Hash::from_hex(key)?;
    let path = store.manifest_path(key)?;
    ensure!(path.symlink_metadata()?.is_file(), "not a manifest file");
    let m = manifest(store, &path)?;
    let files: Vec<_> = m
        .files
        .into_iter()
        .map(|f| FileSize {
            path: f.path,
            size: f.size,
        })
        .collect();
    Ok(serde_json::to_string(&files)?)
}
