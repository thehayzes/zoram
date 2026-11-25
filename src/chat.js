export const MAX_MESSAGES = 30;
export const MAX_MESSAGE_LENGTH = 8_000;
export const MAX_CONVERSATION_LENGTH = 48_000;

export function normalizeMessages(messages) {
  if (!Array.isArray(messages) || messages.length === 0 || messages.length > MAX_MESSAGES) {
    throw new TypeError(`messages must contain between 1 and ${MAX_MESSAGES} items`);
  }

  let totalLength = 0;
  return messages.map((message, index) => {
    if (
      message === null ||
      typeof message !== "object" ||
      !["user", "assistant"].includes(message.role) ||
      typeof message.content !== "string" ||
      message.content.trim().length === 0 ||
      message.content.length > MAX_MESSAGE_LENGTH
    ) {
      throw new TypeError(`messages[${index}] must have a valid role and non-empty content`);
    }

    totalLength += message.content.length;
    if (totalLength > MAX_CONVERSATION_LENGTH) {
      throw new TypeError(`conversation cannot exceed ${MAX_CONVERSATION_LENGTH} characters`);
    }

    return { role: message.role, content: message.content };
  });
}

export function createCompletionPayload(messages, model) {
  return {
    model,
    messages: [
      {
        role: "system",
        content:
          "You are ATom, a helpful personal assistant. Be clear and honest about what you can and cannot do.",
      },
      ...normalizeMessages(messages),
    ],
  };
}

export function extractAssistantText(payload) {
  const content = payload?.choices?.[0]?.message?.content;

  if (typeof content === "string" && content.trim().length > 0) {
    return content;
  }

  if (Array.isArray(content)) {
    const text = content
      .filter((part) => part?.type === "text" && typeof part.text === "string")
      .map((part) => part.text)
      .join("");

    if (text.trim().length > 0) {
      return text;
    }
  }

  throw new TypeError("The model response did not contain assistant text");
}
