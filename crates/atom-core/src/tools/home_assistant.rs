use super::ToolDef;
use serde_json::{json, Map, Value};

const MAX_ENTITIES: usize = 200;

/// Talks to Home Assistant's REST API with a long-lived access token.
pub struct HomeAssistant {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl HomeAssistant {
    pub fn new(url: &str, token: &str) -> Self {
        let mut base = url.trim().trim_end_matches('/').to_owned();
        if !base.contains("://") {
            base = format!("http://{base}");
        }
        Self { http: reqwest::Client::new(), base, token: token.trim().to_owned() }
    }

    /// Verifies the URL and token before the integration is reported as connected.
    pub async fn connect(url: &str, token: &str) -> Result<Self, String> {
        let ha = Self::new(url, token);
        let response = ha
            .http
            .get(format!("{}/api/", ha.base))
            .bearer_auth(&ha.token)
            .send()
            .await
            .map_err(|e| format!("could not reach {}: {e}", ha.base))?;
        match response.status().as_u16() {
            200 => Ok(ha),
            401 | 403 => Err("Home Assistant rejected the access token".into()),
            code => Err(format!("Home Assistant returned HTTP {code} (is the URL correct?)")),
        }
    }

    pub fn tools() -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "list_entities".into(),
                description: "List Home Assistant entities with their current state. Optionally filter by domain (e.g. light, switch, climate) or a search term matching the entity id or name.".into(),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "domain": { "type": "string", "description": "Entity domain such as light or sensor" },
                        "search": { "type": "string", "description": "Text to look for in the entity id or friendly name" }
                    }
                }),
            },
            ToolDef {
                name: "get_state".into(),
                description: "Get the full state and attributes of one Home Assistant entity.".into(),
                schema: json!({
                    "type": "object",
                    "properties": { "entity_id": { "type": "string", "description": "For example light.living_room" } },
                    "required": ["entity_id"]
                }),
            },
            ToolDef {
                name: "call_service".into(),
                description: "Call a Home Assistant service, e.g. domain light, service turn_on, entity_id light.living_room. Extra service data goes in `data`.".into(),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "domain": { "type": "string" },
                        "service": { "type": "string" },
                        "entity_id": { "type": "string" },
                        "data": { "type": "object", "description": "Additional service data, such as brightness" }
                    },
                    "required": ["domain", "service"]
                }),
            },
        ]
    }

    pub async fn call(&self, tool: &str, args: Map<String, Value>) -> Result<String, String> {
        match tool {
            "list_entities" => self.list_entities(&args).await,
            "get_state" => {
                let id = identifier(&args, "entity_id")?;
                let state = self.get(&format!("/api/states/{id}")).await?;
                Ok(serde_json::to_string_pretty(&state).unwrap_or_default())
            }
            "call_service" => self.call_service(&args).await,
            other => Err(format!("unknown Home Assistant tool `{other}`")),
        }
    }

    async fn list_entities(&self, args: &Map<String, Value>) -> Result<String, String> {
        let domain = args.get("domain").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
        let search = args.get("search").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
        let states = self.get("/api/states").await?;
        Ok(format_entities(&states, &domain, &search))
    }

    async fn call_service(&self, args: &Map<String, Value>) -> Result<String, String> {
        let domain = identifier(args, "domain")?;
        let service = identifier(args, "service")?;
        let mut body = args.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(entity) = args.get("entity_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            body.insert("entity_id".into(), entity.into());
        }
        let response = self
            .http
            .post(format!("{}/api/services/{domain}/{service}", self.base))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(format!("Home Assistant returned {status}: {text}"));
        }
        let changed = response.json::<Value>().await.unwrap_or(Value::Null);
        let count = changed.as_array().map_or(0, Vec::len);
        Ok(format!("Called {domain}.{service} successfully ({count} entities changed state)."))
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Home Assistant returned {status}"));
        }
        response.json().await.map_err(|e| e.to_string())
    }
}

/// Reads a required argument that ends up in a URL path, so only simple identifiers are allowed.
fn identifier<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    let value = args.get(key).and_then(Value::as_str).unwrap_or("");
    if value.is_empty() {
        return Err(format!("`{key}` is required"));
    }
    if value.contains("..") || !value.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.') {
        return Err(format!("`{key}` must only contain lowercase letters, digits, `_` and `.`"));
    }
    Ok(value)
}

fn format_entities(states: &Value, domain: &str, search: &str) -> String {
    let mut lines = Vec::new();
    let mut total = 0;
    for state in states.as_array().into_iter().flatten() {
        let id = state["entity_id"].as_str().unwrap_or("");
        let name = state["attributes"]["friendly_name"].as_str().unwrap_or("");
        if !domain.is_empty() && id.split('.').next() != Some(domain) {
            continue;
        }
        if !search.is_empty() && !id.to_lowercase().contains(search) && !name.to_lowercase().contains(search) {
            continue;
        }
        total += 1;
        if lines.len() < MAX_ENTITIES {
            lines.push(format!("{id} | {} | {name}", state["state"].as_str().unwrap_or("")));
        }
    }
    if total == 0 {
        return "No matching entities.".into();
    }
    if total > lines.len() {
        lines.push(format!("…and {} more; narrow the search", total - lines.len()));
    }
    format!("entity_id | state | name\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_entities() {
        let states = json!([
            { "entity_id": "light.kitchen", "state": "on", "attributes": { "friendly_name": "Kitchen Light" } },
            { "entity_id": "sensor.temp", "state": "21", "attributes": {} },
        ]);
        let out = format_entities(&states, "light", "");
        assert!(out.contains("light.kitchen | on | Kitchen Light") && !out.contains("sensor"));
        assert!(format_entities(&states, "", "kitchen").contains("light.kitchen"));
        assert_eq!(format_entities(&states, "fan", ""), "No matching entities.");
    }

    #[test]
    fn rejects_path_injection() {
        let args = json!({ "entity_id": "../config" }).as_object().unwrap().clone();
        assert!(identifier(&args, "entity_id").is_err());
    }

    #[test]
    fn adds_scheme_to_bare_hosts() {
        assert_eq!(HomeAssistant::new("homeassistant.local:8123/", "t").base, "http://homeassistant.local:8123");
    }
}
