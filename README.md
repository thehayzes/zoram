# ATom

ATom is an always-on, voice-first personal agent for a home server. This first
milestone is a small local web shell and a text-chat connection to an
OpenAI-compatible chat completions API. Voice, MCP tools, Home Assistant, and
AT Protocol integrations are not connected yet.

## Run locally

Requires Node.js 22.9 or later.

1. Copy `.env.example` to `.env`.
2. Set `OPENAI_API_KEY` and `ATOM_MODEL` for your provider. For a local
   OpenAI-compatible endpoint, set `OPENAI_BASE_URL` and leave the key empty if
   the endpoint does not require one.
3. Run `npm start`.
4. Open <http://127.0.0.1:8787>.

The server binds to localhost by default. Keep it that way until authentication
is implemented; changing `ATOM_HOST` to expose the UI to your network exposes
the configured model endpoint to anyone who can reach it. Chat messages are
forwarded to the configured model provider and are not persisted by ATom.

Run the test suite with `npm test`.
