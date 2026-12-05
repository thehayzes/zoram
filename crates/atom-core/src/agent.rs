use crate::integrations::{self, Integration, IntegrationStatus, State};
use crate::tools::{self, Tools};
use crate::{llm, Command, Config, Event, Message, Role};
use futures_util::StreamExt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{mpsc, Arc, Mutex};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

/// Upper bound on model→tool→model round trips for a single user message.
const MAX_STEPS: usize = 10;

type History = Arc<Mutex<Vec<Message>>>;
type Turn = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A front end's connection to the agent running on its own thread.
pub struct AgentHandle {
    commands: UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
}

impl AgentHandle {
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Returns the next pending event without blocking.
    pub fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

/// Starts the agent on a dedicated thread with its own Tokio runtime.
/// `wake` is called after every event so a UI can repaint.
pub fn spawn(
    config: Config,
    integrations: Vec<Integration>,
    wake: impl Fn() + Send + Sync + 'static,
) -> AgentHandle {
    let (command_tx, command_rx) = unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel();
    let emitter = Emitter { events: event_tx, wake: Arc::new(wake) };

    std::thread::Builder::new()
        .name("atom-agent".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to start the async runtime");
            runtime.block_on(run(config, integrations, command_rx, emitter));
        })
        .expect("failed to start the agent thread");

    AgentHandle { commands: command_tx, events: event_rx }
}

#[derive(Clone)]
struct Emitter {
    events: mpsc::Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Emitter {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }
}

struct Agent {
    config: Config,
    client: reqwest::Client,
    history: History,
    tools: Arc<Tools>,
    turn: Option<Turn>,
    connecting: Option<JoinHandle<()>>,
    integrations: Vec<Integration>,
    emitter: Emitter,
    connected: UnboundedSender<(Tools, Vec<IntegrationStatus>)>,
}

impl Agent {
    fn start_turn(&mut self, text: String) {
        self.end_turn();
        self.history.lock().unwrap().push(Message::new(Role::User, text));
        self.turn = Some(Box::pin(run_turn(
            self.client.clone(),
            self.config.clone(),
            self.history.clone(),
            self.tools.clone(),
            self.emitter.clone(),
        )));
    }

    /// Drops the running turn (cancelling any request or tool call) and repairs the history.
    fn end_turn(&mut self) -> bool {
        let was_running = self.turn.take().is_some();
        sanitize(&mut self.history.lock().unwrap());
        was_running
    }

    fn set_integrations(&mut self, integrations: Vec<Integration>) {
        if let Err(error) = integrations::save(&integrations) {
            self.emitter.emit(Event::Error(format!("Could not save integrations: {error:#}")));
        }
        self.integrations = integrations;
        self.reconnect();
    }

    fn reconnect(&mut self) {
        if let Some(previous) = self.connecting.take() {
            previous.abort();
        }
        let pending = self
            .integrations
            .iter()
            .map(|i| IntegrationStatus {
                id: i.id,
                state: if i.enabled { State::Connecting } else { State::Disabled },
            })
            .collect();
        self.emitter.emit(Event::Integrations(pending));

        let list = self.integrations.clone();
        let done = self.connected.clone();
        self.connecting = Some(tokio::spawn(async move {
            let _ = done.send(tools::connect(&list).await);
        }));
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Send(text) => self.start_turn(text),
            Command::Cancel => {
                if self.end_turn() {
                    self.emitter.emit(Event::Done);
                }
            }
            Command::Clear => {
                self.end_turn();
                self.history.lock().unwrap().clear();
                self.emitter.emit(Event::Cleared);
            }
            Command::SetIntegrations(list) => self.set_integrations(list),
        }
    }
}

async fn run(
    config: Config,
    integrations: Vec<Integration>,
    mut commands: UnboundedReceiver<Command>,
    emitter: Emitter,
) {
    let (connected_tx, mut connected_rx) = unbounded_channel();
    let mut agent = Agent {
        config,
        client: reqwest::Client::new(),
        history: Arc::default(),
        tools: Arc::default(),
        turn: None,
        connecting: None,
        integrations,
        emitter,
        connected: connected_tx,
    };
    agent.reconnect();

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => agent.on_command(command),
                None => break,
            },
            Some((tools, statuses)) = connected_rx.recv() => {
                agent.tools = Arc::new(tools);
                agent.emitter.emit(Event::Integrations(statuses));
            }
            () = async { agent.turn.as_mut().unwrap().as_mut().await }, if agent.turn.is_some() => {
                agent.end_turn();
            }
        }
    }
}

/// One user message: stream the reply, run any requested tools, and repeat
/// until the model answers without asking for tools.
async fn run_turn(client: reqwest::Client, config: Config, history: History, tools: Arc<Tools>, emitter: Emitter) {
    for _ in 0..MAX_STEPS {
        let messages = {
            let mut history = history.lock().unwrap();
            let mut messages = vec![Message::new(Role::System, config.system_prompt.clone())];
            messages.extend(history.iter().cloned());
            history.push(Message::new(Role::Assistant, ""));
            messages
        };

        let mut calls = Vec::new();
        let mut stream = Box::pin(llm::stream_chat(client.clone(), &config, messages, tools.specs()));
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(llm::Chunk::Text(text)) => {
                    if let Some(last) = history.lock().unwrap().last_mut() {
                        last.content.push_str(&text);
                    }
                    emitter.emit(Event::Delta(text));
                }
                Ok(llm::Chunk::ToolCalls(requested)) => calls = requested,
                Err(error) => {
                    emitter.emit(Event::Error(format!("{error:#}")));
                    return;
                }
            }
        }

        if calls.is_empty() {
            emitter.emit(Event::Done);
            return;
        }

        if let Some(last) = history.lock().unwrap().last_mut() {
            last.tool_calls = calls.clone();
        }
        for call in calls {
            emitter.emit(Event::ToolCall(tools.display_name(&call.function.name)));
            let output = tools.call(&call.function.name, &call.function.arguments).await;
            history.lock().unwrap().push(Message::tool_result(call.id, output));
        }
    }
    emitter.emit(Event::Error(format!("Stopped after {MAX_STEPS} tool steps without a final answer.")));
}

/// Removes a half-finished reply so the history stays valid for the next request:
/// an empty assistant message, or tool calls that never got all their results.
fn sanitize(history: &mut Vec<Message>) {
    if let Some(i) = history.iter().rposition(|m| m.role == Role::Assistant && !m.tool_calls.is_empty()) {
        let answered = history[i + 1..].iter().filter(|m| m.role == Role::Tool).count();
        if answered < history[i].tool_calls.len() {
            history.truncate(i);
        }
    }
    if matches!(history.last(), Some(m) if m.role == Role::Assistant && m.content.is_empty() && m.tool_calls.is_empty()) {
        history.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{FunctionCall, ToolCall};

    fn assistant_with_call() -> Message {
        let mut m = Message::new(Role::Assistant, "");
        m.tool_calls = vec![ToolCall {
            id: "1".into(),
            kind: "function".into(),
            function: FunctionCall { name: "x".into(), arguments: "{}".into() },
        }];
        m
    }

    #[test]
    fn drops_unanswered_tool_calls_and_empty_replies() {
        let mut history = vec![Message::new(Role::User, "hi"), assistant_with_call()];
        sanitize(&mut history);
        assert_eq!(history.len(), 1);

        let mut history = vec![Message::new(Role::User, "hi"), Message::new(Role::Assistant, "")];
        sanitize(&mut history);
        assert_eq!(history.len(), 1);
    }

    #[test]
    fn keeps_complete_tool_exchanges_and_partial_text() {
        let mut history = vec![
            Message::new(Role::User, "hi"),
            assistant_with_call(),
            Message::tool_result("1", "ok"),
            Message::new(Role::Assistant, "partial"),
        ];
        sanitize(&mut history);
        assert_eq!(history.len(), 4);
    }
}
