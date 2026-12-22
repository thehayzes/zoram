use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub servers: Vec<CatalogServer>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogServer {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub transport: String,
    pub auth: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    #[serde(default)]
    pub android_unavailable_reason: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub needs_user_input: bool,
}

impl Catalog {
    pub fn bundled() -> Result<Self> {
        toml::from_str(include_str!("../assets/catalog.toml"))
            .context("parse bundled MCP catalog")
    }

    pub fn load(text: &str) -> Result<Self> {
        toml::from_str(text).context("parse MCP catalog")
    }

    pub fn search(&self, query: &str) -> Vec<&CatalogServer> {
        let query = query.trim().to_lowercase();
        self.servers.iter().filter(|server| {
            query.is_empty()
                || server.id.to_lowercase().contains(&query)
                || server.display_name.to_lowercase().contains(&query)
                || server.category.to_lowercase().contains(&query)
        }).collect()
    }
}

#[derive(Debug, Clone)]
pub struct RegistryServer {
    pub name: String,
    pub description: Option<String>,
    pub remotes: Vec<String>,
    pub packages: Vec<RegistryPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryPackage {
    pub registry_type: String,
    pub identifier: String,
    pub version: Option<String>,
    pub runtime_hint: Option<String>,
    pub transport: Option<String>,
}

pub async fn search_registry(client: &reqwest::Client, query: &str) -> Result<Vec<RegistryServer>> {
    let response = client
        .get("https://registry.modelcontextprotocol.io/v0.1/servers")
        .query(&[("search", query), ("limit", "100"), ("version", "latest")])
        .send()
        .await
        .context("query MCP Registry")?
        .error_for_status()
        .context("MCP Registry returned an error")?;
    let document: serde_json::Value = response.json().await.context("decode MCP Registry response")?;
    parse_registry_document(&document)
}

fn parse_registry_document(document: &serde_json::Value) -> Result<Vec<RegistryServer>> {
    let servers = document.get("servers").and_then(|value| value.as_array())
        .context("MCP Registry response has no servers array")?;
    Ok(servers.iter().filter_map(|entry| {
        let server = entry.get("server").unwrap_or(&entry);
        let name = server.get("name").and_then(|value| value.as_str()).or_else(|| entry.get("name").and_then(|value| value.as_str()))?;
        let description = server.get("description").and_then(|value| value.as_str()).map(str::to_owned);
        let remotes = server.get("remotes").and_then(|value| value.as_array()).into_iter().flatten()
            .filter_map(|remote| remote.get("url").and_then(|value| value.as_str())
                .filter(|url| reqwest::Url::parse(url).is_ok_and(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty() && url.password().is_none()
                }))
                .map(str::to_owned))
            .collect();
        let packages = server.get("packages").and_then(|value| value.as_array()).into_iter().flatten()
            .filter_map(|package| {
                let registry_type = package.get("registryType")?.as_str()?.to_owned();
                let identifier = package.get("identifier")?.as_str()?.to_owned();
                let version = package.get("version").and_then(|value| value.as_str()).map(str::to_owned);
                let runtime_hint = package.get("runtimeHint").and_then(|value| value.as_str()).map(str::to_owned);
                let transport = package.get("transport").and_then(|value| value.get("type")).and_then(|value| value.as_str()).map(str::to_owned);
                Some(RegistryPackage { registry_type, identifier, version, runtime_hint, transport })
            })
            .collect();
        Some(RegistryServer { name: name.to_owned(), description, remotes, packages })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_loads_and_searches() {
        let catalog = Catalog::bundled().unwrap();
        assert!(catalog.search("git").iter().any(|server| server.id == "github"));
        assert!(catalog.servers.iter().all(|server| {
            matches!(server.transport.as_str(), "remote" | "stdio")
                && matches!(server.auth.as_str(), "oauth" | "token" | "none")
        }));
    }

    #[test]
    fn catalog_accepts_optional_mcp_fields() {
        let catalog = Catalog::load(r#"
[[servers]]
id = "example"
display_name = "Example"
category = "Developer tools"
transport = "stdio"
auth = "none"
command = "npx"
args = ["-y", "@example/mcp"]
icon = "example"
scopes = ["read"]
needs_user_input = true
"#).unwrap();
        let server = &catalog.servers[0];
        assert_eq!(server.args, ["-y", "@example/mcp"]);
        assert_eq!(server.icon.as_deref(), Some("example"));
        assert_eq!(server.scopes, ["read"]);
        assert!(server.needs_user_input);
    }

    #[test]
    fn bundled_catalog_exposes_remote_setup_metadata_to_frontends() {
        let catalog = Catalog::bundled().unwrap();
        let linear = catalog.servers.iter().find(|server| server.id == "linear").unwrap();
        let json = serde_json::to_value(linear).unwrap();
        assert_eq!(json["url"], "https://mcp.linear.app/mcp");
        assert_eq!(json["transport"], "remote");
        assert_eq!(json["auth"], "oauth");
        let slack = serde_json::to_value(catalog.servers.iter().find(|server| server.id == "slack").unwrap()).unwrap();
        assert!(slack["unavailable_reason"].as_str().unwrap().contains("registered"));
        let docs = serde_json::to_value(catalog.servers.iter().find(|server| server.id == "google-docs").unwrap()).unwrap();
        assert!(docs["unavailable_reason"].is_null());
        assert!(docs["android_unavailable_reason"].as_str().unwrap().contains("OAuth"));
    }

    #[test]
    fn registry_document_parser_handles_official_server_shape() {
        let document = serde_json::json!({
            "servers": [{
                "server": {
                    "name": "io.github.example/filesystem",
                    "description": "Local filesystem tools",
                    "remotes": [{"type": "streamable-http", "url": "https://example.com/mcp"}],
                    "packages": [{                    "registryType": "npm",
                    "identifier": "@example/filesystem",
                    "version": "1.2.3",
                    "runtimeHint": "npx",
                    "transport": {"type": "stdio"}}]
                }
            }]
        });
        let servers = parse_registry_document(&document).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "io.github.example/filesystem");
        assert!(servers[0].remotes.iter().any(|remote| remote == "https://example.com/mcp"));
        assert!(servers[0].packages.iter().any(|package|
            package.registry_type == "npm"
                && package.identifier == "@example/filesystem"
                && package.version.as_deref() == Some("1.2.3")
                && package.runtime_hint.as_deref() == Some("npx")
                && package.transport.as_deref() == Some("stdio")));
    }

    #[test]
    fn registry_rejects_malformed_results_and_unsafe_remote_urls() {
        assert!(parse_registry_document(&serde_json::json!({})).is_err());
        let servers = parse_registry_document(&serde_json::json!({
            "servers": [{"server": {
                "name": "example",
                "remotes": [
                    {"url": "javascript:alert(1)"},
                    {"url": "https://user:password@example.com/mcp"},
                    {"url": "https://example.com/mcp"}
                ]
            }}]
        })).unwrap();
        assert_eq!(servers[0].remotes, ["https://example.com/mcp"]);
    }
}
