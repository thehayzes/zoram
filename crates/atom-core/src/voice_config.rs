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
    #[serde(default)]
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
            ha_first: true,
        }
    }
}

impl VoiceConfig {
    pub fn from_toml(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }

    pub fn path() -> anyhow::Result<std::path::PathBuf> {
        let dirs = directories::ProjectDirs::from("com", "thehayzes", "Zoram")
            .ok_or_else(|| anyhow::anyhow!("could not locate Zoram config directory"))?;
        Ok(dirs.config_dir().join("voice.toml"))
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = Self::path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        Self::from_toml(&std::fs::read_to_string(&path)?)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)
            .map_err(Into::into)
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
}
