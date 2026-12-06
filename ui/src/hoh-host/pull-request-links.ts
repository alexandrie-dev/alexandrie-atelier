import type { RepositoryIdentity, ThreadPullRequestKey, ThreadPullRequestLink } from '@t3tools/contracts';
import { parseGitRemoteRepository } from '@t3tools/shared/git';
import { builtInSourceControlDefinitions as sourceControl } from '@t3tools/source-control-definitions/registry';

type Remote = { readonly name: string; readonly url: string; readonly key: string; readonly webPort: string | null };

export function readRepositoryRemotes(value: unknown): readonly Remote[] {
  if (!value || typeof value !== 'object' || !('remotes' in value) || !Array.isArray(value.remotes)) return [];
  return value.remotes.flatMap(remote => {
    if (typeof remote?.name !== 'string' || typeof remote.url !== 'string'
      || !/^(?:https?|ssh|git):\/\//.test(remote.url) || !parseGitRemoteRepository(remote.url)) return [];
    const url = new URL(remote.url);
    if (url.username || url.password || url.search || url.hash) return [];
    const webPort = /^https?:$/.test(url.protocol) ? url.port : null;
    return [{ name: remote.name, url: remote.url, key: sourceControl.repositoryKeyFromRemote(remote.url), webPort }];
  });
}

export function pullRequestRepository(remotes: readonly Remote[]): RepositoryIdentity | null {
  const origin = remotes.filter(remote => remote.name === 'origin');
  const candidates = new Map((origin.length ? origin : remotes).map(remote => [`${remote.key}\0${remote.webPort ?? ''}`, remote]));
  if (candidates.size !== 1) return null;
  const remote = candidates.values().next().value;
  if (!remote) return null;
  const kind = sourceControl.recognizeRemote(remote.url)?.kind;
  return {
    canonicalKey: remote.key,
    displayName: remote.key.slice(remote.key.indexOf('/') + 1),
    locator: { source: 'git-remote', remoteName: remote.name, remoteUrl: remote.url },
    ...(kind ? { provider: kind } : {}),
  };
}

type PullRequestReference = ThreadPullRequestKey & { url: string };

function parseReference(value: unknown) {
  if (typeof value !== 'string' || value.length > 4096 || /[\u0000-\u001f\u007f\\]/.test(value)) return null;
  let url: URL;
  try { url = new URL(value); } catch { return null; }
  if ((url.protocol !== 'https:' && url.protocol !== 'http:') || url.username || url.password) return null;
  const parsed = sourceControl.parseChangeRequestUrl(url.href);
  if (!parsed || !Number.isSafeInteger(parsed.link.number) || parsed.link.number < 1) return null;
  return { ...parsed, port: url.port };
}

function repositoryKey(reference: Pick<ThreadPullRequestKey, 'host' | 'repository'>) {
  return sourceControl.canonicalRepositoryKey(`${reference.host}/${reference.repository}`);
}

export function samePullRequest(left: ThreadPullRequestKey, right: ThreadPullRequestKey): boolean {
  return left.number === right.number && repositoryKey(left) === repositoryKey(right);
}

export function verifyPullRequest(reference: PullRequestReference, remotes: readonly Remote[], linkedAt: string): ThreadPullRequestLink {
  const parsed = parseReference(reference.url);
  if (!parsed || !samePullRequest(parsed.link, reference)) throw new Error('Enter a valid pull request URL.');
  const key = repositoryKey(parsed.link);
  const remote = remotes.find(candidate => candidate.key === key && (candidate.webPort ?? '') === parsed.port);
  if (!remote) throw new Error("This pull request does not match any remote in the chat's Git checkout.");
  const { host, repository, number, repositoryUrl } = parsed.link;
  const url = parsed.definition.changeRequestUrl({ host, repository, number, remoteUrl: remote.url, webUrl: repositoryUrl });
  const canonical = parseReference(url);
  if (!url || !canonical || canonical.port !== parsed.port || !samePullRequest(canonical.link, parsed.link)) {
    throw new Error('The pull request URL could not be confirmed for this Git host.');
  }
  return { host, repository, number, url, linkedAt, source: 'manual', snapshot: null, stack: null };
}

export function readPullRequestLinks(value: unknown): ThreadPullRequestLink[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap(link => {
    const parsed = parseReference(link?.url);
    if (!parsed || typeof link.linkedAt !== 'string' || !Number.isFinite(Date.parse(link.linkedAt))) return [];
    // The local link records an attachment. Only a separate provider read could supply state.
    const { host, repository, number } = parsed.link;
    return [{ host, repository, number, url: link.url, linkedAt: new Date(link.linkedAt).toISOString(), source: 'manual', snapshot: null, stack: null }];
  });
}
