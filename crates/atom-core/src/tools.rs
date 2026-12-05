//! Connects integrations and exposes their tools to the model.

use crate::integrations::{Integration, IntegrationStatus, Kind, State};
use futures_util::future::join_all;
use rmcp::service::{RoleClient, RunningService};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

mod home_assistant;

use home_assistant::HomeAssistant;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESULT_CHARS: usize = 8_000;
const MAX_TOOL_NAME: usize = 64;

type McpClient = Arc<RunningService<RoleClient, ()>>;

struct ToolDef {
    name: String,
    description: String,
    schema: Value,
}

enum Backend {
    Mcp(McpClient),
    HomeAssistant(HomeAssistant),
}

struct Route {
    backend: Arc<Backend>,
    tool: String,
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

    pub fn display_name(&self, exposed: &str) -> String {
        self.routes.get(exposed).map_or_else(|| exposed.to_owned(), |r| r.tool.clone())
    }

    /// Runs a tool. Failures are returned as text so the model can react to them.
    pub async fn call(&self, exposed: &str, arguments: &str) -> String {
        let Some(route) = self.routes.get(exposed) else {
            return format!("Error: unknown tool `{exposed}`");
        };
        let arguments = match serde_json::from_str::<Value>(arguments) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Null) => Default::default(),
            _ => return "Error: tool arguments were not a valid JSON object".into(),
        };

        let run = async {
            match route.backend.as_ref() {
                Backend::HomeAssistant(ha) => ha.call(&route.tool, arguments).await,
                Backend::Mcp(client) => call_mcp(client, &route.tool, arguments).await,
            }
        };
        let text = match tokio::time::timeout(CALL_TIMEOUT, run).await {
            Ok(Ok(text)) => text,
            Ok(Err(error)) => format!("Error: {error}"),
            Err(_) => "Error: the tool timed out".into(),
        };
        truncate(text, MAX_RESULT_CHARS)
    }
}

/// Connects every enabled integration at once. Failures are reported per
/// integration and never stop the others.
pub async fn connect(integrations: &[Integration]) -> (Tools, Vec<IntegrationStatus>) {
    let attempts = join_all(integrations.iter().map(|integration| async move {
        if !integration.enabled {
            return (State::Disabled, None);
        }
        match tokio::time::timeout(CONNECT_TIMEOUT, connect_one(&integration.kind)).await {
            Ok(Ok((backend, tools))) => (State::Connected { tools: tools.len() }, Some((backend, tools))),
            Ok(Err(error)) => (State::Failed(error), None),
            Err(_) => (State::Failed("timed out while connecting".into()), None),
        }
    }))
    .await;

    let mut tools = Tools::default();
    let mut statuses = Vec::new();
    for (integration, (state, connected)) in integrations.iter().zip(attempts) {
        statuses.push(IntegrationStatus { id: integration.id, state });
        if let Some((backend, defs)) = connected {
            let backend = Arc::new(backend);
            let prefix = sanitize(&integration.name);
            for def in defs {
                tools.add(&prefix, backend.clone(), def);
            }
        }
    }
    (tools, statuses)
}

impl Tools {
    fn add(&mut self, prefix: &str, backend: Arc<Backend>, def: ToolDef) {
        let base = truncate_name(&format!("{prefix}__{}", sanitize(&def.name)));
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
        self.routes.insert(name, Route { backend, tool: def.name });
    }
}

async fn connect_one(kind: &Kind) -> Result<(Backend, Vec<ToolDef>), String> {
    match kind {
        Kind::HomeAssistant { url, token } => {
            let ha = HomeAssistant::connect(url, token).await?;
            let defs = HomeAssistant::tools();
            Ok((Backend::HomeAssistant(ha), defs))
        }
        Kind::McpStdio { command, args, env } => {
            let client = mcp_stdio(command, args, env).await?;
            let defs = list_mcp_tools(&client).await?;
            Ok((Backend::Mcp(Arc::new(client)), defs))
        }
        Kind::McpHttp { url, token } => {
            let client = mcp_http(url, token).await?;
            let defs = list_mcp_tools(&client).await?;
            Ok((Backend::Mcp(Arc::new(client)), defs))
        }
    }
}

async fn mcp_stdio(
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> Result<RunningService<RoleClient, ()>, String> {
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
    ().serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))
}

async fn mcp_http(url: &str, token: &str) -> Result<RunningService<RoleClient, ()>, String> {
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let mut config = StreamableHttpClientTransportConfig::with_uri(url.trim().to_owned());
    if !token.trim().is_empty() {
        config = config.auth_header(token.trim().to_owned());
    }
    let transport = StreamableHttpClientTransport::from_config(config);
    ().serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))
}

async fn list_mcp_tools(client: &RunningService<RoleClient, ()>) -> Result<Vec<ToolDef>, String> {
    let tools = client.list_all_tools().await.map_err(|e| format!("could not list tools: {e}"))?;
    Ok(tools
        .into_iter()
        .map(|tool| ToolDef {
            description: tool.description.map(|d| d.to_string()).unwrap_or_default(),
            schema: Value::Object((*tool.input_schema).clone()),
            name: tool.name.to_string(),
        })
        .collect())
}

async fn call_mcp(
    client: &RunningService<RoleClient, ()>,
    tool: &str,
    arguments: serde_json::Map<String, Value>,
) -> Result<String, String> {
    use rmcp::model::CallToolRequestParams;

    let mut params = CallToolRequestParams::new(tool.to_owned());
    if !arguments.is_empty() {
        params.arguments = Some(arguments);
    }
    let result = client.call_tool(params).await.map_err(|e| e.to_string())?;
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

    #[test]
    fn names_are_sanitised_and_unique() {
        assert_eq!(sanitize("My Home!"), "my_home_");
        assert_eq!(sanitize("  "), "integration");

        let mut tools = Tools::default();
        let backend = Arc::new(Backend::HomeAssistant(HomeAssistant::new("http://ha", "t")));
        for _ in 0..3 {
            let def = ToolDef { name: "Do It".into(), description: String::new(), schema: json!({}) };
            tools.add("home", backend.clone(), def);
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
