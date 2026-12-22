//! Window UI. Everything visual lives in this module so it can be reworked
//! without touching the tray or the core.

mod chat;
mod integrations;
mod theme;

use crate::tray::{self, Tray};
use atom_core::{AgentHandle, Command, Config, Event, Integration, IntegrationStatus, Role, State};
use atom_core::discovery::{DiscoveryKind, LocalService};
use eframe::egui;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use uuid::Uuid;

pub struct ChatMessage {
    pub role: Role,
    pub text: String,
}

struct SignIn {
    id: Uuid,
    attempt: Uuid,
    url: Option<String>,
    code: Option<String>,
}

struct ApiKeyPrompt {
    id: Uuid,
    key: String,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Chat,
    Integrations,
}

pub struct AtomApp {
    agent: AgentHandle,
    _tray: Tray,
    view: View,
    messages: Vec<ChatMessage>,
    input: String,
    config: Config,
    model_config: Option<Config>,
    catalog_query: String,
    registry_results: Vec<(String, Option<String>, Vec<String>)>,
    voice_config: atom_core::voice_config::VoiceConfig,
    voice_load_error: Option<String>,
    voice_editor: Option<VoiceEditor>,
    voice_status: HashMap<String, String>,
    voice_model_status: Option<String>,
    voice_model_installing: bool,
    discovery_pending: Option<(Uuid, DiscoveryKind)>,
    local_services: Option<(DiscoveryKind, Vec<LocalService>)>,
    discovery_error: Option<(DiscoveryKind, String)>,
    sign_in: Option<SignIn>,
    pending_auth_discovery: Option<Uuid>,
    sign_in_error: Option<String>,
    api_key_prompt: Option<ApiKeyPrompt>,
    busy: bool,
    error: Option<String>,
    integrations: Vec<Integration>,
    integration_load_error: Option<String>,
    statuses: HashMap<Uuid, State>,
    editor: Option<integrations::Editor>,
    confirm_delete: Option<Uuid>,
    /// An action the model wants to take, waiting for the user to allow or deny it.
    approval: Option<(uuid::Uuid, String)>,
    /// Version of a newer release that can be installed.
    update: Option<String>,
    updating: bool,
    update_status: Option<String>,
}

#[derive(Clone, Default)]
pub struct VoiceEditor {
    pub index: Option<usize>,
    pub satellite_name: String,
    pub satellite_host: String,
    pub satellite_port: String,
    pub satellite_room: String,
    pub satellite_ha_device_id: String,
    pub satellite_psk: String,
}

impl AtomApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        integrations: Vec<Integration>,
        integration_load_error: Option<String>,
    ) -> Self {
        theme::apply(&cc.egui_ctx);

        let ctx = cc.egui_ctx.clone();
        crate::single::set_context(ctx.clone());
        let agent = atom_core::spawn(config.clone(), integrations.clone(), {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        let (voice_config, voice_load_error) = match atom_core::voice_config::VoiceConfig::load() {
            Ok(config) => (config, None),
            Err(error) => (atom_core::voice_config::VoiceConfig::default(), Some(format!("{error:#}"))),
        };

        Self {
            agent,
            _tray: tray::start(ctx),
            view: View::Chat,
            messages: Vec::new(),
            input: String::new(),
            config,
            model_config: None,
            catalog_query: String::new(),
            registry_results: Vec::new(),
            voice_config,
            voice_load_error,
            voice_editor: None,
            voice_status: HashMap::new(),
            voice_model_status: None,
            voice_model_installing: false,
            discovery_pending: None,
            local_services: None,
            discovery_error: None,
            sign_in: None,
            pending_auth_discovery: None,
            sign_in_error: None,
            api_key_prompt: None,
            busy: false,
            error: integration_load_error.clone(),
            integrations,
            integration_load_error,
            statuses: HashMap::new(),
            editor: None,
            confirm_delete: None,
            approval: None,
            update: None,
            updating: false,
            update_status: None,
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Some(event) = self.agent.try_recv() {
            match event {
                Event::Delta(delta) => match self.messages.last_mut() {
                    Some(last) if last.role == Role::Assistant && self.busy => last.text.push_str(&delta),
                    _ => self.messages.push(ChatMessage { role: Role::Assistant, text: delta }),
                },
                Event::ToolCall(name) => {
                    self.messages.push(ChatMessage { role: Role::Tool, text: format!("Using {name}…") });
                }
                Event::Done => {
                    self.busy = false;
                }
                Event::UpdateAvailable(version) => {
                    self.update = Some(version);
                    self.update_status = None;
                }
                Event::UpdateStatus(message) => {
                    self.updating = false;
                    self.update_status = Some(message);
                }
                Event::Updating => self.updating = true,
                Event::UpdateFailed(message) => {
                    self.updating = false;
                    self.error = Some(format!("Update failed: {message}"));
                }
                Event::Restart => {
                    // Exit for real so the freshly installed version can start.
                    tray::QUITTING.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Event::Approval { id, prompt } => {
                    self.approval = Some((id, prompt));
                    self.view = View::Chat;
                    // The window may be hidden in the tray; the user has to see this.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Event::ApprovalClosed { id } => {
                    if self.approval.as_ref().is_some_and(|(current, _)| *current == id) {
                        self.approval = None;
                    }
                }
                Event::Error(message) => {
                    self.busy = false;
                    self.error = Some(message);
                }
                Event::Cleared => {
                    self.messages.clear();
                    self.busy = false;
                    self.error = None;
                }
                Event::Integrations(statuses) => {
                    if let Some(id) = sign_in_on_challenge(&mut self.pending_auth_discovery, &statuses) {
                        integrations::start_sign_in(self, id);
                    }
                    self.statuses = statuses.into_iter().map(|s| (s.id, s.state)).collect();
                }
                Event::IntegrationsRestored { integrations, error } => {
                    self.integrations = integrations;
                    if !error.is_empty() {
                        self.pending_auth_discovery = None;
                        self.error = Some(error);
                    }
                }
                Event::IntegrationSignInUrl { id, attempt, url } => {
                    if let Some(sign_in) = self.sign_in.as_mut().filter(|s| s.id == id && s.attempt == attempt) {
                        ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                        sign_in.url = Some(url);
                    }
                }
                Event::IntegrationSignInCode { id, attempt, code } => {
                    if let Some(sign_in) = self.sign_in.as_mut().filter(|s| s.id == id && s.attempt == attempt) {
                        sign_in.code = Some(code);
                    }
                }
                Event::IntegrationSignInFinished { id, attempt, result } => {
                    if self.sign_in.as_ref().is_some_and(|s| s.id == id && s.attempt == attempt) {
                        self.sign_in = None;
                        self.sign_in_error = result.err();
                    }
                }
                Event::VoiceStatus { name, status } => {
                    self.voice_status.insert(name, status);
                }
                Event::VoiceModelInstallStatus { status, busy } => {
                    self.voice_model_status = Some(status);
                    self.voice_model_installing = busy;
                }
                Event::VoiceModelsInstalled { vad_model, stt_model, tts_voice } => {
                    self.voice_config.vad_model = vad_model;
                    self.voice_config.stt_model = stt_model;
                    self.voice_config.tts_voice = tts_voice;
                }
                Event::RegistryResults(results) => self.registry_results = results,
                Event::RegistryError(error) => self.sign_in_error = Some(error),
                Event::LocalServices { id, kind, services } => {
                    if self.discovery_pending == Some((id, kind)) {
                        self.discovery_pending = None;
                        self.local_services = Some((kind, services));
                    }
                }
                Event::LocalDiscoveryError { id, kind, error } => {
                    if self.discovery_pending == Some((id, kind)) {
                        self.discovery_pending = None;
                        self.discovery_error = Some((kind, error));
                    }
                }
            }
        }
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        self.input.clear();
        self.error = None;
        self.busy = true;
        self.messages.push(ChatMessage { role: Role::User, text: text.clone() });
        self.agent.send(Command::Send(text));
    }

    /// Saves and reconnects after any change to the integration list.
    fn apply_integrations(&mut self) {
        self.pending_auth_discovery = None;
        if self.integration_load_error.is_some() {
            self.error = Some("Integrations could not be loaded. Resolve the credential-store error and restart Zoram before changing them.".into());
            return;
        }

        self.agent.send(Command::SetIntegrations(self.integrations.clone()));
    }

    fn discover_local(&mut self, kind: DiscoveryKind) {
        let id = Uuid::new_v4();
        self.discovery_pending = Some((id, kind));
        self.local_services = None;
        self.discovery_error = None;
        self.agent.send(Command::DiscoverLocalServices { id, kind });
    }

    fn cancel_discovery(&mut self) {
        if let Some((id, _)) = self.discovery_pending.take() {
            self.agent.send(Command::CancelLocalDiscovery { id });
        }
    }

    /// Closing the window hides it; only the tray's Quit exits.
    fn handle_close(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !tray::QUITTING.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Zoram");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = match self.view {
                        View::Chat => "Settings",
                        View::Integrations => "← Back to chat",
                    };
                    if ui.button(label).clicked() {
                        self.view = if self.view == View::Chat { View::Integrations } else { View::Chat };
                        self.editor = None;
                        self.model_config = None;
                        self.confirm_delete = None;
                    }
                });
            });
            if let Some(version) = self.update.clone() {
                ui.horizontal(|ui| {
                    if self.updating {
                        ui.colored_label(theme::WARN, format!("Installing Zoram {version}… it will restart by itself."));
                    } else {
                        ui.colored_label(theme::OK, format!("Zoram {version} is available."));
                        if ui.button("Update now").clicked() {
                            self.agent.send(Command::InstallUpdate);
                        }
                    }
                });
            }
            ui.add_space(4.0);
        });
    }
}

fn sign_in_on_challenge(pending: &mut Option<Uuid>, statuses: &[IntegrationStatus]) -> Option<Uuid> {
    let id = (*pending)?;
    let status = statuses.iter().find(|status| status.id == id)?;
    match status.state {
        State::Connecting => None,
        State::NeedsReconnect => pending.take(),
        _ => { *pending = None; None }
    }
}

#[cfg(test)]
mod auth_discovery_tests {
    use super::*;

    #[test]
    fn sign_in_starts_only_for_the_new_servers_auth_challenge() {
        let id = Uuid::new_v4();
        let mut pending = Some(id);
        let status = |id, state| IntegrationStatus { id, state };
        assert_eq!(sign_in_on_challenge(&mut pending, &[status(Uuid::new_v4(), State::NeedsReconnect)]), None);
        assert_eq!(sign_in_on_challenge(&mut pending, &[status(id, State::Connecting)]), None);
        assert_eq!(pending, Some(id));
        assert_eq!(sign_in_on_challenge(&mut pending, &[status(id, State::NeedsReconnect)]), Some(id));
        assert_eq!(sign_in_on_challenge(&mut pending, &[status(id, State::NeedsReconnect)]), None);
    }

    #[test]
    fn anonymous_success_or_failure_does_not_start_sign_in() {
        for state in [State::Connected { tools: 1 }, State::Disabled, State::Failed("offline".into())] {
            let id = Uuid::new_v4();
            let mut pending = Some(id);
            assert_eq!(sign_in_on_challenge(&mut pending, &[IntegrationStatus { id, state }]), None);
            assert_eq!(pending, None);
        }
    }
}

impl eframe::App for AtomApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_close(&ctx);
        self.drain_events(&ctx);
        self.top_bar(ui);
        match self.view {
            View::Chat => chat::show(ui, self),
            View::Integrations => integrations::show(ui, self),
        }
    }
}
