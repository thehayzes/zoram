import { createServer as createHttpServer } from "node:http";
import { readFile } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createCompletionPayload, extractAssistantText, normalizeMessages } from "./chat.js";

const publicDirectory = new URL("../public/", import.meta.url);
const MAX_BODY_BYTES = 64_000;

const staticFiles = new Map([
  ["/", ["index.html", "text/html; charset=utf-8"]],
  ["/app.js", ["app.js", "text/javascript; charset=utf-8"]],
  ["/styles.css", ["styles.css", "text/css; charset=utf-8"]],
]);

function sendJson(response, status, value) {
  response.writeHead(status, { "Content-Type": "application/json; charset=utf-8" });
  response.end(JSON.stringify(value));
}

async function readJsonBody(request) {
  let body = "";
  let byteLength = 0;

  for await (const chunk of request) {
    byteLength += chunk.length;
    if (byteLength > MAX_BODY_BYTES) {
      throw Object.assign(new Error("Request body is too large"), { status: 413 });
    }
    body += chunk;
  }

  try {
    return JSON.parse(body);
  } catch {
    throw Object.assign(new Error("Request body must be valid JSON"), { status: 400 });
  }
}

function validateConfig(config) {
  const endpoint = new URL(config.baseUrl);
  if (!["http:", "https:"].includes(endpoint.protocol) || endpoint.search || endpoint.hash) {
    throw new TypeError("OPENAI_BASE_URL must be an HTTP(S) URL without a query or fragment");
  }
  if (typeof config.model !== "string" || config.model.trim().length === 0) {
    throw new TypeError("ATOM_MODEL must be set");
  }
  return { ...config, baseUrl: config.baseUrl.replace(/\/+$/, "") };
}

export function createServer({ config, fetchImpl = fetch }) {
  const settings = validateConfig(config);

  return createHttpServer(async (request, response) => {
    response.setHeader("X-Content-Type-Options", "nosniff");
    response.setHeader("X-Frame-Options", "DENY");
    response.setHeader("Referrer-Policy", "no-referrer");
    response.setHeader(
      "Content-Security-Policy",
      "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'",
    );

    const requestUrl = new URL(request.url, "http://localhost");

    if (request.method === "GET" && requestUrl.pathname === "/api/health") {
      sendJson(response, 200, { status: "ok", model: settings.model });
      return;
    }

    if (request.method === "POST" && requestUrl.pathname === "/api/chat") {
      if (!request.headers["content-type"]?.startsWith("application/json")) {
        sendJson(response, 415, { error: "Content-Type must be application/json" });
        return;
      }

      try {
        const body = await readJsonBody(request);
        const messages = normalizeMessages(body?.messages);
        const headers = { "Content-Type": "application/json" };
        if (settings.apiKey) {
          headers.Authorization = `Bearer ${settings.apiKey}`;
        }

        let providerResponse;
        try {
          providerResponse = await fetchImpl(`${settings.baseUrl}/chat/completions`, {
            method: "POST",
            headers,
            body: JSON.stringify(createCompletionPayload(messages, settings.model)),
            signal: AbortSignal.timeout(90_000),
          });
        } catch (error) {
          const timedOut = error?.name === "TimeoutError" || error?.name === "AbortError";
          sendJson(response, timedOut ? 504 : 502, {
            error: timedOut ? "The model provider timed out" : "Could not reach the model provider",
          });
          return;
        }

        if (!providerResponse.ok) {
          sendJson(response, 502, {
            error: `The model provider returned HTTP ${providerResponse.status}`,
          });
          return;
        }

        let providerPayload;
        try {
          providerPayload = await providerResponse.json();
        } catch {
          sendJson(response, 502, { error: "The model provider returned an invalid response" });
          return;
        }

        try {
          sendJson(response, 200, { reply: extractAssistantText(providerPayload) });
        } catch {
          sendJson(response, 502, { error: "The model provider response contained no assistant text" });
        }
      } catch (error) {
        sendJson(response, error.status ?? 400, { error: error.message });
      }
      return;
    }

    if (request.method === "GET" && staticFiles.has(requestUrl.pathname)) {
      const [filename, contentType] = staticFiles.get(requestUrl.pathname);
      const content = await readFile(new URL(filename, publicDirectory));
      response.writeHead(200, { "Content-Type": contentType });
      response.end(content);
      return;
    }

    sendJson(response, 404, { error: "Not found" });
  });
}

export function readConfig(environment = process.env) {
  const port = Number(environment.PORT ?? "8787");
  if (!Number.isInteger(port) || port < 1 || port > 65_535) {
    throw new TypeError("PORT must be an integer from 1 to 65535");
  }

  return {
    host: environment.ATOM_HOST ?? "127.0.0.1",
    port,
    baseUrl: environment.OPENAI_BASE_URL ?? "https://api.openai.com/v1",
    apiKey: environment.OPENAI_API_KEY ?? "",
    model: environment.ATOM_MODEL ?? "gpt-4o-mini",
  };
}

const isMainModule =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMainModule) {
  const config = readConfig();
  const server = createServer({ config });
  server.listen(config.port, config.host, () => {
    console.log(`ATom listening at http://${config.host}:${config.port}`);
  });
}
