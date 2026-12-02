import { invoke, isTauri } from "@tauri-apps/api/core";
import { msg } from "gt-react";

import { stackedThreadToast, toastManager } from "../t3/base/web/components/ui/toast";
import { m } from "../t3/base/web/i18n/messages";
import { HOH_ENVIRONMENT_ID } from "../hoh-host/config";

export function canExportChatHistory(environmentId: string): boolean {
  return environmentId === HOH_ENVIRONMENT_ID;
}

type ExportMessage = { role: "user" | "assistant"; text: string; createdAt: string };
type ChatHistory = {
  format: "alexandrie-atelier-chat-history";
  version: 1;
  title: string;
  updatedAt: string;
  note: string;
  messages: ExportMessage[];
};

type ChatExportHost = {
  exportConversation(threadId: string): Promise<unknown>;
};

function safeHistory(value: unknown): ChatHistory {
  if (!value || typeof value !== "object") throw new Error("Atelier returned an invalid chat history.");
  const input = value as Record<string, unknown>;
  if (input.format !== "alexandrie-atelier-chat-history" || input.version !== 1
    || typeof input.title !== "string"
    || typeof input.updatedAt !== "string" || !Array.isArray(input.messages)) {
    throw new Error("Atelier returned an invalid chat history.");
  }
  const messages = input.messages.map((entry): ExportMessage => {
    if (!entry || typeof entry !== "object") throw new Error("Atelier returned an invalid chat history.");
    const message = entry as Record<string, unknown>;
    if ((message.role !== "user" && message.role !== "assistant")
      || typeof message.text !== "string" || typeof message.createdAt !== "string") {
      throw new Error("Atelier returned an invalid chat history.");
    }
    return { role: message.role, text: message.text, createdAt: message.createdAt };
  });
  return {
    format: "alexandrie-atelier-chat-history",
    version: 1,
    title: input.title,
    updatedAt: input.updatedAt,
    note: "Review the conversation text before sharing. The export excludes tool output, settings, attachments and local files.",
    messages,
  };
}

function filename(title: string): string {
  const stem = title.normalize("NFKC").replace(/[\\/:*?"<>|\u0000-\u001f]/g, " ").trim().replace(/\s+/g, " ").slice(0, 80);
  return `${stem || "atelier-chat"}.json`;
}

export async function exportChatHistory(threadId: string): Promise<void> {
  try {
    const host = (globalThis as typeof globalThis & { __HOH_HOME__?: ChatExportHost }).__HOH_HOME__;
    if (!host) throw new Error("Chat export is unavailable. Reopen the chat and try again.");
    const history = safeHistory(await host.exportConversation(threadId));
    const contents = JSON.stringify(history, null, 2);
    if (isTauri()) {
      const saved = await invoke<boolean>("save_chat_export", { filename: filename(history.title), contents });
      if (saved) toastManager.add(stackedThreadToast({ type: "success", title: m(msg("Chat export saved")) }));
      return;
    }
    const blob = new Blob([contents], { type: "application/json;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = filename(history.title);
    link.hidden = true;
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    toastManager.add(stackedThreadToast({
      type: "success",
      title: m(msg("Chat export download started")),
      description: m(msg("Review the conversation text before sharing.")),
    }));
  } catch (error) {
    toastManager.add(stackedThreadToast({
      type: "error",
      title: m(msg("Could not export chat")),
      description: error instanceof Error ? error.message : typeof error === "string" ? error : m(msg("Try exporting the chat again.")),
    }));
  }
}
