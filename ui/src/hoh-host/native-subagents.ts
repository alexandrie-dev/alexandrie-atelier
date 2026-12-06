const NATIVE_SUBAGENT_PREFIX = 'hoh-native-subagent-';

export const isNativeSubagentThreadId = (id: string) => id.startsWith(NATIVE_SUBAGENT_PREFIX);

export function nativeSubagentThreadId(parentId: string, agentId: string): string {
  const bytes = new TextEncoder().encode(JSON.stringify([parentId, agentId]));
  const encoded = btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
  return NATIVE_SUBAGENT_PREFIX + encoded;
}

/** A route decodes only a lookup key. Its ownership is checked against the parent journal. */
export function nativeSubagentRoute(id: string): { parentId: string; agentId: string } | undefined {
  if (!isNativeSubagentThreadId(id) || id.length > 4_096) return;
  try {
    const encoded = id.slice(NATIVE_SUBAGENT_PREFIX.length).replaceAll('-', '+').replaceAll('_', '/');
    const bytes = Uint8Array.from(atob(encoded), character => character.charCodeAt(0));
    const pair = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    if (!Array.isArray(pair) || pair.length !== 2) return;
    const [parentId, agentId] = pair;
    if (typeof parentId !== 'string' || typeof agentId !== 'string' || !parentId || !agentId) return;
    if (nativeSubagentThreadId(parentId, agentId) === id) return { parentId, agentId };
  } catch { /* Invalid addresses are treated as missing chats. */ }
}
