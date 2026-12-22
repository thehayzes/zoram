//! The user's integrations (Home Assistant, MCP servers) and where they are stored.

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

mod secure;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Integration {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    /// The remote URL itself contains a credential.
    #[serde(default)]
    pub private_url: bool,
    /// Ask before potentially destructive MCP tool calls.
    #[serde(default = "yes")]
    pub confirm_destructive: bool,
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
        #[serde(default)]
        client_secret: String,
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        callback_port: Option<u16>,
    },
    /// Lets the model run commands and control this computer's screen,
    /// mouse and keyboard.
    Computer {
        /// Ask the user before every action except taking a screenshot.
        #[serde(default = "yes")]
        confirm: bool,
    },
    /// Playwright browser automation through its local MCP server.
    Browser {
        /// Ask the user before every browser action.
        #[serde(default = "yes")]
        confirm: bool,
    },
}

fn yes() -> bool {
    true
}

impl Integration {
    pub fn new(name: impl Into<String>, kind: Kind) -> Self {
        Self { id: Uuid::new_v4(), name: name.into(), enabled: true, private_url: false, confirm_destructive: true, kind }
    }

    /// Whether "Sign in" opens a browser to obtain this integration's credentials.
    pub fn browser_sign_in(&self) -> bool {
        match &self.kind {
            Kind::McpOAuth { .. } | Kind::HomeAssistant { .. } => true,
            Kind::McpHttp { url, .. } => crate::login::is_github_mcp(url) && crate::login::github_client_id().is_some(),
            _ => false,
        }
    }

    /// An anonymous HTTPS server can be upgraded to OAuth after a bearer challenge.
    pub fn can_discover_oauth(&self) -> bool {
        match &self.kind {
            Kind::McpHttp { url, token } => !self.private_url && token.trim().is_empty()
                && !crate::login::is_github_mcp(url) && crate::oauth::validate_url(url).is_ok(),
            _ => false,
        }
    }

    /// Bearer API keys may only be entered for a public HTTPS remote.
    pub fn can_enter_api_key(&self) -> bool {
        matches!(&self.kind, Kind::McpHttp { url, .. }
            if !self.private_url && crate::oauth::validate_url(url).is_ok())
    }

    pub fn set_api_key(&mut self, key: &str) -> Result<(), String> {
        if !self.can_enter_api_key() {
            return Err("API keys require a public HTTPS MCP URL without embedded credentials.".into());
        }
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|byte| (33..=126).contains(&byte)) {
            return Err("Enter an API key without spaces or control characters.".into());
        }
        if let Kind::McpHttp { token, .. } = &mut self.kind {
            *token = key.to_owned();
        }
        Ok(())
    }

    /// Whether credentials are still missing, so the first step is signing in.
    pub fn signed_out(&self) -> bool {
        match &self.kind {
            Kind::HomeAssistant { token, .. } => token.trim().is_empty(),
            Kind::McpHttp { token, url } => token.trim().is_empty() && self.browser_sign_in() && crate::login::is_github_mcp(url),
            _ => false,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            Kind::HomeAssistant { .. } => "Home Assistant",
            Kind::McpStdio { .. } => "MCP (local command)",
            Kind::McpHttp { .. } => "MCP (remote URL)",
            Kind::McpOAuth { .. } => "MCP (OAuth)",
            Kind::Computer { .. } => "Computer control",
            Kind::Browser { .. } => "Web browser",
        }
    }

    /// Checks the fields a user can get wrong, returning a message to show them.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the integration a name.".into());
        }
        match &self.kind {
            Kind::HomeAssistant { url, .. } => {
                if url.trim().is_empty() {
                    return Err("Enter your Home Assistant URL.".into());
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
                if self.private_url {
                    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| "Enter a valid private HTTPS MCP URL.")?;
                    if parsed.scheme() != "https" {
                        return Err("A private MCP URL must use HTTPS.".into());
                    }
                }
            }
            Kind::McpOAuth { url, client_id, client_secret, callback_port, .. } => {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|_| "Enter a valid HTTPS MCP URL.")?;
                if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("OAuth requires an HTTPS MCP URL without embedded credentials.".into());
                }
                if !client_secret.is_empty() && client_id.trim().is_empty() {
                    return Err("A client secret requires a client ID.".into());
                }
                if *callback_port == Some(0) {
                    return Err("The callback port must be between 1 and 65535.".into());
                }
            }
            Kind::Computer { .. } | Kind::Browser { .. } => {}
        }
        Ok(())
    }
}

pub fn path() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    { crate::android::data_dir().map(|dir| dir.join("integrations.json")) }
    #[cfg(not(target_os = "android"))]
    { ProjectDirs::from("", "", "atom").map(|d| d.config_dir().join("integrations.json")) }
}

pub fn load() -> Result<Vec<Integration>> {
    let Some(path) = path().filter(|p| p.exists()) else {
        return Ok(Vec::new());
    };
    secure::load(&path)
}

pub fn save(integrations: &[Integration]) -> Result<()> {
    let path = path().context("no config directory available")?;
    secure::save(&path, integrations)
}

fn save_at<T: Serialize>(path: &std::path::Path, integrations: &[T]) -> Result<()> {
    let dir = path.parent().context("invalid integrations path")?;
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(integrations)?;
    let tmp = dir.join(format!(".integrations-{}.tmp", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        use std::io::Write;
        file.write_all(&json)?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Disabled,
    Connecting,
    Connected { tools: usize },
    /// Credentials expired or were revoked and the user must reconnect.
    NeedsReconnect,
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
    fn automatic_oauth_is_limited_to_anonymous_public_https_urls() {
        let mut integration = Integration::new("Server", Kind::McpHttp {
            url: "https://example.com/mcp".into(), token: String::new(),
        });
        assert!(integration.can_discover_oauth());
        integration.private_url = true;
        assert!(!integration.can_discover_oauth());
        integration.private_url = false;
        integration.kind = Kind::McpHttp { url: "https://example.com/mcp".into(), token: "key".into() };
        assert!(!integration.can_discover_oauth());
        integration.kind = Kind::McpHttp { url: "http://example.com/mcp".into(), token: String::new() };
        assert!(!integration.can_discover_oauth());
        integration.kind = Kind::McpHttp { url: "https://user:password@example.com/mcp".into(), token: String::new() };
        assert!(!integration.can_discover_oauth());
    }

    #[test]
    fn api_keys_require_a_safe_remote_and_valid_bearer_value() {
        let mut integration = Integration::new("Server", Kind::McpHttp {
            url: "https://example.com/mcp".into(), token: String::new(),
        });
        for key in ["", "key with spaces", "key\r\nheader", "non-ascii-é"] {
            assert!(integration.set_api_key(key).is_err());
            assert!(matches!(&integration.kind, Kind::McpHttp { token, .. } if token.is_empty()));
        }
        integration.set_api_key(" key-123 ").unwrap();
        assert!(matches!(&integration.kind, Kind::McpHttp { token, .. } if token == "key-123"));
        for url in ["http://example.com/mcp", "https://user:pass@example.com/mcp"] {
            integration.kind = Kind::McpHttp { url: url.into(), token: String::new() };
            assert!(integration.set_api_key("key").is_err());
        }
        integration.kind = Kind::McpHttp { url: "https://example.com/mcp".into(), token: String::new() };
        integration.private_url = true;
        assert!(integration.set_api_key("key").is_err());
    }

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
            Integration::new("OAuth", Kind::McpOAuth { url: "https://x/mcp".into(), client_id: "client".into(), client_secret: "secret".into(), scopes: vec!["read".into(), "write".into()], callback_port: Some(8719) }),
            Integration::new("Computer", Kind::Computer { confirm: false }),
            Integration::new("Browser", Kind::Browser { confirm: true }),
        ];
        let back: Vec<Integration> = serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(back, list);
    }

    #[test]
    fn computer_asks_for_confirmation_by_default() {
        let json = r#"{"id":"67e55044-10b1-426f-9247-bb680e5fe0c8","name":"PC","enabled":true,"type":"computer"}"#;
        let item: Integration = serde_json::from_str(json).unwrap();
        assert_eq!(item.kind, Kind::Computer { confirm: true });
        assert!(!item.private_url);
        assert!(item.confirm_destructive);
    }

    #[test]
    fn private_url_flag_survives_renaming_and_serialization() {
        let mut item = Integration::new("My mail", Kind::McpHttp {
            url: "https://example.com/secret".into(), token: String::new(),
        });
        item.private_url = true;
        item.confirm_destructive = false;
        let restored: Integration = serde_json::from_str(&serde_json::to_string(&item).unwrap()).unwrap();
        assert_eq!(restored, item);
        assert!(restored.private_url);
        assert!(!restored.confirm_destructive);
    }

    #[test]
    fn older_oauth_config_uses_compatible_defaults() {
        let json = r#"{"id":"67e55044-10b1-426f-9247-bb680e5fe0c8","name":"OAuth","enabled":true,"type":"mcp_o_auth","url":"https://x/mcp","client_id":"client"}"#;
        let item: Integration = serde_json::from_str(json).unwrap();
        assert_eq!(item.kind, Kind::McpOAuth { url: "https://x/mcp".into(), client_id: "client".into(), client_secret: String::new(), scopes: vec![], callback_port: None });
    }

    #[test]
    fn validation_catches_missing_fields() {
        let ha = Integration::new("Home", Kind::HomeAssistant { url: " ".into(), token: String::new() });
        assert!(ha.validate().is_err());
        let signed_out = Integration::new("Home", Kind::HomeAssistant { url: "http://ha".into(), token: String::new() });
        assert!(signed_out.validate().is_ok());
        let stdio = Integration::new("", Kind::McpStdio { command: "x".into(), args: vec![], env: Default::default() });
        assert!(stdio.validate().is_err());
    }

    #[test]
    fn saving_tokens_restricts_permissions() {
        let path = std::env::temp_dir().join(format!("atom-integrations-test-{}.json", Uuid::new_v4()));
        save_at(&path, &[Integration::new("remote", Kind::McpHttp { url: "https://x/mcp".into(), token: "secret".into() })]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }
}
