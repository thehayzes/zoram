//! Connects integrations and exposes their tools to the model.

use crate::integrations::{Integration, IntegrationStatus, Kind, State};
use futures_util::future::join_all;
use futures_util::{FutureExt, TryFutureExt};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

#[cfg(not(target_os = "android"))]
mod computer;
mod home_assistant;
mod notes;

#[cfg(not(target_os = "android"))]
use computer::Computer;
use home_assistant::HomeAssistant;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESULT_CHARS: usize = 8_000;
const MAX_TOOL_NAME: usize = 64;

#[derive(Clone, Default)]
struct McpHandler {
    tool_changes: Option<Arc<tokio::sync::Notify>>,
}

impl rmcp::ClientHandler for McpHandler {
    async fn on_tool_list_changed(&self, _context: rmcp::service::NotificationContext<RoleClient>) {
        if let Some(changes) = &self.tool_changes {
            changes.notify_one();
        }
    }
}

type McpService = RunningService<RoleClient, McpHandler>;
type McpClient = Arc<McpConnection>;

enum ConnectError {
    AuthenticationRequired(String),
    Message(String),
}

impl From<String> for ConnectError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for ConnectError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

struct McpConnection {
    service: McpService,
    subscription: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for McpConnection {
    fn drop(&mut self) {
        if let Some(task) = self.subscription.take() {
            task.abort();
        }
    }
}

impl McpConnection {
    async fn new(service: McpService, changes: Option<Arc<tokio::sync::Notify>>) -> Result<Self, String> {
        use rmcp::model::{ProtocolVersion, ServerNotification, SubscriptionFilter};
        let subscribe = service.peer_info().is_some_and(|info| {
            info.protocol_version >= ProtocolVersion::V_2026_07_28
                && info.capabilities.tools.as_ref().is_some_and(|tools| tools.list_changed == Some(true))
        });
        let subscription = if let Some(changes) = changes.filter(|_| subscribe) {
            let mut subscription = service.listen(SubscriptionFilter::builder().tools_list_changed().build())
                .await.map_err(|error| format!("could not subscribe to MCP tool changes: {error}"))?;
            if subscription.acknowledged().tools_list_changed != Some(true) {
                return Err("MCP server did not accept tool change notifications".into());
            }
            Some(tokio::spawn(async move {
                loop {
                    match subscription.next().await {
                        Ok(Some(ServerNotification::ToolListChangedNotification(_))) => changes.notify_one(),
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            tracing::warn!("MCP tool change subscription ended");
                            changes.notify_one();
                            break;
                        }
                        Err(_) => {
                            tracing::warn!("MCP tool change subscription failed; reconnecting");
                            changes.notify_one();
                            break;
                        }
                    }
                }
            }))
        } else {
            None
        };
        Ok(Self { service, subscription })
    }
}

/// What a tool returned: text for the model, plus any base64 PNG images
/// (screenshots) it should be shown.
#[derive(Debug, Default)]
pub struct Output {
    pub text: String,
    pub images: Vec<String>,
}

impl Output {
    fn text(text: impl Into<String>) -> Self {
        Self { text: text.into(), images: Vec::new() }
    }
}

struct ToolDef {
    name: String,
    description: String,
    schema: Value,
}

enum Backend {
    Mcp { client: McpClient, secrets: Vec<String>, destructive: HashSet<String> },
    Browser { client: McpClient, output_dir: std::path::PathBuf },
    HomeAssistant(HomeAssistant),
    #[cfg(not(target_os = "android"))]
    Computer(Computer),
    Notes(crate::memory::Notes),
}

struct Route {
    backend: Arc<Backend>,
    tool: String,
    integration: String,
    /// The user must approve each call before it runs.
    ask: bool,
}

/// Every tool available to the model, with the connections that serve them.
#[derive(Default)]
pub struct Tools {
    specs: Vec<Value>,
    routes: HashMap<String, Route>,
}

impl Tools {
    /// Tool definitions in the OpenAI `tools` format.
    pub fn specs(&self) -> Vec<Value> {
        self.specs.clone()
    }

    /// Selects a small lexical shortlist for a spoken request.
    pub fn voice_specs(&self, transcript: &str) -> Vec<Value> {
        let query = voice_terms(transcript);
        let mut matches: Vec<_> = self.specs.iter().enumerate().filter_map(|(index, spec)| {
            let function = &spec["function"];
            let name = function["name"].as_str().unwrap_or_default();
            let description = function["description"].as_str().unwrap_or_default();
            let terms = voice_terms(&format!("{name} {description}"));
            let score = query.intersection(&terms).count();
            (score > 0).then_some((index, score, spec))
        }).collect();
        matches.sort_by_key(|(index, score, _)| (std::cmp::Reverse(*score), *index));
        matches.into_iter().take(8).map(|(_, _, spec)| spec.clone()).collect()
    }

    pub fn display_name(&self, exposed: &str) -> String {
        self.routes.get(exposed).map_or_else(|| exposed.to_owned(), |r| r.tool.clone())
    }

    /// If this call needs the user's permission, a description of what it would do.
    pub fn approval_prompt(&self, exposed: &str, arguments: &str) -> Option<String> {
        let route = self.routes.get(exposed).filter(|r| r.ask)?;
        match route.backend.as_ref() {
            #[cfg(not(target_os = "android"))]
            Backend::Computer(_) if Computer::needs_approval(&route.tool) => {
                let args = serde_json::from_str(arguments).unwrap_or(Value::Null);
                Some(Computer::describe(&route.tool, &args))
            }
            Backend::Browser { .. } => Some(format!("Browser action: {}\nArguments: {}", route.tool, arguments)),
            Backend::Mcp { secrets, .. } => Some(redact(
                format!("MCP action on {}: {}\nArguments: {}", route.integration, route.tool, arguments),
                secrets,
            )),
            _ => None,
        }
    }

    /// Runs a tool. Failures are returned as text so the model can react to them.
    pub async fn call(&self, exposed: &str, arguments: &str) -> Output {
        let Some(route) = self.routes.get(exposed) else {
            return Output::text(format!("Error: unknown tool `{exposed}`"));
        };
        let arguments = match serde_json::from_str::<Value>(arguments) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Null) => Default::default(),
            _ => return Output::text("Error: tool arguments were not a valid JSON object"),
        };

        let (limit, run) = match route.backend.as_ref() {
            Backend::HomeAssistant(ha) => (CALL_TIMEOUT, ha.call(&route.tool, arguments).map_ok(Output::text).boxed()),
            Backend::Mcp { client, secrets, .. } => {
                (CALL_TIMEOUT, call_mcp(client, &route.tool, arguments)
                    .map(move |result| result.map(|text| Output::text(redact(text, secrets)))
                        .map_err(|error| redact(error, secrets))).boxed())
            }
            Backend::Browser { client, output_dir } => {
                (CALL_TIMEOUT, call_browser(client, output_dir, &route.tool, arguments).map_ok(Output::text).boxed())
            }
            #[cfg(not(target_os = "android"))]
            Backend::Computer(computer) => (computer::CALL_TIMEOUT, computer.call(&route.tool, arguments).boxed()),
            Backend::Notes(n) => (CALL_TIMEOUT, std::future::ready(notes::call(n, &route.tool, &arguments).map(Output::text)).boxed()),
        };
        match tokio::time::timeout(limit, run).await {
            Ok(Ok(mut output)) => {
                output.text = truncate(output.text, MAX_RESULT_CHARS);
                output
            }
            Ok(Err(error)) => Output::text(truncate(format!("Error: {error}"), MAX_RESULT_CHARS)),
            Err(_) => Output::text("Error: the tool timed out"),
        }
    }
}

fn voice_terms(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|term| {
            let mut word = term.to_ascii_lowercase();
            if word.len() > 3 && word.ends_with('s') { word.pop(); }
            if word.len() < 3 || matches!(word.as_str(),
                "the" | "and" | "for" | "you" | "can" | "please" | "what" |
                "with" | "that" | "this" | "from" | "your" | "have" | "using"
            ) {
                None
            } else {
                Some(word)
            }
        }).collect()
}

/// Connects every enabled integration at once. Failures are reported per
/// integration and never stop the others.
pub async fn connect(integrations: &[Integration]) -> (Tools, Vec<IntegrationStatus>) {
    let (tools, statuses, _) = connect_with_notes(integrations, crate::memory::Notes::default_dir(), McpHandler::default()).await;
    (tools, statuses)
}

pub(crate) async fn connect_with_changes(
    integrations: &[Integration],
    tool_changes: Arc<tokio::sync::Notify>,
) -> (Tools, Vec<IntegrationStatus>, HashMap<uuid::Uuid, String>) {
    connect_with_notes(integrations, crate::memory::Notes::default_dir(), McpHandler { tool_changes: Some(tool_changes) }).await
}

async fn connect_with_notes(integrations: &[Integration], notes_dir: Option<std::path::PathBuf>, handler: McpHandler) -> (Tools, Vec<IntegrationStatus>, HashMap<uuid::Uuid, String>) {
    crate::oauth::ensure_tls_provider();
    let attempts = join_all(integrations.iter().map(|integration| {
        let handler = handler.clone();
        async move {
            if !integration.enabled {
                return (State::Disabled, None, None);
            }
            let timeout = if matches!(integration.kind, Kind::Browser { .. }) { Duration::from_secs(120) } else { CONNECT_TIMEOUT };
            let secrets = private_secrets(integration);
            match tokio::time::timeout(timeout, connect_one(&integration.kind, integration.id, &secrets, handler, integration.can_discover_oauth())).await {
                Ok(Ok((backend, tools))) => (State::Connected { tools: tools.len() }, Some((backend, tools)), None),
                Ok(Err(ConnectError::AuthenticationRequired(challenge))) => (State::NeedsReconnect, None, Some(challenge)),
                Ok(Err(ConnectError::Message(error))) if matches!(integration.kind, Kind::McpOAuth { .. })
                    && (error.contains("Sign in") || error.contains("AuthorizationRequired") || error.contains("authorization required")) =>
                {
                    (State::NeedsReconnect, None, None)
                }
                Ok(Err(ConnectError::Message(error))) => (State::Failed(redact(error, &secrets)), None, None),
                Err(_) => (State::Failed("timed out while connecting".into()), None, None),
            }
        }
    }))
    .await;

    let mut tools = Tools::default();
    let mut statuses = Vec::new();
    let mut challenges = HashMap::new();
    for (integration, (state, connected, challenge)) in integrations.iter().zip(attempts) {
        if let Some(challenge) = challenge {
            challenges.insert(integration.id, challenge);
        }
        statuses.push(IntegrationStatus { id: integration.id, state });
        if let Some((backend, defs)) = connected {
            let backend = Arc::new(backend);
            let ask = matches!(integration.kind, Kind::Computer { confirm: true } | Kind::Browser { confirm: true });
            for def in defs {
                let needs_approval = match backend.as_ref() {
                    Backend::Mcp { destructive, .. } => integration.confirm_destructive && destructive.contains(&def.name),
                    _ => ask,
                };
                tools.add(&integration.name, backend.clone(), def, needs_approval);
            }
        }
    }
    // The preferences and memory tools are always available.
    if let Some(dir) = notes_dir {
        let backend = Arc::new(Backend::Notes(crate::memory::Notes::new(dir)));
        for def in notes::tools() {
            tools.add("atom", backend.clone(), def, false);
        }
    }
    (tools, statuses, challenges)
}

impl Tools {
    fn add(&mut self, integration: &str, backend: Arc<Backend>, def: ToolDef, ask: bool) {
        let base = truncate_name(&format!("{}__{}", sanitize(integration), sanitize(&def.name)));
        let mut name = base.clone();
        let mut n = 2;
        while self.routes.contains_key(&name) {
            let suffix = format!("_{n}");
            name = format!("{}{suffix}", &base[..base.len().min(MAX_TOOL_NAME - suffix.len())]);
            n += 1;
        }
        self.specs.push(json!({
            "type": "function",
            "function": { "name": name, "description": def.description, "parameters": def.schema },
        }));
        self.routes.insert(name, Route { backend, tool: def.name, integration: integration.into(), ask });
    }
}

fn private_secrets(integration: &Integration) -> Vec<String> {
    let Kind::McpHttp { url, token } = &integration.kind else { return Vec::new() };
    let mut secrets = Vec::new();
    if integration.private_url { secrets.push(url.trim().to_owned()); }
    if !token.is_empty() { secrets.push(token.clone()); }
    if !integration.private_url { return secrets; }
    if let Ok(parsed) = reqwest::Url::parse(url) {
        if !parsed.username().is_empty() { secrets.push(parsed.username().to_owned()); }
        if let Some(password) = parsed.password() { secrets.push(password.to_owned()); }
        if let Some(segments) = parsed.path_segments() {
            secrets.extend(segments.filter(|s| s.len() >= 8).map(str::to_owned));
        }
        for (_, value) in parsed.query_pairs() {
            if !value.is_empty() { secrets.push(value.into_owned()); }
        }
        if let Some(query) = parsed.query() {
            secrets.extend(query.split('&').filter_map(|part| part.split_once('=').map(|(_, value)| value))
                .filter(|value| !value.is_empty()).map(str::to_owned));
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();
    secrets
}

fn redact(mut text: String, secrets: &[String]) -> String {
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(secret, "[redacted]");
    }
    text
}

fn redact_value(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => *text = redact(std::mem::take(text), secrets),
        Value::Array(values) => values.iter_mut().for_each(|value| redact_value(value, secrets)),
        Value::Object(values) => {
            *values = std::mem::take(values).into_iter().map(|(key, mut value)| {
                redact_value(&mut value, secrets);
                (redact(key, secrets), value)
            }).collect();
        }
        _ => {}
    }
}

async fn connect_one(kind: &Kind, id: uuid::Uuid, secrets: &[String], handler: McpHandler, auto_oauth: bool) -> Result<(Backend, Vec<ToolDef>), ConnectError> {
    match kind {
        Kind::HomeAssistant { token, .. } if token.trim().is_empty() => Err(ConnectError::Message("Sign in required. Select Sign in in Settings.".into())),
        Kind::McpHttp { url, token } if token.trim().is_empty() && crate::login::is_github_mcp(url) => {
            Err(ConnectError::Message("Sign in required. Select Sign in in Settings.".into()))
        }
        Kind::HomeAssistant { url, token } => {
            let ha = HomeAssistant::connect(url, token).await?;
            let defs = HomeAssistant::tools();
            Ok((Backend::HomeAssistant(ha), defs))
        }
        #[cfg(not(target_os = "android"))]
        Kind::Computer { .. } => Ok((Backend::Computer(Computer::default()), Computer::tools())),
        #[cfg(target_os = "android")]
        Kind::Computer { .. } | Kind::Browser { .. } | Kind::McpStdio { .. } =>
            Err(ConnectError::Message("This desktop integration is not available on Android.".into())),
        #[cfg(not(target_os = "android"))]
        Kind::Browser { .. } => {
            let dir = crate::memory::Notes::default_dir().ok_or("no data directory available for browser output")?.join("browser-output");
            std::fs::create_dir_all(&dir).map_err(|e| format!("could not create browser output directory: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("could not protect browser output directory: {e}"))?;
            }
            let output = dir.to_str().ok_or("browser output directory is not valid UTF-8")?;
            let args = vec!["-y".into(), "@playwright/mcp@0.0.85".into(), "--output-dir".into(), output.into()];
            let changes = handler.tool_changes.clone();
            let client = McpConnection::new(mcp_stdio("npx", &args, &Default::default(), handler).await?, changes).await?;
            let (defs, _) = list_mcp_tools(&client.service).await?;
            Ok((Backend::Browser { client: Arc::new(client), output_dir: dir }, defs))
        }
        #[cfg(not(target_os = "android"))]
        Kind::McpStdio { command, args, env } => {
            let changes = handler.tool_changes.clone();
            let client = McpConnection::new(mcp_stdio(command, args, env, handler).await?, changes).await?;
            let (defs, destructive) = list_mcp_tools(&client.service).await?;
            Ok((Backend::Mcp { client: Arc::new(client), secrets: Vec::new(), destructive }, defs))
        }
        Kind::McpHttp { url, token } => {
            let changes = handler.tool_changes.clone();
            let client = McpConnection::new(mcp_http(url, token, handler, auto_oauth).await?, changes).await?;
            let (mut defs, destructive) = list_mcp_tools(&client.service).await?;
            for def in &mut defs {
                if redact(def.name.clone(), secrets) != def.name {
                    return Err(ConnectError::Message("MCP server exposed a private credential in a tool name.".into()));
                }
                def.description = redact(std::mem::take(&mut def.description), secrets);
                redact_value(&mut def.schema, secrets);
            }
            Ok((Backend::Mcp { client: Arc::new(client), secrets: secrets.to_vec(), destructive }, defs))
        }
        Kind::McpOAuth { url, client_secret, .. } => {
            use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
            use rmcp::transport::StreamableHttpClientTransport;
            use rmcp::ServiceExt;
            let client = crate::oauth::client(id, url, client_secret).await.map_err(|e| format!("{e:#}"))?;
            let transport = StreamableHttpClientTransport::with_client(
                client,
                StreamableHttpClientTransportConfig::with_uri(url.trim().to_owned()),
            );
            let changes = handler.tool_changes.clone();
            let service = handler.serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))?;
            let client = McpConnection::new(service, changes).await?;
            let (defs, destructive) = list_mcp_tools(&client.service).await?;
            Ok((Backend::Mcp { client: Arc::new(client), secrets: Vec::new(), destructive }, defs))
        }
    }
}

async fn mcp_stdio(
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    handler: McpHandler,
) -> Result<McpService, String> {
    use rmcp::transport::TokioChildProcess;
    use rmcp::ServiceExt;

    // On Windows, tools such as npx are .cmd scripts that only cmd.exe can launch.
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = tokio::process::Command::new(command);

    cmd.args(args).envs(env);
    let transport = TokioChildProcess::new(cmd).map_err(|e| format!("could not start `{command}`: {e}"))?;
    handler.serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))
}

async fn mcp_http(url: &str, token: &str, handler: McpHandler, auto_oauth: bool) -> Result<McpService, ConnectError> {
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let mut config = StreamableHttpClientTransportConfig::with_uri(url.trim().to_owned());
    if !token.trim().is_empty() {
        config = config.auth_header(token.trim().to_owned());
    }
    let transport = StreamableHttpClientTransport::from_config(config);
    handler.serve(transport).await.map_err(|error| {
        if auto_oauth {
            if let Some(challenge) = bearer_challenge(&error) {
                return ConnectError::AuthenticationRequired(challenge.to_owned());
            }
        }
        ConnectError::Message(format!("MCP handshake failed: {error}"))
    })
}

fn bearer_challenge(error: &rmcp::service::ClientInitializeError) -> Option<&str> {
    use rmcp::transport::streamable_http_client::StreamableHttpError;
    let rmcp::service::ClientInitializeError::TransportError { error, .. } = error else { return None };
    let Some(StreamableHttpError::AuthRequired(challenge)) =
        error.error.downcast_ref::<StreamableHttpError<reqwest_mcp::Error>>()
    else { return None };
    let header = challenge.www_authenticate_header.as_str();
    header.split_whitespace().next()
        .filter(|scheme| scheme.eq_ignore_ascii_case("bearer"))
        .map(|_| header)
}

fn mcp_needs_approval(annotations: Option<&rmcp::model::ToolAnnotations>) -> bool {
    let read_only = annotations.and_then(|a| a.read_only_hint).unwrap_or(false);
    let destructive = annotations.and_then(|a| a.destructive_hint).unwrap_or(true);
    !read_only && destructive
}

async fn list_mcp_tools(client: &McpService) -> Result<(Vec<ToolDef>, HashSet<String>), String> {
    let tools = client.list_all_tools().await.map_err(|e| format!("could not list tools: {e}"))?;
    let mut destructive = HashSet::new();
    let defs = tools.into_iter()
        .map(|tool| {
            if mcp_needs_approval(tool.annotations.as_ref()) {
                destructive.insert(tool.name.to_string());
            }
            ToolDef {
                description: tool.description.map(|d| d.to_string()).unwrap_or_default(),
                schema: Value::Object((*tool.input_schema).clone()),
                name: tool.name.to_string(),
            }
        }).collect();
    Ok((defs, destructive))
}

async fn call_mcp(
    client: &McpConnection,
    tool: &str,
    arguments: serde_json::Map<String, Value>,
) -> Result<String, String> {
    use rmcp::model::CallToolRequestParams;

    let mut params = CallToolRequestParams::new(tool.to_owned());
    if !arguments.is_empty() {
        params.arguments = Some(arguments);
    }
    let result = client.service.call_tool(params).await.map_err(|e| e.to_string())?;
    let value = serde_json::to_value(&result).map_err(|e| e.to_string())?;

    let mut text = value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        if let Some(structured) = value.get("structuredContent").filter(|v| !v.is_null()) {
            text = structured.to_string();
        }
    }
    if text.is_empty() {
        text = "(the tool returned no text)".into();
    }
    if value["isError"].as_bool() == Some(true) {
        return Err(text);
    }
    Ok(text)
}

async fn call_browser(
    client: &McpConnection,
    output_dir: &std::path::Path,
    tool: &str,
    arguments: serde_json::Map<String, Value>,
) -> Result<String, String> {
    let mut result = call_mcp(client, tool, arguments).await?;
    if let Some(snapshot) = result.lines().find_map(|line| {
        line.strip_prefix("- [Snapshot](").and_then(|line| line.strip_suffix(')'))
    }) {
        match read_browser_snapshot(output_dir, snapshot) {
            Ok(snapshot) => result.push_str(&format!("\nPage snapshot:\n{snapshot}")),
            Err(error) => result.push_str(&format!("\nCould not read page snapshot: {error}")),
        }
    }
    if matches!(tool, "browser_navigate" | "browser_click" | "browser_press_key" | "browser_navigate_back") {
        let args = json!({
            "function": "() => JSON.stringify({text: document.body?.innerText?.slice(0, 6000), links: Array.from(document.querySelectorAll('a[href]')).slice(0, 30).map(a => ({text: a.innerText.slice(0, 100), url: a.href}))})"
        }).as_object().cloned().expect("browser evaluation arguments are an object");
        match call_mcp(client, "browser_evaluate", args).await {
            Ok(page) => result.push_str(&format!("\nPage text and links:\n{page}")),
            Err(error) => result.push_str(&format!("\nCould not read page text: {error}")),
        }
    }
    Ok(result)
}

fn read_browser_snapshot(dir: &std::path::Path, snapshot: &str) -> Result<String, String> {
    let name = std::path::Path::new(snapshot).file_name().and_then(|n| n.to_str())
        .filter(|n| n.starts_with("page-") && n.ends_with(".yml"))
        .ok_or("invalid browser snapshot name")?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let path = dir.join(name).canonicalize().map_err(|e| e.to_string())?;
    if path.parent() != Some(dir.as_path()) {
        return Err("snapshot is outside the browser output directory".into());
    }
    let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > 1_000_000 {
        return Err("browser snapshot is not a regular file or is too large".into());
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

/// Lowercase letters, digits and underscores: safe in tool names for every provider.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if cleaned.is_empty() { "integration".into() } else { cleaned }
}

fn truncate_name(name: &str) -> String {
    name.chars().take(MAX_TOOL_NAME).collect()
}

fn truncate(mut text: String, max_chars: usize) -> String {
    if let Some((index, _)) = text.char_indices().nth(max_chars) {
        text.truncate(index);
        text.push_str("\n…(truncated)");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn anonymous_bearer_challenge_is_detected_without_misclassifying_basic_auth() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::oauth::ensure_tls_provider();
        for (challenge, enabled, expected) in [
            ("Bearer resource_metadata=\"https://example.com/metadata\"", true, true),
            ("Basic realm=\"example\"", true, false),
            ("Bearer", false, false),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 4096];
                socket.read(&mut buffer).await.unwrap();
                let response = format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {challenge}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let error = match mcp_http(&format!("http://{address}/mcp"), "", McpHandler::default(), enabled).await {
                Ok(_) => panic!("server unexpectedly accepted the handshake"),
                Err(error) => error,
            };
            match error {
                ConnectError::AuthenticationRequired(header) if expected => assert_eq!(header, challenge),
                ConnectError::Message(_) if !expected => {}
                _ => panic!("unexpected authentication classification"),
            }
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn api_key_is_sent_as_a_bearer_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::oauth::ensure_tls_provider();
        let mut integration = Integration::new("Server", Kind::McpHttp {
            url: "https://example.com/mcp".into(), token: String::new(),
        });
        integration.set_api_key("test-key").unwrap();
        let Kind::McpHttp { token, .. } = integration.kind else { panic!("expected remote MCP") };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut buffer = [0; 1024];
                let read = socket.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0);
                request.extend_from_slice(&buffer[..read]);
            }
            socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            String::from_utf8(request).unwrap()
        });
        assert!(mcp_http(&format!("http://{address}/mcp"), &token, McpHandler::default(), false).await.is_err());
        assert!(server.await.unwrap().to_ascii_lowercase().contains("\r\nauthorization: bearer test-key\r\n"));
    }

    #[test]
    fn voice_tool_shortlist_matches_request_without_unrelated_schemas() {
        let tools = Tools {
            specs: vec![
                json!({"function":{"name":"home__turn_on","description":"Turn on a light"}}),
                json!({"function":{"name":"mail__send","description":"Send an email"}}),
                json!({"function":{"name":"home__list","description":"List lights"}}),
            ],
            routes: HashMap::new(),
        };
        let selected = tools.voice_specs("Please turn on the lights");
        let names: Vec<_> = selected.iter().map(|spec| spec["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["home__turn_on", "home__list"]);
        assert!(tools.voice_specs("xyzzy").is_empty());
    }

    #[test]
    fn mcp_annotation_defaults_and_precedence() {
        for (annotations, expected) in [
            (json!(null), true),
            (json!({}), true),
            (json!({"readOnlyHint": false}), true),
            (json!({"readOnlyHint": true}), false),
            (json!({"destructiveHint": false}), false),
            (json!({"destructiveHint": true}), true),
            (json!({"readOnlyHint": true, "destructiveHint": true}), false),
            (json!({"readOnlyHint": false, "destructiveHint": false}), false),
        ] {
            let parsed: Option<rmcp::model::ToolAnnotations> = serde_json::from_value(annotations).unwrap();
            assert_eq!(mcp_needs_approval(parsed.as_ref()), expected);
        }
    }

    #[test]
    fn private_mcp_url_is_redacted_from_errors_and_results() {
        let url = "https://mcp.example.com/private-token?key=secret%2Bvalue";
        let mut integration = Integration::new("Renamed", Kind::McpHttp {
            url: url.into(), token: "bearer-secret".into(),
        });
        integration.private_url = true;
        let secrets = private_secrets(&integration);
        let text = redact(format!("request {url}; private-token secret%2Bvalue secret+value bearer-secret"), &secrets);
        assert_eq!(text, "request [redacted]; [redacted] [redacted] [redacted] [redacted]");
        let mut schema = json!({"description": url, "nested": ["secret+value"]});
        redact_value(&mut schema, &secrets);
        assert_eq!(schema, json!({"description": "[redacted]", "nested": ["[redacted]"]}));
    }

    #[test]
    fn public_mcp_url_does_not_expose_bearer_token() {
        let integration = Integration::new("Server", Kind::McpHttp {
            url: "https://example.com/mcp".into(), token: "bearer-secret".into(),
        });
        let secrets = private_secrets(&integration);
        assert_eq!(
            redact("https://example.com/mcp bearer-secret".into(), &secrets),
            "https://example.com/mcp [redacted]"
        );
    }

    #[test]
    fn private_url_is_fully_redacted_when_it_contains_the_bearer_token() {
        let url = "https://example.com/bearer-secret";
        let mut integration = Integration::new("Server", Kind::McpHttp {
            url: url.into(), token: "bearer-secret".into(),
        });
        integration.private_url = true;
        assert_eq!(redact(url.into(), &private_secrets(&integration)), "[redacted]");
    }

    #[tokio::test]
    async fn model_can_save_preferences_and_memory() {
        let dir = std::env::temp_dir().join(format!("atom-e2e-{}", uuid::Uuid::new_v4()));
        let (tools, _, _) = connect_with_notes(&[], Some(dir.clone()), McpHandler::default()).await;
        let out = tools.call("atom__preferences_add", r#"{"entry":"Call me Sam"}"#).await;
        assert_eq!(out.text, "Saved to user preferences.");
        tools.call("atom__memory_add", r#"{"entry":"Wifi is in the garage"}"#).await;
        let out = tools.call("atom__memory_add", r#"{}"#).await;
        assert!(out.text.starts_with("Error"), "{}", out.text);
        assert_eq!(std::fs::read_to_string(dir.join("preferences.md")).unwrap(), "- Call me Sam\n");
        assert_eq!(std::fs::read_to_string(dir.join("memory.md")).unwrap(), "- Wifi is in the garage\n");
        std::fs::remove_file(dir.join("preferences.md")).unwrap();
        std::fs::remove_file(dir.join("memory.md")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn names_are_sanitised_and_unique() {
        assert_eq!(sanitize("My Home!"), "my_home_");
        assert_eq!(sanitize("  "), "integration");

        let mut tools = Tools::default();
        let backend = Arc::new(Backend::HomeAssistant(HomeAssistant::new("http://ha", "t")));
        for _ in 0..3 {
            let def = ToolDef { name: "Do It".into(), description: String::new(), schema: json!({}) };
            tools.add("home", backend.clone(), def, false);
        }
        let mut names: Vec<_> = tools.routes.keys().cloned().collect();
        names.sort();
        assert_eq!(names, ["home__do_it", "home__do_it_2", "home__do_it_3"]);
    }

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("héllo".into(), 2), "hé\n…(truncated)");
        assert_eq!(truncate("hi".into(), 5), "hi");
    }
}
