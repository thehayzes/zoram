//! Search the public MCP Registry. Listing a server is not an endorsement.

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;

const REGISTRY_URL: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";
const MAX_RESPONSE: usize = 2_000_000;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub title: String,
    pub description: String,
    pub repository: Option<String>,
    pub remote: Option<String>,
    pub has_headers: bool,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    servers: Vec<Record>,
    #[serde(default)]
    metadata: Metadata,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(rename = "nextCursor")]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Record {
    server: Server,
    #[serde(rename = "_meta", default)]
    meta: serde_json::Value,
}

#[derive(Deserialize)]
struct Server {
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    repository: Option<Repository>,
    #[serde(default)]
    remotes: Vec<Remote>,
}

#[derive(Deserialize)]
struct Repository {
    url: String,
}

#[derive(Deserialize)]
struct Remote {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(default)]
    headers: Vec<serde_json::Value>,
}

fn parse(data: &[u8]) -> Result<Page> {
    let response: Response = serde_json::from_slice(data).context("invalid registry response")?;
    let entries = response.servers.into_iter().filter_map(|record| {
        let official = &record.meta["io.modelcontextprotocol.registry/official"];
        if official["status"].as_str() != Some("active") {
            return None;
        }
        let server = record.server;
        let remote = server.remotes.into_iter().find(|r| r.kind == "streamable-http");
        let has_headers = remote.as_ref().is_some_and(|r| r.headers.iter().any(|header| {
            header["name"].as_str().is_none_or(|name| !name.eq_ignore_ascii_case("authorization"))
        }));
        let remote = remote.map(|r| r.url);
        let title = if server.title.is_empty() { server.name.clone() } else { server.title };
        Some(Entry {
            name: server.name,
            title,
            description: server.description,
            repository: server.repository.map(|r| r.url),
            remote,
            has_headers,
        })
    }).collect();
    Ok(Page { entries, next_cursor: response.metadata.next_cursor.filter(|s| !s.is_empty()) })
}

pub async fn search(client: &reqwest::Client, query: &str, cursor: Option<&str>) -> Result<Page> {
    search_at(client, REGISTRY_URL, query, cursor).await
}

async fn search_at(client: &reqwest::Client, url: &str, query: &str, cursor: Option<&str>) -> Result<Page> {
    let query = query.trim();
    if !query.is_empty() && query.chars().count() < 3 {
        bail!("Enter at least three characters, or leave search empty.");
    }
    let mut request = client.get(url).query(&[("version", "latest"), ("limit", "30")]);
    if !query.is_empty() {
        request = request.query(&[("search", query)]);
    }
    if let Some(cursor) = cursor {
        request = request.query(&[("cursor", cursor)]);
    }
    let response = request.timeout(std::time::Duration::from_secs(20)).send().await?
        .error_for_status().context("registry request failed")?;
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            bail!("registry response is too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_active_servers_and_preserves_setup_metadata() {
        let json = br#"{"servers":[
          {"server":{"name":"io.example/github","title":"GitHub","description":"Code",
           "repository":{"url":"https://example.com/docs"},
           "remotes":[{"type":"streamable-http","url":"https://example.com/mcp","headers":[{"name":"Authorization"}]}]},
           "_meta":{"io.modelcontextprotocol.registry/official":{"status":"active"}}},
          {"server":{"name":"io.example/old"},"_meta":{"io.modelcontextprotocol.registry/official":{"status":"deprecated"}}}
        ],"metadata":{"nextCursor":"abc"}}"#;
        let page = parse(json).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].title, "GitHub");
        assert_eq!(page.entries[0].remote.as_deref(), Some("https://example.com/mcp"));
        assert!(!page.entries[0].has_headers);
        assert_eq!(page.next_cursor.as_deref(), Some("abc"));
    }

    #[tokio::test]
    async fn rejects_short_queries_before_network_access() {
        let result = search_at(&reqwest::Client::new(), "http://127.0.0.1:1", "ab", None).await;
        assert!(result.unwrap_err().to_string().contains("three characters"));
    }

    #[tokio::test]
    async fn sends_query_and_cursor_and_reads_the_page() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let n = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..n]).to_string();
            let body = r#"{"servers":[],"metadata":{"nextCursor":"more"}}"#;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
            request
        });
        let page = search_at(&reqwest::Client::new(), &format!("http://{addr}/servers"), "git hub", Some("a/b")).await.unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("more"));
        let request = server.await.unwrap();
        assert!(request.contains("version=latest"), "{request}");
        assert!(request.contains("search=git+hub"), "{request}");
        assert!(request.contains("cursor=a%2Fb"), "{request}");
    }
}
