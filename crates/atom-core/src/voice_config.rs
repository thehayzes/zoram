use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub stt_command: String,
    #[serde(default)]
    pub tts_command: String,
    #[serde(default = "default_http_bind")]
    pub http_bind: String,
    #[serde(default = "default_ack_phrases")]
    pub ack_phrases: Vec<String>,
    #[serde(default = "default_ha_first")]
    pub ha_first: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SatelliteConfig {
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub noise_psk: Option<String>,
    #[serde(default)]
    pub room: String,
}

fn default_stt() -> String { "sherpa".into() }
fn default_stt_model() -> String { "models/stt".into() }
fn default_tts() -> String { "en_US-lessac-medium".into() }
fn default_http_bind() -> String { "127.0.0.1:8765".into() }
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
            stt_command: String::new(),
            tts_command: String::new(),
            http_bind: default_http_bind(),
            ack_phrases: default_ack_phrases(),
            ha_first: default_ha_first(),
        }
    }
}

impl VoiceConfig {
    pub fn from_toml(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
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
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path()?)
    }

    fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = std::fs::OpenOptions::new()
                .write(true).create(true).truncate(false).mode(0o600)
                .open(path).with_context(|| format!("opening {}", path.display()))?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.set_len(0)?;
            file.write_all(text.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
        }
        #[cfg(not(unix))]
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_satellite_config() {
        let config = VoiceConfig::from_toml(r#"
ha_first = true
[[satellites]]
name = "Living room"
host = "192.0.2.10"
room = "living_room"
"#).unwrap();
        assert_eq!(config.satellites.len(), 1);
        assert_eq!(config.satellites[0].port, 6053);
        assert_eq!(config.ack_phrases, vec!["Okay", "Roger that", "Done"]);
    }

    #[test]
    fn omitted_ha_first_matches_defaults() {
        let config = VoiceConfig::from_toml("").unwrap();
        assert_eq!(config.ha_first, VoiceConfig::default().ha_first);
    }

    #[test]
    fn saves_voice_secrets_with_restricted_permissions() {
        let path = std::env::temp_dir().join(format!("zoram-voice-{}", uuid::Uuid::new_v4()));
        let config = VoiceConfig { ha_token: "test-secret".into(), ..VoiceConfig::default() };
        config.save_to(&path).unwrap();
        let saved = VoiceConfig::from_toml(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.ha_token, "test-secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }
}
