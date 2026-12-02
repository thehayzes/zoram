use crate::{Config, Message};
use anyhow::{anyhow, Result};
use async_stream::try_stream;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};

/// Streams assistant text deltas from an OpenAI-compatible chat completions API.
pub fn stream_chat(
    client: reqwest::Client,
    config: &Config,
    messages: Vec<Message>,
) -> impl Stream<Item = Result<String>> {
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
    let api_key = config.api_key.clone();
    let body = json!({ "model": config.model, "messages": messages, "stream": true });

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
        while let Some(chunk) = bytes.next().await {
            buffer.extend_from_slice(&chunk?);
            while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=pos).collect();
                match parse_line(&String::from_utf8_lossy(&line)) {
                    Line::Delta(text) => yield text,
                    Line::Done => return,
                    Line::Skip => {}
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Line {
    Delta(String),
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
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| v["choices"][0]["delta"]["content"].as_str().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .map_or(Line::Skip, Line::Delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse_lines() {
        assert_eq!(
            parse_line(r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#),
            Line::Delta("Hi".into())
        );
        assert_eq!(parse_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#), Line::Skip);
        assert_eq!(parse_line(": keep-alive"), Line::Skip);
        assert_eq!(parse_line("data: [DONE]\r\n"), Line::Done);
    }
}
