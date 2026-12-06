import { OrchestrationMessageContext, type ResponseContextRecord, type ThreadContextRecord } from '@t3tools/contracts';
import { collectComposerContextReferences, replaceComposerContextReferences } from '@t3tools/shared/composerContextReferences';
import * as Schema from 'effect/Schema';

export type LocalContextRecord = ThreadContextRecord | ResponseContextRecord;
export interface PromptPresentation {
  readonly text: string;
  readonly records: readonly LocalContextRecord[];
}
export interface PromptContextExcerpt {
  readonly role: 'user' | 'assistant';
  readonly text: string;
}

function localRecords(input: unknown): readonly LocalContextRecord[] {
  if (!Array.isArray(input)) return [];
  try {
    const context = Schema.decodeUnknownSync(OrchestrationMessageContext)({ version: 1, records: input });
    return context.records.filter((record): record is LocalContextRecord =>
      (record.kind === 'thread' && 'threadId' in record) || (record.kind === 'response' && 'citation' in record));
  } catch { return []; }
}

function isChatReference(kind: string) { return kind === 'thread' || kind === 'response'; }

export function readPromptPresentation(value: unknown): PromptPresentation | undefined {
  if (typeof value !== 'object' || value === null || !('text' in value) || typeof value.text !== 'string' || !('records' in value)) return;
  const records = localRecords(value.records);
  if (!records.length) return;
  return { text: value.text, records };
}

export async function expandLocalPromptContext(
  text: string,
  displayText: string,
  records: unknown,
  resolve: (record: LocalContextRecord, limit: number) => Promise<{ label: string; excerpts: readonly PromptContextExcerpt[] }>,
): Promise<{ text: string; presentation?: PromptPresentation }> {
  const references = collectComposerContextReferences(text).filter(reference => !reference.image && isChatReference(reference.kind));
  if (!references.length || !Array.isArray(records) || !records.length) return { text };
  const byId = new Map(localRecords(records).map(record => [record.contextId, record]));
  const selected = new Map<string, LocalContextRecord>();
  for (const reference of references) {
    const record = byId.get(reference.contextId);
    if (!record || record.kind !== reference.kind) throw new Error('Reattach the chat or response before sending this message.');
    selected.set(record.contextId, record);
  }
  const limit = Math.min(8_000, Math.floor(48_000 / selected.size));
  const excerpts = [];
  for (const record of selected.values()) {
    const { label, excerpts: messages } = await resolve(record, limit);
    excerpts.push({ kind: record.kind, label, messages });
  }
  const prompt = replaceComposerContextReferences(text, reference => {
    const record = selected.get(reference.contextId);
    if (record?.kind !== reference.kind) return reference.source;
    return record.kind === 'thread' ? '[Attached chat]' : '[Attached response]';
  });
  // Keep the referenced text as JSON data without turning copied skill mentions into commands.
  const contextData = JSON.stringify(excerpts).replace(/\p{Sc}/gu, sign =>
    sign.split('').map(unit => `\\u${unit.charCodeAt(0).toString(16).padStart(4, '0')}`).join(''));
  return {
    text: `${prompt}\n\nThe user attached these excerpts for conversation context.\n${contextData}`,
    presentation: { text: displayText, records: [...selected.values()] },
  };
}
