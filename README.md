# Zoram

Zoram is an always-on, voice-first personal agent for a home server. It is a
native Rust desktop app (Windows, macOS and Linux) that runs in the background with a
system tray icon; open it from the tray to chat. There is no browser UI and no
Docker container.

Current state: text chat with streaming replies from an OpenAI-compatible
chat completions API, plus Home Assistant and MCP integrations whose tools the
model can call. Voice processing is experimental and disabled in default
releases; AT Protocol is not connected yet.

An experimental standalone native Android frontend is under development in
`android/`. It uses the shared Rust agent for chat, Home Assistant and remote
MCP. An Android APK has been released, but voice has not been tested on a
physical Android device or Voice PE. Desktop computer control, browser
automation and local command integrations are not available on Android.

For Android development on Linux, install JDK 17, Gradle 8.9, Android SDK
platform 35 and an Android NDK, and add the Rust targets
`aarch64-linux-android` and `x86_64-linux-android`. Set `ANDROID_HOME` and
`ANDROID_NDK_HOME`, run `bash android/build-native.sh`, then run
`gradle -p android :app:assembleDebug`. Debug builds use a local debug key.
Secrets are encrypted with an Android Keystore key and backups are disabled.
Local HTTP endpoints are supported but transmit data and tokens without encryption.

Android release builds require a persistent signing key. Set the repository
secrets `ZORAM_ANDROID_KEYSTORE_BASE64` (base64-encoded keystore),
`ZORAM_ANDROID_STORE_PASSWORD`, `ZORAM_ANDROID_KEY_ALIAS`, and
`ZORAM_ANDROID_KEY_PASSWORD` before starting the release workflow. Keep a
secure independent backup of the keystore and passwords: losing the signing
key prevents future in-place upgrades. Older APKs signed with a different debug
key cannot be upgraded in place and may require uninstalling, which removes
their app data. For local release builds, set the same variables except use
`ZORAM_ANDROID_KEYSTORE` as the keystore file path rather than its base64 data.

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

On macOS, download the universal `.dmg` from Releases, open it and drag
**ATom** into **Applications** (the bundle retains its old filename for
compatibility). The app is not Apple-notarized; macOS may
block its first launch. If you trust the download, open **System Settings →
Privacy & Security** and choose **Open Anyway**, then start Zoram. Use its
menu bar icon to open the chat or quit. To start it at login, add Zoram under
**System Settings → General → Login Items**.

## Integrations

Click **Settings** at the top of the window. The integration store groups
services into categories, including Google, Microsoft and ArtCraft. Select
a service to connect; supported OAuth providers open a browser sign-in.
Connected integrations can be edited, disabled or deleted. Availability and
authentication depend on each provider. MCP tools can read or change data
with the permissions you grant them. By default, potentially destructive MCP
actions require approval; read-only and explicitly non-destructive actions do
not. Missing annotations are treated as potentially destructive. You can turn
off approval per integration in its settings. These annotations are claims by
the server, not guarantees, so connect only to servers you trust.

- **Home Assistant:** enter your URL and a long-lived access token (HA profile
  → Security). Zoram can list entities, read states and call services.
- **MCP server (local command):** a command Zoram starts and talks to over
  stdio, e.g. `npx -y @modelcontextprotocol/server-filesystem /path`, with
  optional `KEY=value` environment lines.
- **MCP server (remote URL):** a streamable-HTTP MCP endpoint with an optional
  bearer token.
- **MCP server (OAuth):** enter the HTTPS MCP endpoint and save. Zoram opens
  the sign-in page automatically, with a fallback link if needed. Zoram listens on a temporary local
  loopback port for the OAuth callback, or an optional fixed port using
  `http://localhost:PORT/callback`. The server must support dynamic client
  registration or accept a supplied client ID. Client secrets and explicit
  scopes can be entered if required; client ID metadata documents are not
  supported. OAuth credentials are
  stored unencrypted in the config directory (`oauth/`, mode 0600 on Linux),
  refreshed when supported, and removed when the integration is deleted.
  Some services require administrator approval or restrict third-party clients.
- **Google Workspace:** the Drive, Sheets, Gmail and Calendar MCP servers are
  in Google's developer preview. Enroll the account, enable each product API
  and its MCP API, configure the consent screen and requested scopes, and
  create an AI-agent OAuth web client with
  `http://localhost:8719/callback` registered. Enter its ID and secret in
  each integration's settings. The default scopes grant write access; adjust
  them before signing in if you only need read access. Google Drive's MCP
  server determines which Docs operations are available. See
  [Google's setup guide](https://developers.google.com/workspace/guides/configure-mcp-servers).
- **Microsoft 365 Work IQ:** Microsoft's preview MCP service can access
  Microsoft 365 data and offers Office document tools where enabled by the
  tenant. It requires Node.js, a work account, eligible licensing/billing,
  admin consent and acceptance of Microsoft's terms. After reviewing the terms,
  run `npx -y @microsoft/workiq@1.0.1 accept-eula` and
  `npx -y @microsoft/workiq@1.0.1 auth login` in a terminal before connecting.
  Linux may also require WebKitGTK 4.1 (`libwebkit2gtk-4.1-0` on Debian-based
  systems). Sign-in from Zoram has not been verified. Personal account support
  and Office tool availability are determined by Microsoft.
- **Zoho Mail:** create a Zoho MCP server, select its tools and authorize it
  in the Zoho MCP console, then enter its private URL in Zoram. Treat the URL
  like a password; it is stored unencrypted in `integrations.json`.
- **WordCraft, GridCraft and DeckCraft:** install the app and matching CLI,
  and enable AI agents in ArtCraft Launcher. Zoram checks common install paths;
  enter the CLI's path if it isn't found. WordCraft's headless mode requires
  read and write roots. See [Craft's setup guide](https://craft.wiki/apps/connect-ai/find-your-app/).
- **Documentation:** Microsoft Learn, OpenAI Docs, Cloudflare Docs and
  Context7 provide reference material through MCP. This is not an exhaustive
  directory of documentation servers.
- **Computer control toggle:** lets Zoram run shell commands, take screenshots (the
  model sees them, so it needs a vision-capable model), move the mouse, click,
  scroll, type and press shortcuts, as you. Off until enabled. By default
  every action except a screenshot needs your approval in the chat window
  (untick "Ask me before every action" to let it act freely). On Linux it
  needs an X11 session; Wayland is not supported. On macOS, enable Zoram in
  **Privacy & Security → Accessibility** for keyboard and mouse control and
  **Screen & System Audio Recording** for screenshots.
- **Web browser automation toggle:** uses Microsoft's Playwright MCP server
  to navigate, search and interact with pages. Install Node.js (including
  `npx`); enabling this downloads and runs `@playwright/mcp@0.0.85`, and
  Playwright may need to download a browser on first use. Every browser tool
  call requires approval. Web pages are untrusted and may try to influence
  the model; review actions carefully. Playwright may save snapshots and
  other output in the `browser-output` folder in Zoram's data directory;
  these files can contain private page contents. The agent currently limits each
  request to ten model/tool rounds.

Integrations are stored in `integrations.json` next to `config.toml` (mode
0600 on Linux, since it holds tokens and OAuth client secrets). These secrets
are not encrypted. Tool names the model sees are prefixed with the
integration name.

## Preferences and memory

Zoram keeps two Markdown files in its data directory (`~/.local/share/atom/` on
Linux, `~/Library/Application Support/atom/` on macOS, and
`%APPDATA%\atom\data\` on Windows): `preferences.md`, where it saves
anything you tell it you prefer, and `memory.md`, for important lasting facts
only (not a log of what it does). Both are sent with every request, so Zoram
sees them in every conversation; you can also edit them by hand. They are
capped at 12,000 characters each and are never touched by updates.

## Updates

On Windows and Linux, Zoram checks GitHub Releases shortly after start and every 6 hours. When a newer
release exists, an "Update now" button appears at the top of the window. It
downloads the installer, installs it and restarts Zoram by itself (on Linux the
`.deb` install asks for your password through `pkexec`). Config, integrations,
preferences and memory live outside the install folder and are kept. Set
`ATOM_NO_UPDATE_CHECK=1` to turn the check off.
On macOS, automatic updates are not supported yet: quit Zoram, download the
new `.dmg`, and replace ATom in Applications. Your data stays in your user
Library folder.

## Configuration

Select **Configure** under Model provider in **Settings**, choose a provider,
enter its model name and API key, then
save. OpenAI, Anthropic (via its OpenAI compatibility API), Gemini, Groq,
OpenRouter, xAI, DeepSeek, Mistral, Together AI, Ollama and LM Studio have
presets. The base URL is editable for other OpenAI-compatible services.
Model availability and tool support depend on the provider. Local servers
may not need a key. Changing providers clears the key in the form so it
isn't accidentally sent to the new provider.

On first run Zoram writes `config.toml` in your user config directory
(`~/.config/atom/` on Linux, `%APPDATA%\atom\config\` on Windows) with
`base_url`, `api_key`, `model` and `system_prompt`. The environment variables
`OPENAI_BASE_URL`, `OPENAI_API_KEY` and `ATOM_MODEL` override the file on
startup; settings saved in the UI include the currently loaded values. Leave
`api_key` empty for local endpoints that need none. Chat messages are sent to
the configured provider and are not persisted.

Run the tests with `cargo test`.

## Releasing

Push a version tag to build installers and publish a GitHub Release:

```
git tag v0.1.0 && git push origin v0.1.0
```

The `Release` workflow attaches a Windows installer, a Linux `.deb`, and a
universal macOS `.dmg` (Apple Silicon and Intel). The macOS app is ad-hoc
signed, not Developer ID signed or notarized. The `CI` workflow runs
`cargo test` on all three platforms. To build the macOS image locally, install
both Rust targets (`rustup target add aarch64-apple-darwin x86_64-apple-darwin`)
and run `bash packaging/macos/build.sh <version>`.
