//! Worktree-isolated local Maven repository overlays backed by one shared, read-only
//! third-party release pool (`<store>/m2`).
//!
//! Each Git worktree gets its own standard-layout Maven repository head under
//! `<store>/worktrees/<id>/m2` (holding local `mvn install` artifacts, `-SNAPSHOT`s, and
//! mutable tracking files) while reading immutable third-party releases directly from
//! `<store>/m2` via `maven.repo.local.tail`. Verified remote releases downloaded into an
//! overlay are promoted atomically into `<store>/m2` with dual Resolver 1.x + 2.x tracking
//! keys so Maven 3.9, 3.10, 4.0 and forked `@QuarkusTest` JVMs share them immediately
//! while preserving repository-origin availability checks.

use crate::sha::{sha1_bytes, sha1_file, sha256_file};
use crate::store::{dir_size, par_map};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

static POOL_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Canonical Maven Central URL hash (`sha1("https://repo.maven.apache.org/maven2")`) used by Resolver 2.x.
const CENTRAL_URL_SHA1: &str = "8fac3ebd6edbaca3c794783fa38088af0aa128e7";

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorktreeMeta {
    pub id: String,
    pub worktree: PathBuf,
    pub git_dir: Option<PathBuf>,
    pub git_common_dir: Option<PathBuf>,
    pub updated_secs: u64,
}

#[derive(Debug)]
pub struct OpenRepo {
    pub id: String,
    pub overlay: PathBuf,
    pub pool: PathBuf,
    pub lease: File,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PromoteStats {
    pub promoted_files: usize,
    pub promoted_bytes: u64,
    pub reclaimed_files: usize,
    pub conflicts: usize,
}

pub fn pool_dir(store_root: &Path) -> PathBuf {
    store_root.join("m2")
}

pub fn worktrees_dir(store_root: &Path) -> PathBuf {
    store_root.join("worktrees")
}

fn worktree_locks_dir(store_root: &Path) -> PathBuf {
    worktrees_dir(store_root).join(".locks")
}

fn worktree_lock_path(store_root: &Path, id: &str) -> PathBuf {
    worktree_locks_dir(store_root).join(format!("{id}.lock"))
}

pub fn valid_worktree_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn read_worktree_meta(dir: &Path, id: &str) -> Result<WorktreeMeta> {
    ensure!(valid_worktree_id(id), "invalid worktree ID");
    ensure!(
        dir.symlink_metadata()?.file_type().is_dir(),
        "not a worktree directory"
    );
    let path = dir.join("meta.json");
    ensure!(
        path.symlink_metadata()?.file_type().is_file(),
        "not a metadata file"
    );
    let meta: WorktreeMeta = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        meta.id == id && worktree_id(&meta.worktree, meta.git_dir.as_deref()) == id,
        "worktree metadata does not match ID"
    );
    Ok(meta)
}

pub fn list_worktrees(store_root: &Path) -> Result<Vec<WorktreeMeta>> {
    let root = worktrees_dir(store_root);
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let id = name.to_string_lossy();
        if id.starts_with('.') {
            continue;
        }
        entries.push(read_worktree_meta(&entry.path(), &id)?);
    }
    entries.sort_by(|a, b| a.worktree.cmp(&b.worktree).then(a.id.cmp(&b.id)));
    Ok(entries)
}

/// Remove one private overlay while holding the same exclusive lease used by GC.
/// Returns false when a build is using it; a missing or invalid target is an error.
pub fn purge_worktree(store_root: &Path, id: &str) -> Result<bool> {
    ensure!(valid_worktree_id(id), "invalid worktree ID");
    let store_abs = canonical_path(store_root);
    let dir = worktrees_dir(&store_abs).join(id);
    let locks = worktree_locks_dir(&store_abs);
    fs::create_dir_all(&locks)?;
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(worktree_lock_path(&store_abs, id))?;
    match lease.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    // Validate under the lease: an earlier GC/purge may have removed this overlay.
    let _meta = read_worktree_meta(&dir, id)?;
    fs::remove_dir_all(&dir)?;
    Ok(true)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn canonical_path(p: &Path) -> PathBuf {
    let canon = fs::canonicalize(p)
        .or_else(|_| std::path::absolute(p))
        .unwrap_or_else(|_| p.to_path_buf());
    #[cfg(windows)]
    if let Some(s) = canon.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
        {
            return PathBuf::from(rest);
        }
    }
    canon
}

/// Walks up from `start` to the nearest enclosing Git checkout/worktree root, if any.
pub fn resolve_worktree(start: &Path) -> (PathBuf, Option<PathBuf>, Option<PathBuf>) {
    let canon = canonical_path(start);
    let mut cur = canon.as_path();
    loop {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            let gd = canonical_path(&dot_git);
            return (cur.to_path_buf(), Some(gd.clone()), Some(gd));
        }
        if dot_git.is_file()
            && let Ok(text) = fs::read_to_string(&dot_git)
            && let Some(raw) = text
                .lines()
                .find_map(|l| l.strip_prefix("gitdir:").map(str::trim))
        {
            let gd = canonical_path(&cur.join(raw));
            let common = fs::read_to_string(gd.join("commondir"))
                .ok()
                .map(|c| canonical_path(&gd.join(c.trim())))
                .unwrap_or_else(|| gd.clone());
            return (cur.to_path_buf(), Some(gd), Some(common));
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
    }
    (canon, None, None)
}

pub fn worktree_id(worktree: &Path, git_dir: Option<&Path>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"cacheteria-wt-v1\0");
    h.update(worktree.to_string_lossy().as_bytes());
    h.update(&[0]);
    if let Some(gd) = git_dir {
        h.update(gd.to_string_lossy().as_bytes());
    }
    h.finalize().to_hex()[..16].to_string()
}

fn next_tmp(tmp_dir: &Path, prefix: &str) -> Result<PathBuf> {
    fs::create_dir_all(tmp_dir)?;
    Ok(tmp_dir.join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        POOL_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    )))
}

fn atomic_write_in(tmp_dir: &Path, dest: &Path, data: &[u8], read_only_unix: bool) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = next_tmp(tmp_dir, "pool")?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
    }
    if let Err(e) = set_mode(&tmp, read_only_unix) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn atomic_cow_copy(tmp_dir: &Path, src: &Path, dest: &Path, read_only_unix: bool) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = next_tmp(tmp_dir, "cow")?;
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = set_mode(&tmp, read_only_unix) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, read_only: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if read_only { 0o444 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)]
fn set_mode(path: &Path, _read_only: bool) -> Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn file_blake3(path: &Path) -> Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update_mmap(path)?;
    Ok(h.finalize())
}

/// Opens or initializes the isolated overlay for `start` and acquires a shared build lease.
///
/// The lock file lives under `<store>/worktrees/.locks/<id>.lock` (outside the deletable
/// `<store>/worktrees/<id>/` directory) and is acquired BEFORE creating or touching the
/// overlay so `gc_worktrees` can never delete a newly opened overlay mid-initialization.
pub fn open_repo(store_root: &Path, start: &Path) -> Result<OpenRepo> {
    fs::create_dir_all(store_root).with_context(|| format!("creating {}", store_root.display()))?;
    let store_abs = canonical_path(store_root);
    let (wt_root, git_dir, git_common_dir) = resolve_worktree(start);
    let id = worktree_id(&wt_root, git_dir.as_deref());
    let locks_dir = worktree_locks_dir(&store_abs);
    fs::create_dir_all(&locks_dir).with_context(|| format!("creating {}", locks_dir.display()))?;

    let lease_path = worktree_lock_path(&store_abs, &id);
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lease_path)
        .with_context(|| format!("opening {}", lease_path.display()))?;
    lease
        .lock_shared()
        .with_context(|| format!("acquiring shared lease on {}", lease_path.display()))?;

    let pool = pool_dir(&store_abs);
    let wt_base = worktrees_dir(&store_abs).join(&id);
    let overlay = wt_base.join("m2");
    for d in [&pool, &overlay, &store_abs.join("tmp")] {
        fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }

    let meta = WorktreeMeta {
        id: id.clone(),
        worktree: wt_root,
        git_dir,
        git_common_dir,
        updated_secs: now_secs(),
    };
    atomic_write_in(
        &store_abs.join("tmp"),
        &wt_base.join("meta.json"),
        &serde_json::to_vec(&meta)?,
        false,
    )?;

    Ok(OpenRepo {
        id,
        overlay,
        pool,
        lease,
    })
}

/// Promotes verified remote release artifacts from a worktree overlay into `<store>/m2`
/// once no other build holds a lease on the same worktree overlay.
pub fn promote_overlay(
    store_root: &Path,
    wt_id: &str,
    reactor_groups: &[String],
    remote_repos: &[String],
    lease: Option<File>,
) -> Result<PromoteStats> {
    drop(lease);
    let store_abs = canonical_path(store_root);
    let wt_base = worktrees_dir(&store_abs).join(wt_id);
    let overlay = wt_base.join("m2");
    if !overlay.is_dir() {
        return Ok(PromoteStats::default());
    }

    let pool = pool_dir(&store_abs);
    fs::create_dir_all(&pool)?;
    let promote_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(pool.join(".promote.lock"))?;
    promote_lock.lock()?;

    // Acquire exclusive ownership of the worktree AFTER `.promote.lock`: if another Maven build is
    // still active in this worktree, skip promotion rather than racing an in-flight writer.
    let lock_path = worktree_lock_path(&store_abs, wt_id);
    let Ok(wt_lock) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return Ok(PromoteStats::default());
    };
    match wt_lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => {
            return Ok(PromoteStats::default());
        }
    }

    let stats = promote_maven_tree(
        &store_abs,
        &overlay,
        &pool,
        reactor_groups,
        remote_repos,
        true,
    )?;
    drop(wt_lock);
    drop(promote_lock);
    Ok(stats)
}

/// Imports verified third-party release artifacts from an existing local repository (e.g. `~/.m2/repository`).
pub fn seed_pool(store_root: &Path, source_repo: &Path) -> Result<PromoteStats> {
    fs::create_dir_all(store_root).with_context(|| format!("creating {}", store_root.display()))?;
    let store_abs = canonical_path(store_root);
    let pool = pool_dir(&store_abs);
    fs::create_dir_all(&pool)?;
    if !source_repo.is_dir() {
        return Ok(PromoteStats::default());
    }
    let promote_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(pool.join(".promote.lock"))?;
    promote_lock.lock()?;
    promote_maven_tree(&store_abs, source_repo, &pool, &[], &[], false)
}

fn build_repo_url_hashes(remote_repos: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("central".to_string(), CENTRAL_URL_SHA1.to_string());
    for entry in remote_repos {
        if let Some((id, url)) = entry.split_once('=') {
            let id = id.trim();
            let url = url.trim();
            if !id.is_empty() && !url.is_empty() {
                map.insert(repo_id_to_segment(id), sha1_bytes(url.as_bytes()));
            }
        }
    }
    map
}

fn repo_id_to_segment(id: &str) -> String {
    id.chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '"' | '<' | '>' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect()
}

fn promote_maven_tree(
    store_root: &Path,
    source: &Path,
    pool: &Path,
    reactor_groups: &[String],
    remote_repos: &[String],
    reclaim_source: bool,
) -> Result<PromoteStats> {
    let tmp_dir = store_root.join("tmp");
    let url_hashes = build_repo_url_hashes(remote_repos);
    let excluded_prefixes: Vec<String> = reactor_groups
        .iter()
        .map(|g| g.trim().replace('.', "/"))
        .filter(|g| !g.is_empty())
        .collect();

    let mut tracking_dirs = vec![];
    for e in WalkDir::new(source)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        if e.file_type().is_file()
            && e.file_name() == "_remote.repositories"
            && let Some(parent) = e.path().parent()
        {
            tracking_dirs.push(parent.to_path_buf());
        }
    }

    // One worker owns a complete GAV so tracking-file merges are serialized.
    let results = par_map(&tracking_dirs, |dir| {
        let mut stats = PromoteStats::default();
        let Ok(rel) = dir.strip_prefix(source) else {
            return Ok(stats);
        };
        if !eligible_gav_rel(rel, &excluded_prefixes) {
            return Ok(stats);
        }
        let Ok(tracking_text) = fs::read_to_string(dir.join("_remote.repositories")) else {
            return Ok(stats);
        };
        let remote_files = parse_remote_origins(&tracking_text, &url_hashes);
        if remote_files.is_empty() {
            return Ok(stats);
        }
        let dst_dir = pool.join(rel);
        let mut reclaimable = Vec::new();

        for (filename, repos) in &remote_files {
            if !eligible_artifact_filename(filename) {
                continue;
            }
            let src_file = dir.join(filename);
            let Ok(meta) = fs::metadata(&src_file) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }

            if !dir.join(format!("{filename}.sha256")).is_file()
                && !dir.join(format!("{filename}.sha1")).is_file()
            {
                continue;
            }

            // Stage first and verify checksums against the staged copy to prevent TOCTOU races.
            let staged = next_tmp(&tmp_dir, "stage")?;
            if fs::copy(&src_file, &staged).is_err() {
                let _ = fs::remove_file(&staged);
                continue;
            }
            let verified = match verify_staged_checksum(dir, filename, &staged) {
                Ok(Some(v)) => v,
                Ok(None) | Err(_) => {
                    let _ = fs::remove_file(&staged);
                    continue;
                }
            };

            let dst_file = dst_dir.join(filename);
            if dst_file.exists() {
                let same = match (file_blake3(&dst_file), file_blake3(&staged)) {
                    (Ok(a), Ok(b)) => a == b,
                    _ => false,
                };
                let _ = fs::remove_file(&staged);
                if !same {
                    // Existing pooled artifact has different bytes: refuse to merge provenance or delete overlay copy.
                    stats.conflicts += 1;
                    continue;
                }
                for (sc_name, sc_content) in &verified {
                    let dst_sc = dst_dir.join(sc_name);
                    if !dst_sc.exists() {
                        let _ = atomic_write_in(&tmp_dir, &dst_sc, sc_content.as_bytes(), true);
                    }
                }
                let mut single = BTreeMap::new();
                single.insert(filename.clone(), repos.clone());
                merge_tracking_file(&tmp_dir, &dst_dir.join("_remote.repositories"), &single)?;
                reclaimable.push(filename.clone());
                continue;
            }

            // Publish checksum sidecars and `_remote.repositories` BEFORE exposing the artifact file
            // so concurrent readers never observe an untracked artifact file in the pool.
            fs::create_dir_all(&dst_dir)?;
            for (sc_name, sc_content) in &verified {
                let dst_sc = dst_dir.join(sc_name);
                if !dst_sc.exists() {
                    atomic_write_in(&tmp_dir, &dst_sc, sc_content.as_bytes(), true)?;
                }
            }
            let asc = format!("{filename}.asc");
            if dir.join(&asc).is_file() && !dst_dir.join(&asc).exists() {
                let _ = atomic_cow_copy(&tmp_dir, &dir.join(&asc), &dst_dir.join(&asc), true);
            }
            let mut single = BTreeMap::new();
            single.insert(filename.clone(), repos.clone());
            merge_tracking_file(&tmp_dir, &dst_dir.join("_remote.repositories"), &single)?;

            if let Err(e) =
                set_mode(&staged, true).and_then(|()| Ok(fs::rename(&staged, &dst_file)?))
            {
                let _ = fs::remove_file(&staged);
                return Err(e);
            }
            stats.promoted_files += 1;
            stats.promoted_bytes += meta.len();
            reclaimable.push(filename.clone());
        }

        if reclaim_source && !reclaimable.is_empty() {
            for filename in &reclaimable {
                if fs::remove_file(dir.join(filename)).is_ok() {
                    stats.reclaimed_files += 1;
                }
                for ext in [".sha1", ".sha256", ".asc"] {
                    let _ = fs::remove_file(dir.join(format!("{filename}{ext}")));
                }
            }
            clean_empty_gav_dir(source, dir);
        }
        Ok(stats)
    })?;
    let mut stats = PromoteStats::default();
    for part in results {
        stats.promoted_files += part.promoted_files;
        stats.promoted_bytes += part.promoted_bytes;
        stats.reclaimed_files += part.reclaimed_files;
        stats.conflicts += part.conflicts;
    }

    Ok(stats)
}

fn eligible_gav_rel(rel: &Path, excluded_prefixes: &[String]) -> bool {
    if !safe_rel_path(rel) {
        return false;
    }
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if parts.len() < 3 {
        return false;
    }
    if parts.iter().any(|p| p.starts_with('.')) {
        return false;
    }
    let version = parts.last().unwrap();
    if is_snapshot_version(version) {
        return false;
    }
    let slash = parts.join("/");
    for ex in excluded_prefixes {
        if slash == *ex || slash.starts_with(&format!("{ex}/")) {
            return false;
        }
    }
    true
}

/// Matches Maven Resolver's snapshot rules: `SNAPSHOT` suffix (case-insensitive) or timestamped
/// snapshot versions (`-<YYYYMMDD>.<HHMMSS>-<buildNumber>`).
pub fn is_snapshot_version(version: &str) -> bool {
    let upper = version.to_ascii_uppercase();
    if upper.ends_with("SNAPSHOT") || upper.contains("-SNAPSHOT") {
        return true;
    }
    if let Some((prefix, build)) = version.rsplit_once('-')
        && !build.is_empty()
        && build.bytes().all(|b| b.is_ascii_digit())
        && prefix.len() >= 16
    {
        let ts = &prefix[prefix.len() - 16..];
        let b = ts.as_bytes();
        if b[0] == b'-'
            && b[9] == b'.'
            && b[1..9].iter().all(u8::is_ascii_digit)
            && b[10..16].iter().all(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn safe_rel_path(rel: &Path) -> bool {
    !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

fn eligible_artifact_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.')
        && !name.starts_with('_')
        && !name.starts_with("maven-metadata")
        && !name.starts_with("resolver-status")
        && !is_snapshot_version(name.rsplit_once('.').map_or(name, |(stem, _)| stem))
        && ![
            ".sha1",
            ".sha256",
            ".sha512",
            ".md5",
            ".asc",
            ".lastUpdated",
            ".part",
            ".lock",
            ".tmp",
        ]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// Parses `_remote.repositories` and expands dual Resolver 1.x (`<id>`) and Resolver 2.x
/// (`<id>-<urlSha1>`) keys when the repository URL is known. Files carrying a local-install
/// marker (`file>=` with empty repo key) are unconditionally excluded.
pub fn parse_remote_origins(
    text: &str,
    url_hashes: &BTreeMap<String, String>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut remote: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut tainted_local: BTreeSet<String> = BTreeSet::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('>') else {
            continue;
        };
        let filename = unescape_props(lhs);
        let Some((raw_repo, _)) = rhs.split_once('=') else {
            continue;
        };
        let repo = unescape_props(raw_repo.trim());
        if repo.is_empty() || repo == "local" {
            tainted_local.insert(filename);
        } else {
            let entry = remote.entry(filename).or_default();
            if let Some(simple) = strip_url_hash(&repo) {
                entry.insert(simple.to_string());
            } else if let Some(hash) = url_hashes.get(&repo) {
                entry.insert(format!("{repo}-{hash}"));
            }
            entry.insert(repo);
        }
    }
    for local in tainted_local {
        remote.remove(&local);
    }
    remote
}

fn unescape_props(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn strip_url_hash(repo: &str) -> Option<&str> {
    if repo.len() > 41 {
        let split = repo.len() - 41;
        if repo.as_bytes()[split] == b'-'
            && repo[split + 1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(&repo[..split]);
        }
    }
    None
}

/// Verifies `staged_file` against all present `.sha256` and `.sha1` sidecars in `dir`.
/// If ANY present checksum sidecar is unreadable, malformed, or mismatches, returns `Ok(None)`
/// (never downgrading from a broken `.sha256` to `.sha1`). Requires at least one valid sidecar.
fn verify_staged_checksum(
    dir: &Path,
    filename: &str,
    staged_file: &Path,
) -> Result<Option<Vec<(String, String)>>> {
    let mut verified = Vec::new();
    for (ext, len, use_256) in [(".sha256", 64usize, true), (".sha1", 40usize, false)] {
        let sc_name = format!("{filename}{ext}");
        let sc_path = dir.join(&sc_name);
        if !matches!(sc_path.try_exists(), Ok(true)) {
            continue;
        }
        let Ok(raw_text) = fs::read_to_string(&sc_path) else {
            return Ok(None);
        };
        let Some(token) = raw_text.split_whitespace().next() else {
            return Ok(None);
        };
        let token = token.trim();
        if token.len() != len || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let expected = token.to_ascii_lowercase();
        let actual = if use_256 {
            sha256_file(staged_file)?
        } else {
            sha1_file(staged_file)?
        };
        if actual != expected {
            return Ok(None);
        }
        verified.push((sc_name, format!("{expected}\n")));
    }
    Ok((!verified.is_empty()).then_some(verified))
}

fn merge_tracking_file(
    tmp_dir: &Path,
    dest: &Path,
    entries: &BTreeMap<String, BTreeSet<String>>,
) -> Result<()> {
    let mut lines: BTreeSet<String> = fs::read_to_string(dest)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect();
    for (file, repos) in entries {
        for r in repos {
            lines.insert(format!("{file}>{r}="));
        }
    }
    let mut out = String::from(
        "#NOTE: This is a Maven Resolver internal implementation file, its format can be changed without prior notice.\n",
    );
    for l in lines {
        out.push_str(&l);
        out.push('\n');
    }
    atomic_write_in(tmp_dir, dest, out.as_bytes(), false)
}

fn clean_empty_gav_dir(overlay: &Path, dir: &Path) {
    let has_artifacts = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            eligible_artifact_filename(&n)
        });
    if !has_artifacts {
        for aux in ["_remote.repositories", "resolver-status.properties"] {
            let _ = fs::remove_file(dir.join(aux));
        }
    }
    let mut cur = Some(dir);
    while let Some(c) = cur {
        if c == overlay || fs::remove_dir(c).is_err() {
            break;
        }
        cur = c.parent();
    }
}

/// Sweeps worktree overlays whose Git worktree was deleted/pruned and has no active lease.
/// Holds the exclusive lock in `worktrees/.locks/<id>.lock` through the entire directory removal.
pub fn gc_worktrees(store_root: &Path, grace: Duration) -> Result<(usize, u64)> {
    let store_abs = canonical_path(store_root);
    let wts_root = worktrees_dir(&store_abs);
    if !wts_root.is_dir() {
        return Ok((0, 0));
    }
    let locks_dir = worktree_locks_dir(&store_abs);
    fs::create_dir_all(&locks_dir)?;
    let now = now_secs();
    let grace_secs = grace.as_secs();
    let mut live_by_common: BTreeMap<PathBuf, Option<BTreeSet<PathBuf>>> = BTreeMap::new();
    let mut removed = 0usize;
    let mut freed = 0u64;

    for entry in fs::read_dir(&wts_root)?.flatten() {
        let wt_dir = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !wt_dir.is_dir() {
            continue;
        }
        let lease_file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(worktree_lock_path(&store_abs, &name))
        {
            Ok(f) => f,
            Err(_) => continue,
        };
        match lease_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock | TryLockError::Error(_)) => continue,
        }
        let Ok(meta_bytes) = fs::read(wt_dir.join("meta.json")) else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<WorktreeMeta>(&meta_bytes) else {
            continue;
        };
        if now.saturating_sub(meta.updated_secs) < grace_secs {
            continue;
        }
        let mut dead = matches!(meta.worktree.try_exists(), Ok(false));
        if !dead
            && let Some(common) = &meta.git_common_dir
            && matches!(common.try_exists(), Ok(true))
        {
            let live_set = live_by_common
                .entry(common.clone())
                .or_insert_with(|| git_live_worktrees(common));
            if let Some(set) = live_set {
                let canon = canonical_path(&meta.worktree);
                if !set.contains(&canon) {
                    dead = true;
                }
            }
        }
        if dead {
            let bytes = dir_size(&wt_dir);
            if fs::remove_dir_all(&wt_dir).is_ok() {
                removed += 1;
                freed += bytes;
            }
        }
        drop(lease_file);
    }
    Ok((removed, freed))
}

fn git_live_worktrees(common_dir: &Path) -> Option<BTreeSet<PathBuf>> {
    let out = Command::new("git")
        .arg("--git-dir")
        .arg(common_dir)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut live = BTreeSet::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut prunable = false;
    for line in text.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if let Some(p) = cur_path.take()
                && !prunable
            {
                live.insert(canonical_path(&p));
            }
            prunable = false;
        } else if let Some(p) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(p.trim()));
        } else if line == "prunable" || line.starts_with("prunable ") {
            prunable = true;
        }
    }
    Some(live)
}

/// Returns `(pool_artifacts, pool_bytes, worktree_count, worktree_bytes)`.
pub fn pool_stats(store_root: &Path) -> (usize, u64, usize, u64) {
    let pool = pool_dir(store_root);
    let pool_files = WalkDir::new(&pool)
        .into_iter()
        .flatten()
        .filter(|e| {
            e.file_type().is_file() && eligible_artifact_filename(&e.file_name().to_string_lossy())
        })
        .count();
    let pool_bytes = dir_size(&pool);
    let wts = worktrees_dir(store_root);
    let wt_count = fs::read_dir(&wts).ok().map_or(0, |it| {
        it.flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().is_dir())
            .count()
    });
    let wt_bytes = dir_size(&wts);
    (pool_files, pool_bytes, wt_count, wt_bytes)
}

/// Runs `command` while holding a shared lease on the worktree's repository overlay, then promotes
/// any newly verified remote releases once the command finishes.
pub fn exec_with_repo(store_root: &Path, cwd: &Path, command: &[String]) -> Result<i32> {
    let Some((prog, args)) = command.split_first() else {
        bail!("missing command to execute");
    };
    let opened = open_repo(store_root, cwd)?;
    let status = Command::new(prog)
        .args(args)
        .current_dir(cwd)
        .env("CACHETERIA_WORKTREE_OVERLAY", &opened.overlay)
        .env("CACHETERIA_POOL", &opened.pool)
        .env("QUARKUS_LOCAL_REPO", &opened.overlay)
        .status()
        .with_context(|| format!("executing {prog}"))?;
    let _ = promote_overlay(store_root, &opened.id, &[], &[], Some(opened.lease));
    Ok(status.code().unwrap_or(1))
}
