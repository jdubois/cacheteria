use crate::hash::rel_path;
use crate::remote::Remote;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use walkdir::WalkDir;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    #[default]
    Zstd,
    Raw,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FileEntry {
    pub path: String,
    pub hash: String,
    pub size: u64,
    #[serde(default)]
    pub executable: bool,
    #[serde(default)]
    pub encoding: Encoding,
}

/// Archive formats that are already compressed: store raw so OS CoW (`clonefile`/`FICLONE`) works.
pub fn encoding_for(path: &Path, size: u64) -> Encoding {
    if size == 0 {
        return Encoding::Zstd;
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if [".jar", ".war", ".ear", ".zip", ".aar", ".tgz", ".tar.gz"]
        .iter()
        .any(|ext| name.ends_with(ext))
    {
        Encoding::Raw
    } else {
        Encoding::Zstd
    }
}

/// Action-cache entry: the outputs produced by one mojo execution for a given key.
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub key: String,
    pub components: BTreeMap<String, String>,
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub state: Vec<String>,
    /// Producer timing is optional metadata, never an input to the cache key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ns: Option<u64>,
}

pub(crate) enum LookupMode {
    Restore,
    Staged(PathBuf),
    Verify(Vec<String>),
}

#[cfg(unix)]
pub(crate) fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
pub(crate) fn executable(_: &fs::Metadata) -> bool {
    false
}

fn output_metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Manifest {
    /// Match the caller's entire ownership list before reading any manifest-selected file.
    pub(crate) fn verify_outputs(&self, base: &Path, expected: &[String]) -> Result<bool> {
        if expected.is_empty() || expected.len() != self.files.len() {
            return Ok(false);
        }
        let mut remaining: HashSet<_> = expected.iter().collect();
        let mut parents = HashSet::new();
        for file in &self.files {
            validate_rel_path(&file.path)?;
            let rel = Path::new(&file.path);
            if !remaining.remove(&file.path) || rel_path(Path::new(""), rel) != file.path {
                return Ok(false);
            }
            for dir in rel.ancestors().skip(1) {
                if dir.as_os_str().is_empty() || !parents.insert(dir) {
                    break;
                }
                if !output_metadata(&base.join(dir))?.is_some_and(|meta| meta.is_dir()) {
                    return Ok(false);
                }
            }
        }
        // Do not reuse a timestamp-based digest: these are the live files Maven will consume.
        let matches = par_map(&self.files, |file| {
            let path = base.join(&file.path);
            let Some(meta) = output_metadata(&path)? else {
                return Ok(false);
            };
            if !meta.is_file() || meta.len() != file.size || executable(&meta) != file.executable {
                return Ok(false);
            }

            let mut hash = blake3::Hasher::new();
            hash.update_reader(fs::File::open(path)?)?;
            Ok(hash.finalize().to_hex().as_str() == file.hash)
        })?;
        Ok(matches.into_iter().all(|matched| matched))
    }
}

/// Last key seen for an action id; used to explain cache misses.
#[derive(Debug, Serialize, Deserialize)]
pub struct Latest {
    pub key: String,
    pub components: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSummary {
    pub full_hex: String,
    pub compile_hex: String,
    pub has_javac_ext: bool,
}

impl ArchiveSummary {
    pub fn encode(&self) -> String {
        format!(
            "{}:{}:{}",
            self.full_hex,
            self.compile_hex,
            u8::from(self.has_javac_ext)
        )
    }

    pub fn decode(s: &str) -> Option<Self> {
        let mut parts = s.trim().split(':');
        let full = parts.next()?;
        let compile = parts.next()?;
        let flag = parts.next()?;
        if parts.next().is_some()
            || full.len() != 64
            || compile.len() != 64
            || !full.bytes().all(|b| b.is_ascii_hexdigit())
            || !compile.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let has_javac_ext = match flag {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        Some(ArchiveSummary {
            full_hex: full.to_string(),
            compile_hex: compile.to_string(),
            has_javac_ext,
        })
    }
}

#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
    pub(crate) immutable_m2: Option<PathBuf>,
    pub(crate) remote: Option<std::sync::Arc<Remote>>,
}

/// Order-preserving parallel map over a slice, initializing per-chunk state once per worker.
pub fn par_map_init<T: Sync, S, R: Send>(
    items: &[T],
    init: impl Fn() -> Result<S> + Sync,
    f: impl Fn(&mut S, &T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(items.len() / 2);
    if items.len() < 8 || threads == 1 {
        let mut state = init()?;
        return items.iter().map(|item| f(&mut state, item)).collect();
    }
    let init = &init;
    let f = &f;
    std::thread::scope(|s| {
        if *crate::trace::ENABLED {
            eprintln!(
                "[cacheteria-trace] batch items={} workers={threads}",
                items.len()
            );
        }
        let handles: Vec<_> = items
            .chunks(items.len().div_ceil(threads))
            .map(|chunk| {
                s.spawn(move || -> Result<Vec<R>> {
                    let mut state = init()?;
                    chunk.iter().map(|item| f(&mut state, item)).collect()
                })
            })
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

/// Order-preserving parallel map over a slice; file I/O per entry is the bottleneck.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    par_map_init(items, || Ok(()), |(), item| f(item))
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

fn shard(dir: &Path, hex: &str, ext: &str) -> Result<PathBuf> {
    if hex.len() < 2 || !hex.is_ascii() || hex.contains(['/', '\\']) {
        bail!("invalid cache key or digest: {hex}");
    }
    Ok(dir.join(&hex[..2]).join(format!("{hex}{ext}")))
}

pub fn validate_rel_path(rel: &str) -> Result<()> {
    let p = Path::new(rel);
    let mut has_component = false;
    for c in p.components() {
        match c {
            Component::Normal(_) => has_component = true,
            _ => bail!("unsafe relative path in manifest: {rel}"),
        }
    }
    if !has_component {
        bail!("empty relative path in manifest");
    }
    Ok(())
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        for d in ["cas", "ac", "idx", "jar", "stat", "tmp"] {
            fs::create_dir_all(root.join(d))
                .with_context(|| format!("creating {}", root.display()))?;
        }
        let immutable_m2 = std::env::var_os("CACHETERIA_IMMUTABLE_M2")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .and_then(|path| path.canonicalize().ok());
        Ok(Store {
            root,
            immutable_m2,
            remote: None,
        })
    }

    /// Write via a unique temp file + rename so concurrent writers never expose partial files.
    pub(crate) fn atomic_write(&self, dest: &Path, data: &[u8]) -> Result<()> {
        fs::create_dir_all(dest.parent().unwrap())?;
        let tmp = self.root.join("tmp").join(format!(
            "{}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed),
            dest.file_name().unwrap().to_string_lossy()
        ));
        {
            let mut f = fs::File::create(&tmp)?;
            // No fsync: blobs are verified against their hash on restore, so a torn write after a
            // crash degrades to a cache miss instead of corrupt output.
            f.write_all(data)?;
        }
        if let Err(e) = fs::rename(&tmp, dest) {
            fs::remove_file(&tmp).ok();
            // On Windows, racing an identical content-addressed write can fail rename if dest exists.
            if !dest.exists() {
                return Err(e.into());
            }
        }
        Ok(())
    }

    pub(crate) fn blob_path(&self, hash: &str, encoding: Encoding) -> Result<PathBuf> {
        let ext = match encoding {
            Encoding::Zstd => ".zst",
            Encoding::Raw => ".raw",
        };
        shard(&self.root.join("cas"), hash, ext)
    }
    pub(crate) fn manifest_path(&self, key: &str) -> Result<PathBuf> {
        shard(&self.root.join("ac"), key, ".json")
    }
    fn latest_path(&self, id: &str) -> Result<PathBuf> {
        let h = blake3::hash(id.as_bytes()).to_hex().to_string();
        shard(&self.root.join("idx"), &h, ".json")
    }

    pub(crate) fn module_path(&self, id: &str) -> Result<PathBuf> {
        let h = blake3::hash(id.as_bytes()).to_hex().to_string();
        shard(&self.root.join("idx"), &h, ".module")
    }
    pub(crate) fn jar_index_path(&self, raw_key: &str) -> Result<PathBuf> {
        shard(&self.root.join("jar"), raw_key, ".hex")
    }
    pub(crate) fn stat_index_path(&self, stat_key: &str) -> Result<PathBuf> {
        shard(&self.root.join("stat"), stat_key, ".hex")
    }

    pub fn get_jar_summary(&self, raw_key: &str) -> Option<ArchiveSummary> {
        let p = self.jar_index_path(raw_key).ok()?;
        let s = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => return self.remote_summary(&p),
            Err(_) => return None,
        };
        if let Some(summary) = ArchiveSummary::decode(&s) {
            Some(summary)
        } else {
            fs::remove_file(&p).ok();
            None
        }
    }

    pub fn put_jar_summary(&self, raw_key: &str, summary: &ArchiveSummary) -> Result<()> {
        let dest = self.jar_index_path(raw_key)?;
        if dest.exists() {
            return Ok(());
        }
        self.atomic_write(&dest, summary.encode().as_bytes())
    }

    pub fn get_stat_value(&self, stat_key: &str) -> Option<String> {
        let p = self.stat_index_path(stat_key).ok()?;
        fs::read_to_string(&p).ok().map(|s| s.trim().to_string())
    }

    pub fn put_stat_value(&self, stat_key: &str, val: &str) -> Result<()> {
        let dest = self.stat_index_path(stat_key)?;
        if dest.exists() {
            return Ok(());
        }
        self.atomic_write(&dest, val.as_bytes())
    }

    pub fn put_blob_bytes(
        &self,
        hash: &str,
        data: &[u8],
        compressor: &mut zstd::bulk::Compressor<'_>,
    ) -> Result<()> {
        let dest = self.blob_path(hash, Encoding::Zstd)?;
        if dest.exists() {
            // Refresh mtime so a concurrent `gc` does not sweep a blob we are about to reference.
            touch(&dest);
            return Ok(());
        }
        let compressed = compressor.compress(data)?;
        self.atomic_write(&dest, &compressed)
    }

    pub fn put_raw_blob(&self, hash: &str, src: &Path) -> Result<()> {
        let dest = self.blob_path(hash, Encoding::Raw)?;
        if dest.exists() {
            touch(&dest);
            return Ok(());
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        let tmp = self.root.join("tmp").join(format!(
            "raw-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        if let Err(e) = fs::copy(src, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        apply_perms(&tmp, false)?;
        if let Err(e) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            if !dest.exists() {
                return Err(e.into());
            }
        }
        Ok(())
    }

    pub fn put_blob(&self, hash: &str, src: &Path) -> Result<()> {
        let dest = self.blob_path(hash, Encoding::Zstd)?;
        if dest.exists() {
            touch(&dest);
            return Ok(());
        }
        let data = fs::read(src)?;
        let mut compressor = zstd::bulk::Compressor::new(3)?;
        let compressed = compressor.compress(&data)?;
        self.atomic_write(&dest, &compressed)
    }

    pub fn get_manifest(&self, key: &str) -> Option<Manifest> {
        let p = self.manifest_path(key).ok()?;
        let data = fs::read(&p).ok()?;
        touch(&p);
        serde_json::from_slice(&data).ok()
    }

    pub fn put_manifest(&self, m: &Manifest) -> Result<()> {
        self.atomic_write(&self.manifest_path(&m.key)?, &serde_json::to_vec(m)?)?;
        let latest = Latest {
            key: m.key.clone(),
            components: m.components.clone(),
        };
        self.atomic_write(&self.latest_path(&m.id)?, &serde_json::to_vec(&latest)?)
    }

    pub fn latest(&self, id: &str) -> Option<Latest> {
        serde_json::from_slice(&fs::read(self.latest_path(id).ok()?).ok()?).ok()
    }

    fn read_blob(
        &self,
        f: &FileEntry,
        decompressor: &mut zstd::bulk::Decompressor<'_>,
        decode_ns: &AtomicU64,
    ) -> Result<Option<Vec<u8>>> {
        let blob = self.blob_path(&f.hash, Encoding::Zstd)?;
        let compressed = match fs::read(&blob) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let start = crate::trace::start();
        let data = match decompressor.decompress(&compressed, f.size as usize) {
            Ok(data) => data,
            Err(e) => {
                fs::remove_file(&blob).ok();
                bail!("corrupt compressed cache blob {} removed: {e}", f.hash);
            }
        };
        if let Some(start) = start {
            decode_ns.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        if blake3::hash(&data).to_hex().as_str() != f.hash {
            fs::remove_file(&blob).ok();
            bail!("corrupt cache blob {} removed", f.hash);
        }
        Ok(Some(data))
    }

    fn verify_raw_blob(&self, f: &FileEntry) -> Result<Option<PathBuf>> {
        let blob = self.blob_path(&f.hash, Encoding::Raw)?;
        let mut h = blake3::Hasher::new();
        match h.update_mmap(&blob) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        if h.finalize().to_hex().as_str() != f.hash {
            fs::remove_file(&blob).ok();
            bail!("corrupt cache blob {} removed", f.hash);
        }
        touch(&blob);
        Ok(Some(blob))
    }

    /// Restore all files of a manifest under `base`. Returns false if any blob is missing.
    pub fn restore(&self, m: &Manifest, base: &Path) -> Result<bool> {
        self.restore_to(m, base, false)
    }

    pub(crate) fn restore_to(&self, m: &Manifest, base: &Path, staged: bool) -> Result<bool> {
        self.restore_files(&m.files, base, staged)
    }

    pub(crate) fn restore_files(
        &self,
        entries: &[FileEntry],
        base: &Path,
        staged: bool,
    ) -> Result<bool> {
        let start = crate::trace::start();
        let decode_ns = AtomicU64::new(0);
        for f in entries {
            validate_rel_path(&f.path)?;
        }

        let raw_entries: Vec<&FileEntry> = entries
            .iter()
            .filter(|f| f.encoding == Encoding::Raw)
            .collect();
        let raw_verified = par_map(&raw_entries, |f| self.verify_raw_blob(f))?;
        if raw_verified.iter().any(Option::is_none) {
            return Ok(false);
        }

        let zstd_entries: Vec<&FileEntry> = entries
            .iter()
            .filter(|f| f.encoding == Encoding::Zstd)
            .collect();
        // For small actions the reads themselves are the preflight: no stat per blob,
        // and no output is touched until all blobs have been read and verified.
        const PREFETCH_LIMIT: u64 = 8 * 1024 * 1024;
        let prefetch = zstd_entries
            .iter()
            .try_fold(PREFETCH_LIMIT, |remaining, f| remaining.checked_sub(f.size));
        // A private local stage is disposable until Maven receives a complete hit.
        // Keep preflight for live outputs, reused stages and possible remote retries.
        let fresh = staged && fs::read_dir(base)?.next().is_none();
        let stream = fresh && self.remote.is_none() && prefetch.is_none();
        let data = if stream {
            None
        } else if prefetch.is_some() {
            let blobs = par_map_init(
                &zstd_entries,
                || Ok(zstd::bulk::Decompressor::new()?),
                |dec, f| self.read_blob(f, dec, &decode_ns),
            )?;
            let Some(blobs) = blobs.into_iter().collect::<Option<Vec<_>>>() else {
                return Ok(false);
            };
            Some(blobs)
        } else {
            // Preflight-verify large actions before touching `base`, so missing or corrupt
            // blobs never leave partial outputs behind for Maven's fallback execution.
            let checks = par_map_init(
                &zstd_entries,
                || Ok(zstd::bulk::Decompressor::new()?),
                |dec, f| Ok(self.read_blob(f, dec, &decode_ns)?.is_some()),
            )?;
            if checks.into_iter().any(|present| !present) {
                return Ok(false);
            }
            None
        };

        crate::trace::finish(start, "verify");
        let start = crate::trace::start();
        let pre_existing: Vec<bool> = entries
            .iter()
            .map(|f| !fresh && base.join(&f.path).exists())
            .collect();
        let parents: HashSet<PathBuf> = entries
            .iter()
            .map(|f| base.join(&f.path).parent().unwrap().to_path_buf())
            .collect();
        // A previously hydrated action can be reused offline in a different checkout.
        for parent in &parents {
            for dir in parent.ancestors().take_while(|dir| *dir != base) {
                match fs::symlink_metadata(dir) {
                    Ok(meta) if meta.is_symlink() => bail!("symlink in output path"),
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                    _ => (),
                }
            }
        }
        for p in parents {
            fs::create_dir_all(p)?;
        }
        crate::trace::finish(start, "directories");
        let start = crate::trace::start();
        let rereads = if data.is_some() || stream {
            0
        } else {
            zstd_entries.len()
        };

        let write = |f: &FileEntry, data: &[u8]| -> Result<()> {
            let dest = base.join(&f.path);
            // Maven publishes a private stage only after a complete, validated hit.
            // Exclusive creation never truncates an existing file or follows a final symlink.
            if fresh {
                let mut file = fs::File::create_new(&dest)?;
                file.write_all(data)?;
                return apply_perms(&dest, f.executable);
            }
            // Direct restores and reused stages must atomically replace existing hardlinks.
            let tmp = sibling_tmp(&dest);
            let res = (|| -> Result<()> {
                fs::write(&tmp, data)?;
                apply_perms(&tmp, f.executable)?;
                fs::rename(&tmp, &dest)?;
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        };
        let zstd_res = if let Some(blobs) = data {
            let files: Vec<_> = zstd_entries.into_iter().zip(blobs).collect();
            par_map(&files, |(f, blob)| write(f, blob)).map(|_| true)
        } else {
            par_map_init(
                &zstd_entries,
                || Ok(zstd::bulk::Decompressor::new()?),
                |dec, f| {
                    let Some(blob) = self.read_blob(f, dec, &decode_ns)? else {
                        if stream {
                            return Ok(false);
                        }
                        bail!("blob disappeared during restore");
                    };
                    write(f, &blob)?;
                    Ok(true)
                },
            )
            .map(|written| written.into_iter().all(|present| present))
        };
        if !matches!(zstd_res, Ok(true)) {
            for (f, existed) in entries.iter().zip(&pre_existing) {
                if !existed {
                    fs::remove_file(base.join(&f.path)).ok();
                }
            }
            return zstd_res;
        }

        let raw_pairs: Vec<(&FileEntry, PathBuf)> = raw_entries
            .into_iter()
            .zip(raw_verified.into_iter().map(Option::unwrap))
            .collect();
        let raw_res = par_map(&raw_pairs, |(f, blob_path)| {
            let dest = base.join(&f.path);
            let tmp = sibling_tmp(&dest);
            let res = (|| -> Result<()> {
                fs::copy(blob_path, &tmp)?;
                apply_perms(&tmp, f.executable)?;
                fs::rename(&tmp, &dest)?;
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        });
        if let Err(e) = raw_res {
            for (f, existed) in entries.iter().zip(pre_existing) {
                if !existed {
                    fs::remove_file(base.join(&f.path)).ok();
                }
            }
            return Err(e);
        }
        crate::trace::finish(start, "write");
        if start.is_some() {
            eprintln!(
                "[cacheteria-trace] restore files={} bytes={} rereads={rereads} decode_worker_us={}",
                entries.len(),
                entries.iter().map(|f| f.size).sum::<u64>(),
                decode_ns.into_inner() / 1000
            );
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
        let cas_size = ["cas", "ac", "idx", "jar", "stat"]
            .iter()
            .map(|d| dir_size(&self.root.join(d)))
            .sum();
        Ok((count("ac"), count("cas"), cas_size))
    }

    /// LRU garbage collection: drop least-recently-used manifests until referenced blobs fit
    /// in `max_bytes`, then sweep unreferenced blobs and stale temp files older than `grace`.
    pub fn gc(&self, max_bytes: u64, grace: Duration) -> Result<(usize, usize)> {
        self.gc_with_evictions(max_bytes, grace, |_, _| {})
    }

    /// Report only manifests actually evicted, with the cost to keep them at this LRU position.
    pub fn gc_with_evictions(
        &self,
        max_bytes: u64,
        grace: Duration,
        mut evicted: impl FnMut(&Manifest, u64),
    ) -> Result<(usize, usize)> {
        let mut manifests = vec![];
        for e in WalkDir::new(self.root.join("ac"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let Ok(meta) = e.metadata() else { continue };
            let Ok(mtime) = meta.modified() else { continue };
            let Ok(bytes) = fs::read(e.path()) else {
                continue;
            };
            if let Ok(m) = serde_json::from_slice::<Manifest>(&bytes) {
                manifests.push((mtime, e.path().to_path_buf(), m));
            }
        }
        manifests.sort_by_key(|m| std::cmp::Reverse(m.0)); // newest first
        let blob_sizes: HashMap<String, u64> = WalkDir::new(self.root.join("cas"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                Some((name, e.metadata().ok()?.len()))
            })
            .collect();
        let blob_key = |f: &FileEntry| match f.encoding {
            Encoding::Zstd => format!("{}.zst", f.hash),
            Encoding::Raw => format!("{}.raw", f.hash),
        };
        let mut keep: HashSet<String> = HashSet::new();
        let mut total = 0u64;
        let mut removed_manifests = 0;
        for (_, path, m) in &manifests {
            let unique_keys: HashSet<String> = m.files.iter().map(&blob_key).collect();
            let extra: u64 = unique_keys
                .iter()
                .filter(|k| !keep.contains(*k))
                .map(|k| blob_sizes.get(k).copied().unwrap_or(0))
                .sum();
            if total + extra <= max_bytes {
                total += extra;
                keep.extend(unique_keys);
            } else if fs::remove_file(path).is_ok() {
                removed_manifests += 1;
                evicted(m, extra);
            }
        }
        let now = SystemTime::now();
        let mut removed_blobs = 0;
        for e in WalkDir::new(self.root.join("cas"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(meta) = e.metadata() else { continue };
            let old = meta
                .modified()
                .map(|t| now.duration_since(t).unwrap_or_default() > grace)
                .unwrap_or(true);
            if !keep.contains(&name) && old && fs::remove_file(e.path()).is_ok() {
                removed_blobs += 1;
            }
        }
        for e in WalkDir::new(self.root.join("tmp"))
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let Ok(meta) = e.metadata() else { continue };
            let old = meta
                .modified()
                .map(|t| now.duration_since(t).unwrap_or_default() > grace)
                .unwrap_or(true);
            if old {
                fs::remove_file(e.path()).ok();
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

/// High-resolution metadata stamp used to detect file mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub len: u64,
    pub mtime: SystemTime,
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
    #[cfg(unix)]
    pub ctime_sec: i64,
    #[cfg(unix)]
    pub ctime_nsec: i64,
}

impl FileStamp {
    pub fn from_meta(m: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        FileStamp {
            len: m.len(),
            mtime: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            #[cfg(unix)]
            dev: m.dev(),
            #[cfg(unix)]
            ino: m.ino(),
            #[cfg(unix)]
            ctime_sec: m.ctime(),
            #[cfg(unix)]
            ctime_nsec: m.ctime_nsec(),
        }
    }

    /// Git-style racy-clean guard: a file modified/changed at least 2s in the past cannot
    /// undergo a subsequent mutation that keeps identical `(dev, ino, len, mtime, ctime)`.
    pub fn is_non_racy(&self, now: SystemTime) -> bool {
        let Ok(age) = now.duration_since(self.mtime) else {
            return false;
        };
        if age < Duration::from_secs(2) {
            return false;
        }
        #[cfg(unix)]
        {
            let Ok(now_unix) = now.duration_since(SystemTime::UNIX_EPOCH) else {
                return false;
            };
            (now_unix.as_secs() as i64).saturating_sub(self.ctime_sec) >= 2
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    #[cfg(unix)]
    pub fn stat_key(&self, namespace: &[u8], path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut h = blake3::Hasher::new();
        h.update(namespace);
        h.update(path.as_os_str().as_bytes());
        h.update(&[0]);
        h.update(&self.len.to_le_bytes());
        let dur = self
            .mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        h.update(&dur.as_secs().to_le_bytes());
        h.update(&dur.subsec_nanos().to_le_bytes());
        h.update(&self.dev.to_le_bytes());
        h.update(&self.ino.to_le_bytes());
        h.update(&self.ctime_sec.to_le_bytes());
        h.update(&self.ctime_nsec.to_le_bytes());
        h.finalize().to_hex().to_string()
    }
}

/// State of output directories before a mojo runs, to detect which files it produced.
pub type Snapshot = HashMap<PathBuf, FileStamp>;

pub fn snapshot(dirs: &[PathBuf]) -> Result<Snapshot> {
    let mut s = HashMap::new();
    for d in dirs {
        match fs::symlink_metadata(d) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("stat {}", d.display())),
            Ok(_) => {}
        }
        for entry in WalkDir::new(d) {
            let e = entry?;
            if e.file_type().is_symlink() {
                bail!(
                    "output directory contains unsupported symlink: {}",
                    e.path().display()
                );
            }
            if e.file_type().is_file() {
                let m = fs::metadata(e.path())?;
                s.insert(e.path().to_path_buf(), FileStamp::from_meta(&m));
            }
        }
    }
    Ok(s)
}

/// Files under `dirs` that are new or changed since `before`, as (absolute, relative-to-base).
pub fn changed_files(
    dirs: &[PathBuf],
    before: &Snapshot,
    base: &Path,
) -> Result<Vec<(PathBuf, String)>> {
    let after = snapshot(dirs)?;
    let mut out = Vec::new();
    for (p, v) in after {
        if before.get(&p) == Some(&v) {
            continue;
        }
        if p.strip_prefix(base).is_err() {
            bail!(
                "output file {} is outside module base {}",
                p.display(),
                base.display()
            );
        }
        let rel = rel_path(base, &p);
        validate_rel_path(&rel)?;
        out.push((p, rel));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(out)
}

fn sibling_tmp(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        ".ctmp-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(unix)]
fn apply_perms(path: &Path, executable: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)]
fn apply_perms(path: &Path, _executable: bool) -> Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn touch(p: &Path) {
    #[cfg(unix)]
    if let Ok(f) = fs::File::open(p) {
        f.set_modified(SystemTime::now()).ok();
    }
    #[cfg(not(unix))]
    if let Ok(f) = fs::File::options().write(true).open(p) {
        f.set_modified(SystemTime::now()).ok();
    }
}
