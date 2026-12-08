//! The user's integrations (Home Assistant, MCP servers) and where they are stored.

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Integration {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    HomeAssistant {
        url: String,
        /// Long-lived access token.
        #[serde(default)]
        token: String,
    },
    /// An MCP server that ATom launches and talks to over stdio.
    McpStdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    /// A remote MCP server (streamable HTTP).
    McpHttp {
        url: String,
        /// Optional bearer token.
        #[serde(default)]
        token: String,
    },
    /// A remote MCP server authenticated with OAuth.
    McpOAuth {
        url: String,
        #[serde(default)]
        client_id: String,
    },
    /// Lets the model run commands and control this computer's screen,
    /// mouse and keyboard.
    Computer {
        /// Ask the user before every action except taking a screenshot.
        #[serde(default = "yes")]
        confirm: bool,
    },
    /// Playwright browser automation through its local MCP server.
    Browser,
}

fn yes() -> bool {
    true
}

impl Integration {
    pub fn new(name: impl Into<String>, kind: Kind) -> Self {
        Self { id: Uuid::new_v4(), name: name.into(), enabled: true, kind }
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            Kind::HomeAssistant { .. } => "Home Assistant",
            Kind::McpStdio { .. } => "MCP (local command)",
            Kind::McpHttp { .. } => "MCP (remote URL)",
            Kind::McpOAuth { .. } => "MCP (OAuth)",
            Kind::Computer { .. } => "Computer control",
            Kind::Browser => "Web browser",
        }
    }

    /// Checks the fields a user can get wrong, returning a message to show them.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the integration a name.".into());
        }
        match &self.kind {
            Kind::HomeAssistant { url, token } => {
                if url.trim().is_empty() {
                    return Err("Enter your Home Assistant URL.".into());
                }
                if token.trim().is_empty() {
                    return Err("Enter a long-lived access token.".into());
                }
            }
            Kind::McpStdio { command, .. } => {
                if command.trim().is_empty() {
                    return Err("Enter the command that starts the MCP server.".into());
                }
            }
            Kind::McpHttp { url, .. } => {
                if url.trim().is_empty() {
                    return Err("Enter the MCP server URL.".into());
                }
            }
            Kind::McpOAuth { url, .. } => {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|_| "Enter a valid HTTPS MCP URL.")?;
                if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("OAuth requires an HTTPS MCP URL without embedded credentials.".into());
                }
            }
            Kind::Computer { .. } | Kind::Browser => {}
        }
        Ok(())
    }
}

pub fn path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "atom").map(|d| d.config_dir().join("integrations.json"))
}

pub fn load() -> Result<Vec<Integration>> {
    let Some(path) = path().filter(|p| p.exists()) else {
        return Ok(Vec::new());
    };
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| {
        // Keep the unreadable file so saving a new list does not destroy it.
        let backup = path.with_extension("json.bak");
        let _ = std::fs::rename(&path, &backup);
        anyhow::anyhow!("{} is invalid ({error}); it was moved to {}", path.display(), backup.display())
    })
}

pub fn save(integrations: &[Integration]) -> Result<()> {
    let path = path().context("no config directory available")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(integrations)?)
        .with_context(|| format!("writing {}", path.display()))?;
    // The file holds access tokens.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Disabled,
    Connecting,
    Connected { tools: usize },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationStatus {
    pub id: Uuid,
    pub state: State,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_keeps_kind() {
        let list = vec![
            Integration::new("Home", Kind::HomeAssistant { url: "http://ha:8123".into(), token: "t".into() }),
            Integration::new(
                "Files",
                Kind::McpStdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "server".into()],
                    env: BTreeMap::from([("KEY".to_string(), "v".to_string())]),
                },
            ),
            Integration::new("Remote", Kind::McpHttp { url: "https://x/mcp".into(), token: String::new() }),
            Integration::new("OAuth", Kind::McpOAuth { url: "https://x/mcp".into(), client_id: String::new() }),
            Integration::new("Computer", Kind::Computer { confirm: false }),
            Integration::new("Browser", Kind::Browser),
        ];
        let back: Vec<Integration> = serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(back, list);
    }

    #[test]
    fn computer_asks_for_confirmation_by_default() {
        let json = r#"{"id":"67e55044-10b1-426f-9247-bb680e5fe0c8","name":"PC","enabled":true,"type":"computer"}"#;
        let item: Integration = serde_json::from_str(json).unwrap();
        assert_eq!(item.kind, Kind::Computer { confirm: true });
    }

    #[test]
    fn validation_catches_missing_fields() {
        let ha = Integration::new("Home", Kind::HomeAssistant { url: "http://ha".into(), token: " ".into() });
        assert!(ha.validate().is_err());
        let stdio = Integration::new("", Kind::McpStdio { command: "x".into(), args: vec![], env: Default::default() });
        assert!(stdio.validate().is_err());
    }
}
