use crate::integrations::{Integration, IntegrationStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON-encoded arguments, exactly as the model produced them.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: FunctionCall,
}

fn function_type() -> String {
    "function".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Base64 PNG images attached to the message. Sent to the model as
    /// `image_url` parts, never stored in the serialized form of the message.
    #[serde(skip)]
    pub images: Vec<String>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), tool_calls: Vec::new(), tool_call_id: None, images: Vec::new() }
    }

    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            images: Vec::new(),
        }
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
    /// Replace the full list of integrations: saves it and reconnects them.
    SetIntegrations(Vec<Integration>),
    /// Apply saved model settings to future turns.
    SetConfig(crate::Config),
    /// Restart satellite connections after voice settings have been saved.
    ReloadVoice,
    /// Download the default voice models after the user requests installation.
    InstallVoiceModels,
    CancelVoiceModelInstall,
    SignInIntegration { id: uuid::Uuid, attempt: uuid::Uuid },
    CancelIntegrationSignIn { id: uuid::Uuid, attempt: uuid::Uuid },
    /// The user's answer to an [`Event::Approval`] request.
    Approve { id: uuid::Uuid, allowed: bool },
    /// Download and install the update announced by [`Event::UpdateAvailable`].
    InstallUpdate,
    /// Look for a new release now and report the result with [`Event::UpdateStatus`].
    CheckForUpdates,
    SearchRegistry(String),
    DiscoverLocalServices { id: uuid::Uuid, kind: crate::discovery::DiscoveryKind },
    CancelLocalDiscovery { id: uuid::Uuid },
}

/// Updates from the agent to a front end.
#[derive(Debug, Clone)]
pub enum Event {
    /// A chunk of the assistant reply.
    Delta(String),
    /// The model is running a tool (display name).
    ToolCall(String),
    /// The reply finished or was cancelled.
    Done,
    Error(String),
    Cleared,
    /// Connection state of every integration.
    Integrations(Vec<IntegrationStatus>),
    IntegrationsRestored { integrations: Vec<Integration>, error: String },
    /// The model wants to do something that needs the user's permission
    /// (text describing it). The turn waits for [`Command::Approve`].
    Approval { id: uuid::Uuid, prompt: String },
    /// An approval was answered or cancelled; dismiss only the matching prompt.
    ApprovalClosed { id: uuid::Uuid },
    /// A newer release exists (its version).
    UpdateAvailable(String),
    /// Result of a check or installation that the user should read.
    UpdateStatus(String),
    /// The update is being downloaded and installed.
    Updating,
    /// The update failed; the app keeps running.
    UpdateFailed(String),
    /// The update is installed; the front end should exit so the new version starts.
    Restart,
    IntegrationSignInUrl { id: uuid::Uuid, attempt: uuid::Uuid, url: String },
    /// A one-time code the user must type at the sign-in page (device flow).
    IntegrationSignInCode { id: uuid::Uuid, attempt: uuid::Uuid, code: String },
    IntegrationSignInFinished { id: uuid::Uuid, attempt: uuid::Uuid, result: Result<(), String> },
    /// A native voice satellite connection status.
    VoiceStatus { name: String, status: String },
    VoiceModelInstallStatus { status: String, busy: bool },
    VoiceModelsInstalled { vad_model: String, stt_model: String, tts_voice: String },
    RegistryResults(Vec<(String, Option<String>, Vec<String>)>),
    RegistryError(String),
    LocalServices { id: uuid::Uuid, kind: crate::discovery::DiscoveryKind, services: Vec<crate::discovery::LocalService> },
    LocalDiscoveryError { id: uuid::Uuid, kind: crate::discovery::DiscoveryKind, error: String },
}
