use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

use super::Router;

const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 8192;

/// Routes an utterance to HA's built-in local conversation agent before the fallback.
/// Each satellite needs its own instance to keep conversation IDs separate.
pub struct HomeAssistantRouter<R> {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    token: String,
    device_id: Option<String>,
    conversation_id: Option<String>,
    empty_action_ack: Option<String>,
    short_action_ack: bool,
    fallback: R,
}

impl<R> HomeAssistantRouter<R> {
    pub fn new(url: &str, token: &str, fallback: R) -> Result<Self> {
        let base = crate::login::home_assistant_base(url);
        let mut endpoint = reqwest::Url::parse(&base).context("invalid Home Assistant URL")?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            bail!("Home Assistant URL must be an HTTP(S) address without credentials or a query");
        }
        endpoint.path_segments_mut().map_err(|_| anyhow::anyhow!("invalid Home Assistant URL"))?
            .pop_if_empty().extend(["api", "conversation", "process"]);
        if token.trim().is_empty() {
            bail!("Home Assistant access token is required");
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .context("create Home Assistant client")?;
        Ok(Self {
            client,
            endpoint,
            token: token.trim().to_owned(),
            device_id: None,
            conversation_id: None,
            empty_action_ack: None,
            short_action_ack: false,
            fallback,
        })
    }

    pub fn with_empty_action_ack(mut self, phrase: Option<String>) -> Self {
        self.empty_action_ack = phrase;
        self
    }

    pub fn with_device_id(mut self, device_id: &str) -> Self {
        self.device_id = (!device_id.trim().is_empty()).then(|| device_id.trim().to_owned());
        self
    }

    pub fn with_short_action_ack(mut self, enabled: bool) -> Self {
        self.short_action_ack = enabled;
        self
    }

    async fn process(&mut self, transcript: &str) -> Result<Option<String>> {
        let mut body = json!({
            "text": transcript,
            "agent_id": "conversation.home_assistant",
        });
        if let Some(device_id) = &self.device_id {
            body["device_id"] = Value::String(device_id.clone());
        }
        if let Some(id) = &self.conversation_id {
            body["conversation_id"] = Value::String(id.clone());
        }
        let mut response = self.client.post(self.endpoint.clone())
            .bearer_auth(&self.token)
            .json(&body)
            .send().await.context("Home Assistant conversation request failed")?;
        if !response.status().is_success() {
            bail!("Home Assistant conversation returned HTTP {}", response.status().as_u16());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.context("read Home Assistant response")? {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                bail!("Home Assistant conversation response is too large");
            }
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).context("invalid Home Assistant conversation response")?;
        let response = result.get("response").context("Home Assistant response is missing its result")?;
        let response_type = response.get("response_type").and_then(Value::as_str)
            .context("Home Assistant response is missing its response type")?;
        if response_type == "error" && response.pointer("/data/code").and_then(Value::as_str) == Some("no_intent_match") {
            self.conversation_id = None;
            return Ok(None);
        }
        if !matches!(response_type, "action_done" | "query_answer" | "error") {
            bail!("Home Assistant returned an unsupported conversation response");
        }
        let successful_action = response_type == "action_done"
            && response.pointer("/data/failed").and_then(Value::as_array).is_some_and(Vec::is_empty);
        let short_ack = self.short_action_ack && successful_action
            && result.get("continue_conversation").and_then(Value::as_bool) != Some(true);
        let speech = short_ack.then(|| self.empty_action_ack.as_deref()).flatten()
            .or_else(|| response.pointer("/speech/plain/speech").and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty()))
            .or_else(|| {
                successful_action
                    .then(|| self.empty_action_ack.as_deref())
                    .flatten()
            })
            .context("Home Assistant returned no spoken response")?;
        self.conversation_id = if result.get("continue_conversation").and_then(Value::as_bool) == Some(true) {
            Some(result.get("conversation_id").and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 1024)
                .context("Home Assistant did not provide a valid conversation ID")?.to_owned())
        } else {
            None
        };
        Ok(Some(speech.to_owned()))
    }
}

#[async_trait::async_trait]
impl<R: Router> Router for HomeAssistantRouter<R> {
    async fn route(&mut self, transcript: &str) -> Result<String> {
        if transcript.trim().is_empty() || transcript.len() > MAX_TRANSCRIPT_BYTES {
            bail!("voice transcript is empty or too large");
        }
        match self.process(transcript).await? {
            Some(speech) => Ok(speech),
            None => self.fallback.route(transcript).await,
        }
    }

    fn start_turn(&mut self, conversation_id: &str) {
        if self.conversation_id.as_deref() != Some(conversation_id) {
            self.conversation_id = None;
        }
    }

    fn clear_conversation(&mut self) {
        self.conversation_id = None;
    }

    fn conversation_id(&self) -> Option<&str> {
        self.conversation_id.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct Fallback(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl Router for Fallback {
        async fn route(&mut self, transcript: &str) -> Result<String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(format!("fallback: {transcript}"))
        }
    }

    async fn mock_server(replies: Vec<Value>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let header_end = loop {
                    let mut buf = [0; 1024];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&buf[..n]);
                    if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).to_lowercase();
                assert!(headers.starts_with("post /api/conversation/process "));
                assert!(headers.contains("authorization: bearer test-token"));
                let length: usize = headers.lines().find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap().trim().parse().unwrap();
                while request.len() < header_end + length {
                    let mut buf = [0; 1024];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&buf[..n]);
                }
                requests.push(serde_json::from_slice(&request[header_end..header_end + length]).unwrap());
                let body = reply.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        (format!("http://{address}"), task)
    }

    fn reply(kind: &str, speech: &str) -> Value {
        json!({"response": {"response_type": kind, "speech": {"plain": {"speech": speech}}}})
    }

    #[tokio::test]
    async fn handles_local_intents_and_continues_only_requested_conversations() {
        let mut first = reply("action_done", "Done");
        first["conversation_id"] = json!("conversation-one");
        first["continue_conversation"] = json!(true);
        let (url, server) = mock_server(vec![first, reply("query_answer", "Yes")]).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = HomeAssistantRouter::new(&url, "test-token", Fallback(calls.clone())).unwrap();
        assert_eq!(router.route("Turn on the light").await.unwrap(), "Done");
        assert_eq!(router.conversation_id(), Some("conversation-one"));
        router.start_turn("conversation-one");
        assert_eq!(router.route("Is it on?").await.unwrap(), "Yes");
        assert_eq!(router.conversation_id(), None);
        let requests = server.await.unwrap();
        assert!(requests[0].get("conversation_id").is_none());
        assert_eq!(requests[1]["conversation_id"], "conversation-one");
        assert_eq!(requests[0]["agent_id"], "conversation.home_assistant");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn sends_the_configured_satellite_device_id() {
        let (url, server) = mock_server(vec![reply("action_done", "Done"), reply("action_done", "Done")]).await;
        let mut kitchen = HomeAssistantRouter::new(&url, "test-token", Fallback(Arc::new(AtomicUsize::new(0))))
            .unwrap().with_device_id(" kitchen-device ");
        let mut unconfigured = HomeAssistantRouter::new(&url, "test-token", Fallback(Arc::new(AtomicUsize::new(0))))
            .unwrap().with_device_id(" ");
        kitchen.route("Turn on the lights").await.unwrap();
        unconfigured.route("Turn on the lights").await.unwrap();
        let requests = server.await.unwrap();
        assert_eq!(requests[0]["device_id"], "kitchen-device");
        assert!(requests[1].get("device_id").is_none());
    }

    #[tokio::test]
    async fn a_new_or_cancelled_turn_does_not_reuse_an_old_conversation() {
        let mut first = reply("action_done", "Done");
        first["conversation_id"] = json!("old-conversation");
        first["continue_conversation"] = json!(true);
        let mut second = first.clone();
        second["conversation_id"] = json!("new-conversation");
        let (url, server) = mock_server(vec![first, second, reply("query_answer", "Yes")]).await;
        let mut router = HomeAssistantRouter::new(&url, "test-token", Fallback(Arc::new(AtomicUsize::new(0)))).unwrap();
        router.route("First").await.unwrap();
        router.start_turn("");
        router.route("Second").await.unwrap();
        router.clear_conversation();
        router.start_turn("new-conversation");
        router.route("Third").await.unwrap();
        let requests = server.await.unwrap();
        assert!(requests[1].get("conversation_id").is_none());
        assert!(requests[2].get("conversation_id").is_none());
    }

    #[tokio::test]
    async fn only_unmatched_intents_reach_the_fallback() {
        let unmatched = json!({"response": {"response_type": "error", "data": {"code": "no_intent_match"}}});
        let mut failure = reply("error", "No such light");
        failure["response"]["data"] = json!({"code": "no_valid_targets"});
        let (url, server) = mock_server(vec![unmatched, failure]).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = HomeAssistantRouter::new(&url, "test-token", Fallback(calls.clone())).unwrap();
        assert_eq!(router.route("Tell me a story").await.unwrap(), "fallback: Tell me a story");
        assert_eq!(router.route("Turn on unknown light").await.unwrap(), "No such light");
        server.await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn acknowledges_only_successful_silent_actions() {
        let response = |kind, failed: Value| json!({
            "response": {
                "response_type": kind,
                "speech": {"plain": {"speech": ""}},
                "data": {"failed": failed}
            }
        });
        let (url, server) = mock_server(vec![
            response("action_done", json!([])),
            response("action_done", json!([{"name": "light"}])),
            response("error", json!([])),
            response("query_answer", json!([])),
        ]).await;
        let mut router = HomeAssistantRouter::new(
            &url, "test-token", Fallback(Arc::new(AtomicUsize::new(0)))
        ).unwrap().with_empty_action_ack(Some("Okay".into()));
        assert_eq!(router.route("First").await.unwrap(), "Okay");
        assert!(router.route("Second").await.is_err());
        assert!(router.route("Third").await.is_err());
        assert!(router.route("Fourth").await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn short_ack_preserves_failures_queries_and_follow_ups() {
        let response = |kind, failed: Value| json!({
            "response": {
                "response_type": kind,
                "speech": {"plain": {"speech": "Detailed response"}},
                "data": {"failed": failed}
            }
        });
        let mut follow_up = response("action_done", json!([]));
        follow_up["conversation_id"] = json!("next-turn");
        follow_up["continue_conversation"] = json!(true);
        let (url, server) = mock_server(vec![
            response("action_done", json!([])),
            response("action_done", json!([{"name": "light"}])),
            response("action_done", Value::Null),
            response("query_answer", json!([])),
            response("error", json!([])),
            follow_up,
            response("action_done", json!([])),
        ]).await;
        let mut router = HomeAssistantRouter::new(
            &url, "test-token", Fallback(Arc::new(AtomicUsize::new(0)))
        ).unwrap().with_empty_action_ack(Some("Okay".into())).with_short_action_ack(true);
        assert_eq!(router.route("First").await.unwrap(), "Okay");
        for _ in 0..5 {
            assert_eq!(router.route("Next").await.unwrap(), "Detailed response");
        }
        let mut normal = HomeAssistantRouter::new(
            &url, "test-token", Fallback(Arc::new(AtomicUsize::new(0)))
        ).unwrap().with_empty_action_ack(Some("Okay".into()));
        assert_eq!(normal.route("Last").await.unwrap(), "Detailed response");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn home_assistant_failure_does_not_retry_an_action_via_fallback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            assert_ne!(stream.read(&mut request).await.unwrap(), 0);
            stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = HomeAssistantRouter::new(
            &format!("http://{address}"), "test-token", Fallback(calls.clone())
        ).unwrap();
        assert!(router.route("Turn on the light").await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        server.await.unwrap();
    }

    #[test]
    fn rejects_invalid_credentials_and_urls() {
        let fallback = || Fallback(Arc::new(AtomicUsize::new(0)));
        assert!(HomeAssistantRouter::new("https://user:pass@example.com", "token", fallback()).is_err());
        assert!(HomeAssistantRouter::new("https://example.com?token=secret", "token", fallback()).is_err());
        assert!(HomeAssistantRouter::new("http://example.com", "", fallback()).is_err());
        let router = HomeAssistantRouter::new("https://example.com/ha%20proxy", "token", fallback()).unwrap();
        assert_eq!(router.endpoint.as_str(), "https://example.com/ha%20proxy/api/conversation/process");
    }
}
