use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

const INDEX_VERSION: u8 = 1;
static CACHE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IndexEntry {
    pub name: String,
    pub description: String,
    pub schema_hash: String,
}

#[derive(Serialize, Deserialize)]
struct StoredIndex {
    version: u8,
    integration_id: Uuid,
    entries: Vec<IndexEntry>,
}

pub(super) struct CachedIndex {
    pub entries: Vec<IndexEntry>,
}

#[derive(Clone)]
pub(super) struct SchemaCache {
    root: Option<PathBuf>,
}

impl SchemaCache {
    pub fn system() -> Self {
        let root = std::env::var_os("ATOM_TOOL_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                #[cfg(target_os = "android")]
                {
                    crate::android::data_dir().map(|dir| dir.join("cache").join("mcp-tool-index"))
                }
                #[cfg(not(target_os = "android"))]
                {
                    directories::ProjectDirs::from("", "", "atom")
                        .map(|dirs| dirs.cache_dir().join("mcp-tool-index"))
                }
            });
        Self { root }
    }

    #[cfg(test)]
    pub fn at(root: PathBuf) -> Self {
        Self { root: Some(root) }
    }

    pub fn store_schema(&self, integration_id: Uuid, hash: &str, schema: &Value) -> Result<()> {
        let _guard = CACHE_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("tool cache lock poisoned"))?;
        if super::schema_hash(schema) != hash {
            bail!("tool schema hash did not match its contents");
        }
        let path = self.schema_path(integration_id, hash)?;
        if self.load_schema(integration_id, hash).is_ok() {
            return Ok(());
        }
        let bytes = serde_json::to_vec(schema)?;
        if let Err(error) = write_atomic(&path, &bytes) {
            if self.load_schema(integration_id, hash).is_ok() {
                return Ok(());
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn publish_index(&self, integration_id: Uuid, entries: Vec<IndexEntry>) -> Result<()> {
        let _guard = CACHE_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("tool cache lock poisoned"))?;
        self.write_index_unlocked(integration_id, entries)?;
        Ok(())
    }

    pub fn load_schema(&self, integration_id: Uuid, hash: &str) -> Result<Value> {
        if !valid_hash(hash) {
            bail!("invalid tool schema hash");
        }
        let path = self.schema_path(integration_id, hash)?;
        let bytes = fs::read(&path)
            .with_context(|| format!("reading cached tool schema {}", path.display()))?;
        let schema: Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing cached tool schema {}", path.display()))?;
        if super::schema_hash(&schema) != hash {
            bail!("cached tool schema failed its hash check");
        }
        Ok(schema)
    }

    #[cfg(test)]
    pub fn write_index(&self, integration_id: Uuid, entries: Vec<IndexEntry>) -> Result<()> {
        let _guard = CACHE_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("tool cache lock poisoned"))?;
        self.write_index_unlocked(integration_id, entries)
    }

    fn write_index_unlocked(&self, integration_id: Uuid, entries: Vec<IndexEntry>) -> Result<()> {
        let path = self.index_path(integration_id)?;
        if matches!(self.load_index(integration_id), Ok(Some(cached)) if cached.entries == entries)
        {
            return Ok(());
        }
        let index = StoredIndex {
            version: INDEX_VERSION,
            integration_id,
            entries,
        };
        write_atomic(&path, &serde_json::to_vec(&index)?)
    }

    pub fn load_index(&self, integration_id: Uuid) -> Result<Option<CachedIndex>> {
        let path = self.index_path(integration_id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading tool index {}", path.display()))
            }
        };
        let index: StoredIndex = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing tool index {}", path.display()))?;
        if index.version != INDEX_VERSION
            || index.integration_id != integration_id
            || index
                .entries
                .iter()
                .any(|entry| !valid_hash(&entry.schema_hash))
        {
            bail!("cached tool index is invalid");
        }
        Ok(Some(CachedIndex {
            entries: index.entries,
        }))
    }

    fn integration_dir(&self, integration_id: Uuid) -> Result<PathBuf> {
        self.root
            .as_ref()
            .map(|root| root.join(integration_id.to_string()))
            .context("tool cache directory is unavailable")
    }

    fn index_path(&self, integration_id: Uuid) -> Result<PathBuf> {
        Ok(self.integration_dir(integration_id)?.join("index.json"))
    }

    fn schema_path(&self, integration_id: Uuid, hash: &str) -> Result<PathBuf> {
        if !valid_hash(hash) {
            bail!("invalid tool schema hash");
        }
        Ok(self
            .integration_dir(integration_id)?
            .join("schemas")
            .join(format!("{hash}.json")))
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("invalid tool cache path")?;
    fs::create_dir_all(dir).with_context(|| format!("creating tool cache {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }

    let tmp = dir.join(format!(".tool-cache-{}.tmp", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path).with_context(|| format!("writing tool cache {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
