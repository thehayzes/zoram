use crate::{llm, Command, Config, Event, Message, Role};
use futures_util::{Stream, StreamExt};
use std::pin::Pin;
use std::sync::mpsc;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

type Wake = Box<dyn Fn() + Send + Sync>;
type ReplyStream = Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>;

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
pub fn spawn(config: Config, wake: impl Fn() + Send + Sync + 'static) -> AgentHandle {
    let (command_tx, command_rx) = unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel();
    let wake: Wake = Box::new(wake);

    std::thread::Builder::new()
        .name("atom-agent".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to start the async runtime");
            runtime.block_on(run(config, command_rx, event_tx, wake));
        })
        .expect("failed to start the agent thread");

    AgentHandle { commands: command_tx, events: event_rx }
}

struct Agent {
    config: Config,
    client: reqwest::Client,
    history: Vec<Message>,
    stream: Option<ReplyStream>,
    partial: String,
    events: mpsc::Sender<Event>,
    wake: Wake,
}

impl Agent {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn start_reply(&mut self, text: String) {
        self.finish_reply(false);
        self.history.push(Message::new(Role::User, text));
        let mut messages = vec![Message::new(Role::System, self.config.system_prompt.clone())];
        messages.extend(self.history.iter().cloned());
        self.stream = Some(Box::pin(llm::stream_chat(self.client.clone(), &self.config, messages)));
    }

    /// Ends the current reply, keeping any received text in the history.
    fn finish_reply(&mut self, notify: bool) {
        if self.stream.take().is_none() {
            return;
        }
        let text = std::mem::take(&mut self.partial);
        if !text.is_empty() {
            self.history.push(Message::new(Role::Assistant, text));
        }
        if notify {
            self.emit(Event::Done);
        }
    }

    fn on_chunk(&mut self, chunk: Option<anyhow::Result<String>>) {
        match chunk {
            Some(Ok(delta)) => {
                self.partial.push_str(&delta);
                self.emit(Event::Delta(delta));
            }
            Some(Err(error)) => {
                self.finish_reply(false);
                self.emit(Event::Error(format!("{error:#}")));
            }
            None => self.finish_reply(true),
        }
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Send(text) => self.start_reply(text),
            Command::Cancel => self.finish_reply(true),
            Command::Clear => {
                self.finish_reply(false);
                self.history.clear();
                self.emit(Event::Cleared);
            }
        }
    }
}

async fn run(
    config: Config,
    mut commands: UnboundedReceiver<Command>,
    events: mpsc::Sender<Event>,
    wake: Wake,
) {
    let mut agent = Agent {
        config,
        client: reqwest::Client::new(),
        history: Vec::new(),
        stream: None,
        partial: String::new(),
        events,
        wake,
    };

    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => agent.on_command(command),
                None => break,
            },
            chunk = async { agent.stream.as_mut().unwrap().next().await }, if agent.stream.is_some() => {
                agent.on_chunk(chunk);
            }
        }
    }
}
