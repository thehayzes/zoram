use std::{path::Path, sync::Mutex};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Integration, Kind};

static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct StoredIntegration {
    #[serde(flatten)]
    integration: Integration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_ref: Option<Uuid>,
}

trait SecretStore {
    fn get(&self, id: Uuid) -> Result<Kind>;
    fn put(&self, id: Uuid, kind: &Kind) -> Result<()>;
    fn remove(&self, id: Uuid) -> Result<()>;
}

struct KeyringStore;

#[cfg(not(target_os = "android"))]
impl KeyringStore {
    fn entry(id: Uuid) -> Result<keyring::Entry> {
        keyring::Entry::new("com.thehayzes.zoram.integration", &id.to_string())
            .context("open integration credential store")
    }
}

#[cfg(not(target_os = "android"))]
impl SecretStore for KeyringStore {
    fn get(&self, id: Uuid) -> Result<Kind> {
        let value = Self::entry(id)?
            .get_password()
            .context("read integration credentials")?;
        serde_json::from_str(&value).context("parse integration credentials")
    }

    fn put(&self, id: Uuid, kind: &Kind) -> Result<()> {
        let value = serde_json::to_string(kind).context("serialize integration credentials")?;
        Self::entry(id)?
            .set_password(&value)
            .context("store integration credentials")
    }

    fn remove(&self, id: Uuid) -> Result<()> {
        match Self::entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error).context("remove integration credentials"),
        }
    }
}

#[cfg(target_os = "android")]
impl KeyringStore {
    fn path(id: Uuid) -> Result<std::path::PathBuf> {
        Ok(crate::android::data_dir()
            .context("Android data directory is not initialized")?
            .join("integration-secrets")
            .join(format!("{id}.bin")))
    }
}

#[cfg(target_os = "android")]
impl SecretStore for KeyringStore {
    fn get(&self, id: Uuid) -> Result<Kind> {
        let encrypted =
            std::fs::read(Self::path(id)?).context("read encrypted integration credentials")?;
        let value = crate::android::decrypt(&format!("integration:{id}"), &encrypted)
            .context("decrypt integration credentials")?;
        serde_json::from_slice(&value).context("parse integration credentials")
    }

    fn put(&self, id: Uuid, kind: &Kind) -> Result<()> {
        use std::io::Write;
        let value = serde_json::to_vec(kind).context("serialize integration credentials")?;
        let encrypted = crate::android::encrypt(&format!("integration:{id}"), &value)
            .context("encrypt integration credentials")?;
        let path = Self::path(id)?;
        std::fs::create_dir_all(
            path.parent()
                .context("invalid integration credential path")?,
        )?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if let Err(error) = file.write_all(&encrypted).and_then(|_| file.flush()) {
            drop(file);
            if let Err(cleanup) = std::fs::remove_file(&path) {
                tracing::warn!(%cleanup, "could not remove incomplete encrypted credentials");
            }
            return Err(error).context("write encrypted integration credentials");
        }
        Ok(())
    }

    fn remove(&self, id: Uuid) -> Result<()> {
        match std::fs::remove_file(Self::path(id)?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("remove encrypted integration credentials"),
        }
    }
}

fn protected(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::HomeAssistant { .. }
            | Kind::McpStdio { .. }
            | Kind::McpHttp { .. }
            | Kind::McpOAuth { .. }
    )
}

fn redacted_kind(kind: &Kind) -> Kind {
    match kind {
        Kind::HomeAssistant { .. } => Kind::HomeAssistant {
            url: String::new(),
            token: String::new(),
        },
        Kind::McpStdio { .. } => Kind::McpStdio {
            command: String::new(),
            args: Vec::new(),
            env: Default::default(),
        },
        Kind::McpHttp { .. } => Kind::McpHttp {
            url: String::new(),
            token: String::new(),
        },
        Kind::McpOAuth { .. } => Kind::McpOAuth {
            url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            scopes: Vec::new(),
            callback_port: None,
        },
        _ => kind.clone(),
    }
}

fn read(path: &Path) -> Result<Vec<StoredIntegration>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn restore(records: &[StoredIntegration], store: &impl SecretStore) -> Result<Vec<Integration>> {
    records
        .iter()
        .map(|record| {
            let mut integration = record.integration.clone();
            if let Some(id) = record.secret_ref {
                let kind = store
                    .get(id)
                    .with_context(|| format!("loading credentials for {}", integration.name))?;
                if !protected(&kind)
                    || std::mem::discriminant(&kind) != std::mem::discriminant(&integration.kind)
                {
                    return Err(anyhow!("stored integration credential type does not match"));
                }
                integration.kind = kind;
            }
            Ok(integration)
        })
        .collect()
}

fn remove_entries(store: &impl SecretStore, ids: impl IntoIterator<Item = Uuid>) {
    for id in ids {
        if let Err(error) = store.remove(id) {
            tracing::warn!(%error, "could not remove obsolete integration credentials");
        }
    }
}

fn save_with_store(
    path: &Path,
    integrations: &[Integration],
    store: &impl SecretStore,
) -> Result<()> {
    let old = read(path)?;
    // Refuse to replace an existing configuration if its credentials are inaccessible.
    restore(&old, store)?;
    let mut created = Vec::new();
    let result = (|| {
        let mut records = Vec::with_capacity(integrations.len());
        for integration in integrations {
            let mut record = StoredIntegration {
                integration: integration.clone(),
                secret_ref: None,
            };
            if protected(&integration.kind) {
                let id = Uuid::new_v4();
                store
                    .put(id, &integration.kind)
                    .with_context(|| format!("saving credentials for {}", integration.name))?;
                created.push(id);
                record.integration.kind = redacted_kind(&integration.kind);
                record.secret_ref = Some(id);
            }
            records.push(record);
        }
        super::save_at(path, &records)
    })();
    if result.is_err() {
        remove_entries(store, created);
        return result;
    }
    remove_entries(
        store,
        old.into_iter().filter_map(|record| record.secret_ref),
    );
    Ok(())
}

fn load_with_store(path: &Path, store: &impl SecretStore) -> Result<Vec<Integration>> {
    let records = read(path)?;
    let needs_migration = records
        .iter()
        .any(|record| record.secret_ref.is_none() && protected(&record.integration.kind));
    let integrations = restore(&records, store)?;
    if needs_migration {
        save_with_store(path, &integrations, store).context("migrate integration credentials")?;
    }
    Ok(integrations)
}

pub(super) fn load(path: &Path) -> Result<Vec<Integration>> {
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| anyhow!("integration credential lock poisoned"))?;
    load_with_store(path, &KeyringStore)
}

pub(super) fn save(path: &Path, integrations: &[Integration]) -> Result<()> {
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| anyhow!("integration credential lock poisoned"))?;
    save_with_store(path, integrations, &KeyringStore)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Default)]
    struct MemoryStore {
        entries: Mutex<HashMap<Uuid, Kind>>,
        fail_after: AtomicUsize,
    }

    impl SecretStore for MemoryStore {
        fn get(&self, id: Uuid) -> Result<Kind> {
            self.entries
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .context("missing credential")
        }

        fn put(&self, id: Uuid, kind: &Kind) -> Result<()> {
            let remaining = self.fail_after.load(Ordering::SeqCst);
            if remaining == 1 {
                anyhow::bail!("injected credential failure");
            }
            if remaining > 1 {
                self.fail_after.fetch_sub(1, Ordering::SeqCst);
            }
            self.entries.lock().unwrap().insert(id, kind.clone());
            Ok(())
        }

        fn remove(&self, id: Uuid) -> Result<()> {
            self.entries.lock().unwrap().remove(&id);
            Ok(())
        }
    }

    fn path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("zoram-secure-integrations-{}.json", Uuid::new_v4()))
    }

    fn examples() -> Vec<Integration> {
        vec![
            Integration::new(
                "Home",
                Kind::HomeAssistant {
                    url: "http://home.example/?password=private-url".into(),
                    token: "home-token".into(),
                },
            ),
            Integration::new(
                "Remote",
                Kind::McpHttp {
                    url: "https://example.com/private-url".into(),
                    token: "remote-token".into(),
                },
            ),
            Integration::new(
                "OAuth",
                Kind::McpOAuth {
                    url: "https://example.com/mcp".into(),
                    client_id: "client".into(),
                    client_secret: "client-secret".into(),
                    scopes: vec!["read".into()],
                    callback_port: None,
                },
            ),
            Integration::new(
                "Local",
                Kind::McpStdio {
                    command: "server".into(),
                    args: vec!["argument-secret".into()],
                    env: [("TOKEN".into(), "environment-secret".into())]
                        .into_iter()
                        .collect(),
                },
            ),
            Integration::new("Computer", Kind::Computer { confirm: true }),
        ]
    }

    #[test]
    fn stores_credentials_outside_configuration_and_removes_old_entries() {
        let path = path();
        let store = MemoryStore::default();
        let items = examples();
        save_with_store(&path, &items, &store).unwrap();
        let file = std::fs::read_to_string(&path).unwrap();
        for secret in [
            "private-url",
            "home-token",
            "remote-token",
            "client-secret",
            "argument-secret",
            "environment-secret",
        ] {
            assert!(!file.contains(secret), "configuration contains {secret}");
        }
        assert_eq!(load_with_store(&path, &store).unwrap(), items);
        assert_eq!(store.entries.lock().unwrap().len(), 4);
        save_with_store(&path, &items[0..1], &store).unwrap();
        assert_eq!(store.entries.lock().unwrap().len(), 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn migrates_legacy_secrets_and_keeps_original_when_storage_fails() {
        let path = path();
        let store = MemoryStore::default();
        let items = examples();
        super::super::save_at(&path, &items).unwrap();
        let original = std::fs::read(&path).unwrap();
        store.fail_after.store(2, Ordering::SeqCst);
        assert!(load_with_store(&path, &store).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(store.entries.lock().unwrap().is_empty());
        store.fail_after.store(0, Ordering::SeqCst);
        assert_eq!(load_with_store(&path, &store).unwrap(), items);
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("home-token"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn refuses_to_overwrite_a_configuration_with_missing_credentials() {
        let path = path();
        let store = MemoryStore::default();
        save_with_store(&path, &examples(), &store).unwrap();
        let original = std::fs::read(&path).unwrap();
        store.entries.lock().unwrap().clear();
        assert!(save_with_store(&path, &[], &store).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires an accessible OS credential store"]
    fn os_credential_store_round_trip() {
        let id = Uuid::new_v4();
        let expected = examples().remove(0).kind;
        let result = (|| {
            KeyringStore.put(id, &expected)?;
            let actual = KeyringStore.get(id)?;
            anyhow::ensure!(actual == expected, "credential did not round-trip");
            Ok::<_, anyhow::Error>(())
        })();
        let cleanup = KeyringStore.remove(id);
        result.unwrap();
        cleanup.unwrap();
    }
}
