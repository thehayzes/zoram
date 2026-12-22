use crate::{Config, Message, ToolCall};
use crate::protocol::FunctionCall;
use anyhow::{anyhow, Result};
use async_stream::try_stream;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// A message in the API format; images become `image_url` content parts.
fn wire_message(message: &Message) -> Value {
    let mut value = serde_json::to_value(message).unwrap_or(Value::Null);
    if !message.images.is_empty() {
        let mut parts = vec![json!({ "type": "text", "text": message.content })];
        parts.extend(message.images.iter().map(|png| {
            json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{png}") } })
        }));
        value["content"] = Value::Array(parts);
    }
    value
}

#[derive(Debug, PartialEq, Eq)]
pub enum Chunk {
    Text(String),
    /// Emitted once, after the text, when the model asked to run tools.
    ToolCalls(Vec<ToolCall>),
}

/// Streams a reply from an OpenAI-compatible chat completions API.
pub fn stream_chat(
    client: reqwest::Client,
    config: &Config,
    messages: Vec<Message>,
    tools: Vec<Value>,
) -> impl Stream<Item = Result<Chunk>> {
    stream_chat_with_limit(client, config, messages, tools, None)
}

pub fn stream_voice_chat(
    client: reqwest::Client,
    config: &Config,
    messages: Vec<Message>,
    tools: Vec<Value>,
) -> impl Stream<Item = Result<Chunk>> {
    stream_chat_with_limit(client, config, messages, tools, Some(128))
}

fn stream_chat_with_limit(
    client: reqwest::Client,
    config: &Config,
    messages: Vec<Message>,
    tools: Vec<Value>,
    max_tokens: Option<u32>,
) -> impl Stream<Item = Result<Chunk>> {
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
    let api_key = config.api_key.clone();
    let mut body = json!({ "model": config.model, "messages": messages.iter().map(wire_message).collect::<Vec<_>>(), "stream": true });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }

    try_stream! {
        let mut request = client.post(url).json(&body);
        if !api_key.is_empty() {
            request = request.bearer_auth(api_key);
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            Err(anyhow!("model API returned {status}: {}", text.chars().take(500).collect::<String>()))?;
            return;
        }

        let mut bytes = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut calls = ToolCallAccumulator::default();
        'read: while let Some(chunk) = bytes.next().await {
            buffer.extend_from_slice(&chunk?);
            while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=pos).collect();
                match parse_line(&String::from_utf8_lossy(&line)) {
                    Line::Data { text, tool_deltas } => {
                        calls.add(tool_deltas);
                        if let Some(text) = text {
                            yield Chunk::Text(text);
                        }
                    }
                    Line::Done => break 'read,
                    Line::Skip => {}
                }
            }
        }

        let calls = calls.finish();
        if !calls.is_empty() {
            yield Chunk::ToolCalls(calls);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ToolDelta {
    index: usize,
    id: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Line {
    Data { text: Option<String>, tool_deltas: Vec<ToolDelta> },
    Done,
    Skip,
}

fn parse_line(line: &str) -> Line {
    let Some(data) = line.trim().strip_prefix("data:") else {
        return Line::Skip;
    };
    let data = data.trim();
    if data == "[DONE]" {
        return Line::Done;
    }
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return Line::Skip;
    };
    let delta = &value["choices"][0]["delta"];
    let text = delta["content"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let tool_deltas: Vec<ToolDelta> = delta["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .enumerate()
                .map(|(position, call)| ToolDelta {
                    index: call["index"].as_u64().map_or(position, |i| i as usize),
                    id: call["id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
                    name: call["function"]["name"].as_str().map(str::to_owned),
                    arguments: call["function"]["arguments"].as_str().map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();

    if text.is_none() && tool_deltas.is_empty() {
        Line::Skip
    } else {
        Line::Data { text, tool_deltas }
    }
}

/// Reassembles tool calls that the API streams in fragments.
#[derive(Default)]
struct ToolCallAccumulator {
    calls: BTreeMap<usize, ToolCall>,
}

impl ToolCallAccumulator {
    fn add(&mut self, deltas: Vec<ToolDelta>) {
        for delta in deltas {
            let call = self.calls.entry(delta.index).or_insert_with(|| ToolCall {
                id: String::new(),
                kind: "function".into(),
                function: FunctionCall { name: String::new(), arguments: String::new() },
            });
            if let Some(id) = delta.id {
                call.id = id;
            }
            if let Some(name) = delta.name {
                call.function.name.push_str(&name);
            }
            if let Some(arguments) = delta.arguments {
                call.function.arguments.push_str(&arguments);
            }
        }
    }

    fn finish(self) -> Vec<ToolCall> {
        self.calls
            .into_iter()
            .filter(|(_, call)| !call.function.name.is_empty())
            .map(|(index, mut call)| {
                if call.id.is_empty() {
                    call.id = format!("call_{index}");
                }
                if call.function.arguments.trim().is_empty() {
                    call.function.arguments = "{}".into();
                }
                call
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse_lines() {
        assert_eq!(
            parse_line(r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#),
            Line::Data { text: Some("Hi".into()), tool_deltas: vec![] }
        );
        assert_eq!(parse_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#), Line::Skip);
        assert_eq!(parse_line(": keep-alive"), Line::Skip);
        assert_eq!(parse_line("data: [DONE]\r\n"), Line::Done);
    }

    #[test]
    fn reassembles_fragmented_tool_calls() {
        let mut acc = ToolCallAccumulator::default();
        for line in [
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"ha__call","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}},{"index":1,"function":{"name":"x"}}]}}]}"#,
        ] {
            let Line::Data { tool_deltas, .. } = parse_line(line) else { panic!("expected data") };
            acc.add(tool_deltas);
        }
        let calls = acc.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!((calls[0].id.as_str(), calls[0].function.arguments.as_str()), ("c1", r#"{"a":1}"#));
        assert_eq!((calls[1].id.as_str(), calls[1].function.arguments.as_str()), ("call_1", "{}"));
    }
}
