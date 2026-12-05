//! End to end: the model asks for a Home Assistant service, ATom runs it and
//! sends the result back to the model. One mock server plays both the model API
//! and Home Assistant.

use atom_core::{Command, Config, Event, Integration, Kind, State};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, String) {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = socket.read(&mut chunk).await.unwrap();
        data.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&data).to_string();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .to_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            if data.len() >= end + 4 + length || n == 0 {
                let request_line = text.lines().next().unwrap().to_owned();
                return (request_line, text[end + 4..].to_owned());
            }
        }
        if n == 0 {
            return (String::new(), String::new());
        }
    }
}

fn sse(events: &[&str]) -> String {
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}data: [DONE]\n\n")
}

async fn serve(listener: TcpListener, service_calls: Arc<Mutex<Vec<String>>>) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let calls = service_calls.clone();
        tokio::spawn(async move {
            let (line, body) = read_request(&mut socket).await;
            let response = if line.starts_with("GET /api/ ") {
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
            } else if line.starts_with("POST /api/services/light/turn_on") {
                calls.lock().unwrap().push(body);
                let json = r#"[{"entity_id":"light.kitchen"}]"#;
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len())
            } else if line.starts_with("POST /v1/chat/completions") {
                if body.contains(r#""role":"tool""#) {
                    sse(&[r#"{"choices":[{"delta":{"content":"The kitchen light is on."}}]}"#])
                } else {
                    assert!(body.contains("home__call_service"), "tools missing from request: {body}");
                    sse(&[
                        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"home__call_service","arguments":"{\"domain\":\"light\","}}]}}]}"#,
                        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"service\":\"turn_on\",\"entity_id\":\"light.kitchen\"}"}}]}}]}"#,
                    ])
                }
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            };
            let _ = socket.write_all(response.as_bytes()).await;
        });
    }
}

#[test]
fn model_tool_call_reaches_home_assistant() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let service_calls = Arc::new(Mutex::new(Vec::new()));
    runtime.spawn(serve(listener, service_calls.clone()));

    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        api_key: String::new(),
        model: "test".into(),
        system_prompt: "test".into(),
    };
    let home = Integration::new(
        "Home",
        Kind::HomeAssistant { url: format!("http://127.0.0.1:{port}"), token: "secret".into() },
    );
    let home_id = home.id;
    let agent = atom_core::spawn(config, vec![home], || {});

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut connected = false;
    let (mut reply, mut tools_used, mut done) = (String::new(), Vec::new(), false);
    let mut sent = false;
    while Instant::now() < deadline && !done {
        match agent.try_recv() {
            Some(Event::Integrations(statuses)) => {
                connected = statuses.iter().any(|s| s.id == home_id && s.state == State::Connected { tools: 3 });
                if connected && !sent {
                    agent.send(Command::Send("turn on the kitchen light".into()));
                    sent = true;
                }
            }
            Some(Event::ToolCall(name)) => tools_used.push(name),
            Some(Event::Delta(text)) => reply.push_str(&text),
            Some(Event::Done) => done = true,
            Some(Event::Error(error)) => panic!("agent error: {error}"),
            Some(Event::Cleared) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }

    assert!(connected, "Home Assistant never connected");
    assert!(done, "reply never finished");
    assert_eq!(tools_used, ["call_service"]);
    assert_eq!(reply, "The kitchen light is on.");
    let calls = service_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains(r#""entity_id":"light.kitchen""#), "unexpected body: {}", calls[0]);
}
