use super::{theme, AtomApp};
use atom_core::{Command, Integration, Kind, State};
use atom_core::discovery::DiscoveryKind;
use eframe::egui;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use uuid::Uuid;

fn bundled_catalog() -> Result<&'static atom_core::catalog::Catalog, &'static str> {
    static CATALOG: OnceLock<Result<atom_core::catalog::Catalog, String>> = OnceLock::new();
    CATALOG.get_or_init(|| atom_core::catalog::Catalog::bundled().map_err(|error| format!("{error:#}")))
        .as_ref().map_err(String::as_str)
}

/// The form for adding or editing one integration.
pub struct Editor {
    id: Option<Uuid>,
    enabled: bool,
    name: String,
    fields: Fields,
    error: Option<String>,
    instructions: String,
    private_url: bool,
    confirm_destructive: bool,
}

#[derive(Clone)]
enum Fields {
    HomeAssistant { url: String, token: String },
    Stdio { command_line: String, env_text: String },
    Http { url: String, token: String },
    OAuth { url: String, client_id: String, client_secret: String, scopes: String, callback_port: String },
    Computer { confirm: bool },
}

impl Editor {
    fn blank(name: &str, fields: Fields) -> Self {
        Self { id: None, enabled: true, name: name.into(), fields, error: None, instructions: String::new(), private_url: name == "Zoho Mail", confirm_destructive: true }
    }

    fn from(integration: &Integration) -> Self {
        let fields = match &integration.kind {
            Kind::HomeAssistant { url, token } => Fields::HomeAssistant { url: url.clone(), token: token.clone() },
            Kind::McpStdio { command, args, env } => Fields::Stdio {
                command_line: join_command_line(std::iter::once(command).chain(args)),
                env_text: env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"),
            },
            Kind::McpHttp { url, token } => Fields::Http { url: url.clone(), token: token.clone() },
            Kind::McpOAuth { url, client_id, client_secret, scopes, callback_port } => Fields::OAuth {
                url: url.clone(), client_id: client_id.clone(), client_secret: client_secret.clone(),
                scopes: scopes.join(" "), callback_port: callback_port.map(|p| p.to_string()).unwrap_or_default(),
            },
            Kind::Computer { confirm } => Fields::Computer { confirm: *confirm },
            Kind::Browser { .. } => unreachable!("browser is managed by its toggle"),
        };
        Self {
            id: Some(integration.id),
            enabled: integration.enabled,
            name: integration.name.clone(),
            fields,
            error: None,
            instructions: String::new(),
            private_url: integration.private_url,
            confirm_destructive: integration.confirm_destructive,
        }
    }

    fn build(&self) -> Result<Integration, String> {
        let kind = match &self.fields {
            Fields::HomeAssistant { url, token } => Kind::HomeAssistant { url: url.trim().into(), token: token.trim().into() },
            Fields::Http { url, token } => Kind::McpHttp { url: url.trim().into(), token: token.trim().into() },
            Fields::OAuth { url, client_id, client_secret, scopes, callback_port } => Kind::McpOAuth {
                url: url.trim().into(), client_id: client_id.trim().into(), client_secret: client_secret.trim().into(),
                scopes: scopes.split_whitespace().map(str::to_owned).collect(),
                callback_port: if callback_port.trim().is_empty() { None } else {
                    Some(callback_port.trim().parse().map_err(|_| "Enter a callback port between 1 and 65535.")?)
                },
            },
            Fields::Computer { confirm } => Kind::Computer { confirm: *confirm },
            Fields::Stdio { command_line, env_text } => {
                let mut parts = split_command_line(command_line)?.into_iter();
                let command = parts.next().unwrap_or_default();
                Kind::McpStdio { command, args: parts.collect(), env: parse_env(env_text)? }
            }
        };
        let mut integration = Integration::new(self.name.trim(), kind);
        integration.private_url = self.private_url;
        integration.confirm_destructive = self.confirm_destructive;
        if let Some(id) = self.id {
            integration.id = id;
        }
        integration.enabled = self.enabled;
        integration.validate()?;
        Ok(integration)
    }
}

pub fn show(ui: &mut egui::Ui, app: &mut AtomApp) {
    egui::CentralPanel::default().show(ui, |ui| {
        if app.editor.is_some() {
            editor_form(ui, app);
        } else {
            list(ui, app);
        }
    });
}

fn voice_settings(ui: &mut egui::Ui, app: &mut super::AtomApp) {
    ui.heading("Voice satellites");
    ui.label("Configure a Home Assistant Voice PE/ESPHome satellite for Zoram's native voice host.");
    if atom_core::voice::processing_available() {
        ui.weak("Configure the runtime and model paths below to enable voice processing.");
    } else {
        ui.weak("Voice processing is not available in this build.");
    }
    if let Some(error) = &app.voice_load_error {
        ui.colored_label(theme::ERROR, format!("Could not load voice settings: {error}"));
    }
    if let Some(status) = app.voice_status.get("Voice") {
        ui.weak(status);
    }
    ui.weak("Default speech models download about 730 MB from Hugging Face and GitHub. See the voice documentation for licenses.");
    if let Some(status) = &app.voice_model_status {
        ui.label(status);
    }
    if app.voice_model_installing {
        if ui.button("Cancel model download").clicked() {
            app.agent.send(Command::CancelVoiceModelInstall);
        }
    } else if ui.add_enabled(
        atom_core::voice::processing_available() && app.voice_load_error.is_none(),
        egui::Button::new("Download default voice models"),
    ).clicked() {
        app.voice_model_installing = true;
        app.agent.send(Command::InstallVoiceModels);
    }
    if ui.add_enabled(app.discovery_pending.is_none(), egui::Button::new("Find satellites")).clicked() {
        app.discover_local(DiscoveryKind::EspHome);
    }
    if matches!(app.discovery_pending, Some((_, DiscoveryKind::EspHome))) {
        ui.label("Searching the local network…");
        if ui.button("Cancel search").clicked() { app.cancel_discovery(); }
    }
    if let Some((DiscoveryKind::EspHome, error)) = &app.discovery_error {
        ui.colored_label(theme::ERROR, format!("Discovery: {error}"));
    }
    let mut selected = None;
    if let Some((DiscoveryKind::EspHome, services)) = &app.local_services {
        if services.is_empty() { ui.weak("No satellites found. You can enter an address manually."); }
        for service in services {
            if ui.add_enabled(app.voice_editor.is_none(), egui::Button::new(format!(
                "{} — {}:{}", service.name, service.host, service.port
            ))).clicked() {
                selected = Some(service.clone());
            }
        }
    }
    if let Some(service) = selected {
        app.voice_editor = Some(super::VoiceEditor {
            satellite_name: service.name,
            satellite_host: service.host,
            satellite_port: service.port.to_string(),
            ..Default::default()
        });
        app.local_services = None;
    }
    field(ui, "HTTP audio bind address (trusted networks only)", |ui| {
        ui.text_edit_singleline(&mut app.voice_config.http_bind)
    });
    field(ui, "ONNX Runtime library path (optional if bundled)", |ui| {
        ui.text_edit_singleline(&mut app.voice_config.onnx_runtime)
    });
    ui.add_enabled_ui(!app.voice_model_installing, |ui| {
        field(ui, "Silero VAD model path", |ui| {
            ui.text_edit_singleline(&mut app.voice_config.vad_model)
        });
        field(ui, "STT model directory", |ui| {
            ui.text_edit_singleline(&mut app.voice_config.stt_model)
        });
        field(ui, "Piper voice model path", |ui| {
            ui.add(egui::TextEdit::singleline(&mut app.voice_config.tts_voice).hint_text("Path to an English Piper .onnx file"))
        });
        ui.weak("Keep the matching .onnx.json file beside the voice model.");
    });
    field(ui, "Home Assistant URL", |ui| {
        ui.text_edit_singleline(&mut app.voice_config.ha_url)
    });
    field(ui, "Home Assistant token", |ui| {
        ui.add(egui::TextEdit::singleline(&mut app.voice_config.ha_token)
            .password(true).hint_text("Paste a long-lived access token"))
    });
    ui.checkbox(&mut app.voice_config.ha_first, "Route matched intents through Home Assistant first");
    ui.label("Acknowledgement phrases (one per line; leave empty to disable)");
    let mut phrases = app.voice_config.ack_phrases.join("\n");
    if ui.text_edit_multiline(&mut phrases).changed() {
        app.voice_config.ack_phrases = if phrases.is_empty() {
            Vec::new()
        } else {
            phrases.split('\n').map(str::to_owned).collect()
        };
    }
    ui.weak("Used for matching replies and successful actions without a spoken response.");
    ui.checkbox(&mut app.voice_config.short_action_ack, "Use a short acknowledgement instead of detailed successful action replies");

    if app.voice_editor.is_none() {
        if ui.button("Add satellite").clicked() {
            app.voice_editor = Some(super::VoiceEditor::default());
        }
    } else {
        let editor = app.voice_editor.as_mut().expect("voice editor");
        ui.label("Satellite name");
        ui.text_edit_singleline(&mut editor.satellite_name);
        ui.label("Host");
        ui.text_edit_singleline(&mut editor.satellite_host);
        ui.label("Port");
        ui.text_edit_singleline(&mut editor.satellite_port);
        ui.label("Room");
        ui.text_edit_singleline(&mut editor.satellite_room);
        ui.label("Home Assistant device ID (optional, for room context)");
        ui.text_edit_singleline(&mut editor.satellite_ha_device_id);
        ui.label("Noise PSK (leave empty for plaintext)");
        ui.add(egui::TextEdit::singleline(&mut editor.satellite_psk).password(true));
        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            save = ui.button("Save satellite").clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if save {
            let port = if editor.satellite_port.trim().is_empty() {
                Ok(6053)
            } else {
                editor.satellite_port.trim().parse::<u16>()
            };
            if editor.satellite_name.trim().is_empty() || editor.satellite_host.trim().is_empty() {
                app.error = Some("Enter a satellite name and host.".into());
            } else if app.voice_config.satellites.iter().enumerate().any(|(index, satellite)| {
                Some(index) != editor.index && satellite.name.eq_ignore_ascii_case(editor.satellite_name.trim())
            }) {
                app.error = Some("Satellite names must be unique.".into());
            } else if let Ok(port @ 1..=u16::MAX) = port {
                let satellite = atom_core::voice_config::SatelliteConfig {
                    name: editor.satellite_name.trim().to_owned(),
                    host: editor.satellite_host.trim().to_owned(),
                    port,
                    noise_psk: (!editor.satellite_psk.trim().is_empty()).then(|| editor.satellite_psk.trim().to_owned()),
                    room: editor.satellite_room.trim().to_owned(),
                    ha_device_id: editor.satellite_ha_device_id.trim().to_owned(),
                };
                if let Some(index) = editor.index {
                    app.voice_config.satellites[index] = satellite;
                } else {
                    app.voice_config.satellites.push(satellite);
                }
                app.voice_editor = None;
                app.error = None;
            } else {
                app.error = Some("Enter a satellite port between 1 and 65535.".into());
            }
        } else if cancel {
            app.voice_editor = None;
        }
    }

    let mut edit = None;
    let mut remove = None;
    for (index, satellite) in app.voice_config.satellites.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{} — {}:{} ({})", satellite.name, satellite.host, satellite.port, satellite.room));
            if ui.button("Edit").clicked() { edit = Some(index); }
            if ui.button("Remove").clicked() { remove = Some(index); }
        });
        if let Some(status) = app.voice_status.get(&satellite.name) {
            ui.weak(format!("Status: {status}"));
        }
    }
    if let Some(index) = edit {
        let satellite = &app.voice_config.satellites[index];
        app.voice_editor = Some(super::VoiceEditor {
            index: Some(index),
            satellite_name: satellite.name.clone(),
            satellite_host: satellite.host.clone(),
            satellite_port: satellite.port.to_string(),
            satellite_room: satellite.room.clone(),
            satellite_ha_device_id: satellite.ha_device_id.clone(),
            satellite_psk: satellite.noise_psk.clone().unwrap_or_default(),
        });
    } else if let Some(index) = remove {
        app.voice_config.satellites.remove(index);
        app.voice_editor = None;
    }
    if ui.add_enabled(app.voice_load_error.is_none() && !app.voice_model_installing, egui::Button::new("Save voice settings")).clicked() {
        match app.voice_config.save() {
            Ok(()) => {
                app.voice_status.clear();
                app.agent.send(Command::ReloadVoice);
                app.error = None;
            }
            Err(error) => app.error = Some(format!("Could not save voice settings: {error:#}")),
        }
    }
}

enum Action {
    Toggle(usize),
    Edit(usize),
    AskDelete(Uuid),
    CancelDelete,
    Delete(usize),
    SignIn(Uuid),
    EnterApiKey(Uuid),
    CancelSignIn(Uuid, Uuid),
    AddAndSignIn(Integration),
    AddAndDetectAuth(Integration),
    Add(Integration),
}

fn list(ui: &mut egui::Ui, app: &mut AtomApp) {
    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.heading("Settings");
        ui.horizontal(|ui| {
            ui.label(format!("Zoram {}", atom_core::update::current_version()));
            if ui.add_enabled(!app.updating, egui::Button::new("Check for updates")).clicked() {
                app.update_status = Some("Checking…".into());
                app.agent.send(Command::CheckForUpdates);
            }
            match (&app.update, &app.update_status) {
                (Some(version), _) => { ui.colored_label(theme::OK, format!("Version {version} is available.")); }
                (None, Some(status)) => { ui.label(status); }
                _ => {}
            }
        });
        ui.separator();
        model_settings(ui, app);
        if app.model_config.is_none() {
            if let Some(error) = &app.error {
                ui.colored_label(theme::ERROR, error);
            }
        }
        ui.separator();
        ui.add_enabled_ui(app.integration_load_error.is_none(), |ui| controls(ui, app));
        ui.separator();
        voice_settings(ui, app);
        ui.separator();
        ui.heading("Integration store");
        if let Some(error) = &app.integration_load_error {
            ui.colored_label(theme::ERROR, error);
            ui.label("Resolve the error and restart Zoram before changing integrations.");
            return;
        }
        ui.label("Choose a service to connect.");
        ui.weak("MCP tools can read or change your data. Approval relies on server-provided annotations; connect only to servers you trust.");
        if let Some(error) = &app.sign_in_error {
            ui.colored_label(theme::ERROR, format!("Sign-in: {error}"));
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut app.catalog_query).hint_text("Search integrations"));
            if ui.button("Search Registry").clicked() {
                app.registry_results.clear();
                app.sign_in_error = None;
                app.agent.send(atom_core::Command::SearchRegistry(app.catalog_query.clone()));
            }
        });
        if !app.registry_results.is_empty() {
            ui.heading("Official MCP Registry results");
            for (name, description, remotes) in &app.registry_results {
                ui.strong(name);
                if let Some(description) = description {
                    ui.label(description);
                }
                for remote in remotes {
                    let exists = app.integrations.iter().any(|integration| match &integration.kind {
                        Kind::McpHttp { url, .. } | Kind::McpOAuth { url, .. } => url == remote,
                        _ => false,
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.hyperlink(remote);
                        if ui.add_enabled(!exists && app.sign_in.is_none() && app.pending_auth_discovery.is_none(),
                            egui::Button::new(if exists { "Added" } else { "Connect" })).clicked() {
                            let integration = Integration::new(name, Kind::McpHttp {
                                url: remote.clone(), token: String::new(),
                            });
                            match integration.validate() {
                                Ok(()) => action = Some(Action::AddAndDetectAuth(integration)),
                                Err(error) => app.sign_in_error = Some(error),
                            }
                        }
                        if ui.add_enabled(!exists && app.sign_in.is_none() && app.pending_auth_discovery.is_none(), egui::Button::new("Connect with OAuth")).clicked() {
                            let integration = Integration::new(name, Kind::McpOAuth {
                                url: remote.clone(), client_id: String::new(), client_secret: String::new(),
                                scopes: Vec::new(), callback_port: None,
                            });
                            match integration.validate() {
                                Ok(()) => action = Some(Action::AddAndSignIn(integration)),
                                Err(error) => app.sign_in_error = Some(error),
                            }
                        }
                    });
                }
            }
        }
        let query = app.catalog_query.trim().to_lowercase();
        let (entries, bundled) = match bundled_catalog().map_err(str::to_owned).and_then(|bundled| {
            catalog(bundled).map(|entries| (entries, Some(bundled)))
        }) {
            Ok(result) => result,
            Err(error) => {
                ui.colored_label(egui::Color32::RED, format!("Could not load integration availability: {error}"));
                (Vec::new(), None)
            }
        };
        for category in ["Google", "Microsoft", "ArtCraft", "Productivity", "Developer tools", "Documentation", "Finance", "Home", "Custom"] {
            let matching: Vec<_> = entries.iter().filter(|(name, _, _)| {
                category_for(name) == category && (name.to_lowercase().contains(&query) || category.to_lowercase().contains(&query))
            }).collect();
            if matching.is_empty() { continue; }
            egui::CollapsingHeader::new(category).open((!query.is_empty()).then_some(true)).show(ui, |ui| {
                for (name, instructions, fields) in matching {
                    let unavailable = bundled.as_ref().and_then(|catalog| catalog.servers.iter()
                        .find(|server| server.display_name.eq_ignore_ascii_case(name))
                        .and_then(|server| server.unavailable_reason.as_deref()));
                    ui.horizontal_wrapped(|ui| {
                        logo(ui, name);
                        ui.strong(*name);
                        let exists = app.integrations.iter().any(|i| i.name.eq_ignore_ascii_case(name));
                        if ui.add_enabled(bundled.is_some() && unavailable.is_none() && !exists && app.sign_in.is_none() && app.pending_auth_discovery.is_none(), egui::Button::new(if exists { "Added" } else if unavailable.is_some() { "Unavailable" } else { "Set up" })).clicked() {
                            let mut editor = Editor::blank(name, fields.clone());
                            if instant_anonymous(name) {
                                match editor.build() {
                                    Ok(integration) => action = Some(Action::Add(integration)),
                                    Err(error) => app.sign_in_error = Some(error),
                                }
                            } else if let Some(blocked) = prepare(name, &mut editor, &app.integrations) {
                                match blocked {
                                    Ok(()) => match editor.build() {
                                        Ok(integration) => action = Some(Action::AddAndSignIn(integration)),
                                        Err(error) => app.sign_in_error = Some(error),
                                    },
                                    Err(message) => app.sign_in_error = Some(message),
                                }
                            } else {
                                editor.instructions = (*instructions).into();
                                app.editor = Some(editor);
                            }
                        }
                    });
                    if let Some(reason) = unavailable {
                        ui.weak(reason);
                    } else if ready_to_sign_in(name, fields, &app.integrations) {
                        ui.weak(*instructions);
                    }
                }
            });
        }
        ui.separator();
        ui.heading("Connected integrations");
        for (index, integration) in app.integrations.iter().enumerate() {
            if matches!(integration.kind, Kind::Computer { .. } | Kind::Browser { .. }) {
                continue;
            }
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.strong(&integration.name);
                    ui.weak(integration.kind_label());
                });
                let (color, text) = status_text(app.statuses.get(&integration.id), integration.enabled);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, "●");
                    ui.label(text);
                });
                ui.horizontal_wrapped(|ui| {
                    let mut enabled = integration.enabled;
                    if ui.checkbox(&mut enabled, "Enabled").changed() {
                        action = Some(Action::Toggle(index));
                    }
                    if ui.button("Edit").clicked() {
                        action = Some(Action::Edit(index));
                    }
                    let needs_oauth = integration.can_discover_oauth()
                        && matches!(app.statuses.get(&integration.id), Some(State::NeedsReconnect));
                    if (integration.browser_sign_in() || needs_oauth) && integration.enabled {
                        if let Some(sign_in) = app.sign_in.as_ref().filter(|s| s.id == integration.id) {
                            if ui.button("Cancel sign-in").clicked() {
                                action = Some(Action::CancelSignIn(sign_in.id, sign_in.attempt));
                            }
                        } else {
                            let reconnect = matches!(app.statuses.get(&integration.id), Some(State::NeedsReconnect));
                            let label = if reconnect { "Reconnect" } else { "Sign in" };
                            if ui.add_enabled(app.sign_in.is_none() && app.pending_auth_discovery.is_none(), egui::Button::new(label)).clicked() {
                                action = Some(Action::SignIn(integration.id));
                            }
                        }
                    }
                    if offers_api_key(integration, app.statuses.get(&integration.id))
                        && ui.add_enabled(app.sign_in.is_none() && app.pending_auth_discovery.is_none(), egui::Button::new("Use API key")).clicked()
                    {
                        action = Some(Action::EnterApiKey(integration.id));
                    }
                    if app.confirm_delete == Some(integration.id) {
                        if ui.button("Confirm delete").clicked() {
                            action = Some(Action::Delete(index));
                        }
                        if ui.button("Cancel").clicked() {
                            action = Some(Action::CancelDelete);
                        }
                    } else if ui.button("Delete").clicked() {
                        action = Some(Action::AskDelete(integration.id));
                    }
                });
                if let Some(sign_in) = app.sign_in.as_ref().filter(|s| s.id == integration.id) {
                    if let Some(url) = &sign_in.url {
                        if let Some(code) = &sign_in.code {
                            ui.label("Enter this code on the page that opened in your browser:");
                            ui.heading(code);
                        }
                        ui.hyperlink_to("Open sign-in page", url);
                        ui.weak("Approve access in your browser, then return to Zoram.");
                    } else {
                        ui.label("Preparing sign-in…");
                    }
                }
            });
        }
        egui::CollapsingHeader::new("Integration icon licenses").show(ui, |ui| {
            ui.label("Brand icons: Simple Icons (CC0); Lobe Icons, Context7 and Craft app icons: MIT.");
            for (name, license) in [
                ("Context7", include_str!("../../assets/integrations/context7-LICENSE.txt")),
                ("Lobe Icons", include_str!("../../assets/integrations/lobehub-LICENSE.txt")),
                ("WordCraft", include_str!("../../assets/integrations/wordcraft-LICENSE.txt")),
                ("GridCraft", include_str!("../../assets/integrations/gridcraft-LICENSE.txt")),
                ("DeckCraft", include_str!("../../assets/integrations/deckcraft-LICENSE.txt")),
            ] {
                egui::CollapsingHeader::new(name).show(ui, |ui| { ui.label(license); });
            }
        });
    });

    match action {
        Some(Action::Toggle(i)) => {
            app.integrations[i].enabled = !app.integrations[i].enabled;
            app.apply_integrations();
        }
        Some(Action::Edit(i)) => app.editor = Some(Editor::from(&app.integrations[i])),
        Some(Action::AskDelete(id)) => app.confirm_delete = Some(id),
        Some(Action::CancelDelete) => app.confirm_delete = None,
        Some(Action::Delete(i)) => {
            app.integrations.remove(i);
            app.confirm_delete = None;
            app.apply_integrations();
        }
        Some(Action::SignIn(id)) => start_sign_in(app, id),
        Some(Action::EnterApiKey(id)) => {
            app.api_key_prompt = Some(super::ApiKeyPrompt { id, key: String::new(), error: None });
        }
        Some(Action::AddAndSignIn(integration)) => {
            let id = integration.id;
            app.integrations.push(integration);
            app.apply_integrations();
            start_sign_in(app, id);
        }
        Some(Action::AddAndDetectAuth(integration)) => {
            let id = integration.id;
            app.integrations.push(integration);
            app.apply_integrations();
            app.pending_auth_discovery = Some(id);
        }
        Some(Action::Add(integration)) => {
            app.integrations.push(integration);
            app.apply_integrations();
        }
        Some(Action::CancelSignIn(id, attempt)) => app.agent.send(Command::CancelIntegrationSignIn { id, attempt }),
        None => {}
    }
    if let Some(mut prompt) = app.api_key_prompt.take() {
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Use API key").open(&mut open).collapsible(false).show(ui.ctx(), |ui| {
            ui.label("Paste an API key from this server's provider.");
            ui.add(egui::TextEdit::singleline(&mut prompt.key).password(true));
            if let Some(error) = &prompt.error { ui.colored_label(theme::ERROR, error); }
            ui.horizontal(|ui| {
                save = ui.button("Connect").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            let result = app.integrations.iter_mut().find(|integration| integration.id == prompt.id)
                .ok_or_else(|| "Integration no longer exists.".to_owned())
                .and_then(|integration| integration.set_api_key(&prompt.key));
            match result {
                Ok(()) => app.apply_integrations(),
                Err(error) => { prompt.error = Some(error); app.api_key_prompt = Some(prompt); }
            }
        } else if open && !cancel {
            app.api_key_prompt = Some(prompt);
        }
    }
}

pub(super) fn start_sign_in(app: &mut AtomApp, id: Uuid) {
    let attempt = Uuid::new_v4();
    app.sign_in = Some(super::SignIn { id, attempt, url: None, code: None });
    app.sign_in_error = None;
    app.agent.send(Command::SignInIntegration { id, attempt });
}

fn category_for(name: &str) -> &'static str {
    match name {
        "Google Drive and Docs" | "Google Sheets" | "Gmail" | "Google Calendar" => "Google",
        "Microsoft 365 Work IQ" | "Microsoft Learn" => "Microsoft",
        "WordCraft" | "GridCraft" | "DeckCraft" => "ArtCraft",
        "Notion" | "Linear" | "Atlassian" | "Figma" | "Intercom" | "Slack" | "Zoho Mail" => "Productivity",
        "GitHub" | "GitLab" | "Cloudflare" | "Netlify" | "Vercel" | "Supabase" | "Postman" | "Sentry" | "Neon" => "Developer tools",
        "Context7" | "Cloudflare Docs" | "OpenAI Docs" => "Documentation",
        "Stripe" => "Finance",
        "Home Assistant" => "Home",
        _ => "Custom",
    }
}

fn google_client(existing: &[Integration]) -> Option<(String, String)> {
    if let Some(id) = atom_core::login::google_client_id() {
        return Some((id.into(), atom_core::login::google_client_secret().into()));
    }
    existing.iter().find_map(|i| match &i.kind {
        Kind::McpOAuth { url, client_id, client_secret, .. } if atom_core::login::is_google_mcp(url) && !client_id.is_empty() => {
            Some((client_id.clone(), client_secret.clone()))
        }
        _ => None,
    })
}

/// Fills in everything that can be known without asking. `None` means the
/// integration needs a form (it has no browser sign-in); `Some(Ok)` means sign
/// in right away; `Some(Err)` explains why sign-in is impossible in this build.
fn prepare(name: &str, editor: &mut Editor, existing: &[Integration]) -> Option<Result<(), String>> {
    match &mut editor.fields {
        Fields::OAuth { client_id, client_secret, url, .. } if atom_core::login::is_google_mcp(url) => {
            match google_client(existing) {
                Some((id, secret)) => {
                    *client_id = id;
                    *client_secret = secret;
                    Some(Ok(()))
                }
                None => None,
            }
        }
        Fields::Http { url, .. } if name == "GitHub" && atom_core::login::is_github_mcp(url) => {
            atom_core::login::github_client_id().map(|_| Ok(()))
        }
        Fields::HomeAssistant { .. } | Fields::OAuth { .. } if !name.starts_with("Custom") => Some(Ok(())),
        _ => None,
    }
}

fn offers_api_key(integration: &Integration, status: Option<&State>) -> bool {
    integration.enabled && integration.can_enter_api_key()
        && matches!(status, Some(State::NeedsReconnect | State::Failed(_)))
}

fn ready_to_sign_in(name: &str, fields: &Fields, existing: &[Integration]) -> bool {
    let mut editor = Editor::blank(name, fields.clone());
    matches!(prepare(name, &mut editor, existing), Some(Ok(())))
}

fn instant_anonymous(name: &str) -> bool {
    matches!(name, "Microsoft Learn" | "Cloudflare Docs" | "OpenAI Docs")
}

fn logo(ui: &mut egui::Ui, name: &str) {
    let bytes: Option<&[u8]> = match name {
        "Home Assistant" => Some(include_bytes!("../../assets/integrations/homeassistant.png")),
        "GitHub" => Some(include_bytes!("../../assets/integrations/github.png")),
        "Context7" => Some(include_bytes!("../../assets/integrations/context7.png")),
        "OpenAI Docs" => Some(include_bytes!("../../assets/integrations/openai.png")),
        "Microsoft Learn" | "Microsoft 365 Work IQ" => Some(include_bytes!("../../assets/integrations/microsoft.png")),
        "Notion" => Some(include_bytes!("../../assets/integrations/notion.png")),
        "Linear" => Some(include_bytes!("../../assets/integrations/linear.png")),
        "Atlassian" => Some(include_bytes!("../../assets/integrations/atlassian.png")),
        "Figma" => Some(include_bytes!("../../assets/integrations/figma.png")),
        "Google Drive and Docs" | "Google Drive" | "Google Docs" => Some(include_bytes!("../../assets/integrations/googledrive.png")),
        "Google Sheets" => Some(include_bytes!("../../assets/integrations/googlesheets.png")),
        "Gmail" => Some(include_bytes!("../../assets/integrations/gmail.png")),
        "Google Calendar" => Some(include_bytes!("../../assets/integrations/googlecalendar.png")),
        "Cloudflare" | "Cloudflare Docs" => Some(include_bytes!("../../assets/integrations/cloudflare.png")),
        "Stripe" => Some(include_bytes!("../../assets/integrations/stripe.png")),
        "Intercom" => Some(include_bytes!("../../assets/integrations/intercom.png")),
        "Vercel" => Some(include_bytes!("../../assets/integrations/vercel.png")),
        "Supabase" => Some(include_bytes!("../../assets/integrations/supabase.png")),
        "Postman" => Some(include_bytes!("../../assets/integrations/postman.png")),
        "Sentry" => Some(include_bytes!("../../assets/integrations/sentry.png")),
        "Neon" => Some(include_bytes!("../../assets/integrations/neon.png")),
        "Zoho Mail" => Some(include_bytes!("../../assets/integrations/zoho.png")),
        "WordCraft" => Some(include_bytes!("../../assets/integrations/wordcraft.png")),
        "GridCraft" => Some(include_bytes!("../../assets/integrations/gridcraft.png")),
        "DeckCraft" => Some(include_bytes!("../../assets/integrations/deckcraft.png")),
        _ => None,
    };
    if let Some(bytes) = bytes {
        let id = egui::Id::unique(("integration-logo", name));
        let cached = ui.ctx().data(|data| data.get_temp::<egui::TextureHandle>(id));
        let texture = cached.unwrap_or_else(|| {
            let image = image::load_from_memory(bytes).expect("embedded integration logo").to_rgba8();
            let image = egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw());
            let texture = ui.ctx().load_texture(name, image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
        ui.add(egui::Image::new(&texture).fit_to_exact_size(egui::vec2(24.0, 24.0)));
    } else {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 4.0, theme::USER_BUBBLE);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, name.chars().next().unwrap_or('?'),
            egui::FontId::proportional(15.0), egui::Color32::WHITE);
    }
}

const PROVIDERS: &[(&str, &str, &str)] = &[
    ("OpenAI", "https://api.openai.com/v1", "gpt-4o-mini"),
    ("Anthropic (OpenAI compatibility)", "https://api.anthropic.com/v1", "claude-sonnet-4-5"),
    ("Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "gemini-2.5-flash"),
    ("Groq", "https://api.groq.com/openai/v1", "llama-3.3-70b-versatile"),
    ("OpenRouter", "https://openrouter.ai/api/v1", "openai/gpt-4o-mini"),
    ("xAI", "https://api.x.ai/v1", "grok-3-mini"),
    ("DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
    ("Mistral", "https://api.mistral.ai/v1", "mistral-small-latest"),
    ("Together AI", "https://api.together.xyz/v1", "meta-llama/Llama-3.3-70B-Instruct-Turbo"),
    ("Ollama", "http://localhost:11434/v1", "llama3.2"),
    ("LM Studio", "http://localhost:1234/v1", "local-model"),
];

fn model_settings(ui: &mut egui::Ui, app: &mut AtomApp) {
    ui.heading("Model provider");
    if app.model_config.is_none() {
        let current = PROVIDERS.iter().find(|(_, url, _)| *url == app.config.base_url).map_or("Custom", |p| p.0);
        ui.horizontal(|ui| {
            ui.label(current);
            if ui.button("Configure").clicked() { app.model_config = Some(app.config.clone()); }
        });
        return;
    }
    let config = app.model_config.as_mut().expect("model editor is open");
    let current = PROVIDERS.iter().find(|(_, url, _)| *url == config.base_url).map_or("Custom", |p| p.0);
    egui::ComboBox::from_id_salt("provider").selected_text(current).show_ui(ui, |ui| {
        for &(name, url, model) in PROVIDERS {
            if ui.selectable_label(current == name, name).clicked() && current != name {
                config.base_url = url.into();
                config.model = model.into();
                config.api_key.clear();
            }
        }
    });
    ui.label("API base URL (OpenAI-compatible)");
    ui.text_edit_singleline(&mut config.base_url);
    ui.label("API key (optional for local servers)");
    ui.add(egui::TextEdit::singleline(&mut config.api_key).password(true));
    ui.label("Model name");
    ui.text_edit_singleline(&mut config.model);
    ui.label("System prompt");
    ui.add(egui::TextEdit::multiline(&mut config.system_prompt).desired_rows(3));
    ui.weak("Keys are stored in config.toml. Environment overrides take precedence on startup. Anthropic uses its OpenAI compatibility API.");
    if ui.button("Save model settings").clicked() {
        if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
            app.error = Some("Enter a base URL and model name.".into());
        } else {
            match config.save() {
                Ok(()) => {
                    app.config = config.clone();
                    app.agent.send(Command::SetConfig(app.config.clone()));
                    app.model_config = None;
                    app.error = None;
                }
                Err(error) => app.error = Some(format!("Could not save model settings: {error:#}")),
            }
        }
    }
    if ui.button("Cancel").clicked() {
        app.model_config = None;
        app.error = None;
    }
    if let Some(error) = &app.error {
        ui.colored_label(theme::ERROR, error);
    }
}

fn controls(ui: &mut egui::Ui, app: &mut AtomApp) {
    ui.heading("Computer and web");
    let computer = app.integrations.iter().any(|i| i.enabled && matches!(i.kind, Kind::Computer { .. }));
    let mut enabled = computer;
    if ui.checkbox(&mut enabled, "Computer control").changed() {
        set_control(app, enabled, true);
    }
    if computer {
        if let Some(integration) = app.integrations.iter_mut().find(|i| i.enabled && matches!(i.kind, Kind::Computer { .. })) {
            if let Kind::Computer { confirm } = &mut integration.kind {
                if ui.checkbox(confirm, "Ask before computer actions (recommended)").changed() {
                    app.apply_integrations();
                }
            }
        }
    }
    ui.weak("Runs commands and controls your screen. Screenshots are sent to the model without approval.");
    let browser = app.integrations.iter().any(|i| i.enabled && matches!(i.kind, Kind::Browser { .. }));
    let mut enabled = browser;
    if ui.checkbox(&mut enabled, "Web browser automation").changed() {
        set_control(app, enabled, false);
    }
    if browser {
        if let Some(integration) = app.integrations.iter_mut().find(|i| i.enabled && matches!(i.kind, Kind::Browser { .. })) {
            if let Kind::Browser { confirm } = &mut integration.kind {
                if ui.checkbox(confirm, "Ask before browser actions (recommended)").changed() {
                    app.apply_integrations();
                }
            }
        }
    }
    ui.weak("Requires Node.js and npx. Downloads and runs Microsoft's Playwright MCP server; untick the ask boxes for fully autonomous use. Web pages can contain untrusted instructions.");
    for integration in app.integrations.iter().filter(|i| matches!(i.kind, Kind::Computer { .. } | Kind::Browser { .. })) {
        let (color, text) = status_text(app.statuses.get(&integration.id), integration.enabled);
        ui.colored_label(color, format!("{}: {text}", integration.kind_label()));
    }
}

fn set_control(app: &mut AtomApp, enabled: bool, computer: bool) {
    let mut found = false;
    for integration in &mut app.integrations {
        if (computer && matches!(integration.kind, Kind::Computer { .. }))
            || (!computer && matches!(integration.kind, Kind::Browser { .. })) {
            integration.enabled = enabled && !found;
            found = true;
        }
    }
    if enabled && !found {
        let (name, kind) = if computer {
            ("Computer", Kind::Computer { confirm: true })
        } else {
            ("Browser", Kind::Browser { confirm: true })
        };
        app.integrations.push(Integration::new(name, kind));
    }
    app.apply_integrations();
}

fn oauth_fields(url: &str) -> Fields {
    Fields::OAuth { url: url.into(), client_id: String::new(), client_secret: String::new(), scopes: String::new(), callback_port: String::new() }
}

fn craft_fields(app: &str) -> Fields {
    let executable = format!("{}-cli{}", app.to_lowercase(), if cfg!(windows) { ".exe" } else { "" });
    let mut candidates = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(std::path::PathBuf::from(local).join("Programs").join("ArtCraft").join(app).join(&executable));
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        candidates.push(std::path::PathBuf::from(program_files).join("ArtCraft").join(app).join(&executable));
    }
    if cfg!(target_os = "macos") {
        candidates.push(std::path::PathBuf::from(format!("/Applications/{app}.app/Contents/MacOS/{executable}")));
    }
    let command = candidates.into_iter().find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned()).unwrap_or(executable);
    Fields::Stdio { command_line: join_command_line([&command, &"mcp".to_owned()].into_iter()), env_text: String::new() }
}

fn catalog(bundled: &atom_core::catalog::Catalog) -> Result<Vec<(&'static str, &'static str, Fields)>, String> {
    let url = |id: &str| bundled.servers.iter().find(|server| server.id == id)
        .and_then(|server| server.url.as_deref())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| format!("Bundled integration {id} has no endpoint."));
    let google_fields = |id: &str| -> Result<Fields, String> {
        let server = bundled.servers.iter().find(|server| server.id == id)
            .ok_or_else(|| format!("Bundled integration {id} is missing."))?;
        if server.scopes.is_empty() {
            return Err(format!("Bundled integration {id} has no OAuth scopes."));
        }
        Ok(Fields::OAuth {
            url: url(id)?.into(),
            client_id: String::new(),
            client_secret: String::new(),
            scopes: server.scopes.join(" "),
            callback_port: String::new(),
        })
    };
    Ok(vec![
        ("Home Assistant", "Enter your Home Assistant address, then sign in to Home Assistant in your browser.", Fields::HomeAssistant { url: "http://homeassistant.local:8123".into(), token: String::new() }),
        ("GitHub", "Sign in to GitHub in your browser and approve access. See https://docs.github.com/copilot/how-tos/provide-context/use-mcp/set-up-the-github-mcp-server", Fields::Http { url: url("github")?.into(), token: String::new() }),
        ("GitLab", "Sign in to GitLab.com. Access may require an eligible account; self-hosted GitLab uses its own instance URL. See https://docs.gitlab.com/user/model_context_protocol/mcp_server/", oauth_fields(url("gitlab")?)),
        ("Context7", "Sign in to Context7 for up-to-date library documentation.", oauth_fields(url("context7")?)),
        ("Notion", "Sign in and authorize your Notion workspace. See https://developers.notion.com/guides/mcp/get-started-with-mcp", oauth_fields(url("notion")?)),
        ("Linear", "Sign in and authorize your Linear workspace. See https://linear.app/docs/mcp", oauth_fields(url("linear")?)),
        ("Atlassian", "Sign in to connect Jira and Confluence. Your administrator may need to allow the MCP server. See https://atlassian.github.io/atlassian-mcp-server/", oauth_fields(url("atlassian")?)),
        ("Figma", "Sign in and authorize access to Figma. See https://developers.figma.com/docs/figma-mcp-server/", oauth_fields(url("figma")?)),
        ("Slack", "Slack requires a registered Zoram app and workspace approval.", oauth_fields(url("slack")?)),
        ("Google Drive", "Sign in with your Google account. Google Workspace MCP requires a configured Google Cloud project and OAuth client. This grants access to read and change your data in this service. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("google-drive")?),
        ("Google Docs", "Sign in with your Google account. Google Workspace MCP requires a configured Google Cloud project and OAuth client. This grants access to read and change your documents. The compatible endpoint provides a limited toolset. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("google-docs")?),
        ("Google Sheets", "Sign in with your Google account. Google Workspace MCP requires a configured Google Cloud project and OAuth client. This grants access to read and change your data in this service. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("google-sheets")?),
        ("Gmail", "Sign in with your Google account. Google Workspace MCP requires a configured Google Cloud project and OAuth client. This grants access to read and change your data in this service. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("google-gmail")?),
        ("Google Calendar", "Sign in with your Google account. Google Workspace MCP requires a configured Google Cloud project and OAuth client. This grants access to read and change your data in this service. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("google-calendar")?),
        ("Microsoft 365 Work IQ", "Microsoft's Work IQ connects to Microsoft 365, including Word, Excel, PowerPoint, Outlook and Teams; available tools depend on your tenant and preview access. Requires Node.js, a Microsoft work account, eligible licensing/billing and tenant administrator consent. Review Microsoft's terms, then run `npx -y @microsoft/workiq@1.0.1 accept-eula` and `npx -y @microsoft/workiq@1.0.1 auth login` in a terminal before connecting. Linux may also require WebKitGTK 4.1. Sign-in from Zoram has not been verified. See https://learn.microsoft.com/en-us/microsoft-365/copilot/extensibility/work-iq/cli", Fields::Stdio { command_line: "npx -y @microsoft/workiq@1.0.1 mcp".into(), env_text: String::new() }),
        ("Microsoft Learn", "Search Microsoft's official documentation without an account.", Fields::Http { url: url("microsoft-learn")?.into(), token: String::new() }),
        ("Cloudflare Docs", "Search Cloudflare's official documentation without an account.", Fields::Http { url: url("cloudflare-docs")?.into(), token: String::new() }),
        ("OpenAI Docs", "Search OpenAI's official developer documentation without an account.", Fields::Http { url: url("openai-docs")?.into(), token: String::new() }),
        ("Zoho Mail", "Zoho requires an account-specific MCP server and private URL. In Zoho MCP, configure Zoho Mail and its tools, authorize your account, then paste the generated URL here. Treat it as a password. See https://www.zoho.com/mail/help/mcp/configure-mcp.html", Fields::Http { url: String::new(), token: String::new() }),
        ("WordCraft", "Install WordCraft and its matching CLI. Enable AI agents in ArtCraft Launcher. Zoram looks in common installation paths; if necessary enter the CLI's full path below. Headless WordCraft requires read and write roots. See https://craft.wiki/apps/connect-ai/find-your-app/", craft_fields("WordCraft")),
        ("GridCraft", "Install GridCraft and its matching CLI, then enable AI agents in ArtCraft Launcher. Zoram looks in common installation paths; if necessary enter the CLI's full path below. See https://craft.wiki/apps/connect-ai/find-your-app/", craft_fields("GridCraft")),
        ("DeckCraft", "Install DeckCraft and its matching CLI, then enable AI agents in ArtCraft Launcher. Zoram looks in common installation paths; if necessary enter the CLI's full path below. See https://craft.wiki/apps/connect-ai/find-your-app/", craft_fields("DeckCraft")),
        ("Cloudflare", "Sign in and review Cloudflare permissions. Changes can affect production resources. See https://github.com/cloudflare/mcp", oauth_fields(url("cloudflare")?)),
        ("Netlify", "Sign in and review permissions. Actions can change deployments and production resources. See https://docs.netlify.com/build/build-with-ai/agent-setup-guides/agent-setup-overview/", oauth_fields(url("netlify")?)),
        ("Stripe", "Sign in and review the granted permissions; actions can affect financial data and transactions. See https://docs.stripe.com/mcp", oauth_fields(url("stripe")?)),
        ("Intercom", "Sign in and authorize your workspace. The official MCP server supports US-hosted workspaces. See https://github.com/intercom/intercom-mcp-server", oauth_fields(url("intercom")?)),
        ("Vercel", "Sign in and review the granted permissions. Actions can affect deployments and production resources. See https://github.com/vercel/vercel-mcp-overview", oauth_fields(url("vercel")?)),
        ("Supabase", "Sign in and review permissions. Actions can affect databases and production resources. See https://github.com/supabase/mcp", oauth_fields(url("supabase")?)),
        ("Postman", "Sign in and authorize access. This is Postman's minimal endpoint; the EU server has different authentication requirements. See https://github.com/postmanlabs/postman-mcp-server", oauth_fields(url("postman")?)),
        ("Sentry", "Sign in and review the permissions requested. See https://docs.sentry.io/product/sentry-mcp/", oauth_fields(url("sentry")?)),
        ("Neon", "Sign in and review the permissions. Database operations can change data; avoid production use without careful review. See https://github.com/neondatabase/mcp-server-neon", oauth_fields(url("neon")?)),
        ("Custom remote MCP", "Enter a streamable HTTP MCP URL. Zoram will attempt sign-in if the server requests it.", Fields::Http { url: String::new(), token: String::new() }),
        ("Custom OAuth MCP", "Enter a streamable HTTP MCP URL. Dynamic registration or a pre-registered client ID is required.", oauth_fields("")),
        ("Custom local MCP", "Install the server's prerequisites and enter its command and environment variables as instructed by its provider.", Fields::Stdio { command_line: String::new(), env_text: String::new() }),
    ])
}

fn status_text(state: Option<&State>, enabled: bool) -> (egui::Color32, String) {
    match state {
        _ if !enabled => (theme::MUTED, "Disabled".into()),
        Some(State::Connected { tools }) => {
            (theme::OK, format!("Connected, {tools} tool{}", if *tools == 1 { "" } else { "s" }))
        }
        Some(State::NeedsReconnect) => (theme::WARN, "Needs reconnect".into()),
        Some(State::Failed(error)) => (theme::ERROR, format!("Failed: {error}")),
        Some(State::Disabled) => (theme::MUTED, "Disabled".into()),
        Some(State::Connecting) | None => (theme::WARN, "Connecting…".into()),
    }
}

fn editor_form(ui: &mut egui::Ui, app: &mut AtomApp) {
    let Some(editor) = app.editor.as_mut() else { return };
    let (mut save, mut cancel) = (false, false);
    let mut find_home_assistant = false;
    let mut cancel_discovery = false;

    ui.heading(if editor.id.is_some() { "Edit integration" } else { "New integration" });
    ui.separator();

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().text_edit_width = ui.available_width();
        if !editor.instructions.is_empty() {
            ui.label(&editor.instructions);
            for word in editor.instructions.split_whitespace() {
                if word.starts_with("https://") {
                    ui.hyperlink(word.trim_end_matches('.'));
                }
            }
            ui.add_space(6.0);
        }
        field(ui, "Name", |ui| ui.text_edit_singleline(&mut editor.name));
        match &mut editor.fields {
            Fields::HomeAssistant { url, token } => {
                field(ui, "URL", |ui| {
                    ui.add(egui::TextEdit::singleline(url).hint_text("http://homeassistant.local:8123"))
                });
                if ui.add_enabled(app.discovery_pending.is_none(), egui::Button::new("Find Home Assistant")).clicked() {
                    find_home_assistant = true;
                }
                if matches!(app.discovery_pending, Some((_, DiscoveryKind::HomeAssistant))) {
                    ui.label("Searching the local network…");
                    cancel_discovery = ui.button("Cancel search").clicked();
                }
                if let Some((DiscoveryKind::HomeAssistant, error)) = &app.discovery_error {
                    ui.colored_label(theme::ERROR, format!("Discovery: {error}"));
                }
                if let Some((DiscoveryKind::HomeAssistant, services)) = &app.local_services {
                    ui.weak("Verify the address before selecting it. HTTP does not protect credentials in transit.");
                    if services.is_empty() { ui.weak("No Home Assistant instances found. Enter the address manually."); }
                    for service in services {
                        if let Some(discovered_url) = &service.url {
                            if ui.button(format!("{} — {}", service.name, discovered_url)).clicked() {
                                if url != discovered_url { token.clear(); }
                                *url = discovered_url.clone();
                            }
                        }
                    }
                }
                ui.weak("Zoram opens Home Assistant's own sign-in page and creates its access token for you.");
                egui::CollapsingHeader::new("Advanced").show(ui, |ui| {
                    field(ui, "Access token (leave empty to sign in with the browser)", |ui| {
                        ui.add(egui::TextEdit::singleline(token).password(true))
                    });
                });
            }
            Fields::Stdio { command_line, env_text } => {
                field(ui, "Command", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(command_line)
                            .hint_text("npx -y @modelcontextprotocol/server-filesystem /home/me"),
                    )
                });
                ui.weak("Zoram starts this program and talks to it. Wrap arguments that contain spaces in double quotes.");
                field(ui, "Environment", |ui| {
                    ui.add(egui::TextEdit::multiline(env_text).hint_text("API_KEY=value (one per line)").desired_rows(3))
                });
            }
            Fields::Computer { confirm } => {
                ui.label("Lets Zoram run shell commands, see the screen, move the mouse, click and type, as you.");
                ui.colored_label(
                    theme::WARN,
                    "Only turn this on with a model you trust. Anything on screen is sent to the model.",
                );
                ui.add_space(4.0);
                ui.checkbox(confirm, "Ask me before every action (recommended)");
                ui.weak("Screenshots never need approval. On Linux this needs an X11 session; Wayland is not supported.");
                ui.add_space(6.0);
            }
            Fields::Http { url, token } => {
                field(ui, "URL", |ui| {
                    ui.add(egui::TextEdit::singleline(url).password(editor.private_url).hint_text("https://example.com/mcp"))
                });
                if atom_core::login::is_github_mcp(url) && atom_core::login::github_client_id().is_some() {
                    egui::CollapsingHeader::new("Advanced").show(ui, |ui| {
                        field(ui, "Personal access token (leave empty to sign in with the browser)", |ui| {
                            ui.add(egui::TextEdit::singleline(token).password(true))
                        });
                    });
                } else {
                    if atom_core::login::is_github_mcp(url) {
                        ui.label("Browser sign-in is unavailable in this build. Create a GitHub personal access token to connect.");
                        ui.hyperlink_to("Create a GitHub token", "https://github.com/settings/personal-access-tokens");
                    }
                    field(ui, "Bearer token", |ui| {
                        ui.add(egui::TextEdit::singleline(token).password(true).hint_text("optional"))
                    });
                }
            }
            Fields::OAuth { url, client_id, client_secret, scopes, callback_port } => {
                let google = atom_core::login::is_google_mcp(url);
                if google {
                    ui.label("Google needs an OAuth client of type \"Desktop app\". Create one once in Google Cloud Console (APIs & Services → Credentials); Zoram reuses it for all Google services.");
                    ui.hyperlink("https://console.cloud.google.com/apis/credentials");
                    field(ui, "Client ID", |ui| ui.text_edit_singleline(client_id));
                    field(ui, "Client secret", |ui| ui.add(egui::TextEdit::singleline(client_secret).password(true)));
                }
                let custom = editor.name.starts_with("Custom");
                egui::CollapsingHeader::new("Advanced").default_open(custom).show(ui, |ui| {
                    field(ui, "HTTPS MCP URL", |ui| ui.text_edit_singleline(url));
                    if !google {
                        field(ui, "Client ID (optional)", |ui| ui.text_edit_singleline(client_id));
                        field(ui, "Client secret (optional)", |ui| ui.add(egui::TextEdit::singleline(client_secret).password(true)));
                    }
                    field(ui, "Scopes (space-separated, optional)", |ui| ui.text_edit_singleline(scopes));
                    field(ui, "Callback port (optional)", |ui| ui.text_edit_singleline(callback_port));
                    ui.weak("Leave the client ID blank for automatic registration. A fixed callback uses http://localhost:PORT/callback.");
                });
                ui.weak("Secrets and tokens are stored in the system credential store.");
            }
        }
        if matches!(editor.fields, Fields::Stdio { .. } | Fields::Http { .. } | Fields::OAuth { .. }) {
            ui.checkbox(&mut editor.confirm_destructive, "Ask before potentially destructive MCP actions (recommended)");
            ui.weak("Turning this off always allows MCP actions for this integration. Server annotations may be inaccurate.");
        }
        ui.checkbox(&mut editor.enabled, "Enabled");
        if let Some(error) = &editor.error {
            ui.colored_label(theme::ERROR, error);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            save = ui.button("Save").clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });

    if cancel {
        app.editor = None;
    } else if save {
        let result = editor.build().and_then(|integration| {
            let clash = app.integrations.iter().any(|other| {
                other.id != integration.id && other.name.trim().eq_ignore_ascii_case(integration.name.trim())
            });
            if clash {
                Err("Another integration already has that name.".to_owned())
            } else {
                Ok(integration)
            }
        });
        match result {
            Ok(integration) => {
                let should_sign_in = editor.id.is_none() && integration.enabled
                    && (matches!(integration.kind, Kind::McpOAuth { .. }) || integration.signed_out());
                let should_discover = editor.id.is_none() && integration.enabled && integration.can_discover_oauth();
                let id = integration.id;
                match app.integrations.iter_mut().find(|i| i.id == integration.id) {
                    Some(existing) => *existing = integration,
                    None => app.integrations.push(integration),
                }
                app.editor = None;
                app.apply_integrations();
                if should_sign_in { start_sign_in(app, id); }
                else if should_discover { app.pending_auth_discovery = Some(id); }
            }
            Err(message) => editor.error = Some(message),
        }
    }
    if find_home_assistant { app.discover_local(DiscoveryKind::HomeAssistant); }
    if cancel_discovery { app.cancel_discovery(); }
}

fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    ui.label(label);
    add(ui);
    ui.add_space(6.0);
}

/// Splits a command line on spaces; double quotes group words and nothing else is
/// special, so Windows paths with backslashes work unchanged.
fn split_command_line(line: &str) -> Result<Vec<String>, String> {
    let (mut parts, mut current, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    parts.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return Err("The command has an unclosed double quote.".into());
    }
    if started {
        parts.push(current);
    }
    Ok(parts)
}

fn join_command_line<'a>(parts: impl Iterator<Item = &'a String>) -> String {
    parts
        .map(|p| if p.is_empty() || p.contains(char::is_whitespace) { format!("\"{p}\"") } else { p.clone() })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (key, value) = line
            .split_once('=')
            .filter(|(key, _)| !key.trim().is_empty())
            .ok_or_else(|| format!("Environment line `{line}` should look like KEY=value."))?;
        env.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_joins_command_lines() {
        let parts = split_command_line(r#"npx -y "C:\Program Files\srv" --flag"#).unwrap();
        assert_eq!(parts, ["npx", "-y", r"C:\Program Files\srv", "--flag"]);
        assert_eq!(join_command_line(parts.iter()), r#"npx -y "C:\Program Files\srv" --flag"#);
        assert!(split_command_line(r#"a "b"#).is_err());
    }

    #[test]
    fn parses_environment_lines() {
        let env = parse_env("A=1\n\n B = x=y ").unwrap();
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "x=y");
        assert!(parse_env("nonsense").is_err());
    }

    #[test]
    fn editing_round_trips_a_stdio_integration() {
        let mut original = Integration::new(
            "Files",
            Kind::McpStdio {
                command: "npx".into(),
                args: vec!["-y".into(), "a b".into()],
                env: BTreeMap::from([("K".to_string(), "v".to_string())]),
            },
        );
        original.confirm_destructive = false;
        assert_eq!(Editor::from(&original).build().unwrap(), original);
    }

    #[test]
    fn oauth_editor_preserves_options_and_rejects_bad_ports() {
        let original = Integration::new("Google", Kind::McpOAuth {
            url: "https://example.com/mcp".into(), client_id: "client".into(),
            client_secret: "secret".into(), scopes: vec!["read".into(), "write".into()],
            callback_port: Some(8719),
        });
        let mut editor = Editor::from(&original);
        assert_eq!(editor.build().unwrap(), original);
        if let Fields::OAuth { callback_port, .. } = &mut editor.fields {
            *callback_port = "0".into();
        }
        assert!(editor.build().is_err());
    }

    #[test]
    fn google_setup_opens_credentials_form_when_no_client_is_bundled() {
        if atom_core::login::google_client_id().is_none() {
            let mut editor = Editor::blank("Gmail", oauth_fields("https://gmailmcp.googleapis.com/mcp"));
            assert_eq!(prepare("Gmail", &mut editor, &[]), None);
            if let Fields::OAuth { client_id, client_secret, .. } = &mut editor.fields {
                *client_id = "client".into();
                *client_secret = "secret".into();
            }
            assert!(matches!(editor.build().unwrap().kind, Kind::McpOAuth { client_id, .. } if client_id == "client"));
        }
    }

    #[test]
    fn store_groups_services_and_distinguishes_setup_methods() {
        let entries = catalog(bundled_catalog().unwrap()).unwrap();
        for (name, category) in [
            ("Gmail", "Google"), ("Google Sheets", "Google"),
            ("Microsoft 365 Work IQ", "Microsoft"), ("Microsoft Learn", "Microsoft"),
            ("WordCraft", "ArtCraft"), ("GridCraft", "ArtCraft"), ("DeckCraft", "ArtCraft"),
            ("Zoho Mail", "Productivity"), ("OpenAI Docs", "Documentation"),
            ("GitLab", "Developer tools"), ("Netlify", "Developer tools"),
        ] {
            assert!(entries.iter().any(|(entry, _, _)| *entry == name));
            assert_eq!(category_for(name), category);
        }
        let mut editor = Editor::blank("Notion", oauth_fields("https://mcp.notion.com/mcp"));
        assert_eq!(prepare("Notion", &mut editor, &[]), Some(Ok(())));
        let mut custom = Editor::blank("Custom OAuth MCP", oauth_fields(""));
        assert_eq!(prepare("Custom OAuth MCP", &mut custom, &[]), None);
        assert!(instant_anonymous("Microsoft Learn"));
        assert!(!instant_anonymous("Zoho Mail"));
    }

    #[test]
    fn bundled_availability_distinguishes_platform_specific_gaps() {
        let bundled = bundled_catalog().unwrap();
        let reason = |name: &str| bundled.servers.iter()
            .find(|server| server.display_name == name).unwrap()
            .unavailable_reason.as_deref();
        assert!(reason("Slack").is_some());
        assert!(reason("Vercel").is_some());
        assert!(reason("Google Docs").is_none());
    }

    #[test]
    fn desktop_uses_bundled_endpoints_and_reports_missing_entries() {
        let mut bundled = bundled_catalog().unwrap().clone();
        bundled.servers.iter_mut().find(|server| server.id == "linear").unwrap().url = Some("https://example.test/mcp".into());
        let entries = catalog(&bundled).unwrap();
        let (_, _, fields) = entries.iter().find(|(name, _, _)| *name == "Linear").unwrap();
        assert!(matches!(fields, Fields::OAuth { url, .. } if url == "https://example.test/mcp"));
        bundled.servers.iter_mut().find(|server| server.id == "google-docs").unwrap().scopes = vec!["scope-one".into(), "scope-two".into()];
        let entries = catalog(&bundled).unwrap();
        let (_, _, fields) = entries.iter().find(|(name, _, _)| *name == "Google Docs").unwrap();
        assert!(matches!(fields, Fields::OAuth { scopes, .. } if scopes == "scope-one scope-two"));
        bundled.servers.retain(|server| server.id != "linear");
        assert!(catalog(&bundled).err().unwrap().contains("linear"));
    }

    #[test]
    fn craft_commands_preserve_paths_with_spaces() {
        let command = r#"C:\Program Files\ArtCraft\WordCraft\wordcraft-cli.exe"#.to_owned();
        let fields = Fields::Stdio { command_line: join_command_line([&command, &"mcp".to_owned()].into_iter()), env_text: String::new() };
        let item = Editor::blank("WordCraft", fields).build().unwrap();
        assert!(matches!(item.kind, Kind::McpStdio { command: c, args, .. } if c == command && args == ["mcp"]));
    }

    #[test]
    fn zoho_requires_a_private_https_url() {
        let mut editor = Editor::blank("Zoho Mail", Fields::Http { url: "http://example.com".into(), token: String::new() });
        editor.name = "My mail".into();
        assert!(editor.build().is_err());
        if let Fields::Http { url, .. } = &mut editor.fields {
            *url = "https://example.com/private".into();
        }
        let saved = editor.build().unwrap();
        let mut reopened = Editor::from(&saved);
        if let Fields::Http { url, .. } = &mut reopened.fields {
            *url = "http://example.com/private".into();
        }
        assert!(reopened.build().is_err());
    }

    #[test]
    fn api_key_fallback_is_available_for_failed_public_https_connections() {
        let mut integration = Integration::new("Service", Kind::McpHttp {
            url: "https://example.com/mcp".into(), token: String::new(),
        });
        assert!(offers_api_key(&integration, Some(&State::NeedsReconnect)));
        assert!(offers_api_key(&integration, Some(&State::Failed("unauthorized".into()))));
        assert!(!offers_api_key(&integration, Some(&State::Connected { tools: 1 })));
        integration.enabled = false;
        assert!(!offers_api_key(&integration, Some(&State::NeedsReconnect)));
        integration.enabled = true;
        integration.private_url = true;
        assert!(!offers_api_key(&integration, Some(&State::NeedsReconnect)));
    }
}
