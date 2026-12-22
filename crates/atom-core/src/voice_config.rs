use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Mutex};
use uuid::Uuid;

static VOICE_STORE_LOCK: Mutex<()> = Mutex::new(());
const MAX_ACK_PHRASES: usize = 16;
const MAX_ACK_TEXT_BYTES: usize = 256;

pub fn validate_ack_phrases(phrases: &[String]) -> Result<()> {
    if phrases.len() > MAX_ACK_PHRASES {
        bail!("too many acknowledgement phrases (maximum {MAX_ACK_PHRASES})");
    }
    if phrases.iter().any(|phrase| phrase.trim().is_empty() || phrase.trim().len() > MAX_ACK_TEXT_BYTES) {
        bail!("acknowledgement phrases must be nonempty and at most {MAX_ACK_TEXT_BYTES} bytes");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceConfig {
    #[serde(default)]
    pub satellites: Vec<SatelliteConfig>,
    #[serde(default)]
    pub ha_url: String,
    #[serde(default)]
    pub ha_token: String,
    #[serde(default = "default_stt")]
    pub stt_engine: String,
    #[serde(default = "default_stt_model")]
    pub stt_model: String,
    #[serde(default = "default_tts")]
    pub tts_voice: String,
    #[serde(default)]
    pub onnx_runtime: String,
    #[serde(default)]
    pub vad_model: String,
    #[serde(default)]
    pub stt_command: String,
    #[serde(default)]
    pub tts_command: String,
    #[serde(default = "default_http_bind")]
    pub http_bind: String,
    #[serde(default = "default_ack_phrases")]
    pub ack_phrases: Vec<String>,
    #[serde(default)]
    pub short_action_ack: bool,
    #[serde(default = "default_ha_first")]
    pub ha_first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SatelliteConfig {
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub noise_psk: Option<String>,
    #[serde(default)]
    pub room: String,
    #[serde(default)]
    pub ha_device_id: String,
}

fn default_stt() -> String { "sherpa".into() }
fn default_stt_model() -> String { "models/stt".into() }
fn default_tts() -> String { "en_US-lessac-medium".into() }
fn default_http_bind() -> String { "0.0.0.0:8765".into() }
fn default_port() -> u16 { 6053 }
fn default_ack_phrases() -> Vec<String> { vec!["Okay".into(), "Roger that".into(), "Done".into()] }
fn default_ha_first() -> bool { true }

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            satellites: Vec::new(),
            ha_url: String::new(),
            ha_token: String::new(),
            stt_engine: default_stt(),
            stt_model: default_stt_model(),
            tts_voice: default_tts(),
            onnx_runtime: String::new(),
            vad_model: String::new(),
            stt_command: String::new(),
            tts_command: String::new(),
            http_bind: default_http_bind(),
            ack_phrases: default_ack_phrases(),
            short_action_ack: false,
            ha_first: default_ha_first(),
        }
    }
}

impl VoiceConfig {
    pub fn from_toml(text: &str) -> anyhow::Result<Self> {
        let stored = Self::parse_config(text)?;
        if stored.voice_credentials.is_some() {
            bail!("managed voice settings must be loaded from the credential store");
        }
        Ok(stored.config)
    }

    fn parse_config(text: &str) -> Result<StoredVoiceConfig> {
        toml::from_str(text).map_err(|error: toml::de::Error| {
            let offset = error.span().map_or(0, |span| span.start.min(text.len()));
            let line = text.as_bytes()[..offset].iter().filter(|byte| **byte == b'\n').count() + 1;
            anyhow::anyhow!("invalid voice settings near line {line}")
        })
    }

    pub fn path() -> anyhow::Result<std::path::PathBuf> {
        #[cfg(target_os = "android")]
        {
            Ok(crate::android::data_dir()
                .context("Android data directory is not initialized")?
                .join("voice.toml"))
        }
        #[cfg(not(target_os = "android"))]
        {
            let dirs = directories::ProjectDirs::from("com", "thehayzes", "Zoram")
                .context("could not locate Zoram config directory")?;
            Ok(dirs.config_dir().join("voice.toml"))
        }
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = Self::path()?;
        let _guard = VOICE_STORE_LOCK.lock().map_err(|_| anyhow::anyhow!("voice credential lock poisoned"))?;
        load_with_store(&path, &PlatformVoiceStore)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        validate_ack_phrases(&self.ack_phrases)?;
        self.save_to(&Self::path()?)
    }

    #[cfg(feature = "voice-onnx")]
    pub(crate) fn apply_installed_models(
        expected: &Self,
        models: &crate::voice_models::ModelPaths,
    ) -> Result<Self> {
        let path = Self::path()?;
        let _guard = VOICE_STORE_LOCK.lock().map_err(|_| anyhow::anyhow!("voice credential lock poisoned"))?;
        apply_models_with_store(&path, expected, models, &PlatformVoiceStore)
    }

    fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let _guard = VOICE_STORE_LOCK.lock().map_err(|_| anyhow::anyhow!("voice credential lock poisoned"))?;
        save_with_store(path, self, &PlatformVoiceStore)
    }
}

#[derive(Serialize, Deserialize)]
struct StoredVoiceConfig {
    #[serde(flatten)]
    config: VoiceConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice_credentials: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct VoiceSecrets {
    ha_token: String,
    satellite_keys: BTreeMap<String, String>,
}

trait VoiceStore {
    fn read(&self, id: Uuid) -> Result<VoiceSecrets>;
    fn write(&self, id: Uuid, secrets: &VoiceSecrets) -> Result<()>;
    fn remove(&self, id: Uuid) -> Result<()>;
}

struct PlatformVoiceStore;

impl VoiceStore for PlatformVoiceStore {
    fn read(&self, id: Uuid) -> Result<VoiceSecrets> {
        serde_json::from_slice(&crate::credentials::read("voice", id)?)
            .context("parse voice credentials")
    }

    fn write(&self, id: Uuid, secrets: &VoiceSecrets) -> Result<()> {
        crate::credentials::write("voice", id, &serde_json::to_vec(secrets)?)
    }

    fn remove(&self, id: Uuid) -> Result<()> {
        crate::credentials::remove("voice", id)
    }
}

fn read_config(path: &Path) -> Result<Option<StoredVoiceConfig>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    Ok(Some(VoiceConfig::parse_config(&text).with_context(|| format!("parsing {}", path.display()))?))
}

fn take_secrets(config: &mut VoiceConfig) -> Result<VoiceSecrets> {
    if config.satellites.iter().any(|satellite| satellite.noise_psk.as_ref().is_some_and(|key| !key.is_empty())) {
        validate_satellite_names(config)?;
    }
    let mut keys = BTreeMap::new();
    for satellite in &mut config.satellites {
        if let Some(key) = satellite.noise_psk.take().filter(|key| !key.is_empty()) {
            keys.insert(satellite.name.clone(), key);
        }
    }
    Ok(VoiceSecrets { ha_token: std::mem::take(&mut config.ha_token), satellite_keys: keys })
}

fn validate_satellite_names(config: &VoiceConfig) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for satellite in &config.satellites {
        if satellite.name.trim().is_empty() || !names.insert(satellite.name.to_ascii_lowercase()) {
            bail!("satellites must have unique nonempty names when encryption keys are stored");
        }
    }
    Ok(())
}

fn restore_config(mut stored: StoredVoiceConfig, store: &impl VoiceStore) -> Result<VoiceConfig> {
    if let Some(id) = stored.voice_credentials {
        let plaintext = take_secrets(&mut stored.config)?;
        if !plaintext.ha_token.is_empty() || !plaintext.satellite_keys.is_empty() {
            bail!("voice settings contain both managed and plaintext credentials");
        }
        let mut secrets = store.read(id).context("load voice credentials")?;
        if !secrets.satellite_keys.is_empty() {
            validate_satellite_names(&stored.config)?;
        }
        stored.config.ha_token = secrets.ha_token;
        for satellite in &mut stored.config.satellites {
            satellite.noise_psk = secrets.satellite_keys.remove(&satellite.name);
        }
        if !secrets.satellite_keys.is_empty() {
            bail!("voice satellite names no longer match their stored credentials");
        }
    }
    Ok(stored.config)
}

fn write_config(path: &Path, config: &StoredVoiceConfig) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().context("invalid voice settings path")?;
    std::fs::create_dir_all(parent)?;
    let text = toml::to_string_pretty(config)?;
    let tmp = parent.join(format!(".voice-{}.tmp", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(text.as_bytes())?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    })();
    if result.is_err() {
        if let Err(error) = std::fs::remove_file(&tmp) {
            tracing::warn!(%error, "could not remove temporary voice settings");
        }
    }
    result
}

fn remove_voice_secret(store: &impl VoiceStore, id: Uuid) {
    if let Err(error) = store.remove(id) {
        tracing::warn!(%error, "could not remove obsolete voice credentials");
    }
}

fn save_with_store(path: &Path, config: &VoiceConfig, store: &impl VoiceStore) -> Result<()> {
    let old = read_config(path)?;
    let old_ref = old.as_ref().and_then(|stored| stored.voice_credentials);
    if let Some(stored) = old {
        restore_config(stored, store)?;
    }
    let mut redacted = config.clone();
    let secrets = take_secrets(&mut redacted)?;
    let id = if secrets.ha_token.is_empty() && secrets.satellite_keys.is_empty() {
        None
    } else {
        let id = Uuid::new_v4();
        store.write(id, &secrets).context("store voice credentials")?;
        Some(id)
    };
    if let Err(error) = write_config(path, &StoredVoiceConfig { config: redacted, voice_credentials: id }) {
        if let Some(id) = id { remove_voice_secret(store, id); }
        return Err(error);
    }
    if let Some(id) = old_ref { remove_voice_secret(store, id); }
    Ok(())
}

fn load_with_store(path: &Path, store: &impl VoiceStore) -> Result<VoiceConfig> {
    let Some(stored) = read_config(path)? else { return Ok(VoiceConfig::default()) };
    let migrate = stored.voice_credentials.is_none()
        && (!stored.config.ha_token.is_empty()
            || stored.config.satellites.iter().any(|satellite| satellite.noise_psk.as_ref().is_some_and(|key| !key.is_empty())));
    let config = restore_config(stored, store)?;
    if migrate {
        save_with_store(path, &config, store).context("migrate voice credentials")?;
    }
    Ok(config)
}

#[cfg(feature = "voice-onnx")]
fn apply_models_with_store(
    path: &Path,
    expected: &VoiceConfig,
    models: &crate::voice_models::ModelPaths,
    store: &impl VoiceStore,
) -> Result<VoiceConfig> {
    let mut current = load_with_store(path, store)?;
    if current.vad_model != expected.vad_model
        || current.stt_model != expected.stt_model
        || current.tts_voice != expected.tts_voice
    {
        bail!("voice model paths changed during download; downloaded files were not selected");
    }
    let path_string = |path: &Path| -> Result<String> {
        Ok(path.to_str().context("voice model path is not valid UTF-8")?.to_owned())
    };
    current.vad_model = path_string(&models.vad)?;
    current.stt_model = path_string(&models.stt)?;
    current.tts_voice = path_string(&models.tts)?;
    save_with_store(path, &current, store)?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::atomic::{AtomicBool, Ordering}};

    #[test]
    fn validates_acknowledgement_settings() {
        assert!(validate_ack_phrases(&[]).is_ok());
        assert!(validate_ack_phrases(&["Okay".into()]).is_ok());
        assert!(validate_ack_phrases(&[" ".into()]).is_err());
        assert!(validate_ack_phrases(&["x".repeat(257)]).is_err());
        assert!(validate_ack_phrases(&vec!["Okay".into(); 17]).is_err());
    }

    #[derive(Default)]
    struct MemoryStore {
        entries: Mutex<HashMap<Uuid, Vec<u8>>>,
        fail: AtomicBool,
    }

    impl VoiceStore for MemoryStore {
        fn read(&self, id: Uuid) -> Result<VoiceSecrets> {
            let entries = self.entries.lock().unwrap();
            Ok(serde_json::from_slice(entries.get(&id).context("missing voice credentials")?)?)
        }

        fn write(&self, id: Uuid, secrets: &VoiceSecrets) -> Result<()> {
            if self.fail.load(Ordering::SeqCst) { bail!("injected storage failure"); }
            self.entries.lock().unwrap().insert(id, serde_json::to_vec(secrets)?);
            Ok(())
        }

        fn remove(&self, id: Uuid) -> Result<()> {
            self.entries.lock().unwrap().remove(&id);
            Ok(())
        }
    }

    fn test_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("zoram-voice-{}", Uuid::new_v4()))
    }

    fn example() -> VoiceConfig {
        VoiceConfig {
            ha_token: "home-secret".into(),
            satellites: vec![SatelliteConfig {
                name: "Living room".into(), host: "192.0.2.10".into(), port: 6053,
                noise_psk: Some("satellite-secret".into()), room: "living".into(), ha_device_id: String::new(),
            }],
            ..VoiceConfig::default()
        }
    }

    #[test]
    fn parses_satellite_config() {
        let config = VoiceConfig::from_toml(r#"
ha_first = true
onnx_runtime = "runtime.dll"
vad_model = "silero.onnx"
[[satellites]]
name = "Living room"
host = "192.0.2.10"
room = "living_room"
"#).unwrap();
        assert_eq!(config.satellites.len(), 1);
        assert_eq!(config.satellites[0].port, 6053);
        assert_eq!(config.onnx_runtime, "runtime.dll");
        assert_eq!(config.vad_model, "silero.onnx");
        assert_eq!(config.http_bind, "0.0.0.0:8765");
        assert_eq!(config.ack_phrases, vec!["Okay", "Roger that", "Done"]);
    }

    #[test]
    fn omitted_ha_first_matches_defaults() {
        let config = VoiceConfig::from_toml("").unwrap();
        assert_eq!(config.ha_first, VoiceConfig::default().ha_first);
    }

    #[test]
    fn invalid_toml_errors_do_not_echo_secret_values() {
        let text = "ha_token = \"private-secret\" garbage";
        assert!(!format!("{:#}", VoiceConfig::from_toml(text).unwrap_err()).contains("private-secret"));
    }

    #[test]
    fn stores_voice_secrets_outside_config_and_replaces_old_credentials() {
        let path = test_path();
        let store = MemoryStore::default();
        let config = example();
        save_with_store(&path, &config, &store).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("home-secret"));
        assert!(!text.contains("satellite-secret"));
        assert_eq!(load_with_store(&path, &store).unwrap(), config);
        assert!(VoiceConfig::from_toml(&text).is_err());
        save_with_store(&path, &config, &store).unwrap();
        assert_eq!(store.entries.lock().unwrap().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn migration_preserves_plaintext_when_vault_is_unavailable() {
        let path = test_path();
        let store = MemoryStore::default();
        let config = example();
        let original = toml::to_string_pretty(&config).unwrap();
        std::fs::write(&path, &original).unwrap();
        store.fail.store(true, Ordering::SeqCst);
        assert!(load_with_store(&path, &store).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        store.fail.store(false, Ordering::SeqCst);
        assert_eq!(load_with_store(&path, &store).unwrap(), config);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("home-secret"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn refuses_ambiguous_satellite_names_and_inaccessible_credentials() {
        let path = test_path();
        let store = MemoryStore::default();
        let mut config = example();
        config.satellites.push(SatelliteConfig {
            name: "living ROOM".into(), host: "192.0.2.11".into(), port: 6053,
            noise_psk: None, room: String::new(), ha_device_id: String::new(),
        });
        assert!(save_with_store(&path, &config, &store).is_err());
        config.satellites.pop();
        save_with_store(&path, &config, &store).unwrap();
        let before = std::fs::read(&path).unwrap();
        store.entries.lock().unwrap().clear();
        assert!(save_with_store(&path, &VoiceConfig::default(), &store).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(feature = "voice-onnx")]
    #[test]
    fn installing_models_preserves_other_changes_and_rejects_path_conflicts() {
        let path = test_path();
        let store = MemoryStore::default();
        let initial = example();
        save_with_store(&path, &initial, &store).unwrap();
        let mut changed = initial.clone();
        changed.ha_url = "http://example.test".into();
        save_with_store(&path, &changed, &store).unwrap();
        let models = crate::voice_models::ModelPaths {
            vad: "vad.onnx".into(), stt: "parakeet".into(), tts: "piper.onnx".into(),
        };
        let installed = apply_models_with_store(&path, &initial, &models, &store).unwrap();
        assert_eq!(installed.ha_url, changed.ha_url);
        assert_eq!(installed.ha_token, changed.ha_token);
        assert_eq!(installed.satellites, changed.satellites);
        assert_eq!(installed.stt_model, "parakeet");
        assert_eq!(load_with_store(&path, &store).unwrap(), installed);
        assert!(apply_models_with_store(&path, &initial, &models, &store).is_err());
        assert_eq!(load_with_store(&path, &store).unwrap(), installed);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires an accessible OS credential store"]
    fn os_voice_credential_store_round_trip() {
        let id = Uuid::new_v4();
        let mut config = example();
        let expected = take_secrets(&mut config).unwrap();
        let result = (|| {
            PlatformVoiceStore.write(id, &expected)?;
            let actual = PlatformVoiceStore.read(id)?;
            anyhow::ensure!(actual.ha_token == expected.ha_token
                && actual.satellite_keys == expected.satellite_keys, "voice credentials did not round-trip");
            Ok::<_, anyhow::Error>(())
        })();
        let cleanup = PlatformVoiceStore.remove(id);
        result.unwrap();
        cleanup.unwrap();
    }
}
