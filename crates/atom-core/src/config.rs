use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const DEFAULT_SYSTEM_PROMPT: &str =
    "You are Zoram, a helpful personal assistant. Be clear and honest about what you can and cannot do.";
const LEGACY_SYSTEM_PROMPT: &str =
    "You are ATom, a helpful personal assistant. Be clear and honest about what you can and cannot do.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub base_url: String,
    /// Leave empty for local endpoints that need no key.
    pub api_key: String,
    pub model: String,
    pub system_prompt: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".into(),
            api_key: String::new(),
            model: "gpt-4o-mini".into(),
            system_prompt: DEFAULT_SYSTEM_PROMPT.into(),
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        #[cfg(target_os = "android")]
        { crate::android::data_dir().map(|dir| dir.join("config.toml")) }
        #[cfg(not(target_os = "android"))]
        { ProjectDirs::from("", "", "atom").map(|d| d.config_dir().join("config.toml")) }
    }

    /// Save model settings for the next launch.
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("no config directory available")?;
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600)
                .open(path).with_context(|| format!("opening {}", path.display()))?;
            use std::io::Write;
            file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            file.set_len(0)?;
            file.write_all(text.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
        }
        #[cfg(not(unix))]
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    /// Loads the config file (creating a default one on first run), then applies
    /// `OPENAI_BASE_URL`, `OPENAI_API_KEY` and `ATOM_MODEL` overrides.
    pub fn load() -> Result<Self> {
        let mut config = match Self::path() {
            Some(path) if path.exists() => {
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?;
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?
            }
            Some(path) => {
                let config = Self::default();
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&path, toml::to_string_pretty(&config)?);
                config
            }
            None => Self::default(),
        };
        config.migrate_default_prompt();
        config.apply_env(|key| std::env::var(key).ok());
        Ok(config)
    }

    fn migrate_default_prompt(&mut self) {
        if self.system_prompt == LEGACY_SYSTEM_PROMPT {
            self.system_prompt = DEFAULT_SYSTEM_PROMPT.into();
        }
    }

    fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) {
        if let Some(v) = get("OPENAI_BASE_URL").filter(|v| !v.is_empty()) {
            self.base_url = v;
        }
        if let Some(v) = get("OPENAI_API_KEY") {
            self.api_key = v;
        }
        if let Some(v) = get("ATOM_MODEL").filter(|v| !v.is_empty()) {
            self.model = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_falls_back_to_defaults() {
        let config: Config = toml::from_str("model = \"local\"").unwrap();
        assert_eq!(config.model, "local");
        assert_eq!(config.base_url, Config::default().base_url);
    }

    #[test]
    fn migrates_only_the_legacy_default_prompt() {
        let mut config = Config { system_prompt: LEGACY_SYSTEM_PROMPT.into(), ..Config::default() };
        config.migrate_default_prompt();
        assert_eq!(config.system_prompt, DEFAULT_SYSTEM_PROMPT);
        config.system_prompt = "Custom ATom prompt".into();
        config.migrate_default_prompt();
        assert_eq!(config.system_prompt, "Custom ATom prompt");
    }

    #[test]
    fn env_overrides_file() {
        let mut config = Config::default();
        config.apply_env(|k| (k == "ATOM_MODEL").then(|| "env-model".to_string()));
        assert_eq!(config.model, "env-model");
    }

    #[test]
    fn saved_settings_round_trip_and_restrict_permissions() {
        let path = std::env::temp_dir().join(format!("atom-config-test-{}", uuid::Uuid::new_v4()));
        let config = Config { api_key: "secret".into(), model: "test-model".into(), ..Config::default() };
        config.save_to(&path).unwrap();
        let saved: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.model, "test-model");
        assert_eq!(saved.api_key, "secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }
}
