use crate::hash::rel_path;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use walkdir::WalkDir;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FileEntry {
    pub path: String,
    pub hash: String,
    pub size: u64,
    #[serde(default)]
    pub executable: bool,
}

/// Action-cache entry: the outputs produced by one mojo execution for a given key.
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub key: String,
    pub components: BTreeMap<String, String>,
    pub files: Vec<FileEntry>,
}

/// Last key seen for an action id; used to explain cache misses.
#[derive(Debug, Serialize, Deserialize)]
pub struct Latest {
    pub key: String,
    pub components: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
}

thread_local! {
    // Reused across blobs: creating a zstd context per file dominated save/restore time.
    static COMPRESSOR: RefCell<zstd::bulk::Compressor<'static>> =
        RefCell::new(zstd::bulk::Compressor::new(3).expect("zstd compressor"));
    static DECOMPRESSOR: RefCell<zstd::bulk::Decompressor<'static>> =
        RefCell::new(zstd::bulk::Decompressor::new().expect("zstd decompressor"));
}

/// Order-preserving parallel map over a slice; file I/O per entry is the bottleneck.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    if items.len() < 32 || threads == 1 {
        return items.iter().map(&f).collect();
    }
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(items.len().div_ceil(threads))
            .map(|chunk| s.spawn(move || chunk.iter().map(f).collect::<Result<Vec<R>>>()))
            .collect();
        let mut out = Vec::with_capacity(items.len());
        for h in handles {
            out.extend(
                h.join()
                    .map_err(|_| anyhow::anyhow!("worker thread panicked"))??,
            );
        }
        Ok(out)
    })
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn default_root() -> PathBuf {
    if let Some(d) = std::env::var_os("CACHETERIA_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".cache").join("cacheteria")
}

fn shard(dir: &Path, hex: &str, ext: &str) -> PathBuf {
    dir.join(&hex[..2]).join(format!("{hex}{ext}"))
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        for d in ["cas", "ac", "idx", "tmp"] {
            fs::create_dir_all(root.join(d))
                .with_context(|| format!("creating {}", root.display()))?;
        }
        Ok(Store { root })
    }

    /// Write via a unique temp file + rename so concurrent writers never expose partial files.
    fn atomic_write(&self, dest: &Path, data: &[u8]) -> Result<()> {
        fs::create_dir_all(dest.parent().unwrap())?;
        let tmp = self.root.join("tmp").join(format!(
            "{}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed),
            dest.file_name().unwrap().to_string_lossy()
        ));
        let mut f = fs::File::create(&tmp)?;
        // No fsync: blobs are verified against their hash on restore, so a torn write after a
        // crash degrades to a cache miss instead of corrupt output.
        f.write_all(data)?;
        fs::rename(&tmp, dest)?;
        Ok(())
    }

    fn blob_path(&self, hash: &str) -> PathBuf {
        shard(&self.root.join("cas"), hash, ".zst")
    }
    fn manifest_path(&self, key: &str) -> PathBuf {
        shard(&self.root.join("ac"), key, ".json")
    }
    fn latest_path(&self, id: &str) -> PathBuf {
        let h = blake3::hash(id.as_bytes()).to_hex().to_string();
        shard(&self.root.join("idx"), &h, ".json")
    }

    pub fn put_blob(&self, hash: &str, src: &Path) -> Result<()> {
        let dest = self.blob_path(hash);
        if dest.exists() {
            // Refresh mtime so a concurrent `gc` does not sweep a blob we are about to reference.
            touch(&dest);
            return Ok(());
        }
        let data = fs::read(src)?;
        let compressed = COMPRESSOR.with(|c| c.borrow_mut().compress(&data))?;
        self.atomic_write(&dest, &compressed)
    }

    pub fn get_manifest(&self, key: &str) -> Option<Manifest> {
        let p = self.manifest_path(key);
        let data = fs::read(&p).ok()?;
        touch(&p);
        serde_json::from_slice(&data).ok()
    }

    pub fn put_manifest(&self, m: &Manifest) -> Result<()> {
        self.atomic_write(&self.manifest_path(&m.key), &serde_json::to_vec(m)?)?;
        let latest = Latest {
            key: m.key.clone(),
            components: m.components.clone(),
        };
        self.atomic_write(&self.latest_path(&m.id), &serde_json::to_vec(&latest)?)
    }

    pub fn latest(&self, id: &str) -> Option<Latest> {
        serde_json::from_slice(&fs::read(self.latest_path(id)).ok()?).ok()
    }

    fn read_blob(&self, f: &FileEntry) -> Result<Option<Vec<u8>>> {
        let blob = self.blob_path(&f.hash);
        let compressed = match fs::read(&blob) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let data =
            DECOMPRESSOR.with(|d| d.borrow_mut().decompress(&compressed, f.size as usize))?;
        if blake3::hash(&data).to_hex().as_str() != f.hash {
            fs::remove_file(&blob).ok();
            anyhow::bail!("corrupt cache blob {} removed", f.hash);
        }
        Ok(Some(data))
    }

    /// Restore all files of a manifest under `base`. Returns false if any blob is missing.
    pub fn restore(&self, m: &Manifest, base: &Path) -> Result<bool> {
        // For small actions the reads themselves are the preflight: no stat per blob,
        // and no output is touched until all blobs have been read and verified.
        const PREFETCH_LIMIT: u64 = 8 * 1024 * 1024;
        let prefetch = m
            .files
            .iter()
            .try_fold(PREFETCH_LIMIT, |remaining, f| remaining.checked_sub(f.size));
        let data = if prefetch.is_some() {
            let blobs = par_map(&m.files, |f| self.read_blob(f))?;
            let Some(blobs) = blobs.into_iter().collect::<Option<Vec<_>>>() else {
                return Ok(false);
            };
            Some(blobs)
        } else if m.files.iter().any(|f| !self.blob_path(&f.hash).exists()) {
            return Ok(false);
        } else {
            None
        };
        let parents: HashSet<PathBuf> = m
            .files
            .iter()
            .map(|f| base.join(&f.path).parent().unwrap().to_path_buf())
            .collect();
        for p in parents {
            fs::create_dir_all(p)?;
        }
        let write = |f: &FileEntry, data: &[u8]| -> Result<()> {
            let dest = base.join(&f.path);
            fs::write(&dest, data)?;
            #[cfg(unix)]
            if f.executable {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
            }
            Ok(())
        };
        if let Some(blobs) = data {
            let files: Vec<_> = m.files.iter().zip(blobs).collect();
            par_map(&files, |(f, blob)| write(f, blob))?;
        } else {
            par_map(&m.files, |f| {
                let blob = self
                    .read_blob(f)?
                    .context("blob disappeared during restore")?;
                write(f, &blob)
            })?;
        }
        Ok(true)
    }

    pub fn stats(&self) -> Result<(usize, usize, u64)> {
        let count = |d: &str| {
            WalkDir::new(self.root.join(d))
                .into_iter()
                .flatten()
                .filter(|e| e.file_type().is_file())
                .count()
        };
        Ok((count("ac"), count("cas"), dir_size(&self.root)))
    }

    /// LRU garbage collection: drop least-recently-used manifests until referenced blobs fit
    /// in `max_bytes`, then sweep unreferenced blobs older than `grace`.
    pub fn gc(&self, max_bytes: u64, grace: Duration) -> Result<(usize, usize)> {
        let mut manifests = vec![];
        for e in WalkDir::new(self.root.join("ac"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let mtime = e.metadata()?.modified()?;
            if let Ok(m) = serde_json::from_slice::<Manifest>(&fs::read(e.path())?) {
                manifests.push((mtime, e.path().to_path_buf(), m));
            }
        }
        manifests.sort_by_key(|m| std::cmp::Reverse(m.0)); // newest first
        let blob_sizes: HashMap<String, u64> = WalkDir::new(self.root.join("cas"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .filter_map(|e| {
                let name = e
                    .file_name()
                    .to_string_lossy()
                    .trim_end_matches(".zst")
                    .to_string();
                Some((name, e.metadata().ok()?.len()))
            })
            .collect();
        let mut keep: HashSet<String> = HashSet::new();
        let mut total = 0u64;
        let mut removed_manifests = 0;
        for (_, path, m) in &manifests {
            let extra: u64 = m
                .files
                .iter()
                .filter(|f| !keep.contains(&f.hash))
                .map(|f| blob_sizes.get(&f.hash).copied().unwrap_or(0))
                .sum();
            if total + extra <= max_bytes {
                total += extra;
                keep.extend(m.files.iter().map(|f| f.hash.clone()));
            } else {
                fs::remove_file(path).ok();
                removed_manifests += 1;
            }
        }
        let now = SystemTime::now();
        let mut removed_blobs = 0;
        for e in WalkDir::new(self.root.join("cas"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let name = e
                .file_name()
                .to_string_lossy()
                .trim_end_matches(".zst")
                .to_string();
            let old = e
                .metadata()?
                .modified()
                .map(|t| now.duration_since(t).unwrap_or_default() > grace)
                .unwrap_or(true);
            if !keep.contains(&name) && old {
                fs::remove_file(e.path()).ok();
                removed_blobs += 1;
            }
        }
        Ok((removed_manifests, removed_blobs))
    }
}

pub fn dir_size(p: &Path) -> u64 {
    WalkDir::new(p)
        .into_iter()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

/// State of output directories before a mojo runs, to detect which files it produced.
pub type Snapshot = HashMap<PathBuf, (u64, SystemTime)>;

pub fn snapshot(dirs: &[PathBuf]) -> Snapshot {
    let mut s = HashMap::new();
    for d in dirs {
        for e in WalkDir::new(d)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            if let Ok(m) = e.metadata() {
                s.insert(
                    e.path().to_path_buf(),
                    (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)),
                );
            }
        }
    }
    s
}

/// Files under `dirs` that are new or changed since `before`, as (absolute, relative-to-base).
pub fn changed_files(dirs: &[PathBuf], before: &Snapshot, base: &Path) -> Vec<(PathBuf, String)> {
    let after = snapshot(dirs);
    let mut out: Vec<_> = after
        .into_iter()
        .filter(|(p, v)| before.get(p) != Some(v))
        .map(|(p, _)| {
            let rel = rel_path(base, &p);
            (p, rel)
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn touch(p: &Path) {
    if let Ok(f) = fs::File::options().write(true).open(p) {
        f.set_modified(SystemTime::now()).ok();
    }
}
