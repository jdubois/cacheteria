use crate::store::{ArchiveSummary, FileStamp, Store, executable, par_map};
use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Cursor, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;
use walkdir::WalkDir;

/// Key namespace; bump whenever key inputs, normalization, or manifest semantics change.
const KEY_NAMESPACE: &[u8] = b"cacheteria-v5\0";
/// Archive-digest namespace for the persistent `jar/` store index.
const ARCHIVE_NAMESPACE: &[u8] = b"cacheteria-archive-v4\0";
/// Stat-stamp namespaces for non-racy local file/archive fast-path lookups.
#[cfg(unix)]
const STAT_ARCHIVE_NAMESPACE: &[u8] = b"cacheteria-stat-jar-v4\0";
#[cfg(unix)]
const STAT_FILE_NAMESPACE: &[u8] = b"cacheteria-stat-file-v3\0";

const MAX_SHARED_MEMO_ENTRIES: usize = 32_768;

/// A named part of a cache key, sent by the Maven extension.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Component {
    /// Restrict reports embedding absolute filenames to the producing checkout.
    Local,
    /// Literal value (normalized mojo configuration, plugin GAV, JDK version...).
    Text { name: String, value: String },
    /// Unordered set of files/directories, hashed by path relative to each root.
    Files { name: String, paths: Vec<PathBuf> },
    /// Raw files in resolution order (packagers may embed entire JARs).
    Ordered { name: String, paths: Vec<PathBuf> },
    /// Reinstalled npm trees need fresh hashes, not thousands of one-use stat entries.
    Frontend { name: String, paths: Vec<PathBuf> },
    /// Ordered classpath: directories and archives hashed by normalized content.
    Classpath {
        name: String,
        entries: Vec<PathBuf>,
        #[serde(default)]
        compile_only: bool,
    },
}

impl Component {
    pub fn name(&self) -> &str {
        match self {
            Component::Local => "location",
            Component::Text { name, .. }
            | Component::Files { name, .. }
            | Component::Ordered { name, .. }
            | Component::Frontend { name, .. }
            | Component::Classpath { name, .. } => name,
        }
    }
}

#[derive(Default)]
struct SharedMemoInner {
    files: HashMap<(PathBuf, FileStamp), String>,
    archives: HashMap<(PathBuf, FileStamp), ArchiveSummary>,
}

/// Process-wide in-memory memo shared across daemon client connections for non-racy files.
#[derive(Default)]
pub struct SharedMemo {
    inner: RwLock<SharedMemoInner>,
}

impl SharedMemo {
    pub fn get_file(&self, path: &Path, stamp: &FileStamp) -> Option<String> {
        let guard = self.inner.read().ok()?;
        guard.files.get(&(path.to_path_buf(), *stamp)).cloned()
    }

    pub fn put_file(&self, path: PathBuf, stamp: FileStamp, hex: String) {
        if let Ok(mut guard) = self.inner.write() {
            if guard.files.len() >= MAX_SHARED_MEMO_ENTRIES {
                guard.files.clear();
            }
            guard.files.insert((path, stamp), hex);
        }
    }

    pub fn get_archive(&self, path: &Path, stamp: &FileStamp) -> Option<ArchiveSummary> {
        let guard = self.inner.read().ok()?;
        guard.archives.get(&(path.to_path_buf(), *stamp)).cloned()
    }

    pub fn put_archive(&self, path: PathBuf, stamp: FileStamp, summary: ArchiveSummary) {
        if let Ok(mut guard) = self.inner.write() {
            if guard.archives.len() >= MAX_SHARED_MEMO_ENTRIES {
                guard.archives.clear();
            }
            guard.archives.insert((path, stamp), summary);
        }
    }
}

/// Memoizes file and archive hashes by metadata stamp within a build session, backed by an
/// optional shared daemon memo and persistent store indices across invocations.
#[derive(Default)]
pub struct Hasher {
    file_memo: HashMap<PathBuf, (FileStamp, String)>,
    classpath_file_memo: HashMap<PathBuf, (FileStamp, String)>,
    compile_file_memo: HashMap<PathBuf, (FileStamp, String)>,
    archive_memo: HashMap<PathBuf, (FileStamp, ArchiveSummary)>,
    store: Option<Store>,
    shared: Option<Arc<SharedMemo>>,
}

impl Hasher {
    pub fn with_store(store: Store) -> Self {
        Hasher {
            store: Some(store),
            ..Self::default()
        }
    }

    pub fn with_store_and_shared(store: Store, shared: Arc<SharedMemo>) -> Self {
        Hasher {
            store: Some(store),
            shared: Some(shared),
            ..Self::default()
        }
    }

    /// Drop session-local memoized entries under `prefix` after files are restored or saved there.
    pub fn invalidate_under(&mut self, prefix: &Path) {
        self.file_memo.retain(|p, _| !p.starts_with(prefix));
        self.classpath_file_memo
            .retain(|p, _| !p.starts_with(prefix));
        self.compile_file_memo.retain(|p, _| !p.starts_with(prefix));
        self.archive_memo.retain(|p, _| !p.starts_with(prefix));
    }

    pub fn file(&mut self, path: &Path) -> Result<String> {
        let meta = fs::metadata(path)?;
        let stamp = FileStamp::from_meta(&meta);
        if let Some((s, h)) = self.file_memo.get(path)
            && *s == stamp
        {
            return Ok(h.clone());
        }
        let now = SystemTime::now();
        let hex = compute_raw_file_hash(
            path,
            &stamp,
            now,
            self.store.as_ref(),
            self.shared.as_deref(),
        )?;
        self.file_memo
            .insert(path.to_path_buf(), (stamp, hex.clone()));
        Ok(hex)
    }

    /// Hash a directory tree by relative path + content, so the result is location independent.
    pub fn tree(&mut self, root: &Path) -> Result<String> {
        self.tree_inner(root, false, &[])
    }

    fn tree_inner(
        &mut self,
        root: &Path,
        classpath_mode: bool,
        exclude_dirs: &[PathBuf],
    ) -> Result<String> {
        let meta = match fs::metadata(root) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok("missing".into()),
            Err(e) => return Err(e.into()),
        };
        let mut entries = BTreeMap::new();
        if meta.is_file() {
            entries.insert(String::new(), self.file(root)?);
        } else if meta.is_dir() {
            let now = SystemTime::now();
            let mut to_hash = Vec::new();
            let memo = if classpath_mode {
                &self.classpath_file_memo
            } else {
                &self.file_memo
            };
            for e in WalkDir::new(root)
                .follow_links(true)
                .into_iter()
                .filter_entry(|e| {
                    e.path() == root || !exclude_dirs.iter().any(|ex| e.path().starts_with(ex))
                })
            {
                let e = e?;
                if e.file_type().is_file() {
                    let rel = rel_path(root, e.path());
                    let m = fs::metadata(e.path())?;
                    let stamp = FileStamp::from_meta(&m);
                    if let Some((s, h)) = memo.get(e.path())
                        && *s == stamp
                    {
                        entries.insert(rel, h.clone());
                    } else {
                        to_hash.push((e.path().to_path_buf(), rel, stamp));
                    }
                }
            }
            if !to_hash.is_empty() {
                let store = self.store.as_ref();
                let shared = self.shared.as_deref();
                let computed = par_map(&to_hash, |(path, rel, stamp)| {
                    if classpath_mode
                        && (rel.ends_with(".class") || needs_classpath_meta_normalization(rel))
                    {
                        let data = fs::read(path)?;
                        let bytes = if rel.ends_with(".class") {
                            std::borrow::Cow::Borrowed(data.as_slice())
                        } else {
                            normalize_classpath_metadata(rel, &data)
                        };
                        Ok(blake3::hash(&bytes).to_hex().to_string())
                    } else {
                        compute_raw_file_hash(path, stamp, now, store, shared)
                    }
                })?;
                let memo_mut = if classpath_mode {
                    &mut self.classpath_file_memo
                } else {
                    &mut self.file_memo
                };
                for ((path, rel, stamp), hex) in to_hash.into_iter().zip(computed) {
                    memo_mut.insert(path, (stamp, hex.clone()));
                    entries.insert(rel, hex);
                }
            }
        } else {
            return Ok("missing".into());
        }
        let mut h = blake3::Hasher::new();
        for (k, v) in entries {
            h.update(k.as_bytes());
            h.update(&[0]);
            h.update(v.as_bytes());
            h.update(&[0]);
        }
        Ok(h.finalize().to_hex().to_string())
    }

    fn classpath_dir_summary(
        &mut self,
        root: &Path,
        exclude_dirs: &[PathBuf],
    ) -> Result<ArchiveSummary> {
        let meta = match fs::metadata(root) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(ArchiveSummary {
                    full_hex: "missing".into(),
                    compile_hex: "missing".into(),
                    has_javac_ext: false,
                });
            }
            Err(e) => return Err(e.into()),
        };
        if !meta.is_dir() {
            let f = self.file(root)?;
            return Ok(ArchiveSummary {
                full_hex: f.clone(),
                compile_hex: f,
                has_javac_ext: false,
            });
        }
        let now = SystemTime::now();
        let mut full_entries = BTreeMap::new();
        let mut compile_entries = BTreeMap::new();
        let mut has_javac_ext = false;
        let mut to_hash = Vec::new();

        for e in WalkDir::new(root)
            .follow_links(true)
            .into_iter()
            .filter_entry(|e| {
                e.path() == root || !exclude_dirs.iter().any(|ex| e.path().starts_with(ex))
            })
        {
            let e = e?;
            if !e.file_type().is_file() {
                continue;
            }
            let rel = rel_path(root, e.path());
            if is_javac_service_file(&rel) {
                has_javac_ext = true;
            }
            let m = fs::metadata(e.path())?;
            let stamp = FileStamp::from_meta(&m);
            let full_cached = self
                .classpath_file_memo
                .get(e.path())
                .filter(|(s, _)| *s == stamp)
                .map(|(_, h)| h.clone());
            let compile_cached = if rel == "META-INF/MANIFEST.MF" || rel.ends_with(".class") {
                self.compile_file_memo
                    .get(e.path())
                    .filter(|(s, _)| *s == stamp)
                    .map(|(_, h)| h.clone())
            } else {
                full_cached.clone()
            };
            if let (Some(fh), Some(ch)) = (full_cached, compile_cached) {
                if is_compile_relevant_entry(&rel) {
                    compile_entries.insert(rel.clone(), ch);
                }
                full_entries.insert(rel, fh);
            } else {
                to_hash.push((e.path().to_path_buf(), rel, stamp));
            }
        }

        if !to_hash.is_empty() {
            let store = self.store.as_ref();
            let shared = self.shared.as_deref();
            let computed = par_map(&to_hash, |(path, rel, stamp)| {
                if rel.ends_with(".class") {
                    let data = fs::read(path)?;
                    let full = blake3::hash(&data);
                    let abi = crate::abi::digest(&data).unwrap_or(full);
                    Ok((full.to_hex().to_string(), abi.to_hex().to_string()))
                } else if rel == "META-INF/MANIFEST.MF" {
                    let data = fs::read(path)?;
                    let full_norm = normalize_classpath_metadata(rel, &data);
                    let full_h = blake3::hash(&full_norm).to_hex().to_string();
                    let comp_h = hash_compile_manifest(&data).to_hex().to_string();
                    Ok((full_h, comp_h))
                } else if needs_classpath_meta_normalization(rel) {
                    let data = fs::read(path)?;
                    let full_norm = normalize_classpath_metadata(rel, &data);
                    let full_h = blake3::hash(&full_norm).to_hex().to_string();
                    Ok((full_h.clone(), full_h))
                } else {
                    let h = compute_raw_file_hash(path, stamp, now, store, shared)?;
                    Ok((h.clone(), h))
                }
            })?;
            for ((path, rel, stamp), (fh, ch)) in to_hash.into_iter().zip(computed) {
                self.classpath_file_memo
                    .insert(path.clone(), (stamp, fh.clone()));
                if rel == "META-INF/MANIFEST.MF" || rel.ends_with(".class") {
                    self.compile_file_memo.insert(path, (stamp, ch.clone()));
                }
                if is_compile_relevant_entry(&rel) {
                    compile_entries.insert(rel.clone(), ch);
                }
                full_entries.insert(rel, fh);
            }
        }

        let finish = |map: BTreeMap<String, String>| {
            let mut h = blake3::Hasher::new();
            for (k, v) in map {
                h.update(k.as_bytes());
                h.update(&[0]);
                h.update(v.as_bytes());
                h.update(&[0]);
            }
            h.finalize().to_hex().to_string()
        };
        Ok(ArchiveSummary {
            full_hex: finish(full_entries),
            compile_hex: finish(compile_entries),
            has_javac_ext,
        })
    }

    /// Hash a jar by sorted entry names and contents, ignoring entry timestamps and
    /// compression, so a re-packaged but identical upstream module is a cache hit.
    pub fn archive(&mut self, path: &Path) -> Result<String> {
        Ok(self.archive_summary(path)?.full_hex)
    }

    pub fn archive_summary(&mut self, path: &Path) -> Result<ArchiveSummary> {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(ArchiveSummary {
                    full_hex: "missing".into(),
                    compile_hex: "missing".into(),
                    has_javac_ext: false,
                });
            }
            Err(e) => return Err(e.into()),
        };
        self.archive_with_stamp(path, FileStamp::from_meta(&meta))
    }

    fn archive_with_stamp(&mut self, path: &Path, stamp: FileStamp) -> Result<ArchiveSummary> {
        if let Some((s, summary)) = self.archive_memo.get(path)
            && *s == stamp
        {
            return Ok(summary.clone());
        }
        let now = SystemTime::now();
        let summary = compute_archive_summary(
            path,
            &stamp,
            now,
            self.store.as_ref(),
            self.shared.as_deref(),
        )?;
        self.archive_memo
            .insert(path.to_path_buf(), (stamp, summary.clone()));
        Ok(summary)
    }

    /// Component hash plus per-entry hashes (labelled without absolute paths) for diagnostics.
    pub fn component(
        &mut self,
        base: &Path,
        c: &Component,
        exclude_dirs: &[PathBuf],
    ) -> Result<(String, Vec<(String, String)>)> {
        let mut h = blake3::Hasher::new();
        let mut details = vec![];
        match c {
            Component::Local => {
                let location = blake3::hash(base.as_os_str().as_encoded_bytes());
                details.push(("base".into(), location.to_hex().to_string()));
            }
            Component::Text { value, .. } => {
                h.update(value.as_bytes());
            }
            Component::Ordered { paths, .. } => {
                for (index, path) in paths.iter().enumerate() {
                    let digest = self.tree(path)?;
                    h.update(digest.as_bytes());
                    h.update(&[0]);
                    details.push((format!("{index}:{}", label(base, path)), digest));
                }
            }
            Component::Frontend { paths, .. } => {
                let [work, _tools] = paths.as_slice() else {
                    anyhow::bail!("expected a frontend working directory and Node installation");
                };
                let package: serde_json::Value =
                    serde_json::from_slice(&fs::read(work.join("package.json"))?)?;
                let scripts = &package["scripts"];
                anyhow::ensure!(
                    scripts["build"] == "vite build"
                        && scripts.get("prebuild").is_none()
                        && scripts.get("postbuild").is_none(),
                    "requires a plain vite build script without npm hooks"
                );
                for path in paths {
                    let digest = frontend_tree(path, exclude_dirs)?;
                    h.update(digest.as_bytes());
                    details.push((label(base, path), digest));
                }
            }
            Component::Files { paths, .. } => {
                // Paths are a set: sort by their tree hash so root order does not matter.
                let mut hashes = vec![];
                for p in paths {
                    let t = self.tree(p)?;
                    if t != "missing" {
                        details.push((label(base, p), t.clone()));
                        hashes.push(t);
                    }
                }
                hashes.sort();
                for x in hashes {
                    h.update(x.as_bytes());
                }
            }
            Component::Classpath {
                entries,
                compile_only,
                ..
            } => {
                let now = SystemTime::now();
                let mut uncached_archives = Vec::new();
                for p in entries {
                    if let Ok(meta) = fs::metadata(p)
                        && is_archive_meta(p, &meta)
                    {
                        let stamp = FileStamp::from_meta(&meta);
                        let cached = self.archive_memo.get(p).is_some_and(|(s, _)| *s == stamp);
                        if !cached {
                            uncached_archives.push((p.clone(), stamp));
                        }
                    }
                }
                if !uncached_archives.is_empty() {
                    let store = self.store.as_ref();
                    let shared = self.shared.as_deref();
                    let computed = par_map(&uncached_archives, |(p, stamp)| {
                        compute_archive_summary(p, stamp, now, store, shared)
                    })?;
                    for ((p, stamp), summary) in uncached_archives.into_iter().zip(computed) {
                        self.archive_memo.insert(p, (stamp, summary));
                    }
                }
                let mut resolved = Vec::with_capacity(entries.len());
                for p in entries {
                    let summary = match fs::metadata(p) {
                        Ok(meta) if is_archive_meta(p, &meta) => {
                            self.archive_with_stamp(p, FileStamp::from_meta(&meta))?
                        }
                        // Runtime classpaths never consume the javac ABI or processor flag.
                        Ok(meta) if !compile_only && meta.is_dir() => ArchiveSummary {
                            full_hex: self.tree_inner(p, true, exclude_dirs)?,
                            compile_hex: String::new(),
                            has_javac_ext: false,
                        },
                        Ok(_) => self.classpath_dir_summary(p, exclude_dirs)?,
                        Err(e) if e.kind() == ErrorKind::NotFound => ArchiveSummary {
                            full_hex: "missing".into(),
                            compile_hex: "missing".into(),
                            has_javac_ext: false,
                        },
                        Err(e) => return Err(e.into()),
                    };
                    resolved.push((p, summary));
                }
                // Fall back to full hashing if any classpath entry carries a javac Processor or Plugin.
                let effective_compile_only =
                    *compile_only && resolved.iter().all(|(_, s)| !s.has_javac_ext);
                h.update(&[u8::from(effective_compile_only)]);
                for (p, summary) in resolved {
                    let entry = if effective_compile_only {
                        summary.compile_hex
                    } else {
                        summary.full_hex
                    };
                    h.update(entry.as_bytes());
                    h.update(&[0]);
                    details.push((label(base, p), entry));
                }
            }
        }
        Ok((h.finalize().to_hex().to_string(), details))
    }

    /// Returns the final key and the hashes of each component and of each component entry
    /// (named `component > entry`), used to explain misses. Only components form the key.
    pub fn key(
        &mut self,
        id: &str,
        base: &Path,
        components: &[Component],
    ) -> Result<(String, BTreeMap<String, String>)> {
        self.key_excluding(id, base, components, &[])
    }

    pub fn key_excluding(
        &mut self,
        id: &str,
        base: &Path,
        components: &[Component],
        exclude_dirs: &[PathBuf],
    ) -> Result<(String, BTreeMap<String, String>)> {
        let mut parts = BTreeMap::new();
        let mut h = blake3::Hasher::new();
        h.update(KEY_NAMESPACE);
        h.update(id.as_bytes());
        let mut tops = BTreeMap::new();
        for c in components {
            let start = crate::trace::start();
            let (hash, details) = self.component(base, c, exclude_dirs)?;
            if start.is_some() {
                crate::trace::finish(
                    start,
                    match c {
                        Component::Classpath { .. } if c.name() == "plugin-classpath" => {
                            "key_plugin"
                        }
                        Component::Classpath { .. } => "key_classpath",
                        Component::Ordered { .. }
                        | Component::Files { .. }
                        | Component::Frontend { .. } => "key_files",
                        _ => "key_metadata",
                    },
                );
            }
            for (l, d) in details {
                parts.insert(format!("{} > {}", c.name(), l), d);
            }
            tops.insert(c.name().to_string(), hash);
        }
        for (k, v) in &tops {
            h.update(&[0]);
            h.update(k.as_bytes());
            h.update(&[0]);
            h.update(v.as_bytes());
        }
        parts.extend(tops);
        Ok((h.finalize().to_hex().to_string(), parts))
    }
}

fn frontend_tree(root: &Path, outputs: &[PathBuf]) -> Result<String> {
    anyhow::ensure!(
        root.symlink_metadata()?.is_dir(),
        "missing frontend directory"
    );
    let mut files = Vec::new();
    for entry in WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| !outputs.iter().any(|out| e.path().starts_with(out)))
    {
        let entry = entry?;
        if !entry.file_type().is_dir() {
            files.push(entry.into_path());
        }
    }
    let digests = par_map(&files, |path| {
        let mut h = blake3::Hasher::new();
        h.update(path.strip_prefix(root)?.as_os_str().as_encoded_bytes());
        h.update(&[0]);
        let meta = path.symlink_metadata()?;
        if meta.is_symlink() {
            // npm creates relative executable links under node_modules/.bin. The
            // target is independently hashed as a regular file in the same tree.
            let link = fs::read_link(path)?;
            let resolved = path.canonicalize()?;
            anyhow::ensure!(
                path.parent()
                    .and_then(Path::file_name)
                    .is_some_and(|p| p == ".bin")
                    && link.is_relative()
                    && resolved.starts_with(root.join("node_modules"))
                    && resolved.is_file(),
                "unsupported frontend symlink"
            );
            h.update(b"link\0");
            h.update(link.as_os_str().as_encoded_bytes());
        } else {
            anyhow::ensure!(meta.is_file(), "unsupported frontend file type");
            h.update(&[u8::from(executable(&meta))]);
            h.update_reader(fs::File::open(path)?)?;
        }
        Ok(h.finalize())
    })?;
    let mut h = blake3::Hasher::new();
    for digest in digests {
        h.update(digest.as_bytes());
    }
    Ok(h.finalize().to_hex().to_string())
}

fn compute_raw_file_hash(
    path: &Path,
    stamp: &FileStamp,
    now: SystemTime,
    #[cfg_attr(not(unix), allow(unused_variables))] store: Option<&Store>,
    shared: Option<&SharedMemo>,
) -> Result<String> {
    let non_racy = stamp.is_non_racy(now);
    if non_racy {
        if let Some(sh) = shared
            && let Some(cached) = sh.get_file(path, stamp)
        {
            return Ok(cached);
        }
        #[cfg(unix)]
        if let Some(s) = store {
            let sk = stamp.stat_key(STAT_FILE_NAMESPACE, path);
            if let Some(cached) = s.get_stat_value(&sk)
                && cached.len() == 64
                && cached.bytes().all(|b| b.is_ascii_hexdigit())
            {
                if let Some(sh) = shared {
                    sh.put_file(path.to_path_buf(), *stamp, cached.clone());
                }
                return Ok(cached);
            }
        }
    }
    let data = fs::read(path)?;
    let hex = blake3::hash(&data).to_hex().to_string();
    if non_racy {
        #[cfg(unix)]
        if let Some(s) = store {
            let sk = stamp.stat_key(STAT_FILE_NAMESPACE, path);
            s.put_stat_value(&sk, &hex).ok();
        }
        if let Some(sh) = shared {
            sh.put_file(path.to_path_buf(), *stamp, hex.clone());
        }
    }
    Ok(hex)
}

struct ReleaseIndex {
    key: String,
    sha1: String,
    sha256: Option<String>,
}

impl ReleaseIndex {
    fn for_archive(store: &Store, path: &Path, stamp: &FileStamp) -> Option<Self> {
        let root = store.immutable_m2.as_ref()?;
        let path = path.canonicalize().ok()?;
        let rel = path.strip_prefix(root).ok()?;
        let dir = path.parent()?;
        let version = dir.file_name()?.to_str()?;
        let artifact = dir.parent()?.file_name()?.to_str()?;
        let name = path.file_name()?.to_str()?;
        let suffix = name
            .strip_suffix(".jar")?
            .strip_prefix(&format!("{artifact}-{version}"))?;
        if rel.components().count() < 4
            || (!suffix.is_empty() && !suffix.starts_with('-'))
            || crate::pool::is_snapshot_version(version)
            || !path.metadata().ok()?.permissions().readonly()
        {
            return None;
        }
        let tracking = fs::read_to_string(dir.join("_remote.repositories")).ok()?;
        if !crate::pool::parse_remote_origins(&tracking, &BTreeMap::new()).contains_key(name) {
            return None;
        }
        let sidecar = |file: &Path, len| {
            let meta = file.symlink_metadata().ok()?;
            if !meta.is_file() || !meta.permissions().readonly() || meta.len() > 4096 {
                return None;
            }
            let text = fs::read_to_string(file).ok()?;
            let hex = text.split_whitespace().next()?;
            (hex.len() == len && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| hex.to_ascii_lowercase())
        };
        let sha1 = sidecar(&dir.join(format!("{name}.sha1")), 40)?;
        let strong = dir.join(format!("{name}.sha256"));
        let sha256 = if strong.try_exists().ok()? {
            Some(sidecar(&strong, 64)?)
        } else {
            None
        };
        let mut h = blake3::Hasher::new();
        h.update(ARCHIVE_NAMESPACE);
        h.update(b"immutable-gav-v1\0");
        h.update(rel.to_str()?.as_bytes());
        h.update(&[0]);
        h.update(&stamp.len.to_le_bytes());
        h.update(
            &stamp
                .mtime
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?
                .as_nanos()
                .to_le_bytes(),
        );
        h.update(sha1.as_bytes());
        if let Some(digest) = &sha256 {
            h.update(digest.as_bytes());
        }
        Some(Self {
            key: h.finalize().to_hex().to_string(),
            sha1,
            sha256,
        })
    }

    fn verifies(&self, bytes: &[u8]) -> bool {
        crate::sha::sha1_bytes(bytes) == self.sha1
            && self
                .sha256
                .as_ref()
                .is_none_or(|expected| &crate::sha::sha256_bytes(bytes) == expected)
    }
}

fn compute_archive_summary(
    path: &Path,
    stamp: &FileStamp,
    now: SystemTime,
    store: Option<&Store>,
    shared: Option<&SharedMemo>,
) -> Result<ArchiveSummary> {
    let non_racy = stamp.is_non_racy(now);
    if non_racy {
        if let Some(sh) = shared
            && let Some(cached) = sh.get_archive(path, stamp)
        {
            return Ok(cached);
        }
        #[cfg(unix)]
        if let Some(s) = store {
            let sk = stamp.stat_key(STAT_ARCHIVE_NAMESPACE, path);
            if let Some(raw_val) = s.get_stat_value(&sk)
                && let Some(summary) = ArchiveSummary::decode(&raw_val)
            {
                if let Some(sh) = shared {
                    sh.put_archive(path.to_path_buf(), *stamp, summary.clone());
                }
                return Ok(summary);
            }
        }
    }
    let release = store.and_then(|s| ReleaseIndex::for_archive(s, path, stamp));
    if let (Some(s), Some(index)) = (store, &release)
        && let Some(summary) = s.get_jar_summary(&index.key)
    {
        return Ok(summary);
    }
    let bytes = fs::read(path)?;
    let mut key_hasher = blake3::Hasher::new();
    key_hasher.update(ARCHIVE_NAMESPACE);
    key_hasher.update(&bytes);
    let raw_key = key_hasher.finalize().to_hex().to_string();
    let summary = match store.and_then(|s| s.get_jar_summary(&raw_key)) {
        Some(cached) => cached,
        None => hash_archive_bytes(&bytes)?,
    };
    if let Some(s) = store {
        s.put_jar_summary(&raw_key, &summary).ok();
        if let Some(index) = release
            && index.verifies(&bytes)
        {
            s.put_jar_summary(&index.key, &summary)?;
        }
        #[cfg(unix)]
        if non_racy {
            let sk = stamp.stat_key(STAT_ARCHIVE_NAMESPACE, path);
            s.put_stat_value(&sk, &summary.encode()).ok();
        }
    }
    if non_racy && let Some(sh) = shared {
        sh.put_archive(path.to_path_buf(), *stamp, summary.clone());
    }
    Ok(summary)
}

fn is_javac_service_file(rel: &str) -> bool {
    rel == "META-INF/services/javax.annotation.processing.Processor"
        || rel == "META-INF/services/com.sun.source.util.Plugin"
}

fn is_compile_relevant_entry(rel: &str) -> bool {
    rel.ends_with(".class")
        || rel.ends_with(".java")
        || rel == "META-INF/MANIFEST.MF"
        || rel.starts_with("META-INF/services/")
}

fn hash_archive_bytes(bytes: &[u8]) -> Result<ArchiveSummary> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut signed = false;
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i)?;
        if is_signature_entry(&f.name()?) {
            signed = true;
            break;
        }
    }
    let mut full_entries: BTreeMap<String, Vec<(bool, [u8; 32])>> = BTreeMap::new();
    let mut compile_entries: BTreeMap<String, Vec<(bool, [u8; 32])>> = BTreeMap::new();
    let mut has_javac_ext = false;
    let mut buf = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let name = f.name()?.into_owned();
        if f.is_dir() {
            full_entries
                .entry(name.clone())
                .or_default()
                .push((true, [0u8; 32]));
            if name.starts_with("META-INF/services/") {
                compile_entries
                    .entry(name)
                    .or_default()
                    .push((true, [0u8; 32]));
            }
            continue;
        }
        if is_javac_service_file(&name) {
            has_javac_ext = true;
        }
        buf.clear();
        f.read_to_end(&mut buf)?;
        let full_digest = if !signed && needs_classpath_meta_normalization(&name) {
            let norm = normalize_classpath_metadata(&name, &buf);
            *blake3::hash(&norm).as_bytes()
        } else {
            *blake3::hash(&buf).as_bytes()
        };
        if is_compile_relevant_entry(&name) {
            let comp_digest = if !signed && name == "META-INF/MANIFEST.MF" {
                *hash_compile_manifest(&buf).as_bytes()
            } else if !signed && name.ends_with(".class") {
                crate::abi::digest(&buf).map_or(full_digest, |h| *h.as_bytes())
            } else {
                full_digest
            };
            compile_entries
                .entry(name.clone())
                .or_default()
                .push((false, comp_digest));
        }
        full_entries
            .entry(name)
            .or_default()
            .push((false, full_digest));
    }
    let finish = |map: BTreeMap<String, Vec<(bool, [u8; 32])>>| {
        let mut h = blake3::Hasher::new();
        for (k, occurrences) in map {
            h.update(k.as_bytes());
            h.update(&[0]);
            h.update(&(occurrences.len() as u64).to_le_bytes());
            for (is_dir, digest) in occurrences {
                h.update(&[u8::from(is_dir)]);
                h.update(&digest);
            }
        }
        h.finalize().to_hex().to_string()
    };
    Ok(ArchiveSummary {
        full_hex: finish(full_entries),
        compile_hex: finish(compile_entries),
        has_javac_ext,
    })
}

/// Extract and hash only the main-section manifest attributes observed by `javac`:
/// `Automatic-Module-Name`, `Class-Path`, and `Multi-Release` (unfolding 72-byte continuations).
fn hash_compile_manifest(data: &[u8]) -> blake3::Hash {
    let Ok(text) = std::str::from_utf8(data) else {
        return blake3::hash(data);
    };
    let mut unfolded: Vec<String> = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            break; // End of main section
        }
        if let Some(cont) = line.strip_prefix(' ') {
            if let Some(last) = unfolded.last_mut() {
                last.push_str(cont);
            } else {
                return blake3::hash(data);
            }
        } else {
            unfolded.push(line.to_string());
        }
    }
    let mut relevant: BTreeMap<String, String> = BTreeMap::new();
    for entry in unfolded {
        let Some((k, v)) = entry.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.strip_prefix(' ').unwrap_or(v);
        match key.as_str() {
            "automatic-module-name" | "class-path" => {
                relevant.insert(key, val.to_string());
            }
            "multi-release" => {
                relevant.insert(key, val.trim().to_ascii_lowercase());
            }
            _ => {}
        }
    }
    let mut h = blake3::Hasher::new();
    h.update(b"javac-manifest-v1\0");
    for (k, v) in relevant {
        h.update(k.as_bytes());
        h.update(&[0]);
        h.update(v.as_bytes());
        h.update(&[0]);
    }
    h.finalize()
}

fn is_signature_entry(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("META-INF/")
        && !rest.contains('/')
    {
        let upper = rest.to_ascii_uppercase();
        return upper.ends_with(".SF")
            || upper.ends_with(".RSA")
            || upper.ends_with(".DSA")
            || upper.ends_with(".EC");
    }
    false
}

fn is_pom_properties_path(rel_path: &str) -> bool {
    let parts: Vec<&str> = rel_path.split('/').collect();
    parts.len() == 5
        && parts[0] == "META-INF"
        && parts[1] == "maven"
        && !parts[2].is_empty()
        && !parts[3].is_empty()
        && parts[4] == "pom.properties"
}

fn needs_classpath_meta_normalization(rel_path: &str) -> bool {
    rel_path == "META-INF/MANIFEST.MF" || is_pom_properties_path(rel_path)
}

/// Normalize only non-semantic build timestamps injected by `maven-bundle-plugin`
/// (`Bnd-LastModified: <epoch-ms>`) and `maven-archiver` (leading `#` header comments in
/// `META-INF/maven/<g>/<a>/pom.properties`), preserving header presence and all semantic fields.
fn normalize_classpath_metadata<'a>(rel_path: &str, data: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    let Ok(text) = std::str::from_utf8(data) else {
        return std::borrow::Cow::Borrowed(data);
    };
    if rel_path == "META-INF/MANIFEST.MF" {
        if !text.contains("Bnd-LastModified: ") {
            return std::borrow::Cow::Borrowed(data);
        }
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let mut out = String::with_capacity(text.len());
        let mut in_main_section = true;
        let mut replaced = 0usize;
        for (idx, &line) in lines.iter().enumerate() {
            if line == "\n" || line == "\r\n" {
                in_main_section = false;
            }
            if in_main_section && let Some(rest) = line.strip_prefix("Bnd-LastModified: ") {
                let next_is_continuation = lines.get(idx + 1).is_some_and(|n| n.starts_with(' '));
                let (digits, eol) = if let Some(d) = rest.strip_suffix("\r\n") {
                    (d, "\r\n")
                } else if let Some(d) = rest.strip_suffix('\n') {
                    (d, "\n")
                } else {
                    (rest, "")
                };
                if !next_is_continuation
                    && (1..=19).contains(&digits.len())
                    && digits.bytes().all(|b| b.is_ascii_digit())
                {
                    replaced += 1;
                    out.push_str("Bnd-LastModified: 0");
                    out.push_str(eol);
                    continue;
                }
                return std::borrow::Cow::Borrowed(data);
            }
            out.push_str(line);
        }
        if replaced == 1 {
            return std::borrow::Cow::Owned(out.into_bytes());
        }
        return std::borrow::Cow::Borrowed(data);
    }
    if is_pom_properties_path(rel_path) {
        let mut out = String::with_capacity(text.len());
        let mut in_leading_comments = true;
        let mut stripped_any = false;
        for line in text.split_inclusive('\n') {
            if in_leading_comments && line.starts_with('#') {
                stripped_any = true;
                continue;
            }
            in_leading_comments = false;
            out.push_str(line);
        }
        if stripped_any {
            return std::borrow::Cow::Owned(out.into_bytes());
        }
    }
    std::borrow::Cow::Borrowed(data)
}

/// Human-readable, location-independent name for a classpath entry or source root.
fn label(base: &Path, p: &Path) -> String {
    if p.starts_with(base) {
        return rel_path(base, p);
    }
    let parts: Vec<_> = p
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if parts.iter().any(|c| c == "repository") || is_archive(p) {
        return parts.last().cloned().unwrap_or_default();
    }
    parts[parts.len().saturating_sub(3)..].join("/")
}

fn is_archive_meta(p: &Path, meta: &fs::Metadata) -> bool {
    meta.is_file()
        && matches!(
            p.extension().and_then(|e| e.to_str()),
            Some("jar" | "zip" | "war")
        )
}

fn is_archive(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| is_archive_meta(p, &m))
}

pub fn rel_path(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn frontend_keys_include_the_toolchain_and_reject_other_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let work = base.join("frontend");
        let tools = base.join("target/node");
        fs::create_dir(&work).unwrap();
        fs::create_dir_all(&tools).unwrap();
        let package = work.join("package.json");
        fs::write(&package, r#"{"scripts":{"build":"vite build"}}"#).unwrap();
        let component = Component::Frontend {
            name: "sources".into(),
            paths: vec![work.clone(), tools.clone()],
        };
        let key = || Hasher::default().component(base, &component, &[]);
        fs::write(tools.join("node"), "node-1").unwrap();
        let initial = key().unwrap().0;
        fs::write(tools.join("node"), "node-2").unwrap();
        assert_ne!(initial, key().unwrap().0);
        for scripts in [
            r#"{"scripts":{"build":"vite build && npm test"}}"#,
            r#"{"scripts":{"build":"vite build","postbuild":"npm test"}}"#,
            r#"{"scripts":{"prebuild":"generate","build":"vite build"}}"#,
        ] {
            fs::write(&package, scripts).unwrap();
            assert!(key().is_err());
        }
    }

    #[test]
    fn frontend_hashes_installed_packages_and_sources_but_not_declared_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let outputs = [root.join("dist"), root.join("src/generated")];
        let package = root.join("node_modules/vite/index.js");
        fs::create_dir_all(package.parent().unwrap()).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(&package, "v1").unwrap();
        fs::write(root.join("src/app.js"), "app").unwrap();
        let key = || frontend_tree(root, &outputs).unwrap();
        let original = key();
        for output in &outputs {
            fs::create_dir(output).unwrap();
            fs::write(output.join("asset"), "built").unwrap();
        }
        assert_eq!(key(), original);
        fs::write(&package, "v2").unwrap();
        assert_ne!(key(), original);
        fs::write(&package, "v1").unwrap();
        fs::rename(root.join("src/app.js"), root.join("src/main.js")).unwrap();
        assert_ne!(key(), original);
        let renamed = key();
        fs::write(root.join(".env.production"), "VITE_THEME=dark").unwrap();
        assert_ne!(key(), renamed);
    }

    #[cfg(unix)]
    #[test]
    fn frontend_accepts_npm_bin_links_only_to_installed_files() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let link = root.join("node_modules/.bin/vite");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::write(root.join("node_modules/vite.js"), "executable").unwrap();
        symlink("../vite.js", &link).unwrap();
        frontend_tree(&root, &[]).unwrap();
        fs::remove_file(&link).unwrap();
        fs::write(root.join("other"), "executable").unwrap();
        symlink("../../other", &link).unwrap();
        assert!(frontend_tree(&root, &[]).is_err());
    }

    fn jar(path: &Path, year: u16, content: &[u8]) {
        let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .last_modified_time(zip::DateTime::from_date_and_time(year, 1, 1, 0, 0, 0).unwrap());
        w.start_file("demo/A.class", opts).unwrap();
        w.write_all(content).unwrap();
        w.finish().unwrap();
    }

    #[test]
    fn immutable_release_alias_requires_verified_sidecars_and_remote_origin() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::open(tmp.path().join("cache")).unwrap();
        let repo = tmp.path().join("repository");
        let dir = repo.join("org/demo/core/1.0");
        fs::create_dir_all(&dir).unwrap();
        store.immutable_m2 = Some(repo.canonicalize().unwrap());
        let path = dir.join("core-1.0.jar");
        jar(&path, 2024, b"v1");
        let checksum = dir.join("core-1.0.jar.sha1");
        fs::write(&checksum, crate::sha::sha1_file(&path).unwrap()).unwrap();
        let tracking = dir.join("_remote.repositories");
        fs::write(&tracking, "core-1.0.jar>central=\n").unwrap();
        let index = || {
            ReleaseIndex::for_archive(
                &store,
                &path,
                &FileStamp::from_meta(&path.metadata().unwrap()),
            )
        };
        assert!(index().is_none());
        for file in [&path, &checksum] {
            let mut perms = file.metadata().unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(file, perms).unwrap();
        }
        let alias = index().unwrap();
        assert!(!alias.verifies(b"not the artifact"));
        let summary = Hasher::with_store(store.clone())
            .archive_summary(&path)
            .unwrap();
        assert_eq!(store.get_jar_summary(&alias.key), Some(summary));
        fs::write(dir.join("core-1.0.jar.sha256"), "broken").unwrap();
        assert!(index().is_none());
        fs::remove_file(dir.join("core-1.0.jar.sha256")).unwrap();
        fs::write(tracking, "core-1.0.jar>central=\ncore-1.0.jar>=\n").unwrap();
        assert!(index().is_none());
    }

    #[test]
    fn jars_hash_by_content_not_timestamps() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            d.path().join("a.jar"),
            d.path().join("b.jar"),
            d.path().join("c.jar"),
        );
        jar(&a, 2020, b"x");
        jar(&b, 2024, b"x");
        jar(&c, 2024, b"y");
        assert_ne!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
        let mut h = Hasher::default();
        assert_eq!(h.archive(&a).unwrap(), h.archive(&b).unwrap());
        assert_ne!(h.archive(&a).unwrap(), h.archive(&c).unwrap());
    }

    #[test]
    fn distinct_archive_extensions_do_not_collide_in_memo() {
        let d = tempfile::tempdir().unwrap();
        let jar_path = d.path().join("dep.jar");
        let zip_path = d.path().join("dep.zip");
        jar(&jar_path, 2024, b"jar-bytes");
        jar(&zip_path, 2024, b"zip-bytes");
        let mtime = fs::metadata(&jar_path).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&zip_path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let mut h = Hasher::default();
        assert_ne!(h.archive(&jar_path).unwrap(), h.archive(&zip_path).unwrap());
    }

    #[test]
    fn bnd_last_modified_and_pom_properties_comments_normalize_preserving_semantics() {
        let m1 =
            b"Manifest-Version: 1.0\r\nBnd-LastModified: 1700000000001\r\nBundle-Version: 1.2.0\r\n";
        let m2 =
            b"Manifest-Version: 1.0\r\nBnd-LastModified: 1799999999999\r\nBundle-Version: 1.2.0\r\n";
        let m3 =
            b"Manifest-Version: 1.0\r\nBnd-LastModified: 1799999999999\r\nBundle-Version: 1.2.1\r\n";
        let m_no_header = b"Manifest-Version: 1.0\r\nBundle-Version: 1.2.0\r\n";
        assert_eq!(
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m1),
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m2)
        );
        assert_ne!(
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m1),
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m3)
        );
        // Replacing value rather than deleting line preserves header-presence distinction.
        assert_ne!(
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m1),
            normalize_classpath_metadata("META-INF/MANIFEST.MF", m_no_header)
        );

        let p1 = b"#Sat Dec 12 10:00:00 CET 2026\nversion=1.0\ngroupId=demo\n";
        let p2 = b"#Sun Dec 13 11:22:33 CET 2026\nversion=1.0\ngroupId=demo\n";
        let p3 = b"#Sun Dec 13 11:22:33 CET 2026\nversion=1.1\ngroupId=demo\n";
        assert_eq!(
            normalize_classpath_metadata("META-INF/maven/demo/a/pom.properties", p1),
            normalize_classpath_metadata("META-INF/maven/demo/a/pom.properties", p2)
        );
        assert_ne!(
            normalize_classpath_metadata("META-INF/maven/demo/a/pom.properties", p1),
            normalize_classpath_metadata("META-INF/maven/demo/a/pom.properties", p3)
        );
    }

    #[test]
    fn archives_preserve_directories_signed_manifests_and_persist_store_index() {
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

        // Directory entries are observable to classpath scanners and must affect the hash.
        let with_dir = {
            let mut buf = Cursor::new(Vec::new());
            let mut w = zip::ZipWriter::new(&mut buf);
            w.add_directory("demo/", opts).unwrap();
            w.start_file("demo/A.class", opts).unwrap();
            w.write_all(b"code").unwrap();
            w.finish().unwrap();
            buf.into_inner()
        };
        let without_dir = {
            let mut buf = Cursor::new(Vec::new());
            let mut w = zip::ZipWriter::new(&mut buf);
            w.start_file("demo/A.class", opts).unwrap();
            w.write_all(b"code").unwrap();
            w.finish().unwrap();
            buf.into_inner()
        };
        assert_ne!(
            hash_archive_bytes(&with_dir).unwrap().full_hex,
            hash_archive_bytes(&without_dir).unwrap().full_hex
        );

        // Signed JARs must not normalize META-INF/MANIFEST.MF.
        let make_signed = |ts: &str| {
            let mut buf = Cursor::new(Vec::new());
            let mut w = zip::ZipWriter::new(&mut buf);
            w.start_file("META-INF/MANIFEST.MF", opts).unwrap();
            write!(w, "Manifest-Version: 1.0\r\nBnd-LastModified: {ts}\r\n").unwrap();
            w.start_file("META-INF/CERT.SF", opts).unwrap();
            w.write_all(b"Signature-Version: 1.0\r\n").unwrap();
            w.finish().unwrap();
            buf.into_inner()
        };
        assert_ne!(
            hash_archive_bytes(&make_signed("100")).unwrap().full_hex,
            hash_archive_bytes(&make_signed("200")).unwrap().full_hex
        );

        // `compile_hex` ignores non-class resources and non-javac manifest headers,
        // while preserving Automatic-Module-Name / Multi-Release / Class-Path and
        // detecting META-INF/services/javax.annotation.processing.Processor.
        let make_jar_with_resource = |ver_prop: &[u8], auto_mod: &str, with_proc: bool| {
            let mut buf = Cursor::new(Vec::new());
            let mut w = zip::ZipWriter::new(&mut buf);
            w.start_file("META-INF/MANIFEST.MF", opts).unwrap();
            write!(
                w,
                "Manifest-Version: 1.0\r\nAutomatic-Module-Name: {auto_mod}\r\nBuild-Timestamp: 2026-12-12T00:00:00Z\r\n"
            )
            .unwrap();
            w.start_file("META-INF/versions.properties", opts).unwrap();
            w.write_all(ver_prop).unwrap();
            if with_proc {
                w.start_file(
                    "META-INF/services/javax.annotation.processing.Processor",
                    opts,
                )
                .unwrap();
                w.write_all(b"demo.MyProc\n").unwrap();
            }
            w.start_file("demo/A.class", opts).unwrap();
            w.write_all(b"bytecode").unwrap();
            w.finish().unwrap();
            buf.into_inner()
        };
        let s1 = hash_archive_bytes(&make_jar_with_resource(b"date=1", "demo.mod", false)).unwrap();
        let s2 = hash_archive_bytes(&make_jar_with_resource(b"date=2", "demo.mod", false)).unwrap();
        let s3 =
            hash_archive_bytes(&make_jar_with_resource(b"date=2", "other.mod", false)).unwrap();
        let s_proc =
            hash_archive_bytes(&make_jar_with_resource(b"date=1", "demo.mod", true)).unwrap();
        assert_ne!(s1.full_hex, s2.full_hex);
        assert_eq!(s1.compile_hex, s2.compile_hex);
        assert_ne!(s2.compile_hex, s3.compile_hex);
        assert!(!s1.has_javac_ext);
        assert!(s_proc.has_javac_ext);

        // Persistent `jar/` index serves identical archive digest to a fresh Hasher instance.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("store")).unwrap();
        let jar_file = dir.path().join("lib.jar");
        jar(&jar_file, 2024, b"payload");
        let h1 = Hasher::with_store(store.clone())
            .archive(&jar_file)
            .unwrap();
        let h2 = Hasher::with_store(store).archive(&jar_file).unwrap();
        assert_eq!(h1, h2);
    }
}
