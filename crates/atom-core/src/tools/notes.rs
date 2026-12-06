//! Built-in tools that let the model edit the preferences and memory documents.

use super::ToolDef;
use crate::memory::{Doc, Notes};
use serde_json::{json, Map, Value};

pub fn tools() -> Vec<ToolDef> {
    let add = |name: &str, what: &str| ToolDef {
        name: name.into(),
        description: format!("Add one short entry to the {what} document."),
        schema: json!({
            "type": "object",
            "properties": { "entry": { "type": "string", "description": "One concise fact or preference" } },
            "required": ["entry"]
        }),
    };
    let rewrite = |name: &str, what: &str| ToolDef {
        name: name.into(),
        description: format!(
            "Replace the whole {what} document, e.g. to fix or remove entries. Include everything that should be kept."
        ),
        schema: json!({
            "type": "object",
            "properties": { "content": { "type": "string", "description": "The full new document, one bullet per line" } },
            "required": ["content"]
        }),
    };
    vec![
        add("preferences_add", "user preferences"),
        rewrite("preferences_rewrite", "user preferences"),
        add("memory_add", "memory"),
        rewrite("memory_rewrite", "memory"),
    ]
}

pub fn call(notes: &Notes, tool: &str, args: &Map<String, Value>) -> Result<String, String> {
    let (doc, rewrite) = match tool {
        "preferences_add" => (Doc::Preferences, false),
        "preferences_rewrite" => (Doc::Preferences, true),
        "memory_add" => (Doc::Memory, false),
        "memory_rewrite" => (Doc::Memory, true),
        other => return Err(format!("unknown tool `{other}`")),
    };
    let key = if rewrite { "content" } else { "entry" };
    let text = args.get(key).and_then(Value::as_str).ok_or_else(|| format!("`{key}` is required"))?;
    let result = if rewrite { notes.rewrite(doc, text) } else { notes.append(doc, text) };
    result.map_err(|e| format!("{e:#}"))?;
    Ok(format!("Saved to {}.", doc.title().to_lowercase()))
}
