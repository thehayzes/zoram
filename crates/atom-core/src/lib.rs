//! UI-independent core of ATom: configuration, the model client, integrations
//! and the agent loop. Front ends talk to the core only through [`AgentHandle`].

pub mod agent;
pub mod catalog;
pub mod config;
mod credentials;
pub mod discovery;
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
#[cfg(feature = "voice-onnx")]
pub mod voice_onnx;
#[cfg(feature = "voice-onnx")]
pub mod voice_models;

pub use agent::{spawn, AgentHandle};
pub use config::Config;
pub use integrations::{Integration, IntegrationStatus, Kind, State};
pub use protocol::{Command, Event, Message, Role, ToolCall};

#[cfg(target_os = "android")]
pub mod android {
    use std::{path::PathBuf, sync::OnceLock};

    static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    static NATIVE_LIB_DIR: OnceLock<PathBuf> = OnceLock::new();
    static SECURE_STORAGE: OnceLock<Box<dyn SecureStorage>> = OnceLock::new();

    pub trait SecureStorage: Send + Sync {
        fn encrypt(&self, context: &str, plaintext: &[u8]) -> anyhow::Result<Vec<u8>>;
        fn decrypt(&self, context: &str, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>>;
    }

    pub fn set_secure_storage(storage: Box<dyn SecureStorage>) {
        SECURE_STORAGE.get_or_init(|| storage);
    }

    pub(crate) fn encrypt(context: &str, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        use anyhow::Context;
        SECURE_STORAGE.get().context("Android secure storage is not initialized")?.encrypt(context, plaintext)
    }

    pub(crate) fn decrypt(context: &str, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>> {
        use anyhow::Context;
        SECURE_STORAGE.get().context("Android secure storage is not initialized")?.decrypt(context, ciphertext)
    }

    pub fn set_data_dir(path: PathBuf) -> Result<(), PathBuf> {
        if DATA_DIR.get().is_some_and(|existing| existing == &path) {
            return Ok(());
        }
        DATA_DIR.set(path)
    }

    pub(crate) fn data_dir() -> Option<PathBuf> {
        DATA_DIR.get().cloned()
    }

    pub fn set_native_lib_dir(path: PathBuf) -> Result<(), PathBuf> {
        if NATIVE_LIB_DIR.get().is_some_and(|existing| existing == &path) {
            return Ok(());
        }
        NATIVE_LIB_DIR.set(path)
    }

    #[cfg(feature = "voice-onnx")]
    pub(crate) fn native_lib_dir() -> Option<PathBuf> {
        NATIVE_LIB_DIR.get().cloned()
    }
}
