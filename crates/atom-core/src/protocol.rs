use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into() }
    }
}

/// Requests from a front end to the agent.
#[derive(Debug, Clone)]
pub enum Command {
    Send(String),
    /// Stop the reply that is currently streaming, keeping what was received.
    Cancel,
    /// Forget the conversation.
    Clear,
}

/// Updates from the agent to a front end.
#[derive(Debug, Clone)]
pub enum Event {
    /// A chunk of the assistant reply.
    Delta(String),
    /// The reply finished or was cancelled.
    Done,
    Error(String),
    Cleared,
}
