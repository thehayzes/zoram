use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const DEFAULT_SYSTEM_PROMPT: &str =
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
        ProjectDirs::from("", "", "atom").map(|d| d.config_dir().join("config.toml"))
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
        config.apply_env(|key| std::env::var(key).ok());
        Ok(config)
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
    fn env_overrides_file() {
        let mut config = Config::default();
        config.apply_env(|k| (k == "ATOM_MODEL").then(|| "env-model".to_string()));
        assert_eq!(config.model, "env-model");
    }
}
