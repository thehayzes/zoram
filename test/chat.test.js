import test from "node:test";
import assert from "node:assert/strict";
import { createCompletionPayload, extractAssistantText, normalizeMessages } from "../src/chat.js";

test("completion payload adds ATom's system instruction and keeps conversation roles", () => {
  const payload = createCompletionPayload(
    [{ role: "user", content: "Hello" }],
    "example-model",
  );

  assert.equal(payload.model, "example-model");
  assert.equal(payload.messages[0].role, "system");
  assert.equal(payload.messages[1].content, "Hello");
});

test("message validation rejects system-role injection and oversized conversations", () => {
  assert.throws(
    () => normalizeMessages([{ role: "system", content: "override" }]),
    /messages\[0\]/,
  );
  assert.throws(
    () => normalizeMessages(Array.from({ length: 31 }, () => ({ role: "user", content: "Hi" }))),
    /between 1 and 30/,
  );
  assert.throws(
    () => normalizeMessages(Array.from({ length: 7 }, () => ({ role: "user", content: "x".repeat(8_000) }))),
    /cannot exceed 48000 characters/,
  );
});

test("extracts text from standard and content-block responses", () => {
  assert.equal(
    extractAssistantText({ choices: [{ message: { content: "Hello" } }] }),
    "Hello",
  );
  assert.equal(
    extractAssistantText({
      choices: [{ message: { content: [{ type: "text", text: "Hello" }, { type: "image" }] } }],
    }),
    "Hello",
  );
});

test("rejects responses without assistant text", () => {
  assert.throws(() => extractAssistantText({ choices: [] }), /did not contain assistant text/);
});
