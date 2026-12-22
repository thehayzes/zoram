# MCP integrations implementation plan

The current Zoram core already uses `rmcp` for MCP initialize, tool listing, stdio
and Streamable HTTP transports, and OAuth-backed remote integrations. This milestone
adds a bundled curated catalog and official MCP Registry search.

## Implemented in this pass

- The bundled catalog loader now supports optional icons, launch arguments, scopes,
  and `needs_user_input` metadata while preserving bundled fallback behavior.
- Desktop and Android use the bundled catalog for curated remote server
  endpoints. Catalog updates still require a new release; signed remote catalog
  distribution is not implemented.
- Official Registry responses are parsed from the `servers[].server` envelope, including
  only valid remote URLs and structured package metadata (`registryType`, `identifier`,
  version, runtime hint and transport). Package entries are never converted into fake
  URLs or automatically launched.
- Desktop and Android can search the Registry and add remote HTTP or OAuth
  servers. An anonymous public HTTPS server that responds with a bearer challenge
  starts OAuth discovery using that challenge when newly added from Registry
  search or as a custom remote server. On later failures, its reconnect button
  starts discovery. A **Use API key** form is available for failed HTTPS remote
  connections; it sends the key as a bearer token. A provider-specific key
  creation link is not available for arbitrary Registry servers. If this build
  has no registered GitHub OAuth client, desktop GitHub setup offers a personal
  access token instead.
- Android also displays the bundled catalog and starts setup for supported remote
  entries. Local stdio entries and catalog entries without configured endpoints
  are marked unavailable on Android. Linear, Atlassian, Figma, Sentry, Context7
  and Microsoft Learn endpoints were checked against their respective providers'
  documentation; OAuth still depends on each provider's client registration
  support and account access. See the official
  [Linear](https://linear.app/docs/mcp),
  [Atlassian](https://developer.atlassian.com/cloud/rovo-mcp/guides/getting-started/),
  [Figma](https://developers.figma.com/docs/figma-mcp-server/remote-server-installation/),
  [Sentry](https://mcp.sentry.dev/),
  [Context7](https://github.com/upstash/context7/issues/3385), and
  [Microsoft Learn](https://learn.microsoft.com/en-us/training/support/mcp-developer-reference)
  references. Other bundled Android entries were checked against
  [GitLab](https://docs.gitlab.com/user/model_context_protocol/mcp_server/),
  [Cloudflare](https://developers.cloudflare.com/agents/model-context-protocol/cloudflare/servers-for-cloudflare/),
  [OpenAI](https://developers.openai.com/learn/docs-mcp),
  [Stripe](https://docs.stripe.com/mcp),
  [Netlify](https://docs.netlify.com/build/build-with-ai/agent-setup-guides/agent-setup-overview/),
  [Supabase](https://github.com/supabase-community/supabase-mcp),
  [Neon](https://github.com/neondatabase/mcp-server-neon),
  [Intercom](https://github.com/intercom/intercom-mcp-server), and
  [Postman](https://learning.postman.com/docs/reference/postman-api/postman-mcp-server/postman-mcp-remote-server).
  [Slack](https://docs.slack.dev/ai/slack-mcp-server/) and
  [Vercel](https://vercel.com/docs/agent-resources/vercel-mcp) are marked
  unavailable on desktop and Android because their client-registration
  requirements are not yet met.
- Google Workspace publishes official MCP servers for Gmail, Drive, Calendar,
  Docs and Sheets. Android catalog sign-in for these is not yet implemented:
  Google requires a registered OAuth client and API configuration, and does not
  provide dynamic client registration. See Google's
  [configuration guide](https://developers.google.com/workspace/guides/configure-mcp-servers).
  On desktop, if no client is bundled, the Google setup form accepts a
  user-provided desktop OAuth client ID and secret; existing Google integrations
  can reuse them.
  Android also needs a supported mobile redirect flow: Google does not permit
  loopback redirects for Android OAuth clients. The desktop loopback flow
  cannot simply be reused. See Google's
  [loopback migration guide](https://developers.google.com/identity/protocols/oauth2/resources/loopback-migration).
  The desktop Google Docs entry uses Google's limited `/mcp/v1self` endpoint
  because Zoram does not yet support form elicitation. The other desktop
  Google entries may also require elicitation for some operations.
  Microsoft 365's Work IQ integration is desktop-only and requires additional
  setup; the Microsoft IT Admins MCP server is not a substitute for user-facing
  Microsoft 365 apps. These gaps remain unresolved.
- OAuth refresh failures are surfaced to desktop and Android clients as
  `Needs reconnect`, where browser sign-in is available.
- OAuth integrations try the server's `WWW-Authenticate` challenge before
  falling back to metadata discovery, so servers with nonstandard metadata
  locations can provide their authorization details.
- Android tracks each browser sign-in attempt, offers cancellation, and ignores
  late results from an older attempt.
- Home Assistant setup can search for `_home-assistant._tcp.local.` on desktop
  and Android. Select the instance explicitly; mDNS announcements are not
  authenticated. Its advertised internal URL is used when available, otherwise
  the discovered address uses HTTP. HTTP does not protect credentials in transit.
  Browser sign-in uses PKCE and checks the callback state before accepting it.
- MCP calls require approval by default when their server marks them destructive
  or supplies no annotations. Users can opt out for an individual integration.
  Annotations are server claims, not a guarantee that a tool is safe. Approval
  responses are tied to the specific request, so an old prompt cannot approve
  a later action. Simultaneous approval requests are shown one at a time; cancelling
  one request does not dismiss another.
- MCP tool-list change notifications immediately invalidate that integration's
  tools. An approval for an invalidated tool stops the turn; otherwise ongoing
  work can finish, but calls to invalidated tools are rejected. Integrations
  reconnect after the turn to refresh definitions and approval requirements.
  Changes are coalesced and refreshes are rate-limited. Scoped tool-change
  subscriptions are used when required by the negotiated MCP protocol.
- A local index stores short tool descriptions and schema hashes separately from
  full schemas. The voice router loads only shortlisted schemas; chat still sees
  full descriptions. Cached entries alone do not create callable tool routes.
- `docs/integrations.md` records the authorization discovery and registration order
  rather than assuming provider-specific behavior.

The 2025-11-25 authorization spec requires protected-resource metadata discovery,
authorization-server metadata discovery over OAuth/OIDC endpoints, OAuth 2.1 PKCE,
and client registration via preregistration, Client ID Metadata Documents, or dynamic
registration as supported. `rmcp` 3.12.1 is used for protected-resource discovery,
authorization-server metadata, dynamic registration, PKCE, callback state validation,
and refresh. Zoram still does not host a public HTTPS Client ID Metadata Document,
and it cannot bundle a provider client ID until the provider has registered Zoram.

Desktop OAuth credentials now use native `keyring-rs` backends: Windows Credential
Manager, macOS Keychain, and Linux Secret Service/keyutils support. The existing
`oauth/{integration-id}.json` credential files are migrated into the OS store on first
desktop load and removed only after a successful save.

On desktop, integration connection settings (including Home Assistant and MCP
tokens, private URLs, OAuth client secrets, and local server arguments and
environment) are also stored in the OS credential store. Existing plaintext
integration settings are migrated only after the credential store accepts them.
If credentials cannot be loaded, the desktop app shows the error and prevents
editing integrations until it is restarted after the store is repaired. On Android,
integration settings and OAuth credentials are encrypted in app-private files using
a non-exportable Android Keystore key; matching legacy plaintext records migrate
when loaded. Android Keystore stores the encryption key, not arbitrary token data.
Voice credentials use the same platform protection.

## MCP authorization requirements

The MCP 2025-11-25 authorization specification makes protected-resource metadata
the required discovery mechanism. Clients must parse a `WWW-Authenticate`
`resource_metadata` challenge or probe protected-resource well-known URIs, then
discover authorization-server metadata via OAuth/OIDC metadata endpoints. Public
clients use OAuth 2.1 PKCE; dynamic registration or client ID metadata documents
are supported where available, with pre-registration as an additional fallback.

## Milestone 1

- Load `catalog.toml`.
- Search the bundled catalog locally.
- Search the official Registry at `https://registry.modelcontextprotocol.io/v0.1/servers`.
- Keep Registry data and bundled fallback separate.

Later milestones extend provider registration fallbacks and the tray/CLI surfaces.
