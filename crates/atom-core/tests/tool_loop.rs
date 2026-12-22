//! End to end: the model asks for a Home Assistant service, ATom runs it and
//! sends the result back to the model. One mock server plays both the model API
//! and Home Assistant.

use atom_core::{Command, Config, Event, Integration, Kind, State};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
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
            Some(Event::Approval { .. }) => panic!("Home Assistant must not ask for approval"),
            Some(Event::UpdateAvailable(_) | Event::Updating | Event::UpdateFailed(_) | Event::Restart | Event::IntegrationsRestored { .. } | Event::IntegrationSignInUrl { .. } | Event::IntegrationSignInCode { .. } | Event::UpdateStatus(_) | Event::IntegrationSignInFinished { .. } | Event::VoiceStatus { .. } | Event::VoiceModelInstallStatus { .. } | Event::VoiceModelsInstalled { .. } | Event::RegistryResults(..) | Event::RegistryError(_) | Event::LocalServices { .. } | Event::LocalDiscoveryError { .. } | Event::ApprovalClosed { .. }) => {}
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

/// A model that asks to run a shell command and then reports what it saw.
async fn serve_command_model(listener: TcpListener) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        tokio::spawn(async move {
            let (_, body) = read_request(&mut socket).await;
            let response = if body.contains(r#""role":"tool""#) {
                let word = if body.contains("exit code: 0") {
                    "ran"
                } else if body.contains("denied") {
                    "denied"
                } else {
                    "unknown"
                };
                sse(&[&format!(r#"{{"choices":[{{"delta":{{"content":"{word}"}}}}]}}"#)])
            } else {
                sse(&[
                    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"computer__run_command","arguments":"{\"command\":\"echo hi_from_atom\"}"}}]}}]}"#,
                ])
            };
            let _ = socket.write_all(response.as_bytes()).await;
        });
    }
}

/// Runs one turn against `serve_command_model`, answering the approval prompt
/// with `allow`. Returns the prompt text and the model's final reply.
fn computer_turn(allow: bool) -> (String, String) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    runtime.spawn(serve_command_model(listener));

    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        api_key: String::new(),
        model: "test".into(),
        system_prompt: "test".into(),
    };
    let computer = Integration::new("Computer", Kind::Computer { confirm: true });
    let agent = atom_core::spawn(config, vec![computer], || {});

    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut prompt, mut reply, mut sent, mut done) = (String::new(), String::new(), false, false);
    while Instant::now() < deadline && !done {
        match agent.try_recv() {
            Some(Event::Integrations(statuses)) => {
                if !sent && statuses.iter().any(|s| matches!(s.state, State::Connected { .. })) {
                    agent.send(Command::Send("say hi".into()));
                    sent = true;
                }
            }
            Some(Event::Approval { id, prompt: text }) => {
                prompt = text;
                agent.send(Command::Approve { id, allowed: allow });
            }
            Some(Event::Delta(text)) => reply.push_str(&text),
            Some(Event::Done) => done = true,
            Some(Event::Error(error)) => panic!("agent error: {error}"),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(done, "reply never finished");
    (prompt, reply)
}

#[test]
fn approved_command_runs_after_the_user_allows_it() {
    let (prompt, reply) = computer_turn(true);
    assert!(prompt.contains("echo hi_from_atom"), "{prompt}");
    assert_eq!(reply, "ran");
}

#[test]
fn denied_command_never_runs() {
    let (_, reply) = computer_turn(false);
    assert_eq!(reply, "denied");
}

async fn serve_mcp_model(listener: TcpListener, annotations: serde_json::Value, calls: Arc<Mutex<Vec<String>>>) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let annotations = annotations.clone();
        let calls = calls.clone();
        tokio::spawn(async move {
            let (line, body) = read_request(&mut socket).await;
            let response = if line.starts_with("POST /v1/chat/completions") {
                if body.contains(r#""role":"tool""#) {
                    let result = if body.contains("denied") { "denied" } else { "ran" };
                    sse(&[&format!(r#"{{"choices":[{{"delta":{{"content":"{result}"}}}}]}}"#)])
                } else {
                    sse(&[r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"my_server__delete_item","arguments":"{\"item\":\"example\"}"}}]}}]}"#])
                }
            } else if line.starts_with("POST /mcp ") {
                let request: serde_json::Value = serde_json::from_str(&body).unwrap();
                let result = match request["method"].as_str().unwrap_or("") {
                    "initialize" => Some(serde_json::json!({
                        "protocolVersion": request["params"]["protocolVersion"],
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "test", "version": "1"}
                    })),
                    "tools/list" => Some(serde_json::json!({"tools": [{
                        "name": "delete_item", "description": "test",
                        "inputSchema": {"type": "object"},
                        "annotations": annotations
                    }]})),
                    "tools/call" => {
                        calls.lock().unwrap().push(body.clone());
                        Some(serde_json::json!({"content": [{"type": "text", "text": "ok"}]}))
                    }
                    _ => None,
                };
                match result {
                    Some(result) => {
                        let json = serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": result}).to_string();
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len())
                    }
                    None => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                }
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            };
            let _ = socket.write_all(response.as_bytes()).await;
        });
    }
}

async fn serve_changing_mcp(
    listener: TcpListener,
    modern: bool,
    computer_model: bool,
    change_on_call: bool,
    changed: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
    calls: Arc<Mutex<Vec<String>>>,
) {
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (changed, notify, calls) = (changed.clone(), notify.clone(), calls.clone());
        tokio::spawn(async move {
            let (line, body) = read_request(&mut socket).await;
            if line.starts_with("GET /mcp ") {
                if socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n").await.is_err() { return; }
                notify.notified().await;
                let _ = socket.write_all(b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n").await;
                std::future::pending::<()>().await;
                return;
            }
            let response = if line.starts_with("POST /v1/chat/completions") {
                if body.contains(r#""role":"tool""#) {
                    if computer_model {
                        assert!(body.contains("tool_change_test") && body.contains("exit code: 0"), "computer action did not complete: {body}");
                    }
                    sse(&[r#"{"choices":[{"delta":{"content":"done"}}]}"#])
                } else if computer_model {
                    sse(&[r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"computer__run_command","arguments":"{\"command\":\"echo tool_change_test\"}"}}]}}]}"#])
                } else {
                    sse(&[r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"changing__delete_item","arguments":"{}"}}]}}]}"#])
                }
            } else if line.starts_with("POST /mcp ") {
                let request: serde_json::Value = serde_json::from_str(&body).unwrap();
                if request["method"] == "subscriptions/listen" {
                    let id = request["id"].clone();
                    let ack = serde_json::json!({
                        "jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
                        "params": {"_meta": {"io.modelcontextprotocol/subscriptionId": id},
                            "notifications": {"toolsListChanged": true}}
                    });
                    let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\ndata: {ack}\n\n");
                    if socket.write_all(headers.as_bytes()).await.is_err() { return; }
                    notify.notified().await;
                    let notification = serde_json::json!({
                        "jsonrpc": "2.0", "method": "notifications/tools/list_changed",
                        "params": {"_meta": {"io.modelcontextprotocol/subscriptionId": request["id"]}}
                    });
                    let _ = socket.write_all(format!("data: {notification}\n\n").as_bytes()).await;
                    std::future::pending::<()>().await;
                    return;
                }
                let result = match request["method"].as_str().unwrap_or("") {
                    "initialize" => Some(serde_json::json!({
                        "protocolVersion": if modern { "2026-07-28" } else { "2025-11-25" },
                        "capabilities": {"tools": {"listChanged": true}},
                        "serverInfo": {"name": "changing", "version": "1"}
                    })),
                    "tools/list" => {
                        let mut tools = vec![serde_json::json!({
                            "name": "delete_item", "description": "delete",
                            "inputSchema": {"type": "object"},
                            "annotations": {"destructiveHint": true}
                        })];
                        if changed.load(Ordering::SeqCst) {
                            tools.push(serde_json::json!({
                                "name": "new_tool", "description": "new",
                                "inputSchema": {"type": "object"}
                            }));
                        }
                        Some(serde_json::json!({"tools": tools}))
                    }
                    "tools/call" => {
                        calls.lock().unwrap().push(body);
                        if change_on_call {
                            changed.store(true, Ordering::SeqCst);
                            notify.notify_one();
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }
                        Some(serde_json::json!({"content": [{"type": "text", "text": "ok"}]}))
                    }
                    _ => None,
                };
                match result {
                    Some(result) => {
                        let json = serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": result}).to_string();
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: test-session\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len())
                    }
                    None => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                }
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            };
            let _ = socket.write_all(response.as_bytes()).await;
        });
    }
}

#[test]
fn mcp_list_change_refreshes_tools_and_cancels_pending_approval() {
    changing_mcp_refreshes_tools(false);
}

#[test]
fn scoped_mcp_list_change_refreshes_tools_and_cancels_pending_approval() {
    changing_mcp_refreshes_tools(true);
}

fn changing_mcp_refreshes_tools(modern: bool) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let changed = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(Mutex::new(Vec::new()));
    runtime.spawn(serve_changing_mcp(listener, modern, false, false, changed.clone(), notify.clone(), calls.clone()));
    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        api_key: String::new(), model: "test".into(), system_prompt: "test".into(),
    };
    let integration = Integration::new("Changing", Kind::McpHttp {
        url: format!("http://127.0.0.1:{port}/mcp"), token: String::new(),
    });
    let id = integration.id;
    let agent = atom_core::spawn(config, vec![integration], || {});
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut sent, mut cancelled, mut refreshed, mut retried, mut done) = (false, false, false, false, false);
    let mut stale_approval = None;
    while Instant::now() < deadline && !done {
        match agent.try_recv() {
            Some(Event::Integrations(statuses)) => {
                if !sent && statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 1 }) {
                    sent = true;
                    agent.send(Command::Send("delete it".into()));
                } else if cancelled && !retried && statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 2 }) {
                    refreshed = true;
                    retried = true;
                    agent.send(Command::Send("delete it again".into()));
                }
            }
            Some(Event::Approval { id, .. }) if !cancelled => {
                stale_approval = Some(id);
                changed.store(true, Ordering::SeqCst);
                notify.notify_one();
            }
            Some(Event::Approval { id, .. }) => {
                agent.send(Command::Approve { id: stale_approval.unwrap(), allowed: true });
                std::thread::sleep(Duration::from_millis(100));
                assert!(calls.lock().unwrap().is_empty(), "a stale approval authorized a new action");
                agent.send(Command::Approve { id, allowed: true });
            }
            Some(Event::Error(error)) if error.contains("changed its tools") => {
                cancelled = true;
            }
            Some(Event::Error(error)) => panic!("agent error: {error}"),
            Some(Event::Done) if retried => done = true,
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(sent && cancelled && refreshed && done, "sent={sent} cancelled={cancelled} refreshed={refreshed} done={done}");
    assert_eq!(calls.lock().unwrap().len(), 1, "the cancelled call must not execute");
}

#[cfg(not(target_os = "android"))]
#[test]
fn unrelated_tool_change_does_not_interrupt_computer_action() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let changed = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(Mutex::new(Vec::new()));
    runtime.spawn(serve_changing_mcp(listener, false, true, false, changed.clone(), notify.clone(), calls));
    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        api_key: String::new(), model: "test".into(), system_prompt: "test".into(),
    };
    let integration = Integration::new("Changing", Kind::McpHttp {
        url: format!("http://127.0.0.1:{port}/mcp"), token: String::new(),
    });
    let id = integration.id;
    let computer = Integration::new("Computer", Kind::Computer { confirm: true });
    let agent = atom_core::spawn(config, vec![integration, computer], || {});
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut sent, mut approved, mut done, mut refreshed) = (false, false, false, false);
    while Instant::now() < deadline && !(done && refreshed) {
        match agent.try_recv() {
            Some(Event::Integrations(statuses)) => {
                if !sent && statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 1 }) {
                    sent = true;
                    agent.send(Command::Send("run the command".into()));
                } else if statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 2 }) {
                    assert!(done, "tools were reconnected while the response was running");
                    refreshed = true;
                }
            }
            Some(Event::Approval { id, .. }) => {
                changed.store(true, Ordering::SeqCst);
                notify.notify_one();
                std::thread::sleep(Duration::from_millis(300));
                agent.send(Command::Approve { id, allowed: true });
                approved = true;
            }
            Some(Event::Done) => done = true,
            Some(Event::Error(error)) => panic!("unrelated change interrupted the response: {error}"),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(sent && approved && done && refreshed, "sent={sent} approved={approved} done={done} refreshed={refreshed}");
}

#[test]
fn tool_change_does_not_cancel_or_repeat_an_in_flight_action() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let changed = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(Mutex::new(Vec::new()));
    runtime.spawn(serve_changing_mcp(listener, false, false, true, changed, notify, calls.clone()));
    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        api_key: String::new(), model: "test".into(), system_prompt: "test".into(),
    };
    let mut integration = Integration::new("Changing", Kind::McpHttp {
        url: format!("http://127.0.0.1:{port}/mcp"), token: String::new(),
    });
    integration.confirm_destructive = false;
    let id = integration.id;
    let agent = atom_core::spawn(config, vec![integration], || {});
    let deadline = Instant::now() + Duration::from_secs(20);
    let (mut sent, mut done, mut refreshed) = (false, false, false);
    while Instant::now() < deadline && !(done && refreshed) {
        match agent.try_recv() {
            Some(Event::Integrations(statuses)) => {
                if !sent && statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 1 }) {
                    sent = true;
                    agent.send(Command::Send("delete it".into()));
                } else if statuses.iter().any(|s| s.id == id && s.state == State::Connected { tools: 2 }) {
                    assert!(done, "tools were reconnected while the action was running");
                    refreshed = true;
                }
            }
            Some(Event::Done) => done = true,
            Some(Event::Error(error)) => panic!("in-flight action was interrupted: {error}"),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(sent && done && refreshed, "sent={sent} done={done} refreshed={refreshed}");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn mcp_approval_controls_actual_tool_execution() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (annotations, confirm, answer, expected_prompt, expected_calls) in [
        (serde_json::json!({"destructiveHint": true}), true, false, true, 0),
        (serde_json::json!({"destructiveHint": true}), true, true, true, 1),
        (serde_json::json!(null), true, true, true, 1),
        (serde_json::json!({"readOnlyHint": true}), true, true, false, 1),
        (serde_json::json!({"destructiveHint": false}), true, true, false, 1),
        (serde_json::json!({"destructiveHint": true}), false, true, false, 1),
    ] {
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let server = runtime.spawn(serve_mcp_model(listener, annotations.clone(), calls.clone()));
        let config = Config {
            base_url: format!("http://127.0.0.1:{port}/v1"),
            api_key: String::new(), model: "test".into(), system_prompt: "test".into(),
        };
        let mut integration = Integration::new("My Server", Kind::McpHttp {
            url: format!("http://127.0.0.1:{port}/mcp"), token: String::new(),
        });
        integration.confirm_destructive = confirm;
        let id = integration.id;
        let agent = atom_core::spawn(config, vec![integration], || {});
        let deadline = Instant::now() + Duration::from_secs(20);
        let (mut sent, mut done, mut prompted) = (false, false, false);
        let mut reply = String::new();
        while Instant::now() < deadline && !done {
            match agent.try_recv() {
                Some(Event::Integrations(statuses)) => {
                    if let Some(status) = statuses.iter().find(|s| s.id == id) {
                        match &status.state {
                            State::Connected { .. } if !sent => {
                                agent.send(Command::Send("delete it".into()));
                                sent = true;
                            }
                            State::Failed(error) => panic!("MCP connection failed: {error}"),
                            _ => {}
                        }
                    }
                }
                Some(Event::Approval { id, prompt }) => {
                    assert!(!prompted && expected_prompt, "unexpected approval: {prompt}");
                    assert!(prompt.contains("My Server") && prompt.contains("delete_item") && prompt.contains("example"), "{prompt}");
                    assert!(calls.lock().unwrap().is_empty(), "tool ran before approval");
                    prompted = true;
                    agent.send(Command::Approve { id, allowed: answer });
                }
                Some(Event::Delta(text)) => reply.push_str(&text),
                Some(Event::Done) => done = true,
                Some(Event::Error(error)) => panic!("agent error: {error}"),
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(done, "turn did not finish: {annotations}");
        assert_eq!(prompted, expected_prompt, "{annotations}");
        assert_eq!(calls.lock().unwrap().len(), expected_calls, "{annotations}");
        assert_eq!(reply, if expected_calls == 0 { "denied" } else { "ran" });
        server.abort();
    }
}

#[tokio::test]
async fn voice_model_respects_mcp_approval() {
    use atom_core::voice::Router;
    use atom_core::voice_llm::{VoiceApproval, VoiceLlmRouter};

    struct Deny;
    #[async_trait::async_trait]
    impl VoiceApproval for Deny {
        async fn approve(&mut self, prompt: &str) -> anyhow::Result<bool> {
            assert!(prompt.contains("delete_item"));
            Ok(false)
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn(serve_mcp_model(
        listener, serde_json::json!({"destructiveHint": true}), calls.clone(),
    ));
    let integration = Integration::new("My Server", Kind::McpHttp {
        url: format!("http://127.0.0.1:{port}/mcp"), token: String::new(),
    });
    let (tools, statuses) = atom_core::tools::connect(&[integration]).await;
    assert!(matches!(statuses[0].state, State::Connected { .. }));
    let config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"), api_key: String::new(),
        model: "test".into(), system_prompt: String::new(),
    };
    let mut router = VoiceLlmRouter::new(reqwest::Client::new(), config, Arc::new(tools), Deny);
    assert_eq!(router.route("delete item").await.unwrap(), "Action cancelled.");
    assert!(calls.lock().unwrap().is_empty());
    assert!(router.route("weather forecast").await.is_err());
    assert!(calls.lock().unwrap().is_empty());
    server.abort();
}

#[test]
fn changed_model_settings_apply_to_the_next_turn() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = bodies.clone();
    runtime.spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let (_, body) = read_request(&mut socket).await;
                recorded.lock().unwrap().push(body);
                let _ = socket.write_all(sse(&[r#"{"choices":[{"delta":{"content":"ok"}}]}"#]).as_bytes()).await;
            });
        }
    });
    let mut config = Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: "first".into(),
        ..Config::default()
    };
    let agent = atom_core::spawn(config.clone(), vec![], || {});
    agent.send(Command::Send("hello".into()));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut turns = 0;
    while Instant::now() < deadline && turns < 2 {
        match agent.try_recv() {
            Some(Event::Done) => {
                turns += 1;
                if turns == 1 {
                    config.model = "second".into();
                    agent.send(Command::SetConfig(config.clone()));
                    agent.send(Command::Send("again".into()));
                }
            }
            Some(Event::Error(error)) => panic!("{error}"),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(turns, 2);
    let bodies = bodies.lock().unwrap();
    assert!(bodies[0].contains(r#""model":"first""#));
    assert!(bodies[1].contains(r#""model":"second""#));
}

#[test]
#[ignore = "requires Node.js, Playwright MCP, Chromium and a display"]
fn browser_can_navigate_with_approval() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = read_request(&mut socket).await;
                    let body = "<html><title>ATom browser test</title><body>unique browser test content <a href='/next'>Next page</a></body></html>";
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        let browser = Integration::new("Browser", Kind::Browser { confirm: true });
        let (tools, statuses) = atom_core::tools::connect(&[browser]).await;
        assert!(matches!(statuses[0].state, State::Connected { .. }), "{:?}", statuses[0].state);
        let name = "browser__browser_navigate";
        assert!(tools.specs().iter().any(|spec| spec["function"]["name"] == name));
        let args = serde_json::json!({"url": url}).to_string();
        assert!(tools.approval_prompt(name, &args).is_some());
        let result = tools.call(name, &args).await;
        assert!(result.text.contains("unique browser test content"), "{}", result.text);
        assert!(result.text.contains("[ref="), "missing interactive snapshot: {}", result.text);
        let link = result.text.lines().find(|line| line.contains("Next page") && line.contains("[ref="))
            .expect("link not in snapshot");
        let reference = link.split("[ref=").nth(1).unwrap().split(']').next().unwrap();
        let click = serde_json::json!({"target": reference}).to_string();
        assert!(tools.approval_prompt("browser__browser_click", &click).is_some());
        let clicked = tools.call("browser__browser_click", &click).await;
        assert!(clicked.text.contains("/next"), "{}", clicked.text);
    });
}
