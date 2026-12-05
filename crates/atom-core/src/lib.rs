//! UI-independent core of ATom: configuration, the model client, integrations
//! and the agent loop. Front ends talk to the core only through [`AgentHandle`].

pub mod agent;
pub mod config;
pub mod integrations;
pub mod llm;
pub mod protocol;
pub mod tools;

pub use agent::{spawn, AgentHandle};
pub use config::Config;
pub use integrations::{Integration, IntegrationStatus, Kind, State};
pub use protocol::{Command, Event, Message, Role, ToolCall};
