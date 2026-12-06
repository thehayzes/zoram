use super::{theme, AtomApp};
use atom_core::{Integration, Kind, State};
use eframe::egui;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The form for adding or editing one integration.
pub struct Editor {
    id: Option<Uuid>,
    enabled: bool,
    name: String,
    fields: Fields,
    error: Option<String>,
}

enum Fields {
    HomeAssistant { url: String, token: String },
    Stdio { command_line: String, env_text: String },
    Http { url: String, token: String },
    Computer { confirm: bool },
}

impl Editor {
    fn blank(name: &str, fields: Fields) -> Self {
        Self { id: None, enabled: true, name: name.into(), fields, error: None }
    }

    fn from(integration: &Integration) -> Self {
        let fields = match &integration.kind {
            Kind::HomeAssistant { url, token } => Fields::HomeAssistant { url: url.clone(), token: token.clone() },
            Kind::McpStdio { command, args, env } => Fields::Stdio {
                command_line: join_command_line(std::iter::once(command).chain(args)),
                env_text: env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"),
            },
            Kind::McpHttp { url, token } => Fields::Http { url: url.clone(), token: token.clone() },
            Kind::Computer { confirm } => Fields::Computer { confirm: *confirm },
        };
        Self {
            id: Some(integration.id),
            enabled: integration.enabled,
            name: integration.name.clone(),
            fields,
            error: None,
        }
    }

    fn build(&self) -> Result<Integration, String> {
        let kind = match &self.fields {
            Fields::HomeAssistant { url, token } => Kind::HomeAssistant { url: url.trim().into(), token: token.trim().into() },
            Fields::Http { url, token } => Kind::McpHttp { url: url.trim().into(), token: token.trim().into() },
            Fields::Computer { confirm } => Kind::Computer { confirm: *confirm },
            Fields::Stdio { command_line, env_text } => {
                let mut parts = split_command_line(command_line)?.into_iter();
                let command = parts.next().unwrap_or_default();
                Kind::McpStdio { command, args: parts.collect(), env: parse_env(env_text)? }
            }
        };
        let mut integration = Integration::new(self.name.trim(), kind);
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

enum Action {
    Toggle(usize),
    Edit(usize),
    AskDelete(Uuid),
    CancelDelete,
    Delete(usize),
}

fn list(ui: &mut egui::Ui, app: &mut AtomApp) {
    ui.horizontal(|ui| {
        ui.heading("Integrations");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("+ Add", |ui| {
                let choices = [
                    ("Home Assistant", Fields::HomeAssistant { url: "http://homeassistant.local:8123".into(), token: String::new() }),
                    ("Computer control", Fields::Computer { confirm: true }),
                    ("MCP server (local command)", Fields::Stdio { command_line: String::new(), env_text: String::new() }),
                    ("MCP server (remote URL)", Fields::Http { url: String::new(), token: String::new() }),
                ];
                for (label, fields) in choices {
                    if ui.button(label).clicked() {
                        let name = if label == "Computer control" {
                            "Computer"
                        } else {
                            label.split(" (").next().unwrap_or(label)
                        };
                        app.editor = Some(Editor::blank(name, fields));
                        ui.close();
                    }
                }
            });
        });
    });
    ui.label("Connect ATom to Home Assistant, MCP servers, or let it control this computer. Their tools become available in chat.");
    ui.separator();

    if app.integrations.is_empty() {
        ui.add_space(12.0);
        ui.weak("No integrations yet. Use “+ Add” to connect one.");
        return;
    }

    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for (index, integration) in app.integrations.iter().enumerate() {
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
                ui.horizontal(|ui| {
                    let mut enabled = integration.enabled;
                    if ui.checkbox(&mut enabled, "Enabled").changed() {
                        action = Some(Action::Toggle(index));
                    }
                    if ui.button("Edit").clicked() {
                        action = Some(Action::Edit(index));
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
            });
        }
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
        None => {}
    }
}

fn status_text(state: Option<&State>, enabled: bool) -> (egui::Color32, String) {
    match state {
        _ if !enabled => (theme::MUTED, "Disabled".into()),
        Some(State::Connected { tools }) => {
            (theme::OK, format!("Connected, {tools} tool{}", if *tools == 1 { "" } else { "s" }))
        }
        Some(State::Failed(error)) => (theme::ERROR, format!("Failed: {error}")),
        Some(State::Disabled) => (theme::MUTED, "Disabled".into()),
        Some(State::Connecting) | None => (theme::WARN, "Connecting…".into()),
    }
}

fn editor_form(ui: &mut egui::Ui, app: &mut AtomApp) {
    let Some(editor) = app.editor.as_mut() else { return };
    let (mut save, mut cancel) = (false, false);

    ui.heading(if editor.id.is_some() { "Edit integration" } else { "New integration" });
    ui.separator();

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().text_edit_width = ui.available_width();
        field(ui, "Name", |ui| ui.text_edit_singleline(&mut editor.name));
        match &mut editor.fields {
            Fields::HomeAssistant { url, token } => {
                field(ui, "URL", |ui| {
                    ui.add(egui::TextEdit::singleline(url).hint_text("http://homeassistant.local:8123"))
                });
                field(ui, "Access token", |ui| ui.add(egui::TextEdit::singleline(token).password(true)));
                ui.weak("Create a long-lived access token in Home Assistant under your profile → Security.");
            }
            Fields::Stdio { command_line, env_text } => {
                field(ui, "Command", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(command_line)
                            .hint_text("npx -y @modelcontextprotocol/server-filesystem /home/me"),
                    )
                });
                ui.weak("ATom starts this program and talks to it. Wrap arguments that contain spaces in double quotes.");
                field(ui, "Environment", |ui| {
                    ui.add(egui::TextEdit::multiline(env_text).hint_text("API_KEY=value (one per line)").desired_rows(3))
                });
            }
            Fields::Computer { confirm } => {
                ui.label("Lets ATom run shell commands, see the screen, move the mouse, click and type, as you.");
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
                    ui.add(egui::TextEdit::singleline(url).hint_text("https://example.com/mcp"))
                });
                field(ui, "Bearer token", |ui| {
                    ui.add(egui::TextEdit::singleline(token).password(true).hint_text("optional"))
                });
            }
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
                match app.integrations.iter_mut().find(|i| i.id == integration.id) {
                    Some(existing) => *existing = integration,
                    None => app.integrations.push(integration),
                }
                app.editor = None;
                app.apply_integrations();
            }
            Err(message) => editor.error = Some(message),
        }
    }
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
        let original = Integration::new(
            "Files",
            Kind::McpStdio {
                command: "npx".into(),
                args: vec!["-y".into(), "a b".into()],
                env: BTreeMap::from([("K".to_string(), "v".to_string())]),
            },
        );
        assert_eq!(Editor::from(&original).build().unwrap(), original);
    }
}
