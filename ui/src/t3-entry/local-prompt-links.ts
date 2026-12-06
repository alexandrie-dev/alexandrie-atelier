import { buildNewThreadLink, parseNewThreadLink, promptLinkDeepLink } from '@t3tools/shared/promptLinks';
import { HOH_ENVIRONMENT_ID } from '../hoh-host/config.ts';

const THREAD_ID = /^[a-zA-Z0-9_-][a-zA-Z0-9._~-]{0,127}$/;
const PROMPT_PARAMS = new Set(['prompt', 'repo', 'provider', 'model']);

export function atelierPromptLink(input: Parameters<typeof buildNewThreadLink>[0]) {
  return promptLinkDeepLink(buildNewThreadLink({ ...input, origin: 'https://app.invalid' }), 'atelier');
}

export function atelierChatLink(threadId: string): string | null {
  if (!THREAD_ID.test(threadId)) return null;
  const uri = new URL('atelier://threads');
  uri.pathname = `/${HOH_ENVIRONMENT_ID}/${threadId}`;
  return uri.toString();
}

export function atelierLinkPath(value: string): string | null {
  const raw = value.trim();
  if (!raw.startsWith('atelier://') || raw.length > 100_000 || /[\u0000-\u0020\u007f]/.test(raw)) return null;
  let url: URL;
  try { url = new URL(raw); } catch { return null; }
  if (url.protocol !== 'atelier:' || url.username || url.password || url.port || url.hash) return null;
  if (url.host === 'new' && (url.pathname === '' || url.pathname === '/')) {
    const seen = new Set<string>();
    for (const name of url.searchParams.keys()) {
      if (!PROMPT_PARAMS.has(name) || seen.has(name)) return null;
      seen.add(name);
    }
    const parsed = parseNewThreadLink(url.search);
    return parsed.ok && parsed.value.kind === 'new' ? `/new${url.search}` : null;
  }
  if (url.host !== 'threads' || url.search) return null;
  const [empty, environment, threadId, extra] = url.pathname.split('/');
  return empty === '' && environment === HOH_ENVIRONMENT_ID && threadId !== undefined
    && extra === undefined && THREAD_ID.test(threadId) ? `/${environment}/${threadId}` : null;
}
