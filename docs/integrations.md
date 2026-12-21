# MCP integrations implementation plan

The current Zoram core already uses `rmcp` for MCP initialize, tool listing, stdio
and Streamable HTTP transports, and OAuth-backed remote integrations. This milestone
adds a bundled curated catalog and official MCP Registry search.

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

Later milestones extend the existing OAuth and keychain flows with metadata-driven
discovery, registration fallbacks, API-key and stdio fallbacks, local tool indexing,
and the tray/CLI surfaces.
