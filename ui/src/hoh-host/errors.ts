// What a failed engine request means, in T3's English. The Tauri host refuses with a CODE next to its own
// (Russian) words (apps/hoh-desktop/src/errors.rs, read the same way as ui/src/lib/hostError.mjs); T3's
// interface is English, so the words come from the code here, never from the host's text.

export const KIMI_USAGE_LIMIT_CODE = 'kimi-usage-limit';
export const SESSION_WRITE_LEASE_UNAVAILABLE = 'session-write-lease-unavailable';

const CYRILLIC = /[Ѐ-ӿ]/;

/** `{ code, message }` of a refusal: an object, its JSON, a plain string or an Error. */
export function hostFailure(error: unknown): { code: string; message: string; resetsAt?: number; fromSeq?: number; throughSeq?: number } {
  let value: unknown = error instanceof Error ? error.message : error;
  if (typeof value === 'string' && value.trimStart().startsWith('{')) {
    try { value = JSON.parse(value); } catch { /* stays a string */ }
  }
  if (typeof value === 'string') return { code: '', message: value.trim() };
  if (value && typeof value === 'object') {
    const { code, message, resetsAt, fromSeq, throughSeq } = value as { code?: unknown; message?: unknown; resetsAt?: unknown; fromSeq?: unknown; throughSeq?: unknown };
    const validTail = code === 'session-not-durable'
      && Number.isSafeInteger(fromSeq) && Number.isSafeInteger(throughSeq)
      && (fromSeq as number) >= 0 && (throughSeq as number) >= (fromSeq as number);
    return {
      code: typeof code === 'string' ? code : '',
      message: typeof message === 'string' ? message.trim() : '',
      ...(typeof resetsAt === 'number' && Number.isSafeInteger(resetsAt) && resetsAt > 0 && resetsAt <= 8_640_000_000_000 ? { resetsAt } : {}),
      ...(validTail ? { fromSeq: fromSeq as number, throughSeq: throughSeq as number } : {}),
    };
  }
  return { code: '', message: '' };
}

const BY_CODE: Readonly<Record<string, string>> = {
  rejected: 'You declined this in the HoH confirmation window.',
  expired: 'The confirmation was not answered in time. Try again.',
  connecting: 'Atelier is connecting to the assistant.',
  reconnecting: 'Atelier is reconnecting to the assistant. Your request was not repeated.',
  'connection-interrupted': 'The connection ended before Atelier could confirm the result. The request was not repeated; check the chat history before trying again.',
  unavailable: 'Not available in HoH.',
  'folder-fixed': 'A Claude chat works in one folder. Start a new chat to work in another.',
  'folder-changed': 'The folder for this chat has changed. Rebind the chat to this folder to continue.',
  'chat-delete-busy': 'Chat is running or waiting for a response. Stop it before deleting.',
  [SESSION_WRITE_LEASE_UNAVAILABLE]: 'Another Atelier process has this chat open for writing. Retry after that process closes.',
  'chat-title-route-unavailable': 'Atelier could not verify the AI configuration for this chat.',
  'session-format-unsupported': 'Atelier cannot read this chat format. The saved data is unchanged; see the storage notice in the sidebar.',
  'session-compression-unsupported': 'This chat uses another supported compression mode. The original is unchanged; see the storage notice in the sidebar.',
  'session-data-corrupt': 'Atelier found damaged chat data and kept it unchanged. See the storage notice in the sidebar.',
  'session-temporary': 'The saved chat is temporarily unavailable. Try opening it again.',
  refused: 'HoH refused this request.',
};

/** The English words for a failed request: by its code, else its own text when that is English. */
export function englishError(error: unknown, fallback = 'The request failed.'): string {
  const { code, message } = hostFailure(error);
  if (BY_CODE[code]) return BY_CODE[code];
  return message && !CYRILLIC.test(message) ? message : fallback;
}

/** T3's provider failure (`OrchestrationV2ProviderFailure`) for an error of the engine or the host. */
export function providerFailure(error: unknown, failureClass: string, fallback: string) {
  const { code, resetsAt } = hostFailure(error);
  const usageLimit = code === KIMI_USAGE_LIMIT_CODE;
  return {
    class: usageLimit ? 'usage_limit' : failureClass,
    message: englishError(error, fallback).slice(0, 4096),
    code: code ? code.slice(0, 128) : null,
    retryable: usageLimit ? false : null,
    ...(usageLimit && resetsAt !== undefined ? { resetAt: new Date(resetsAt * 1000).toISOString() } : {}),
  };
}
