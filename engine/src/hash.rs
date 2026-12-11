use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

/// A named part of a cache key, sent by the Maven extension.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Component {
    /// Literal value (normalized mojo configuration, plugin GAV, JDK version...).
    Text { name: String, value: String },
    /// Unordered set of files/directories, hashed by path relative to each root.
    Files { name: String, paths: Vec<PathBuf> },
    /// Ordered classpath: directories are hashed by content, jars by bytes.
    Classpath { name: String, entries: Vec<PathBuf> },
}

impl Component {
    pub fn name(&self) -> &str {
        match self {
            Component::Text { name, .. }
            | Component::Files { name, .. }
            | Component::Classpath { name, .. } => name,
        }
    }
}

/// Memoizes file hashes by (path, size, mtime) so jars are hashed once per session.
#[derive(Default)]
pub struct Hasher {
    memo: HashMap<PathBuf, (u64, SystemTime, String)>,
}

impl Hasher {
    pub fn file(&mut self, path: &Path) -> Result<String> {
        let meta = fs::metadata(path)?;
        let (len, mtime) = (meta.len(), meta.modified()?);
        if let Some((l, m, h)) = self.memo.get(path)
            && *l == len
            && *m == mtime
        {
            return Ok(h.clone());
        }
        let mut h = blake3::Hasher::new();
        h.update_mmap(path)?;
        let hex = h.finalize().to_hex().to_string();
        self.memo
            .insert(path.to_path_buf(), (len, mtime, hex.clone()));
        Ok(hex)
    }

    /// Hash a directory tree by relative path + content, so the result is location independent.
    pub fn tree(&mut self, root: &Path) -> Result<String> {
        let mut entries = BTreeMap::new();
        if root.is_file() {
            entries.insert(String::new(), self.file(root)?);
        } else if root.is_dir() {
            for e in WalkDir::new(root).follow_links(true) {
                let e = e?;
                if e.file_type().is_file() {
                    let rel = rel_path(root, e.path());
                    entries.insert(rel, self.file(e.path())?);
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

    /// Hash a jar by sorted entry names and contents, ignoring entry timestamps and
    /// compression, so a re-packaged but identical upstream module is a cache hit.
    pub fn archive(&mut self, path: &Path) -> Result<String> {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return Ok("missing".into()),
        };
        let memo_key = path.with_extension("jar#entries");
        let (len, mtime) = (meta.len(), meta.modified()?);
        if let Some((l, m, h)) = self.memo.get(&memo_key)
            && *l == len
            && *m == mtime
        {
            return Ok(h.clone());
        }
        let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
        let mut entries = BTreeMap::new();
        for i in 0..zip.len() {
            let mut f = zip.by_index(i)?;
            if f.is_dir() {
                continue;
            }
            let mut h = blake3::Hasher::new();
            std::io::copy(&mut f, &mut h)?;
            entries.insert(f.name()?.to_string(), h.finalize());
        }
        let mut h = blake3::Hasher::new();
        for (k, v) in entries {
            h.update(k.as_bytes());
            h.update(&[0]);
            h.update(v.as_bytes());
        }
        let hex = h.finalize().to_hex().to_string();
        self.memo.insert(memo_key, (len, mtime, hex.clone()));
        Ok(hex)
    }

    /// Component hash plus per-entry hashes (labelled without absolute paths) for diagnostics.
    pub fn component(
        &mut self,
        base: &Path,
        c: &Component,
    ) -> Result<(String, Vec<(String, String)>)> {
        let mut h = blake3::Hasher::new();
        let mut details = vec![];
        match c {
            Component::Text { value, .. } => {
                h.update(value.as_bytes());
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
            Component::Classpath { entries, .. } => {
                for p in entries {
                    let entry = if is_archive(p) {
                        self.archive(p)?
                    } else {
                        self.tree(p)?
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
        let mut parts = BTreeMap::new();
        let mut h = blake3::Hasher::new();
        h.update(b"cacheteria-v1\0");
        h.update(id.as_bytes());
        let mut tops = BTreeMap::new();
        for c in components {
            let (hash, details) = self.component(base, c)?;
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

fn is_archive(p: &Path) -> bool {
    p.is_file()
        && matches!(
            p.extension().and_then(|e| e.to_str()),
            Some("jar" | "zip" | "war")
        )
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
}
