# Task: One-click MCP integrations for Zoram

Goal: the user clicks "Integrate" next to an app (tray menu or settings UI), their browser opens that app's approval page, they click Allow, and the integration works. The user never sees a URL, key, token, client ID, or JSON config.

## Before coding
1. Read the current MCP spec's Authorization section (OAuth 2.1 flow, protected resource metadata, authorization server metadata, dynamic client registration, and client ID metadata documents if the spec now supports them). Don't rely on memory; the spec changes.
2. Check the official `rmcp` Rust SDK for client support, streamable HTTP transport, and OAuth helpers. Use it if it covers this, otherwise build on the `oauth2` crate.
3. Read the official MCP Registry (registry.modelcontextprotocol.io) API. Use it as the discovery source.
4. Write docs/integrations.md with the plan, then build.

## Crates (justify any change)
- rmcp (MCP client), oauth2 (PKCE), reqwest, axum (loopback callback server)
- open (launch default browser), keyring (OS keychain: macOS Keychain, Windows Credential Manager, Linux Secret Service)
- serde/toml/json, tracing, anyhow/thiserror, tokio

## Catalog
- Bundle a curated `catalog.toml` with: id, display name, icon, category, transport (remote or local), server URL or launch command, auth type, scopes, and a "needs user input" field for self-hosted apps.
- Also pull from the official MCP Registry so users can search for anything not in the curated list.
- Never hardcode server URLs in Rust code. Catalog entries can be updated without a new release (signed catalog fetch, with a bundled fallback).

## "Integrate" button flow (remote servers)
1. Connect to the server URL. On 401, read the protected resource metadata, find the authorization server, and read its metadata.
2. Get a client ID automatically, in this order: dynamic client registration, then client ID metadata document (if supported), then a Zoram-registered client ID bundled in the catalog entry.
3. Start a loopback listener on 127.0.0.1 with a random port, generate PKCE verifier and `state`, and open the browser to the authorization URL.
4. User approves in the browser. Catch the redirect, validate `state`, exchange the code, and store tokens in the OS keychain.
5. Run the MCP initialize handshake, list tools, and show "Connected" with the tool count.
6. Refresh tokens automatically and silently. If refresh fails, mark the integration "Needs reconnect" with a one-click re-auth button.
7. Handle cancellation, timeouts (about 5 minutes), and port conflicts with clear UI messages.

## Fallbacks (still no manual JSON)
- Servers without OAuth: show a single friendly form ("Paste your API key"), with a deep link to the page where the user creates one. Store it in the keychain.
- Self-hosted apps (Home Assistant, Nextcloud, etc.): ask only for the instance address, auto-detect via mDNS where possible (e.g. `_home-assistant._tcp`), then run that app's login flow.
- Local stdio servers (filesystem, Playwright, etc.): Zoram downloads and manages the runtime itself so users don't need Node or Python installed. Spawn as child processes, sandboxed where possible, and restart on crash.

## Security
- Tokens live only in the keychain. They are never logged and never put into LLM context.
- Validate redirect URI and `state`. Bind the callback to loopback only. Use PKCE always.
- Per-integration enable/disable and a "Disconnect" button that revokes the token if the server supports revocation.
- Respect tool annotations (read-only vs destructive). Require confirmation for destructive actions by default, with a per-integration "always allow" option.
- Treat all tool output as untrusted data to guard against prompt injection from emails, web pages, tickets, etc.

## Token efficiency (ties into the router)
- Store each integration's tool list in a local index (name, one-line description, schema hash). Load full schemas lazily, only for tools relevant to the current request.
- Cache tool lists and refresh on connect or on list-changed notifications.

## Integrations to include in the curated catalog
Mirror what Cursor, Claude Code, GitHub Copilot, and Codex commonly ship or document. Verify each server's current official URL and auth method in the Registry or vendor docs, and drop anything deprecated.

Dev and code hosting: GitHub, GitLab, Bitbucket, Sentry, Linear, Jira and Confluence (Atlassian), Asana, Notion, Context7 (library docs), Microsoft Learn docs, Hugging Face
Cloud, hosting, databases: Vercel, Netlify, Cloudflare, Supabase, Neon, Prisma, Postgres, Docker, AWS, Azure, Google Cloud
Design and web: Figma, Canva, Webflow, Playwright (browser automation), Puppeteer, Fetch (web page to markdown), Brave Search, Firecrawl
Monitoring and analytics: Datadog, PostHog, Grafana, PagerDuty
Payments and business: Stripe, PayPal, Square, HubSpot, Salesforce, Zoho (CRM, Mail, etc.), Intercom, Zapier
Productivity and communication: Slack, Google Workspace (Drive, Gmail, Calendar, Docs, Sheets), Microsoft 365 (Outlook, OneDrive, Teams, SharePoint, Excel, Word), Airtable, monday.com, Box, Dropbox, Discord
Local and utility servers: Filesystem, Git, Memory (knowledge graph), Sequential Thinking, Time, SQLite
Smart home (Zoram-specific): Home Assistant (instance address + login flow), plus Matter and Philips Hue if official servers exist

If an app has no official MCP server, mark it "Not available" in the UI rather than shipping an unofficial one. Flag any Microsoft 365 or Google Workspace gaps for me to decide.

## UI
- Tray app settings page: searchable grid of integration cards with status (Not connected, Connected, Needs reconnect), a single Integrate button, and a Disconnect/Manage menu.
- A "Custom server" option (paste a URL only) that runs the same OAuth discovery flow.
- CLI parity: `zoram integrate github`, `zoram integrations list`.

## Milestones (commit after each, each must run)
1. Catalog loader plus Registry search.
2. Connect to one no-auth remote server and list its tools.
3. Full OAuth flow with one provider (GitHub), keychain storage, refresh.
4. Auto client registration fallbacks and the API-key fallback form.
5. Local stdio server manager with managed runtimes.
6. Home Assistant flow with mDNS discovery.
7. Lazy tool index plus router integration.
8. Tray UI, reconnect handling, curated catalog population and tests.

## Constraints
- Cross-platform; Ubuntu first. Gate OS-specific code with cfg.
- No secrets in config files or logs.
- Integration tests with a mock OAuth server (PKCE, state mismatch, expired token, revoked token).
- Ask me before adding heavy dependencies or changing the architecture.

Start with milestone 1 and tell me what the current MCP authorization spec requires before moving on.