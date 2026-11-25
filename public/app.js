const form = document.querySelector("#chat-form");
const input = document.querySelector("#message-input");
const sendButton = document.querySelector("#send-button");
const messagesElement = document.querySelector("#messages");
const welcomeElement = document.querySelector("#welcome");
const runtimeStatus = document.querySelector("#runtime-status");
const history = [];

function getRecentContext() {
  const context = [];
  let totalLength = 0;

  for (let index = history.length - 1; index >= 0 && context.length < 30; index -= 1) {
    const message = history[index];
    if (totalLength + message.content.length > 48_000) break;
    context.unshift(message);
    totalLength += message.content.length;
  }

  return context;
}

function addMessage(role, text) {
  const message = document.createElement("article");
  message.className = `message message-${role}`;

  const label = document.createElement("span");
  label.className = "message-label";
  label.textContent = role === "user" ? "YOU" : "ATOM";

  const content = document.createElement("p");
  content.textContent = text;

  message.append(label, content);
  messagesElement.append(message);
  messagesElement.scrollTop = messagesElement.scrollHeight;
  welcomeElement.hidden = true;
  return content;
}

async function checkHealth() {
  try {
    const response = await fetch("/api/health");
    if (!response.ok) throw new Error("Runtime unavailable");
    runtimeStatus.textContent = "Local runtime ready";
    document.querySelector(".runtime").classList.add("is-ready");
  } catch {
    runtimeStatus.textContent = "Runtime unavailable";
  }
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const content = input.value.trim();
  if (!content || sendButton.disabled) return;

  history.push({ role: "user", content });
  addMessage("user", content);
  input.value = "";
  input.style.height = "auto";
  sendButton.disabled = true;

  const pending = addMessage("assistant", "Thinking…");
  pending.classList.add("pending");

  try {
    const response = await fetch("/api/chat", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ messages: getRecentContext() }),
    });
    const result = await response.json();
    if (!response.ok) throw new Error(result.error ?? "The request failed");
    history.push({ role: "assistant", content: result.reply });
    pending.textContent = result.reply;
    pending.classList.remove("pending");
  } catch (error) {
    history.pop();
    pending.textContent = error.message || "Unable to reach ATom. Please try again.";
    pending.classList.add("error");
  } finally {
    sendButton.disabled = false;
    input.focus();
  }
});

input.addEventListener("input", () => {
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight, 180)}px`;
});

input.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    form.requestSubmit();
  }
});

checkHealth();
