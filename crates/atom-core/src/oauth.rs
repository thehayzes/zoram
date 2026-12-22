//! OAuth for remote MCP servers.
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore,
    OAuthClientConfig, OAuthState, StoredCredentials,
};
use serde::{Deserialize, Serialize};
#[cfg(any(test, target_os = "android"))]
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

pub(crate) fn ensure_tls_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

#[derive(Clone)]
#[cfg(any(test, target_os = "android"))]
struct FileStore {
    path: PathBuf,
    url: String,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
}

#[cfg(not(target_os = "android"))]
#[derive(Clone)]
struct KeyringStore {
    entry: Arc<keyring::Entry>,
    url: String,
    legacy_path: PathBuf,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Clone)]
enum CredentialStoreImpl {
    #[cfg(any(test, target_os = "android"))]
    File(FileStore),
    #[cfg(not(target_os = "android"))]
    Keyring(KeyringStore),
}

impl CredentialStoreImpl {
    fn url(&self) -> &str {
        match self {
            #[cfg(any(test, target_os = "android"))]
            Self::File(store) => &store.url,
            #[cfg(not(target_os = "android"))]
            Self::Keyring(store) => &store.url,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    url: String,
    credentials: StoredCredentials,
}

fn lock_for(id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<std::collections::HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(Default::default).lock().unwrap().entry(id).or_default().clone()
}

fn credential_path(id: Uuid) -> Result<PathBuf> {
    let path = crate::integrations::path().context("no config directory available")?;
    Ok(path.parent().context("invalid config directory")?.join("oauth").join(format!("{id}.json")))
}

#[cfg(any(test, target_os = "android"))]
impl FileStore {
    #[cfg(any(test, target_os = "android"))]
    fn new(id: Uuid, url: &str) -> Result<Self> {
        Ok(Self { path: credential_path(id)?, url: url.into(), refresh_lock: lock_for(id) })
    }

    fn save_file(&self, credentials: StoredCredentials) -> Result<()> {
        let dir = self.path.parent().context("invalid credentials path")?;
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let tmp = dir.join(format!("{}.tmp", Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        let result = (|| -> Result<()> {
            let data = serde_json::to_vec(&Saved { url: self.url.clone(), credentials })?;
            #[cfg(target_os = "android")]
            let data = {
                let encrypted = crate::android::encrypt(&self.encryption_context()?, &data)?;
                let mut wrapped = b"ZORAMENC1".to_vec();
                wrapped.extend(encrypted);
                wrapped
            };
            file.write_all(&data)?;
            file.flush()?;
            drop(file);
            std::fs::rename(&tmp, &self.path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    #[cfg(target_os = "android")]
    fn encryption_context(&self) -> Result<String> {
        let name = self.path.file_name().and_then(|name| name.to_str())
            .context("invalid OAuth credential filename")?;
        Ok(format!("oauth:{name}"))
    }
}

#[async_trait]
#[cfg(any(test, target_os = "android"))]
impl CredentialStore for FileStore {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AuthError::CredentialStoreError(error.to_string())),
        };
        #[cfg(target_os = "android")]
        let (data, legacy) = if let Some(encrypted) = data.strip_prefix(b"ZORAMENC1") {
            let context = self.encryption_context().map_err(|e| AuthError::CredentialStoreError(e.to_string()))?;
            (crate::android::decrypt(&context, encrypted)
                .map_err(|e| AuthError::CredentialStoreError(e.to_string()))?, false)
        } else {
            (data, true)
        };
        let saved: Saved = serde_json::from_slice(&data).map_err(|e| AuthError::CredentialStoreError(e.to_string()))?;
        if saved.url != self.url {
            return Ok(None);
        }
        #[cfg(target_os = "android")]
        if legacy {
            self.save_file(saved.credentials.clone()).map_err(|e| AuthError::CredentialStoreError(e.to_string()))?;
        }
        Ok(Some(saved.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> std::result::Result<(), AuthError> {
        self.save_file(credentials).map_err(|e| AuthError::CredentialStoreError(e.to_string()))
    }

    async fn clear(&self) -> std::result::Result<(), AuthError> {
        if self.load().await?.is_some() {
            remove_file(&self.path).map_err(|e| AuthError::CredentialStoreError(e.to_string()))?;
        }
        Ok(())
    }

    async fn acquire_refresh_guard(&self) -> std::result::Result<Option<rmcp::transport::auth::CredentialRefreshGuard>, AuthError> {
        Ok(Some(rmcp::transport::auth::CredentialRefreshGuard::new(self.refresh_lock.clone().lock_owned().await)))
    }
}

#[cfg(not(target_os = "android"))]
impl KeyringStore {
    fn new(id: Uuid, url: &str) -> Result<Self> {
        let entry = keyring::Entry::new("com.thehayzes.zoram", &id.to_string())
            .map_err(|error| anyhow!("could not open OS credential store: {error}"))?;
        Ok(Self {
            entry: Arc::new(entry),
            url: url.into(),
            legacy_path: credential_path(id)?,
            refresh_lock: lock_for(id),
        })
    }

    fn saved(&self) -> std::result::Result<Option<Saved>, AuthError> {
        match self.entry.get_password() {
            Ok(password) => serde_json::from_str(&password)
                .map(Some)
                .map_err(|error| AuthError::CredentialStoreError(error.to_string())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(AuthError::CredentialStoreError(error.to_string())),
        }
    }

    fn read_legacy_saved(path: &std::path::Path, url: &str) -> std::result::Result<Option<Saved>, AuthError> {
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AuthError::CredentialStoreError(error.to_string())),
        };
        let saved: Saved = serde_json::from_slice(&data)
            .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?;
        Ok((saved.url == url).then_some(saved))
    }

    fn remove_matching_legacy(&self) -> std::result::Result<(), AuthError> {
        if Self::read_legacy_saved(&self.legacy_path, &self.url)?.is_some() {
            remove_file(&self.legacy_path).map_err(|error| AuthError::CredentialStoreError(error.to_string()))?;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
#[async_trait]
impl CredentialStore for KeyringStore {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        if let Some(saved) = self.saved()?.filter(|saved| saved.url == self.url) {
            self.remove_matching_legacy()?;
            return Ok(Some(saved.credentials));
        }
        let Some(saved) = KeyringStore::read_legacy_saved(&self.legacy_path, &self.url)? else {
            return Ok(None);
        };

        self.save(saved.credentials.clone()).await?;
        if let Err(error) = remove_file(&self.legacy_path) {
            return Err(AuthError::CredentialStoreError(error.to_string()));
        }
        Ok(Some(saved.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> std::result::Result<(), AuthError> {
        let password = serde_json::to_string(&Saved { url: self.url.clone(), credentials })
            .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?;
        self.entry.set_password(&password).map_err(|error| AuthError::CredentialStoreError(error.to_string()))
    }

    async fn clear(&self) -> std::result::Result<(), AuthError> {
        self.remove_matching_legacy()?;
        if self.saved()?.is_some_and(|saved| saved.url == self.url) {
            match self.entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(error) => return Err(AuthError::CredentialStoreError(error.to_string())),
            }
        }
        Ok(())
    }

    async fn acquire_refresh_guard(&self) -> std::result::Result<Option<rmcp::transport::auth::CredentialRefreshGuard>, AuthError> {
        Ok(Some(rmcp::transport::auth::CredentialRefreshGuard::new(self.refresh_lock.clone().lock_owned().await)))
    }
}

#[async_trait]
impl CredentialStore for CredentialStoreImpl {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        match self {
            #[cfg(any(test, target_os = "android"))]
            Self::File(store) => store.load().await,
            #[cfg(not(target_os = "android"))]
            Self::Keyring(store) => store.load().await,
        }
    }

    async fn save(&self, credentials: StoredCredentials) -> std::result::Result<(), AuthError> {
        match self {
            #[cfg(any(test, target_os = "android"))]
            Self::File(store) => store.save(credentials).await,
            #[cfg(not(target_os = "android"))]
            Self::Keyring(store) => store.save(credentials).await,
        }
    }

    async fn clear(&self) -> std::result::Result<(), AuthError> {
        match self {
            #[cfg(any(test, target_os = "android"))]
            Self::File(store) => store.clear().await,
            #[cfg(not(target_os = "android"))]
            Self::Keyring(store) => store.clear().await,
        }
    }

    async fn acquire_refresh_guard(&self) -> std::result::Result<Option<rmcp::transport::auth::CredentialRefreshGuard>, AuthError> {
        match self {
            #[cfg(any(test, target_os = "android"))]
            Self::File(store) => store.acquire_refresh_guard().await,
            #[cfg(not(target_os = "android"))]
            Self::Keyring(store) => store.acquire_refresh_guard().await,
        }
    }
}

fn credential_store(id: Uuid, url: &str) -> Result<CredentialStoreImpl> {
    #[cfg(not(target_os = "android"))]
    {
        Ok(CredentialStoreImpl::Keyring(KeyringStore::new(id, url)?))
    }
    #[cfg(target_os = "android")]
    {
        Ok(CredentialStoreImpl::File(FileStore::new(id, url)?))
    }
}

fn remove_file(path: &std::path::Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn remove(id: Uuid) -> Result<()> {
    #[cfg(not(target_os = "android"))]
    {
        let entry = keyring::Entry::new("com.thehayzes.zoram", &id.to_string())
            .map_err(|error| anyhow!("could not open OS credential store: {error}"))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(error) => return Err(anyhow!("could not delete OS credential: {error}")),
        }
    }
    remove_file(&credential_path(id)?)
}

pub(crate) fn validate_url(url: &str) -> Result<()> {
    let url = reqwest::Url::parse(url).context("invalid MCP URL")?;
    if url.scheme() != "https" || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        bail!("OAuth requires an HTTPS MCP URL without embedded credentials");
    }
    Ok(())
}

pub async fn client(id: Uuid, url: &str, client_secret: &str) -> Result<AuthClient<reqwest_mcp::Client>> {
    ensure_tls_provider();
    validate_url(url)?;
    let manager = AuthorizationManager::new(url).await?;
    let manager = restore_manager(credential_store(id, url)?, client_secret, manager).await?;
    Ok(AuthClient::new(reqwest_mcp::Client::new(), manager))
}

async fn restore_manager(store: CredentialStoreImpl, client_secret: &str, mut manager: AuthorizationManager) -> Result<AuthorizationManager> {
    let url = store.url().to_owned();
    let saved = store.load().await?;
    manager.set_credential_store(store);
    if !manager.initialize_from_store().await? {
        bail!("Sign in to this integration in Settings.");
    }
    if !client_secret.is_empty() {
        let client_id = saved.context("OAuth client credentials are missing")?.client_id;
        manager.configure_client(OAuthClientConfig::new(client_id, url).with_client_secret(client_secret))?;
    }
    Ok(manager)
}

pub async fn authorize(
    id: Uuid,
    url: &str,
    client_id: &str,
    client_secret: &str,
    scopes: &[String],
    callback_port: Option<u16>,
    challenge: Option<&str>,
    show_url: impl FnOnce(String),
) -> Result<()> {
    ensure_tls_provider();
    validate_url(url)?;
    let manager = AuthorizationManager::new(url).await?;
    authorize_with_manager(credential_store(id, url)?, client_id, client_secret, scopes, callback_port, challenge, manager, show_url).await
}

async fn authorize_with_manager(
    store: CredentialStoreImpl,
    client_id: &str,
    client_secret: &str,
    scopes: &[String],
    callback_port: Option<u16>,
    challenge: Option<&str>,
    mut manager: AuthorizationManager,
    show_url: impl FnOnce(String),
) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", callback_port.unwrap_or(0))).await
        .context("could not start sign-in callback; check whether the callback port is already in use")?;
    let host = if callback_port.is_some() { "localhost" } else { "127.0.0.1" };
    let redirect = format!("http://{host}:{}/callback", listener.local_addr()?.port());
    let google = crate::login::is_google_mcp(store.url());
    manager.set_credential_store(store);
    let mut state = OAuthState::Unauthorized(manager);
    let mut request = AuthorizationRequest::new(&redirect).with_client_name("Zoram");
    if let Some(challenge) = challenge {
        request = request.with_challenge(challenge);
    }
    if !client_id.trim().is_empty() {
        request = request.with_preregistered_client(client_id.trim());
    }
    if !client_secret.is_empty() {
        request = request.with_client_secret(client_secret);
    }
    if !scopes.is_empty() {
        request = request.with_scopes(scopes.to_vec());
    }
    state.start_authorization(request).await?;
    let auth_url = state.get_authorization_url().await?;
    let auth_url = authorization_url(&auth_url, google)?;
    let states: Vec<_> = auth_url.query_pairs().filter_map(|(key, value)| (key == "state").then(|| value.into_owned())).collect();
    let [expected_state] = states.as_slice() else {
        bail!("authorization URL did not contain exactly one state parameter");
    };
    show_url(auth_url.into());
    tokio::time::timeout(std::time::Duration::from_secs(300), async {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let mut buffer = Vec::new();
            let read = async {
                while buffer.len() < 8192 && !buffer.contains(&b'\n') {
                    let mut chunk = [0; 1024];
                    let n = socket.read(&mut chunk).await?;
                    if n == 0 { break; }
                    buffer.extend_from_slice(&chunk[..n]);
                }
                std::io::Result::Ok(())
            };
            if !matches!(tokio::time::timeout(std::time::Duration::from_secs(5), read).await, Ok(Ok(()))) {
                continue;
            }
            let first_line = std::str::from_utf8(&buffer).unwrap_or("").lines().next().unwrap_or("");
            let path = first_line.strip_prefix("GET ").and_then(|s| s.split_once(' ')).map(|(p, _)| p);
            let Some(path) = path.filter(|p| p.starts_with("/callback?")) else {
                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            };
            let callback = format!("http://127.0.0.1:{}{path}", listener.local_addr()?.port());
            let callback_url = reqwest::Url::parse(&callback)?;
            let states: Vec<_> = callback_url.query_pairs().filter_map(|(key, value)| (key == "state").then(|| value.into_owned())).collect();
            if states.len() != 1 || states.first() != Some(expected_state) {
                let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                continue;
            }
            let result = state.handle_callback_url(&callback).await.map_err(|e| anyhow!("sign-in failed: {e}"));
            let (status, body) = if result.is_ok() {
                ("200 OK", "Sign-in completed. You can close this tab.")
            } else {
                ("400 Bad Request", "Sign-in failed. Return to Zoram for details.")
            };
            let response = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = socket.write_all(response.as_bytes()).await;
            return result;
        }
    }).await.context("sign-in timed out")?
}

fn authorization_url(url: &str, google: bool) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(url)?;
    if google && url.host_str() == Some("accounts.google.com") {
        url.query_pairs_mut().append_pair("access_type", "offline").append_pair("prompt", "consent");
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    #[test]
    fn google_docs_requests_offline_access_only_from_google() {
        let google = crate::login::is_google_mcp("https://docsmcp.googleapis.com/mcp/v1self");
        let url = authorization_url("https://accounts.google.com/o/oauth2/v2/auth?client_id=test", google).unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs.get("access_type").map(String::as_str), Some("offline"));
        assert_eq!(pairs.get("prompt").map(String::as_str), Some("consent"));
        let other = authorization_url("https://example.com/authorize", google).unwrap();
        assert!(other.query().is_none());
    }

    async fn fake_server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server_base = base.clone();
        let exchanges = Arc::new(AtomicUsize::new(0));
        let count = exchanges.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let base = server_base.clone();
                let count = count.clone();
                tokio::spawn(async move {
                    let mut data = Vec::new();
                    loop {
                        let mut chunk = [0; 4096];
                        let n = socket.read(&mut chunk).await.unwrap();
                        if n == 0 { return; }
                        data.extend_from_slice(&chunk[..n]);
                        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&data[..end]);
                            let len = headers.lines().find_map(|line| {
                                line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())
                            }).unwrap_or(0);
                            if data.len() >= end + 4 + len { break; }
                        }
                    }
                    let text = String::from_utf8_lossy(&data);
                    let first = text.lines().next().unwrap();
                    let (status, body) = if first.contains("/.well-known/oauth-protected-resource") || first.starts_with("GET /custom-metadata ") {
                        ("200 OK", serde_json::json!({"resource":format!("{base}/mcp"),"authorization_servers":[base],"scopes_supported":["mcp", "from-challenge"]}).to_string())
                    } else if first.contains("/.well-known/oauth-authorization-server") {
                        ("200 OK", serde_json::json!({
                            "issuer":base,
                            "authorization_endpoint":format!("{base}/authorize"),
                            "token_endpoint":format!("{base}/token"),
                            "registration_endpoint":format!("{base}/register"),
                            "response_types_supported":["code"],
                            "grant_types_supported":["authorization_code","refresh_token"],
                            "token_endpoint_auth_methods_supported":["none","client_secret_post"],
                            "code_challenge_methods_supported":["S256"]
                        }).to_string())
                    } else if first.starts_with("POST /register ") {
                        let registration: serde_json::Value = serde_json::from_str(text.split_once("\r\n\r\n").unwrap().1).unwrap();
                        ("201 Created", serde_json::json!({
                            "client_id": "test-client",
                            "token_endpoint_auth_method": "none",
                            "redirect_uris": registration["redirect_uris"]
                        }).to_string())
                    } else if first.starts_with("POST /token ") {
                        count.fetch_add(1, Ordering::SeqCst);
                        if text.contains("client_id=pre-client") && !text.contains("client_secret=test-secret") {
                            ("401 Unauthorized", r#"{"error":"invalid_client"}"#.into())
                        } else {
                            ("200 OK", r#"{"access_token":"access","token_type":"Bearer","refresh_token":"refresh","expires_in":3600}"#.into())
                        }
                    } else if first.starts_with("POST /mcp ") && text.to_ascii_lowercase().contains("authorization: bearer access") {
                        let request: serde_json::Value = serde_json::from_str(text.split_once("\r\n\r\n").unwrap().1).unwrap();
                        match request["method"].as_str() {
                            Some("initialize") => ("200 OK", serde_json::json!({
                                "jsonrpc": "2.0", "id": request["id"],
                                "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "fake", "version": "1"}}
                            }).to_string()),
                            Some("tools/list") => ("200 OK", serde_json::json!({
                                "jsonrpc": "2.0", "id": request["id"],
                                "result": {"tools": [{"name": "test_tool", "inputSchema": {"type": "object"}}]}
                            }).to_string()),
                            _ => ("202 Accepted", String::new()),
                        }
                    } else {
                        ("404 Not Found", "{}".into())
                    };
                    let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (base, exchanges, task)
    }

    fn test_store(url: &str) -> FileStore {
        FileStore {
            path: std::env::temp_dir().join(format!("atom-oauth-test-{}", Uuid::new_v4())).join("credentials.json"),
            url: url.into(),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    #[tokio::test]
    async fn authorization_persists_credentials_and_rejects_bad_state() {
        ensure_tls_provider();
        let (base, exchanges, server) = fake_server().await;
        let url = format!("{base}/mcp");
        let store = test_store(&url);
        {
            let manager = AuthorizationManager::new_allowing_private_addresses(&url).await.unwrap();
            let (send, receive) = oneshot::channel();
            let login_store = store.clone();
            let challenge = format!("Bearer resource_metadata=\"{base}/custom-metadata\", scope=\"from-challenge\"");
            let task = tokio::spawn(async move {
                authorize_with_manager(CredentialStoreImpl::File(login_store), "", "", &[], None, Some(&challenge), manager, |url| { let _ = send.send(url); }).await
            });
            let auth_url = match tokio::time::timeout(std::time::Duration::from_secs(10), receive).await.unwrap() {
                Ok(url) => url,
                Err(_) => panic!("could not start authorization: {:#}", task.await.unwrap().unwrap_err()),
            };
            let parsed = reqwest::Url::parse(&auth_url).unwrap();
            let pairs: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
            assert_eq!(pairs.get("code_challenge_method").map(String::as_str), Some("S256"));
            assert!(pairs["scope"].split_whitespace().any(|scope| scope == "from-challenge"));
            let mut callback = reqwest::Url::parse(&pairs["redirect_uri"]).unwrap();
            callback.query_pairs_mut().append_pair("code", "test-code").append_pair("state", "wrong-state");
            assert_eq!(reqwest::get(callback.clone()).await.unwrap().status(), reqwest::StatusCode::BAD_REQUEST);
            assert_eq!(exchanges.load(Ordering::SeqCst), 0);
            callback.set_query(None);
            callback.query_pairs_mut().append_pair("code", "test-code").append_pair("state", &pairs["state"]);
            assert!(reqwest::get(callback).await.unwrap().status().is_success());
            task.await.unwrap().unwrap();
            assert_eq!(exchanges.load(Ordering::SeqCst), 1);
        }

        let mut saved = store.load().await.unwrap().unwrap();
        assert!(saved.token_response.is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&store.path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let other = FileStore { url: "https://different.example/mcp".into(), ..store.clone() };
        assert!(other.load().await.unwrap().is_none());
        other.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_some());
        saved.token_received_at = Some(1);
        store.save(saved).await.unwrap();
        let mut manager = AuthorizationManager::new_allowing_private_addresses(&url).await.unwrap();
        manager.set_credential_store(store.clone());
        assert!(manager.initialize_from_store().await.unwrap());
        use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
        use rmcp::transport::StreamableHttpClientTransport;
        use rmcp::ServiceExt;
        let transport = StreamableHttpClientTransport::with_client(
            AuthClient::new(reqwest_mcp::Client::new(), manager),
            StreamableHttpClientTransportConfig::with_uri(url.clone()),
        );
        let service = ().serve(transport).await.unwrap();
        let tools = service.list_all_tools().await.unwrap();
        assert_eq!(tools[0].name, "test_tool");
        assert_eq!(exchanges.load(Ordering::SeqCst), 2, "expired access token should refresh");
        remove_file(&store.path).unwrap();
        std::fs::remove_dir(store.path.parent().unwrap()).unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn confidential_client_uses_fixed_callback_and_refreshes() {
        ensure_tls_provider();
        let (base, exchanges, server) = fake_server().await;
        let url = format!("{base}/mcp");
        let store = test_store(&url);
        let reserved = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = reserved.local_addr().unwrap().port();
        let manager = AuthorizationManager::new_allowing_private_addresses(&url).await.unwrap();
        let occupied = authorize_with_manager(CredentialStoreImpl::File(store.clone()), "pre-client", "test-secret", &[], Some(port), None, manager, |_| {}).await;
        assert!(format!("{:#}", occupied.unwrap_err()).contains("callback port"));
        drop(reserved);
        let manager = AuthorizationManager::new_allowing_private_addresses(&url).await.unwrap();
        let (send, receive) = oneshot::channel();
        let login_store = store.clone();
        let task = tokio::spawn(async move {
            authorize_with_manager(CredentialStoreImpl::File(login_store), "pre-client", "test-secret", &["specific-scope".into()], Some(port), None, manager, |url| { let _ = send.send(url); }).await
        });
        let auth_url = receive.await.unwrap();
        let parsed = reqwest::Url::parse(&auth_url).unwrap();
        let pairs: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(pairs["redirect_uri"], format!("http://localhost:{port}/callback"));
        assert_eq!(pairs["scope"], "specific-scope");
        let mut callback = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/callback")).unwrap();
        callback.query_pairs_mut().append_pair("code", "test-code").append_pair("state", &pairs["state"]);
        assert!(reqwest::get(callback).await.unwrap().status().is_success());
        task.await.unwrap().unwrap();
        let mut saved = store.load().await.unwrap().unwrap();
        saved.token_received_at = Some(1);
        store.save(saved).await.unwrap();
        let manager = AuthorizationManager::new_allowing_private_addresses(&url).await.unwrap();
        let manager = restore_manager(CredentialStoreImpl::File(store.clone()), "test-secret", manager).await.unwrap();
        use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
        use rmcp::transport::StreamableHttpClientTransport;
        use rmcp::ServiceExt;
        let transport = StreamableHttpClientTransport::with_client(
            AuthClient::new(reqwest_mcp::Client::new(), manager),
            StreamableHttpClientTransportConfig::with_uri(url),
        );
        let service = ().serve(transport).await.unwrap();
        assert_eq!(service.list_all_tools().await.unwrap()[0].name, "test_tool");
        assert_eq!(exchanges.load(Ordering::SeqCst), 2);
        remove_file(&store.path).unwrap();
        std::fs::remove_dir(store.path.parent().unwrap()).unwrap();
        server.abort();
    }

    #[test]
    fn rejects_insecure_oauth_urls() {
        assert!(validate_url("http://example.com/mcp").is_err());
        assert!(validate_url("https://user:pass@example.com/mcp").is_err());
        assert!(validate_url("https://example.com/mcp").is_ok());
    }

    #[cfg(target_os = "android")]
    #[tokio::test]
    async fn android_oauth_migrates_matching_legacy_credentials_and_rejects_tampering() {
        #[derive(Default)]
        struct TestStorage(Mutex<std::collections::HashMap<String, (String, Vec<u8>)>>);
        impl crate::android::SecureStorage for TestStorage {
            fn encrypt(&self, context: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
                let id = Uuid::new_v4().to_string();
                self.0.lock().unwrap().insert(id.clone(), (context.into(), plaintext.into()));
                Ok(id.into_bytes())
            }

            fn decrypt(&self, context: &str, ciphertext: &[u8]) -> Result<Vec<u8>> {
                let id = std::str::from_utf8(ciphertext)?;
                let entries = self.0.lock().unwrap();
                let (stored_context, plaintext) = entries.get(id).context("unknown ciphertext")?;
                anyhow::ensure!(stored_context == context, "wrong encryption context");
                Ok(plaintext.clone())
            }
        }

        crate::android::set_secure_storage(Box::new(TestStorage::default()));
        let store = test_store("https://example.com/mcp");
        std::fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let credentials: StoredCredentials = serde_json::from_value(serde_json::json!({
            "client_id": "legacy-client",
            "token_response": null,
            "granted_scopes": [],
            "token_received_at": null,
            "issuer": null
        })).unwrap();
        let legacy = serde_json::to_vec(&Saved { url: store.url.clone(), credentials }).unwrap();
        std::fs::write(&store.path, &legacy).unwrap();
        let other = FileStore { url: "https://other.example/mcp".into(), ..store.clone() };
        assert!(other.load().await.unwrap().is_none());
        assert_eq!(std::fs::read(&store.path).unwrap(), legacy);
        assert!(store.load().await.unwrap().is_some());
        let encrypted = std::fs::read(&store.path).unwrap();
        assert!(encrypted.starts_with(b"ZORAMENC1"));
        assert!(!String::from_utf8_lossy(&encrypted).contains("legacy-client"));
        assert!(store.load().await.unwrap().is_some());
        std::fs::write(&store.path, b"ZORAMENC1tampered").unwrap();
        assert!(store.load().await.is_err());
        std::fs::remove_file(&store.path).unwrap();
        std::fs::remove_dir(store.path.parent().unwrap()).unwrap();
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn legacy_credential_file_is_migrated_only_for_matching_url() {
        let path = std::env::temp_dir().join(format!("atom-oauth-legacy-{}.json", Uuid::new_v4()));
        let credentials: StoredCredentials = serde_json::from_value(serde_json::json!({
            "client_id": "legacy-client",
            "token_response": null,
            "granted_scopes": [],
            "token_received_at": null,
            "issuer": null
        })).unwrap();
        std::fs::write(&path, serde_json::to_vec(&Saved {
            url: "https://example.com/mcp".into(),
            credentials,
        }).unwrap()).unwrap();

        assert!(KeyringStore::read_legacy_saved(&path, "https://example.com/mcp").unwrap().is_some());
        assert!(KeyringStore::read_legacy_saved(&path, "https://different.example/mcp").unwrap().is_none());
        let _ = std::fs::remove_file(path);
    }

    #[cfg(not(target_os = "android"))]
    #[tokio::test]
    async fn keyring_migration_and_clear_do_not_restore_legacy_credentials() {
        let path = std::env::temp_dir().join(format!("atom-oauth-migration-{}.json", Uuid::new_v4()));
        let url = "https://example.com/mcp";
        let credentials: StoredCredentials = serde_json::from_value(serde_json::json!({
            "client_id": "legacy-client",
            "token_response": null,
            "granted_scopes": [],
            "token_received_at": null,
            "issuer": null
        })).unwrap();
        let saved = serde_json::to_vec(&Saved { url: url.into(), credentials }).unwrap();
        std::fs::write(&path, &saved).unwrap();
        let entry = keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        let store = KeyringStore {
            entry: Arc::new(entry),
            url: url.into(),
            legacy_path: path.clone(),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        assert!(store.load().await.unwrap().is_some());
        assert!(!path.exists());
        std::fs::write(&path, &saved).unwrap();
        let other = KeyringStore { url: "https://other.example/mcp".into(), ..store.clone() };
        other.clear().await.unwrap();
        assert!(path.exists());
        assert!(store.saved().unwrap().is_some());
        store.clear().await.unwrap();
        assert!(!path.exists());
        assert!(store.load().await.unwrap().is_none());
    }
}
