import { OrchestrationMessageContext, type ResponseContextRecord, type ReviewCommentContextRecord, type ThreadContextRecord } from '@t3tools/contracts';
import { collectComposerContextReferences, replaceComposerContextReferences } from '@t3tools/shared/composerContextReferences';
import * as Schema from 'effect/Schema';

export type ChatContextReference = ThreadContextRecord | ResponseContextRecord;
export type LocalContextRecord = ChatContextReference | ReviewCommentContextRecord;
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
      (record.kind === 'thread' && 'threadId' in record) || (record.kind === 'response' && 'citation' in record)
      || (record.kind === 'review-comment' && 'diff' in record));
  } catch { return []; }
}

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
  resolve: (record: ChatContextReference, limit: number) => Promise<{ label: string; excerpts: readonly PromptContextExcerpt[] }>,
): Promise<{ text: string; presentation?: PromptPresentation }> {
  const references = collectComposerContextReferences(text).filter(reference => !reference.image
    && (reference.kind === 'thread' || reference.kind === 'response' || reference.kind === 'review-comment'));
  if (!references.length || !Array.isArray(records) || !records.length) return { text };
  const byId = new Map<string, LocalContextRecord>(localRecords(records).map(record => [record.contextId, record]));
  const selected = new Map<string, LocalContextRecord>();
  for (const reference of references) {
    const record = byId.get(reference.contextId);
    if (!record || record.kind !== reference.kind) {
      throw new Error(reference.kind === 'review-comment'
        ? 'Attach the diff comment again before sending this message.'
        : 'Reattach the chat or response before sending this message.');
    }
    selected.set(record.contextId, record);
  }
  const limit = Math.min(8_000, Math.floor(48_000 / selected.size));
  const excerpts = [];
  let hasDiffComments = false;
  for (const record of selected.values()) {
    if (record.kind === 'review-comment') {
      const { filePath, rangeLabel, sectionTitle, text: comment, diff } = record;
      excerpts.push({ kind: record.kind, filePath, rangeLabel, sectionTitle, comment, diff });
      hasDiffComments = true;
    } else {
      const { label, excerpts: messages } = await resolve(record, limit);
      excerpts.push({ kind: record.kind, label, messages });
    }
  }
  const prompt = replaceComposerContextReferences(text, reference => {
    const record = selected.get(reference.contextId);
    if (reference.image || record?.kind !== reference.kind) return reference.source;
    if (record.kind === 'review-comment') return '[Attached diff comment]';
    return record.kind === 'thread' ? '[Attached chat]' : '[Attached response]';
  });
  // Keep the referenced text as JSON data without turning copied skill mentions into commands.
  const contextData = JSON.stringify(excerpts).replace(/\p{Sc}/gu, sign =>
    sign.split('').map(unit => `\\u${unit.charCodeAt(0).toString(16).padStart(4, '0')}`).join(''));
  const summary = hasDiffComments
    ? 'The user attached the following context.'
    : 'The user attached these excerpts for conversation context.';
  return {
    text: `${prompt}\n\n${summary}\n${contextData}`,
    presentation: { text: displayText, records: [...selected.values()] },
  };
}
