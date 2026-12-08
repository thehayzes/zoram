//! Window UI. Everything visual lives in this module so it can be reworked
//! without touching the tray or the core.

mod chat;
mod integrations;
mod theme;

use crate::tray::{self, Tray};
use atom_core::{AgentHandle, Command, Config, Event, Integration, Role, State};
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
    catalog_query: String,
    registry_query: String,
    registry_requested_query: String,
    registry_entries: Vec<atom_core::registry::Entry>,
    registry_next: Option<String>,
    registry_request: u64,
    registry_loading: bool,
    registry_append: bool,
    registry_error: Option<String>,
    sign_in: Option<SignIn>,
    sign_in_error: Option<String>,
    busy: bool,
    error: Option<String>,
    integrations: Vec<Integration>,
    statuses: HashMap<Uuid, State>,
    editor: Option<integrations::Editor>,
    confirm_delete: Option<Uuid>,
    /// An action the model wants to take, waiting for the user to allow or deny it.
    approval: Option<String>,
    /// Version of a newer release that can be installed.
    update: Option<String>,
    updating: bool,
}

impl AtomApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config, integrations: Vec<Integration>) -> Self {
        theme::apply(&cc.egui_ctx);

        let ctx = cc.egui_ctx.clone();
        let agent = atom_core::spawn(config.clone(), integrations.clone(), {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });

        Self {
            agent,
            _tray: tray::start(ctx),
            view: View::Chat,
            messages: Vec::new(),
            input: String::new(),
            config,
            catalog_query: String::new(),
            registry_query: String::new(),
            registry_requested_query: String::new(),
            registry_entries: Vec::new(),
            registry_next: None,
            registry_request: 0,
            registry_loading: false,
            registry_append: false,
            registry_error: None,
            sign_in: None,
            sign_in_error: None,
            busy: false,
            error: None,
            integrations,
            statuses: HashMap::new(),
            editor: None,
            confirm_delete: None,
            approval: None,
            update: None,
            updating: false,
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
                    self.approval = None;
                }
                Event::UpdateAvailable(version) => self.update = Some(version),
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
                Event::Approval(prompt) => {
                    self.approval = Some(prompt);
                    self.view = View::Chat;
                    // The window may be hidden in the tray; the user has to see this.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Event::Error(message) => {
                    self.busy = false;
                    self.approval = None;
                    self.error = Some(message);
                }
                Event::Cleared => {
                    self.messages.clear();
                    self.busy = false;
                    self.approval = None;
                    self.error = None;
                }
                Event::Integrations(statuses) => {
                    self.statuses = statuses.into_iter().map(|s| (s.id, s.state)).collect();
                }
                Event::IntegrationsRestored { integrations, error } => {
                    self.integrations = integrations;
                    self.error = Some(error);
                }
                Event::RegistryResults { request_id, result } if request_id == self.registry_request => {
                    self.registry_loading = false;
                    match result {
                        Ok(page) => {
                            if !self.registry_append {
                                self.registry_entries.clear();
                            }
                            self.registry_entries.extend(page.entries);
                            self.registry_next = page.next_cursor;
                            self.registry_error = None;
                        }
                        Err(error) => self.registry_error = Some(error),
                    }
                }
                Event::RegistryResults { .. } => {}
                Event::IntegrationSignInUrl { id, attempt, url } => {
                    if let Some(sign_in) = self.sign_in.as_mut().filter(|s| s.id == id && s.attempt == attempt) {
                        sign_in.url = Some(url);
                    }
                }
                Event::IntegrationSignInFinished { id, attempt, result } => {
                    if self.sign_in.as_ref().is_some_and(|s| s.id == id && s.attempt == attempt) {
                        self.sign_in = None;
                        self.sign_in_error = result.err();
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
        self.agent.send(Command::SetIntegrations(self.integrations.clone()));
    }

    fn search_registry(&mut self, next: bool) {
        self.registry_request = self.registry_request.wrapping_add(1);
        self.registry_loading = true;
        self.registry_append = next;
        self.registry_error = None;
        if !next {
            self.registry_requested_query = self.registry_query.trim().to_owned();
            self.registry_next = None;
            self.registry_entries.clear();
        }
        self.agent.send(Command::SearchRegistry {
            query: self.registry_requested_query.clone(),
            cursor: if next { self.registry_next.clone() } else { None },
            request_id: self.registry_request,
        });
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
                ui.heading("ATom");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = match self.view {
                        View::Chat => "Settings",
                        View::Integrations => "← Back to chat",
                    };
                    if ui.button(label).clicked() {
                        self.view = if self.view == View::Chat { View::Integrations } else { View::Chat };
                        self.editor = None;
                        self.confirm_delete = None;
                    }
                });
            });
            if let Some(version) = self.update.clone() {
                ui.horizontal(|ui| {
                    if self.updating {
                        ui.colored_label(theme::WARN, format!("Installing ATom {version}… it will restart by itself."));
                    } else {
                        ui.colored_label(theme::OK, format!("ATom {version} is available."));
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
