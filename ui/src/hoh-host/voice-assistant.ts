import type { HomeEntry } from './threads.ts';

export const assistantModel = 'gpt-6.2-sol';
export const assistantId = (id: string) => /^voice-assistant-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id);

// A fresh assistant has an engine session but no Home card until its first message.
export function assistantDraft(id: string, title: string, projectId: string): HomeEntry {
  return { id, title, projectId, providerInstanceId: 'codex', state: 'ended', turnOrdinal: 0,
    startedAt: 0, doneAt: null, steps: { done: 0, total: 0 }, agents: [] };
}
