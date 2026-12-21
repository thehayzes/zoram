use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub servers: Vec<CatalogServer>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogServer {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub transport: String,
    pub auth: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
}

impl Catalog {
    pub fn bundled() -> Result<Self> {
        toml::from_str(include_str!("../assets/catalog.toml"))
            .context("parse bundled MCP catalog")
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
    let servers = document.get("servers").and_then(|value| value.as_array()).cloned().unwrap_or_default();
    Ok(servers.into_iter().filter_map(|entry| {
        let server = entry.get("server").unwrap_or(&entry);
        let name = server.get("name").and_then(|value| value.as_str()).or_else(|| entry.get("name").and_then(|value| value.as_str()))?;
        let description = server.get("description").and_then(|value| value.as_str()).map(str::to_owned);
        let remotes = server.get("remotes").and_then(|value| value.as_array()).into_iter().flatten()
            .filter_map(|remote| remote.get("url").and_then(|value| value.as_str()).map(str::to_owned)).collect();
        Some(RegistryServer { name: name.to_owned(), description, remotes })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_loads_and_searches() {
        let catalog = Catalog::bundled().unwrap();
        assert!(catalog.search("git").iter().any(|server| server.id == "github"));
    }
}
