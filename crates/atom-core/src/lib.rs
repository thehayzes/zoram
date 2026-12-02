//! UI-independent core of ATom: configuration, the model client and the agent loop.
//! Front ends talk to the core only through [`AgentHandle`].

pub mod agent;
pub mod config;
pub mod llm;
pub mod protocol;

pub use agent::{spawn, AgentHandle};
pub use config::Config;
pub use protocol::{Command, Event, Message, Role};
