# ATom

ATom is an always-on, voice-first personal agent for a home server. It is a
native Rust desktop app (Windows and Linux) that runs in the background with a
system tray icon; open it from the tray to chat. There is no browser UI and no
Docker container.

Current state: text chat with streaming replies from an OpenAI-compatible
chat completions API, plus Home Assistant and MCP integrations whose tools the
model can call. Voice and AT Protocol are not connected yet.

## Layout

- `crates/atom-core`: configuration, model client and agent loop. No UI code.
  Front ends use `AgentHandle`, sending `Command`s and receiving `Event`s.
- `crates/atom-app`: the `atom` binary. `tray.rs` is the tray icon;
  `ui/` is the `egui` window and is meant to be reworked freely.

## Run

Requires a recent stable Rust toolchain. On Linux, install the GTK 3 and
Ayatana AppIndicator development packages first (for Debian/Ubuntu:
`libgtk-3-dev libayatana-appindicator3-dev libxdo-dev libxkbcommon-dev`).

```
cargo run -p atom-app            # starts hidden in the tray
cargo run -p atom-app -- --show  # also opens the window
```

Closing the window hides it; use the tray menu's Quit to exit.

## Integrations

Click **Integrations** at the top of the window to add, edit, disable or
delete integrations; changes are saved and reconnected immediately, and each
one shows its connection status and tool count.

- **Home Assistant:** enter your URL and a long-lived access token (HA profile
  → Security). ATom can list entities, read states and call services.
- **MCP server (local command):** a command ATom starts and talks to over
  stdio, e.g. `npx -y @modelcontextprotocol/server-filesystem /path`, with
  optional `KEY=value` environment lines.
- **MCP server (remote URL):** a streamable-HTTP MCP endpoint with an optional
  bearer token.
- **Computer control:** lets ATom run shell commands, take screenshots (the
  model sees them, so it needs a vision-capable model), move the mouse, click,
  scroll, type and press shortcuts, as you. Off until you add it. By default
  every action except a screenshot needs your approval in the chat window
  (untick "Ask me before every action" to let it act freely). On Linux it
  needs an X11 session; Wayland is not supported.

Integrations are stored in `integrations.json` next to `config.toml` (mode
0600 on Linux, since it holds tokens). Tool names the model sees are prefixed
with the integration name.

## Preferences and memory

ATom keeps two Markdown files in its data directory (`~/.local/share/atom/` on
Linux, `%APPDATA%\atom\data\` on Windows): `preferences.md`, where it saves
anything you tell it you prefer, and `memory.md`, for important lasting facts
only (not a log of what it does). Both are sent with every request, so ATom
sees them in every conversation; you can also edit them by hand. They are
capped at 12,000 characters each and are never touched by updates.

## Updates

ATom checks GitHub Releases shortly after start and every 6 hours. When a newer
release exists, an "Update now" button appears at the top of the window. It
downloads the installer, installs it and restarts ATom by itself (on Linux the
`.deb` install asks for your password through `pkexec`). Config, integrations,
preferences and memory live outside the install folder and are kept. Set
`ATOM_NO_UPDATE_CHECK=1` to turn the check off.

## Configuration

On first run ATom writes `config.toml` in your user config directory
(`~/.config/atom/` on Linux, `%APPDATA%\atom\config\` on Windows) with
`base_url`, `api_key`, `model` and `system_prompt`. The environment variables
`OPENAI_BASE_URL`, `OPENAI_API_KEY` and `ATOM_MODEL` override the file. Leave
`api_key` empty for local endpoints that need none. Chat messages are sent to
the configured provider and are not persisted.

Run the tests with `cargo test`.

## Releasing

Push a version tag to build installers and publish a GitHub Release:

```
git tag v0.1.0 && git push origin v0.1.0
```

The `Release` workflow builds a Windows installer (`ATom-<version>-windows-setup.exe`,
Inno Setup, with an option to start at sign-in) and a Linux `.deb` (installs an
XDG autostart entry so ATom starts in the tray at login) and attaches both to
the release. The `CI` workflow runs `cargo test` on Linux and Windows for every
pull request. To build locally, use `cargo build --release -p atom-app`, or
`cargo deb -p atom-app` for the `.deb`.
