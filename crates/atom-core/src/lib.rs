//! UI-independent core of ATom: configuration, the model client, integrations
//! and the agent loop. Front ends talk to the core only through [`AgentHandle`].

pub mod agent;
pub mod catalog;
pub mod config;
pub mod integrations;
pub mod llm;
pub mod login;
pub mod memory;
pub mod oauth;
pub mod protocol;
pub mod tools;
pub mod update;
pub mod voice;
pub mod voice_config;
pub mod voice_llm;
#[cfg(feature = "voice")]
pub mod voice_engine;

pub use agent::{spawn, AgentHandle};
pub use config::Config;
pub use integrations::{Integration, IntegrationStatus, Kind, State};
pub use protocol::{Command, Event, Message, Role, ToolCall};

#[cfg(target_os = "android")]
pub mod android {
    use std::{path::PathBuf, sync::OnceLock};

    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

    pub fn set_data_dir(path: PathBuf) -> Result<(), PathBuf> {
        if DATA_DIR.get().is_some_and(|existing| existing == &path) {
            return Ok(());
        }
        DATA_DIR.set(path)
    }

    pub(crate) fn data_dir() -> Option<PathBuf> {
        DATA_DIR.get().cloned()
    }
}
