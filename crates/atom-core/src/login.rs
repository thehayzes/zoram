//! Browser sign-in for integrations that are not OAuth-protected MCP servers.
//! Each flow ends with a bearer token that is stored in the integration, so the
//! user never has to create or paste a token by hand.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

/// GitHub OAuth app client ID used for the device flow, set when ATom is built.
pub fn github_client_id() -> Option<&'static str> {
    option_env!("ZORAM_GITHUB_CLIENT_ID").filter(|v| !v.is_empty())
}
/// Google "desktop app" OAuth client, set when ATom is built. Google offers no
/// automatic client registration for its Workspace MCP servers.
pub fn google_client_id() -> Option<&'static str> {
    option_env!("ZORAM_GOOGLE_CLIENT_ID").filter(|v| !v.is_empty())
}

pub fn google_client_secret() -> &'static str {
    option_env!("ZORAM_GOOGLE_CLIENT_SECRET").unwrap_or_default()
}
const GITHUB_SCOPES: &str = "repo read:org read:user user:email notifications";

pub fn home_assistant_base(url: &str) -> String {
    let mut base = url.trim().trim_end_matches('/').to_owned();
    if !base.contains("://") {
        base = format!("http://{base}");
    }
    base
}

pub fn is_github_mcp(url: &str) -> bool {
    reqwest::Url::parse(url.trim()).ok().and_then(|u| u.host_str().map(|h| h == "api.githubcopilot.com")).unwrap_or(false)
}

pub fn is_google_mcp(url: &str) -> bool {
    reqwest::Url::parse(url.trim()).ok().and_then(|u| u.host_str().map(|h| {
        matches!(h, "drivemcp.googleapis.com" | "docsmcp.googleapis.com" | "sheetsmcp.googleapis.com" | "gmailmcp.googleapis.com" | "calendarmcp.googleapis.com")
    })).unwrap_or(false)
}

/// Waits for a matching browser redirect, rejecting requests with an invalid state.
async fn wait_for_callback(listener: TcpListener, state: &str) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let mut buffer = Vec::new();
            let read = async {
                while buffer.len() < 8192 && !buffer.contains(&b'\n') {
                    let mut chunk = [0; 1024];
                    let n = socket.read(&mut chunk).await?;
                    if n == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..n]);
                }
                std::io::Result::Ok(())
            };
            if !matches!(tokio::time::timeout(Duration::from_secs(5), read).await, Ok(Ok(()))) {
                continue;
            }
            let line = std::str::from_utf8(&buffer).unwrap_or("").lines().next().unwrap_or("");
            let path = line.strip_prefix("GET ").and_then(|s| s.split_once(' ')).map(|(p, _)| p);
            let Some(query) = path.and_then(|p| p.strip_prefix("/callback?")) else {
                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            };
            let params: Vec<_> = reqwest::Url::parse(&format!("http://localhost/?{query}"))?
                .query_pairs().into_owned().collect();
            if params.iter().filter(|(key, _)| key == "state").count() != 1
                || !params.iter().any(|(key, value)| key == "state" && value == state)
            {
                let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let body = "Signed in. You can close this tab and return to Zoram.";
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = socket.write_all(response.as_bytes()).await;
            return Ok(query.to_owned());
        }
    })
    .await
    .context("sign-in timed out")?
}

/// Logs in through Home Assistant's own sign-in page and returns a long-lived
/// access token created for Zoram.
pub async fn home_assistant(url: &str, show_url: impl FnOnce(String)) -> Result<String> {
    let base = home_assistant_base(url);
    let http = reqwest::Client::new();
    http.get(format!("{base}/api/")).timeout(Duration::from_secs(10)).send().await
        .with_context(|| format!("could not reach Home Assistant at {base}"))?;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("could not start the sign-in callback")?;
    let port = listener.local_addr()?.port();
    let client_id = format!("http://127.0.0.1:{port}/");
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let state = Uuid::new_v4().to_string();
    let (challenge, verifier) = oauth2::PkceCodeChallenge::new_random_sha256();
    let mut auth = reqwest::Url::parse(&format!("{base}/auth/authorize")).context("invalid Home Assistant URL")?;
    auth.query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("state", &state)
        .append_pair("code_challenge", challenge.as_str())
        .append_pair("code_challenge_method", "S256");
    show_url(auth.into());

    let query = wait_for_callback(listener, &state).await?;
    let params: std::collections::HashMap<String, String> =
        reqwest::Url::parse(&format!("http://x/?{query}"))?.query_pairs().into_owned().collect();
    if params.get("state") != Some(&state) {
        bail!("sign-in response did not match the request");
    }
    let code = params.get("code").context("Home Assistant did not return a sign-in code")?;

    let token: Value = http
        .post(format!("{base}/auth/token"))
        .form(&[("grant_type", "authorization_code"), ("code", code.as_str()), ("client_id", client_id.as_str()),
            ("code_verifier", verifier.secret())])
        .send().await?
        .error_for_status().context("Home Assistant rejected the sign-in")?
        .json().await?;
    let access = token["access_token"].as_str().context("Home Assistant returned no access token")?;
    long_lived_token(&base, access).await
}

/// Exchanges a short-lived access token for a long-lived one over the WebSocket API.
async fn long_lived_token(base: &str, access: &str) -> Result<String> {
    use tokio_tungstenite::tungstenite::Message;
    let ws_url = format!("{}/api/websocket", base.replacen("http", "ws", 1));
    let (mut socket, _) = tokio_tungstenite::connect_async(ws_url).await.context("could not open Home Assistant's WebSocket")?;

    async fn next_json(
        socket: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
    ) -> Result<Value> {
        loop {
            match tokio::time::timeout(Duration::from_secs(15), socket.next()).await {
                Err(_) => bail!("Home Assistant did not answer"),
                Ok(None) => bail!("Home Assistant closed the connection"),
                Ok(Some(Err(error))) => return Err(error.into()),
                Ok(Some(Ok(Message::Text(text)))) => return Ok(serde_json::from_str(text.as_str())?),
                Ok(Some(Ok(_))) => {}
            }
        }
    }

    let hello = next_json(&mut socket).await?;
    if hello["type"] != "auth_required" {
        bail!("unexpected Home Assistant greeting");
    }
    socket.send(Message::text(json!({"type": "auth", "access_token": access}).to_string())).await?;
    if next_json(&mut socket).await?["type"] != "auth_ok" {
        bail!("Home Assistant rejected the new session");
    }
    socket.send(Message::text(json!({
        "id": 1, "type": "auth/long_lived_access_token", "client_name": "Zoram", "lifespan": 3650
    }).to_string())).await?;
    let reply = next_json(&mut socket).await?;
    reply["result"].as_str().map(str::to_owned)
        .ok_or_else(|| anyhow!("Home Assistant would not create an access token: {}", reply["error"]["message"].as_str().unwrap_or("unknown error")))
}

/// GitHub's device flow: the user enters a short code on github.com. Returns an access token.
pub async fn github(client_id: &str, show_code: impl FnOnce(String, String)) -> Result<String> {
    let http = reqwest::Client::new();
    let start: Value = http
        .post("https://github.com/login/device/code")
        .header("Accept", "application/json")
        .form(&[("client_id", client_id), ("scope", GITHUB_SCOPES)])
        .send().await?
        .error_for_status()?
        .json().await?;
    let (Some(device), Some(user_code), Some(uri)) =
        (start["device_code"].as_str(), start["user_code"].as_str(), start["verification_uri"].as_str())
    else {
        bail!("GitHub did not start the sign-in: {}", start["error_description"].as_str().unwrap_or("unexpected response"));
    };
    show_code(uri.to_owned(), user_code.to_owned());
    let mut interval = start["interval"].as_u64().unwrap_or(5).max(1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(start["expires_in"].as_u64().unwrap_or(900));
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        let reply: Value = http
            .post("https://github.com/login/oauth/access_token")
            .header("Accept", "application/json")
            .form(&[
                ("client_id", client_id),
                ("device_code", device),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send().await?
            .json().await?;
        if let Some(token) = reply["access_token"].as_str() {
            return Ok(token.to_owned());
        }
        match reply["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += 5,
            Some("access_denied") => bail!("sign-in was denied"),
            Some("expired_token") => break,
            Some(other) => bail!("GitHub sign-in failed: {other}"),
            None => bail!("unexpected response from GitHub"),
        }
    }
    bail!("sign-in timed out")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_google_docs_without_accepting_lookalike_hosts() {
        assert!(is_google_mcp("https://docsmcp.googleapis.com/mcp/v1self"));
        assert!(!is_google_mcp("https://docsmcp.googleapis.com.example.com/mcp/v1self"));
    }

    #[test]
    fn normalizes_home_assistant_addresses() {
        assert_eq!(home_assistant_base("homeassistant.local:8123/"), "http://homeassistant.local:8123");
        assert_eq!(home_assistant_base(" https://ha.example.com "), "https://ha.example.com");
    }

    #[test]
    fn recognizes_the_github_mcp_server() {
        assert!(is_github_mcp("https://api.githubcopilot.com/mcp/"));
        assert!(!is_github_mcp("https://example.com/mcp"));
    }

    #[tokio::test]
    async fn callback_returns_the_query_and_ignores_other_paths() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move { wait_for_callback(listener, "xyz").await });
        let favicon = reqwest::get(format!("http://127.0.0.1:{port}/favicon.ico")).await.unwrap();
        assert_eq!(favicon.status().as_u16(), 404);
        let bad = reqwest::get(format!("http://127.0.0.1:{port}/callback?code=abc&state=wrong")).await.unwrap();
        assert_eq!(bad.status().as_u16(), 400);
        reqwest::get(format!("http://127.0.0.1:{port}/callback?code=abc&state=xyz")).await.unwrap();
        assert_eq!(task.await.unwrap().unwrap(), "code=abc&state=xyz");
    }

    #[tokio::test]
    async fn home_assistant_sign_in_uses_pkce_through_token_exchange() {
        use tokio_tungstenite::tungstenite::Message;

        async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
            let mut bytes = Vec::new();
            loop {
                let mut chunk = [0; 1024];
                let n = socket.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length = headers.lines().find_map(|line| line.strip_prefix("content-length: "))
                        .map(|s| s.parse::<usize>().unwrap()).unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        return String::from_utf8(bytes).unwrap();
                    }
                }
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut probe, _) = listener.accept().await.unwrap();
            assert!(read_request(&mut probe).await.starts_with("GET /api/ "));
            probe.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            let (mut exchange, _) = listener.accept().await.unwrap();
            let request = read_request(&mut exchange).await;
            assert!(request.starts_with("POST /auth/token "));
            let body = r#"{"access_token":"short-lived"}"#;
            exchange.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            ws.send(Message::text(r#"{"type":"auth_required"}"#)).await.unwrap();
            let auth: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(auth["access_token"], "short-lived");
            ws.send(Message::text(r#"{"type":"auth_ok"}"#)).await.unwrap();
            let command: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(command["type"], "auth/long_lived_access_token");
            ws.send(Message::text(r#"{"id":1,"success":true,"result":"long-lived"}"#)).await.unwrap();
            request.split_once("\r\n\r\n").unwrap().1.to_owned()
        });
        let (url_tx, url_rx) = tokio::sync::oneshot::channel();
        let login = tokio::spawn(async move { home_assistant(&base, |url| { url_tx.send(url).unwrap(); }).await });
        let url = reqwest::Url::parse(&url_rx.await.unwrap()).unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["code_challenge_method"], "S256");
        let mut callback = reqwest::Url::parse(&params["redirect_uri"]).unwrap();
        callback.query_pairs_mut().append_pair("code", "test-code").append_pair("state", &params["state"]);
        assert!(reqwest::get(callback).await.unwrap().status().is_success());
        assert_eq!(login.await.unwrap().unwrap(), "long-lived");
        let body = server.await.unwrap();
        let form: std::collections::HashMap<_, _> = reqwest::Url::parse(&format!("http://localhost/?{body}"))
            .unwrap().query_pairs().into_owned().collect();
        assert_eq!(form["code"], "test-code");
        let verifier = oauth2::PkceCodeVerifier::new(form["code_verifier"].clone());
        assert_eq!(oauth2::PkceCodeChallenge::from_code_verifier_sha256(&verifier).as_str(), params["code_challenge"]);
    }
}
