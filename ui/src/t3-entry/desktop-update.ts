import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { createStore } from 'zustand/vanilla';

type UpdateProgress = {
  kind: 'downloading' | 'installing';
  version: string;
  receivedBytes?: number;
  totalBytes?: number;
};
type UpdateResult =
  | { kind: 'unsupportedInstall' | 'noRelease' | 'upToDate' }
  | { kind: 'rolledBack'; version: string }
  | { kind: 'available' | 'manualUpdateAvailable' | 'macosPreviewAvailable' | 'noCompatiblePackage' | 'restarting'; version: string };

export type UpdateState = UpdateResult | UpdateProgress
  | { kind: 'idle' | 'checking' }
  | { kind: 'error'; message: string; details?: string; version?: string };

export const desktopUpdate = createStore<UpdateState>(() => ({ kind: 'idle' }));

export function updateInProgress(state: UpdateState): boolean {
  return state.kind === 'checking' || state.kind === 'downloading'
    || state.kind === 'installing' || state.kind === 'restarting';
}

async function requestUpdate(version?: string): Promise<UpdateState | undefined> {
  const current = desktopUpdate.getState();
  if (updateInProgress(current) || current.kind === 'unsupportedInstall') return;
  const selectedVersion = version;
  if (version && current.kind !== 'error' && current.kind !== 'available') return;
  desktopUpdate.setState({ kind: 'checking' }, true);
  let acceptingProgress = true;
  try {
    const result = selectedVersion
      ? await invoke<UpdateResult>('auto_update', {
          expectedVersion: selectedVersion,
          onProgress: new Channel<UpdateProgress>(progress => {
            if (acceptingProgress) desktopUpdate.setState(progress, true);
          }),
        })
      : await invoke<UpdateResult>('check_for_update');
    acceptingProgress = false;
    desktopUpdate.setState(result, true);
    return result;
  } catch (error) {
    acceptingProgress = false;
    if (typeof error === 'object' && error !== null && 'githubRateLimitStatus' in error
      && (error.githubRateLimitStatus === 403 || error.githubRateLimitStatus === 429)) {
      const result = {
        kind: 'error',
        message: 'GitHub temporarily limited update requests. Try again later.',
        details: `GitHub API rate limit reached (HTTP ${error.githubRateLimitStatus}).`,
        ...(selectedVersion ? { version: selectedVersion } : {}),
      } as const;
      desktopUpdate.setState(result, true);
      return result;
    }
    const rawDetails = typeof error === 'string' ? error : error instanceof Error ? error.message : String(error);
    const details = rawDetails.replace(/\bhoh\b/gi, 'Atelier');
    const dependency = /^The update requires (curl|tar|zstd), but /.exec(details)?.[1];
    const result = selectedVersion
      ? {
          kind: 'error', version: selectedVersion,
          message: dependency
            ? `Atelier needs ${dependency} to install this update. Install it, then retry.`
            : `Atelier could not install version ${selectedVersion}. Retry the update.`,
          details,
        } as const
      : {
          kind: 'error', message: 'Atelier could not check for updates. Check your connection and retry.', details,
        } as const;
    desktopUpdate.setState(result, true);
    return result;
  }
}

export function installUpdate() {
  const current = desktopUpdate.getState();
  return current.kind === 'available' ? requestUpdate(current.version) : undefined;
}

export function retryUpdate() {
  const current = desktopUpdate.getState();
  if (current.kind !== 'error') return undefined;
  return current.version ? requestUpdate(current.version) : requestUpdate();
}

export function checkForUpdate() {
  return requestUpdate();
}

export function openUpdateReleases() {
  const state = desktopUpdate.getState();
  if (state.kind === 'macosPreviewAvailable') {
    return invoke('open_update_releases', { macosPreview: state.version });
  }
  if (state.kind === 'manualUpdateAvailable' || state.kind === 'noCompatiblePackage') {
    return invoke('open_update_releases', { version: state.version });
  }
  return invoke('open_update_releases');
}

function checkInBackground(): void {
  const state = desktopUpdate.getState();
  if (state.kind === 'rolledBack' || (state.kind === 'error' && state.version)) return;
  void checkForUpdate();
}

export function startUpdateChecks(): void {
  if (!isTauri()) return;
  checkInBackground();
  window.addEventListener('online', () => {
    const state = desktopUpdate.getState();
    if (state.kind === 'error' && !state.version) void checkForUpdate();
  });
  window.setInterval(checkInBackground, 6 * 60 * 60 * 1000);
}
