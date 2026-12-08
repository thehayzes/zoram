use super::{theme, AtomApp};
use atom_core::{Command, Integration, Kind, State};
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
    instructions: String,
}

enum Fields {
    HomeAssistant { url: String, token: String },
    Stdio { command_line: String, env_text: String },
    Http { url: String, token: String },
    OAuth { url: String, client_id: String, client_secret: String, scopes: String, callback_port: String },
    Computer { confirm: bool },
}

impl Editor {
    fn blank(name: &str, fields: Fields) -> Self {
        Self { id: None, enabled: true, name: name.into(), fields, error: None, instructions: String::new() }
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
            Kind::Browser => unreachable!("browser is managed by its toggle"),
        };
        Self {
            id: Some(integration.id),
            enabled: integration.enabled,
            name: integration.name.clone(),
            fields,
            error: None,
            instructions: String::new(),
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
    SignIn(Uuid),
    CancelSignIn(Uuid, Uuid),
}

fn list(ui: &mut egui::Ui, app: &mut AtomApp) {
    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.heading("Settings");
        model_settings(ui, app);
        ui.separator();
        controls(ui, app);
        ui.separator();
        ui.heading("Integration store");
        ui.label("Choose a service for setup instructions. Custom MCP servers are available below.");
        ui.weak("MCP integrations may read or change your data without per-action approval. Review permissions before connecting.");
        ui.add(egui::TextEdit::singleline(&mut app.catalog_query).hint_text("Search integrations"));
        let query = app.catalog_query.trim().to_lowercase();
        for (name, instructions, fields) in catalog() {
            if !name.to_lowercase().contains(&query) {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.strong(name);
                if ui.button("Set up").clicked() {
                    let mut editor = Editor::blank(name, fields);
                    editor.instructions = instructions.into();
                    app.editor = Some(editor);
                }
            });
        }
        registry_store(ui, app);
        ui.separator();
        ui.heading("Connected integrations");
        for (index, integration) in app.integrations.iter().enumerate() {
            if matches!(integration.kind, Kind::Computer { .. } | Kind::Browser) {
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
                ui.horizontal(|ui| {
                    let mut enabled = integration.enabled;
                    if ui.checkbox(&mut enabled, "Enabled").changed() {
                        action = Some(Action::Toggle(index));
                    }
                    if ui.button("Edit").clicked() {
                        action = Some(Action::Edit(index));
                    }
                    if matches!(integration.kind, Kind::McpOAuth { .. }) && integration.enabled {
                        if let Some(sign_in) = app.sign_in.as_ref().filter(|s| s.id == integration.id) {
                            if ui.button("Cancel sign-in").clicked() {
                                action = Some(Action::CancelSignIn(sign_in.id, sign_in.attempt));
                            }
                        } else if ui.add_enabled(app.sign_in.is_none(), egui::Button::new("Sign in")).clicked() {
                            action = Some(Action::SignIn(integration.id));
                        }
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
                        ui.hyperlink_to("Open sign-in page", url);
                        ui.weak("Approve access in your browser, then return to ATom.");
                    } else {
                        ui.label("Preparing sign-in…");
                    }
                }
            });
        }
        if let Some(error) = &app.sign_in_error {
            ui.colored_label(theme::ERROR, format!("Sign-in: {error}"));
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
        Some(Action::SignIn(id)) => {
            let attempt = Uuid::new_v4();
            app.sign_in = Some(super::SignIn { id, attempt, url: None });
            app.sign_in_error = None;
            app.agent.send(Command::SignInIntegration { id, attempt });
        }
        Some(Action::CancelSignIn(id, attempt)) => app.agent.send(Command::CancelIntegrationSignIn { id, attempt }),
        None => {}
    }
}

fn registry_store(ui: &mut egui::Ui, app: &mut AtomApp) {
    ui.separator();
    ui.heading("Browse the public MCP Registry");
    ui.weak("Community listings are not verified by ATom. Review the publisher, permissions and setup instructions before connecting. This is separate from Claude's directory.");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 70.0).max(0.0);
        ui.add(egui::TextEdit::singleline(&mut app.registry_query).desired_width(width).hint_text("Search service name (3+ characters)"));
        if ui.button("Search").clicked() {
            app.search_registry(false);
        }
    });
    if app.registry_loading {
        ui.label("Loading registry…");
    }
    if let Some(error) = &app.registry_error {
        ui.colored_label(theme::ERROR, format!("Registry: {error}"));
    }
    for entry in &app.registry_entries {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(&entry.title);
            ui.weak(&entry.name);
            ui.label(&entry.description);
            if let Some(url) = entry.repository.as_deref().filter(|url| url.starts_with("https://")) {
                ui.hyperlink_to("Publisher setup instructions", url);
            } else {
                ui.weak("No publisher instructions were supplied by the registry.");
            }
            match entry.remote.as_deref() {
                Some(url) if url.starts_with("https://") && !url.contains(['{', '}']) && !entry.has_headers => {
                    ui.weak("Remote MCP. Choose the authentication method documented by the publisher.");
                    if ui.button("Set up remote").clicked() {
                        let mut editor = Editor::blank(&entry.title, Fields::Http { url: url.into(), token: String::new() });
                        editor.instructions = format!("Review {} and its publisher instructions before connecting. Enter a bearer token if required; use the separate OAuth option for OAuth sign-in.", entry.name);
                        app.editor = Some(editor);
                    }
                    if ui.button("Set up with OAuth").clicked() {
                        let mut editor = Editor::blank(&entry.title, oauth_fields(url));
                        editor.instructions = format!("Review {} and its publisher instructions before connecting. Save, then select Sign in. Dynamic client registration or a public client ID is required.", entry.name);
                        app.editor = Some(editor);
                    }
                }
                _ => {
                    ui.weak("Manual setup required: this listing needs a local package, custom headers, or a URL template.");
                }
            }
        });
    }
    if app.registry_next.is_some() && !app.registry_loading && ui.button("More results").clicked() {
        app.search_registry(true);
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
    let current = PROVIDERS.iter().find(|(_, url, _)| *url == app.config.base_url).map_or("Custom", |p| p.0);
    egui::ComboBox::from_id_salt("provider").selected_text(current).show_ui(ui, |ui| {
        for &(name, url, model) in PROVIDERS {
            if ui.selectable_label(current == name, name).clicked() && current != name {
                app.config.base_url = url.into();
                app.config.model = model.into();
                app.config.api_key.clear();
            }
        }
    });
    ui.label("API base URL (OpenAI-compatible)");
    ui.text_edit_singleline(&mut app.config.base_url);
    ui.label("API key (optional for local servers)");
    ui.add(egui::TextEdit::singleline(&mut app.config.api_key).password(true));
    ui.label("Model name");
    ui.text_edit_singleline(&mut app.config.model);
    ui.label("System prompt");
    ui.add(egui::TextEdit::multiline(&mut app.config.system_prompt).desired_rows(3));
    ui.weak("Keys are stored in config.toml. Environment overrides take precedence on startup. Anthropic uses its OpenAI compatibility API.");
    if ui.button("Save model settings").clicked() {
        if app.config.base_url.trim().is_empty() || app.config.model.trim().is_empty() {
            app.error = Some("Enter a base URL and model name.".into());
        } else {
            match app.config.save() {
                Ok(()) => {
                    app.agent.send(Command::SetConfig(app.config.clone()));
                    app.error = None;
                }
                Err(error) => app.error = Some(format!("Could not save model settings: {error:#}")),
            }
        }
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
    let browser = app.integrations.iter().any(|i| i.enabled && matches!(i.kind, Kind::Browser));
    let mut enabled = browser;
    if ui.checkbox(&mut enabled, "Web browser automation").changed() {
        set_control(app, enabled, false);
    }
    ui.weak("Requires Node.js and npx. Downloads and runs Microsoft's Playwright MCP server; browser actions require approval. Web pages can contain untrusted instructions.");
    for integration in app.integrations.iter().filter(|i| matches!(i.kind, Kind::Computer { .. } | Kind::Browser)) {
        let (color, text) = status_text(app.statuses.get(&integration.id), integration.enabled);
        ui.colored_label(color, format!("{}: {text}", integration.kind_label()));
    }
}

fn set_control(app: &mut AtomApp, enabled: bool, computer: bool) {
    let mut found = false;
    for integration in &mut app.integrations {
        if (computer && matches!(integration.kind, Kind::Computer { .. }))
            || (!computer && matches!(integration.kind, Kind::Browser)) {
            integration.enabled = enabled && !found;
            found = true;
        }
    }
    if enabled && !found {
        let (name, kind) = if computer {
            ("Computer", Kind::Computer { confirm: true })
        } else {
            ("Browser", Kind::Browser)
        };
        app.integrations.push(Integration::new(name, kind));
    }
    app.apply_integrations();
}

fn oauth_fields(url: &str) -> Fields {
    Fields::OAuth { url: url.into(), client_id: String::new(), client_secret: String::new(), scopes: String::new(), callback_port: String::new() }
}

fn google_fields(url: &str, scopes: &str) -> Fields {
    Fields::OAuth { url: url.into(), client_id: String::new(), client_secret: String::new(), scopes: scopes.into(), callback_port: "8719".into() }
}

fn catalog() -> Vec<(&'static str, &'static str, Fields)> {
    vec![
        ("Home Assistant", "Create a long-lived access token in Home Assistant under your profile, then enter your server URL and token.", Fields::HomeAssistant { url: "http://homeassistant.local:8123".into(), token: String::new() }),
        ("GitHub", "Create a GitHub personal access token with only the permissions you need. Paste it below. See https://docs.github.com/copilot/how-tos/provide-context/use-mcp/set-up-the-github-mcp-server", Fields::Http { url: "https://api.githubcopilot.com/mcp/".into(), token: String::new() }),
        ("Context7", "Connect to Context7's hosted MCP server for library documentation. Visit https://context7.com/ for account and API key details.", Fields::Http { url: "https://mcp.context7.com/mcp".into(), token: String::new() }),
        ("Notion", "Save, then select Sign in and authorize your Notion workspace. See https://developers.notion.com/guides/mcp/get-started-with-mcp", oauth_fields("https://mcp.notion.com/mcp")),
        ("Linear", "Save, then select Sign in and authorize your Linear workspace. See https://linear.app/docs/mcp", oauth_fields("https://mcp.linear.app/mcp")),
        ("Atlassian", "Save, then select Sign in to connect Jira and Confluence. Your administrator may need to allow the MCP server. See https://atlassian.github.io/atlassian-mcp-server/", oauth_fields("https://mcp.atlassian.com/v2/mcp")),
        ("Figma", "Save, then select Sign in and authorize access to Figma. See https://developers.figma.com/docs/figma-mcp-server/", oauth_fields("https://mcp.figma.com/mcp")),
        ("Google Drive and Docs", "Google Workspace MCP is a developer preview. Enroll your account, enable the Drive and Drive MCP APIs, and configure Google Auth Platform, including the scopes below and a test user if needed. Create an AI-agent OAuth web client with http://localhost:8719/callback as an authorized redirect; enter its ID and secret, save, then sign in. This scope permits reading and changing Drive files, including Docs; available operations depend on Google's MCP server. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("https://drivemcp.googleapis.com/mcp/v1", "https://www.googleapis.com/auth/drive")),
        ("Google Sheets", "Google Workspace MCP is a developer preview. Enroll your account, enable the Sheets and Sheets MCP APIs, and configure Google Auth Platform, including the scope below and a test user if needed. Create an AI-agent OAuth web client with http://localhost:8719/callback as an authorized redirect; enter its ID and secret, save, then sign in. This scope permits reading and changing spreadsheets. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("https://sheetsmcp.googleapis.com/mcp/v1", "https://www.googleapis.com/auth/spreadsheets")),
        ("Gmail", "Google Workspace MCP is a developer preview. Enroll your account, enable the Gmail and Gmail MCP APIs, and configure Google Auth Platform, including the scopes below and a test user if needed. Create an AI-agent OAuth web client with http://localhost:8719/callback as an authorized redirect; enter its ID and secret, save, then sign in. These scopes permit reading and modifying email and composing or sending messages. See https://developers.google.com/workspace/gmail/api/guides/configure-mcp-server", google_fields("https://gmailmcp.googleapis.com/mcp/v1", "https://www.googleapis.com/auth/gmail.modify https://www.googleapis.com/auth/gmail.compose")),
        ("Google Calendar", "Google Workspace MCP is a developer preview. Enroll your account, enable the Calendar and Calendar MCP APIs, and configure Google Auth Platform, including the scope below and a test user if needed. Create an AI-agent OAuth web client with http://localhost:8719/callback as an authorized redirect; enter its ID and secret, save, then sign in. This scope permits reading and changing calendars. See https://developers.google.com/workspace/guides/configure-mcp-servers", google_fields("https://calendarmcp.googleapis.com/mcp/v1", "https://www.googleapis.com/auth/calendar")),
        ("Cloudflare", "Save, then sign in and review Cloudflare permissions. Changes can affect production resources. See https://github.com/cloudflare/mcp", oauth_fields("https://mcp.cloudflare.com/mcp")),
        ("Stripe", "Save, then sign in and review the granted permissions; actions can affect financial data and transactions. See https://docs.stripe.com/mcp", oauth_fields("https://mcp.stripe.com")),
        ("Intercom", "Save, then sign in and authorize your workspace. The official MCP server supports US-hosted workspaces. See https://github.com/intercom/intercom-mcp-server", oauth_fields("https://mcp.intercom.com/mcp")),
        ("Vercel", "Save, then sign in and review the granted permissions. Actions can affect deployments and production resources. See https://github.com/vercel/vercel-mcp-overview", oauth_fields("https://mcp.vercel.com")),
        ("Supabase", "Save, then sign in and review permissions. Actions can affect databases and production resources. See https://github.com/supabase/mcp", oauth_fields("https://mcp.supabase.com/mcp")),
        ("Postman", "Save, then sign in and authorize access. This is Postman's minimal endpoint; the EU server has different authentication requirements. See https://github.com/postmanlabs/postman-mcp-server", oauth_fields("https://mcp.postman.com/minimal")),
        ("Sentry", "Save, then sign in and review the permissions requested. See https://docs.sentry.io/product/sentry-mcp/", oauth_fields("https://mcp.sentry.dev/mcp")),
        ("Neon", "Save, then sign in and review the permissions. Database operations can change data; avoid production use without careful review. See https://github.com/neondatabase/mcp-server-neon", oauth_fields("https://mcp.neon.tech/mcp")),
        ("Custom remote MCP", "Enter a streamable HTTP MCP URL and an optional bearer token.", Fields::Http { url: String::new(), token: String::new() }),
        ("Custom OAuth MCP", "Enter a streamable HTTP MCP URL, save, then select Sign in. Dynamic registration or a pre-registered client ID is required.", oauth_fields("")),
        ("Custom local MCP", "Install the server's prerequisites and enter its command and environment variables as instructed by its provider.", Fields::Stdio { command_line: String::new(), env_text: String::new() }),
    ]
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
        if !editor.instructions.is_empty() {
            ui.label(&editor.instructions);
            ui.add_space(6.0);
        }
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
            Fields::OAuth { url, client_id, client_secret, scopes, callback_port } => {
                field(ui, "HTTPS MCP URL", |ui| ui.text_edit_singleline(url));
                field(ui, "Client ID (optional)", |ui| ui.text_edit_singleline(client_id));
                field(ui, "Client secret (optional)", |ui| ui.add(egui::TextEdit::singleline(client_secret).password(true)));
                field(ui, "Scopes (space-separated, optional)", |ui| ui.text_edit_singleline(scopes));
                field(ui, "Callback port (optional)", |ui| ui.text_edit_singleline(callback_port));
                ui.weak("Leave the client ID blank for dynamic registration. A fixed callback uses http://localhost:PORT/callback. Save, then select Sign in. Secrets and tokens are stored unencrypted in ATom's config directory.");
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
}
