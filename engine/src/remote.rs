//! Read-only snapshots. The operator pins the inventory, not just the blob hashes:
//! action results and JAR summaries are not themselves content-addressed.
use crate::hash::rel_path;
use crate::sha::{sha256_bytes, sha256_file};
use crate::store::{
    ArchiveSummary, Encoding, LookupMode, Manifest, Store, par_map, validate_rel_path,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use walkdir::WalkDir;

const INDEX_LIMIT: u64 = 32 << 20;
const OBJECT_LIMIT: u64 = 128 << 20;
const MANIFEST_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";
const TITLE: &str = "org.opencontainers.image.title";

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Deserialize)]
struct Index {
    #[serde(rename = "schemaVersion")]
    version: u32,
    layers: Vec<Layer>,
}

#[derive(Deserialize)]
struct Layer {
    digest: String,
    size: u64,
    annotations: HashMap<String, String>,
}

pub(crate) struct Remote {
    agent: ureq::Agent,
    base: String,
    oci: bool,
    pin: String,
    index: OnceLock<Option<HashMap<String, Layer>>>,
    disabled: AtomicBool,
}

impl Remote {
    fn new(url: &str, pin: &str, region: &str, s3_endpoint: Option<&str>) -> Result<Self> {
        ensure!(
            digest(pin),
            "expected CACHETERIA_REMOTE_SHA256 (64 lowercase hex digits)"
        );
        ensure!(!url.contains(['@', '?', '#', '\\']), "invalid remote URL");
        let url = url.trim_end_matches('/');
        let oci = url.starts_with("oci://");
        let base = if let Some(path) = url.strip_prefix("s3://") {
            let (bucket, prefix) = path.split_once('/').unwrap_or((path, ""));
            let valid = |s: &str| {
                !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            };
            ensure!(
                valid(bucket) && valid(region),
                "invalid S3 bucket or region"
            );
            let endpoint = match s3_endpoint {
                Some(endpoint) => format!("{}/{bucket}", endpoint.trim_end_matches('/')),
                None => format!("https://{bucket}.s3.{region}.amazonaws.com"),
            };
            format!("{endpoint}/{prefix}")
                .trim_end_matches('/')
                .to_owned()
        } else if let Some(path) = url.strip_prefix("oci://") {
            let (registry, repo) = path
                .split_once('/')
                .context("expected oci://registry/repository")?;
            let scheme = if registry.starts_with("127.0.0.1:") {
                "http"
            } else {
                "https"
            };
            format!("{scheme}://{registry}/v2/{repo}")
        } else {
            url.to_owned()
        };
        let uri: ureq::http::Uri = base.parse()?;
        ensure!(
            matches!(uri.scheme_str(), Some("http" | "https"))
                && uri.host().is_some()
                && !base.contains(['@', '?', '#', '\\'])
                && !uri.path().split('/').any(|part| matches!(part, "." | "..")),
            "invalid remote endpoint"
        );
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .into();
        Ok(Self {
            agent,
            base,
            oci,
            pin: pin.into(),
            index: OnceLock::new(),
            disabled: AtomicBool::new(false),
        })
    }

    fn read(&self, path: &str, expected: &str, limit: u64, accept: &str) -> Result<Vec<u8>> {
        let mut response = self
            .agent
            .get(format!("{}/{path}", self.base))
            .header("Accept", accept)
            .call()?;
        ensure!(response.status() == 200, "unexpected snapshot response");
        let bytes = response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()?;
        ensure!(
            sha256_bytes(&bytes) == expected,
            "snapshot SHA-256 mismatch"
        );
        Ok(bytes)
    }

    fn load_index(&self) -> Result<HashMap<String, Layer>> {
        let path = if self.oci {
            format!("manifests/sha256:{}", self.pin)
        } else {
            "index.json".into()
        };
        let data = self.read(&path, &self.pin, INDEX_LIMIT, MANIFEST_TYPE)?;
        let index: Index = serde_json::from_slice(&data)?;
        ensure!(index.version == 2, "unsupported snapshot format");
        let mut layers = HashMap::new();
        for mut layer in index.layers {
            let title = layer
                .annotations
                .remove(TITLE)
                .context("missing snapshot object name")?;
            ensure!(
                layer.digest.strip_prefix("sha256:").is_some_and(digest),
                "invalid snapshot digest"
            );
            ensure!(
                layers.insert(title, layer).is_none(),
                "duplicate snapshot object"
            );
        }
        Ok(layers)
    }

    fn fetch(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        if self.disabled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let index = self.index.get_or_init(|| match self.load_index() {
            Ok(index) => Some(index),
            Err(e) => {
                self.disable(e);
                None
            }
        });
        let Some(layer) = index.as_ref().and_then(|map| map.get(name)) else {
            return Ok(None);
        };
        ensure!(layer.size <= limit, "snapshot object too large");
        let path = if self.oci {
            format!("blobs/{}", layer.digest)
        } else {
            name.to_owned()
        };
        let bytes = match self.read(&path, &layer.digest[7..], layer.size, "*/*") {
            Ok(bytes) => bytes,
            Err(e) => {
                self.disable(e);
                return Ok(None);
            }
        };
        ensure!(
            bytes.len() as u64 == layer.size,
            "snapshot object length mismatch"
        );
        Ok(Some(bytes))
    }

    fn disable(&self, err: anyhow::Error) {
        self.disabled.store(true, Ordering::Relaxed);
        eprintln!("cacheteria: remote snapshot disabled: {err:#}");
    }
}

impl Store {
    pub fn with_remote_env(mut self) -> Self {
        if let Ok(url) = env::var("CACHETERIA_REMOTE")
            && !url.is_empty()
        {
            match Remote::new(
                &url,
                &env::var("CACHETERIA_REMOTE_SHA256").unwrap_or_default(),
                &env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".into()),
                env::var("CACHETERIA_S3_ENDPOINT").ok().as_deref(),
            ) {
                Ok(remote) => self.remote = Some(Arc::new(remote)),
                Err(e) => eprintln!("cacheteria: remote snapshot disabled: {e:#}"),
            }
        }
        self
    }

    /// Build an OCI image manifest over portable entries in a quiescent store.
    pub fn remote_index(&self) -> Result<Vec<u8>> {
        let mut paths = BTreeSet::new();
        for dir in ["ac", "jar"] {
            for entry in WalkDir::new(self.root.join(dir)) {
                let entry = entry?;
                if !entry.file_type().is_file() {
                    continue;
                }
                let path = entry.into_path();
                let key = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("invalid cache name")?;
                ensure!(digest(key), "invalid cache key");
                if dir == "ac" {
                    let m: Manifest = serde_json::from_slice(&fs::read(&path)?)?;
                    ensure!(
                        m.key == key && path == self.manifest_path(key)?,
                        "misplaced manifest"
                    );
                    if m.components.contains_key("location > base") {
                        continue;
                    }
                    for f in m.files {
                        ensure!(digest(&f.hash), "invalid blob digest");
                        paths.insert(self.blob_path(&f.hash, f.encoding)?);
                    }
                } else {
                    ensure!(
                        path == self.jar_index_path(key)?,
                        "misplaced archive summary"
                    );
                }
                paths.insert(path);
            }
        }
        let layers = par_map(&paths.into_iter().collect::<Vec<_>>(), |path| {
            let meta = fs::symlink_metadata(path)?;
            ensure!(meta.is_file(), "expected regular cache file");
            Ok(
                json!({"mediaType":"application/octet-stream", "size":meta.len(),
                "digest":format!("sha256:{}",sha256_file(path)?),
                "annotations":{(TITLE):rel_path(&self.root,path)}}),
            )
        })?;
        let bytes = serde_json::to_vec(&json!({
            "schemaVersion":2, "mediaType":MANIFEST_TYPE,
            "artifactType":"application/vnd.cacheteria.snapshot.v1",
            "config":{"mediaType":"application/vnd.oci.empty.v1+json","size":2,
                "digest":format!("sha256:{}",sha256_bytes(b"{}"))},
            "layers":layers
        }))?;
        ensure!(
            bytes.len() as u64 <= INDEX_LIMIT,
            "snapshot index exceeds 32 MiB"
        );
        Ok(bytes)
    }

    pub(crate) fn remote_summary(&self, path: &Path) -> Option<ArchiveSummary> {
        let remote = self.remote.as_ref()?;
        let result = (|| -> Result<_> {
            let Some(data) = remote.fetch(&rel_path(&self.root, path), 256)? else {
                return Ok(None);
            };
            let summary = ArchiveSummary::decode(std::str::from_utf8(&data)?)
                .context("invalid JAR summary")?;
            self.atomic_write(path, &data)?;
            Ok(Some(summary))
        })();
        result.unwrap_or_else(|e| {
            eprintln!("cacheteria: remote summary skipped: {e:#}");
            None
        })
    }

    pub(crate) fn lookup(
        &self,
        id: &str,
        key: &str,
        parts: &BTreeMap<String, String>,
        base: &Path,
        outputs: &[PathBuf],
        mode: &LookupMode,
    ) -> Result<Option<Manifest>> {
        let start = crate::trace::start();
        let local = self.get_manifest(key).filter(|m| {
            m.id == id
                && m.key == key
                && m.components.get("location > base") == parts.get("location > base")
                && (outputs.is_empty() || m.files.iter().all(|f| declared(base, outputs, &f.path)))
        });
        crate::trace::finish(start, "manifest");
        let restore_root = match mode {
            LookupMode::Restore => base,
            LookupMode::Staged(stage) => stage.as_path(),
            LookupMode::Verify(expected) => {
                let manifest = match (local, &self.remote) {
                    (None, Some(remote)) if !parts.contains_key("location > base") => {
                        self.fetch_manifest(remote, id, key, parts, base, outputs)?
                    }
                    (found, _) => found,
                };
                let Some(m) = manifest else { return Ok(None) };
                let start = crate::trace::start();
                let matched = m.verify_outputs(base, expected)?;
                crate::trace::finish(start, "verify_outputs");
                return Ok(matched.then_some(m));
            }
        };
        let staged = restore_root != base;
        if let Some(m) = local
            && self.restore_to(&m, restore_root, staged)?
        {
            return Ok(Some(m));
        }
        let Some(remote) = &self.remote else {
            return Ok(None);
        };
        if parts.contains_key("location > base") {
            return Ok(None);
        }
        let m = match self.fetch_action(remote, id, key, parts, base, outputs) {
            Ok(Some(m)) => m,
            Ok(None) => return Ok(None),
            Err(e) => {
                eprintln!("cacheteria: remote action skipped: {e:#}");
                return Ok(None);
            }
        };
        if !self.restore_to(&m, restore_root, staged)? {
            return Ok(None);
        }
        if let Err(e) = self.put_manifest(&m) {
            eprintln!("cacheteria: could not retain remote action: {e:#}");
        }
        Ok(Some(m))
    }

    fn fetch_manifest(
        &self,
        remote: &Remote,
        id: &str,
        key: &str,
        parts: &BTreeMap<String, String>,
        base: &Path,
        outputs: &[PathBuf],
    ) -> Result<Option<Manifest>> {
        let name = rel_path(&self.root, &self.manifest_path(key)?);
        let Some(data) = remote.fetch(&name, 8 << 20)? else {
            return Ok(None);
        };
        let m: Manifest = serde_json::from_slice(&data)?;
        ensure!(
            m.key == key && m.id == id && &m.components == parts,
            "remote action does not match lookup"
        );
        validate_outputs(&m, base, outputs)?;
        Ok(Some(m))
    }

    fn fetch_action(
        &self,
        remote: &Remote,
        id: &str,
        key: &str,
        parts: &BTreeMap<String, String>,
        base: &Path,
        outputs: &[PathBuf],
    ) -> Result<Option<Manifest>> {
        let Some(m) = self.fetch_manifest(remote, id, key, parts, base, outputs)? else {
            return Ok(None);
        };
        let fetch = |f: &crate::store::FileEntry| -> Result<()> {
            let path = self.blob_path(&f.hash, f.encoding)?;
            if path.try_exists()? {
                return Ok(());
            }
            let bytes = remote
                .fetch(&rel_path(&self.root, &path), OBJECT_LIMIT)?
                .context("missing snapshot blob")?;
            let raw;
            let content = match f.encoding {
                Encoding::Raw => &bytes,
                Encoding::Zstd => {
                    raw = zstd::bulk::decompress(&bytes, f.size as usize)?;
                    &raw
                }
            };
            ensure!(
                content.len() as u64 == f.size && blake3::hash(content).to_hex().as_str() == f.hash,
                "invalid snapshot blob"
            );
            self.atomic_write(&path, &bytes)
        };
        if m.files.iter().any(|f| f.size > 8 << 20) {
            m.files.iter().try_for_each(fetch)?;
        } else {
            par_map(&m.files, fetch)?;
        }
        Ok(Some(m))
    }
}

fn declared(base: &Path, outputs: &[PathBuf], rel: &str) -> bool {
    let path = base.join(rel);
    outputs
        .iter()
        .any(|out| out != base && out.starts_with(base) && path.starts_with(out))
}

fn validate_outputs(m: &Manifest, base: &Path, outputs: &[PathBuf]) -> Result<()> {
    let check = |rel: &str, compiler_input: bool| -> Result<()> {
        validate_rel_path(rel)?;
        ensure!(
            !rel.contains(['\\', ':', '\0', '\n', '\r']),
            "invalid remote path"
        );
        let path = base.join(rel);
        if compiler_input {
            // Source paths are replayed in inputFiles.lst, never restored as outputs.
            ensure!(
                m.components.contains_key("compiler-status") && path.is_file(),
                "invalid compiler input"
            );
        } else {
            ensure!(declared(base, outputs, rel), "undeclared remote output");
        }
        for item in path.ancestors().take_while(|p| *p != base) {
            match fs::symlink_metadata(item) {
                Ok(meta) => ensure!(!meta.is_symlink(), "symlink in remote output"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    };
    let mut files = HashSet::new();
    for f in &m.files {
        check(&f.path, false)?;
        ensure!(
            files.insert(Path::new(&f.path)) && digest(&f.hash) && f.size <= OBJECT_LIMIT,
            "invalid remote file entry"
        );
    }
    for entry in &m.state {
        let (kind, rel) = entry.split_once(':').context("invalid remote state")?;
        if kind == "compiler_sibling" {
            // Only Maven knows the current execution's declared sibling roots. It checks
            // membership before publishing staged files; this record is never an output.
            validate_rel_path(rel)?;
            ensure!(
                m.components.contains_key("compiler-siblings-v1")
                    && m.components.contains_key("compiler-status")
                    && !rel.contains(['\\', ':', '\0', '\n', '\r']),
                "invalid sibling input"
            );
            continue;
        }
        check(rel, kind == "compiler_input")?;
        if kind == "compiler_input" {
            continue;
        }
        let directory = matches!(kind, "artifact" | "compile_root" | "test_root");
        let attached = kind.starts_with("attached|") && kind.split('|').count() == 3;
        ensure!(
            directory || ((kind == "artifact_file" || attached) && files.contains(Path::new(rel))),
            "unsupported remote state"
        );
    }
    Ok(())
}
