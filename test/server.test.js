import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "../src/server.js";

async function withServer(options, run) {
  const server = createServer(options);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();

  try {
    await run(`http://127.0.0.1:${address.port}`);
  } finally {
    await new Promise((resolve, reject) => {
      server.close((error) => (error ? reject(error) : resolve()));
    });
  }
}

const config = {
  baseUrl: "https://provider.example/v1/",
  apiKey: "test-key",
  model: "test-model",
};

test("chat endpoint forwards validated messages and returns assistant text", async () => {
  let providerRequest;
  await withServer(
    {
      config,
      fetchImpl: async (url, options) => {
        providerRequest = { url, options };
        return Response.json({ choices: [{ message: { content: "Hello from the model" } }] });
      },
    },
    async (origin) => {
      const response = await fetch(`${origin}/api/chat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ messages: [{ role: "user", content: "Hello" }] }),
      });

      assert.equal(response.status, 200);
      assert.deepEqual(await response.json(), { reply: "Hello from the model" });
      assert.equal(providerRequest.url, "https://provider.example/v1/chat/completions");
      assert.equal(providerRequest.options.headers.Authorization, "Bearer test-key");
      assert.equal(JSON.parse(providerRequest.options.body).messages[1].content, "Hello");
    },
  );
});

test("chat endpoint rejects invalid content and does not call the provider", async () => {
  let providerCalled = false;
  await withServer(
    {
      config,
      fetchImpl: async () => {
        providerCalled = true;
        return Response.json({});
      },
    },
    async (origin) => {
      const response = await fetch(`${origin}/api/chat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ messages: [{ role: "system", content: "not allowed" }] }),
      });

      assert.equal(response.status, 400);
      assert.match((await response.json()).error, /messages\[0\]/);
      assert.equal(providerCalled, false);
    },
  );
});

test("chat endpoint avoids exposing upstream error details", async () => {
  await withServer(
    {
      config,
      fetchImpl: async () => new Response("sensitive provider detail", { status: 401 }),
    },
    async (origin) => {
      const response = await fetch(`${origin}/api/chat`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ messages: [{ role: "user", content: "Hello" }] }),
      });

      assert.equal(response.status, 502);
      assert.deepEqual(await response.json(), {
        error: "The model provider returned HTTP 401",
      });
    },
  );
});

test("health and static UI routes are available", async () => {
  await withServer({ config, fetchImpl: fetch }, async (origin) => {
    const health = await fetch(`${origin}/api/health`);
    assert.deepEqual(await health.json(), { status: "ok", model: "test-model" });

    const page = await fetch(origin);
    assert.equal(page.status, 200);
    assert.match(await page.text(), /ATom — Home Agent/);
  });
});
