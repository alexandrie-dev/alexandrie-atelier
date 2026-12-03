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
  | { kind: 'rolledBack'; version: string; details?: string }
  | { kind: 'available' | 'manualUpdateAvailable' | 'noCompatiblePackage'; version: string; tag?: string }
  | { kind: 'macosPreviewAvailable' | 'restarting'; version: string };

export type UpdateState = UpdateResult | UpdateProgress
  | { kind: 'idle' | 'checking' }
  | { kind: 'error'; message: string; details?: string; version?: string; tag?: string };

export const desktopUpdate = createStore<UpdateState>(() => ({ kind: 'idle' }));

export function updateInProgress(state: UpdateState): boolean {
  return state.kind === 'checking' || state.kind === 'downloading'
    || state.kind === 'installing' || state.kind === 'restarting';
}

let reconnectedWhileChecking = false;

async function requestUpdate(version?: string, background = false): Promise<UpdateState | undefined> {
  const current = desktopUpdate.getState();
  if (updateInProgress(current) || current.kind === 'unsupportedInstall') return;
  const selectedVersion = version;
  if (version && current.kind !== 'error' && current.kind !== 'available') return;
  const selectedTag = selectedVersion && (current.kind === 'available' || current.kind === 'error')
    ? current.tag : undefined;
  let acceptingProgress = true;
  reconnectedWhileChecking = false;
  desktopUpdate.setState({ kind: 'checking' }, true);
  try {
    const result = selectedVersion
      ? await invoke<UpdateResult>('auto_update', {
          expectedVersion: selectedVersion,
          ...(selectedTag ? { expectedTag: selectedTag } : {}),
          onProgress: new Channel<UpdateProgress>(progress => {
            if (acceptingProgress) desktopUpdate.setState(progress, true);
          }),
        })
      : await invoke<UpdateResult>('check_for_update');
    desktopUpdate.setState(result, true);
    return result;
  } catch (error) {
    if (!selectedVersion && reconnectedWhileChecking) {
      desktopUpdate.setState(current, true);
      return requestUpdate(undefined, background);
    }
    if (background && 'version' in current) {
      desktopUpdate.setState(current, true);
      return current;
    }
    const rawDetails = typeof error === 'string' ? error : error instanceof Error ? error.message : String(error);
    const details = rawDetails.replace(/\bhoh\b/gi, 'Atelier');
    const dependency = /^The update requires (curl|tar|zstd), but /.exec(details)?.[1];
    const result = selectedVersion
      ? {
          kind: 'error', version: selectedVersion, ...(selectedTag ? { tag: selectedTag } : {}),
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
  } finally {
    acceptingProgress = false;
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
    return invoke('open_update_releases', { version: state.version, ...(state.tag && { tag: state.tag }) });
  }
  return invoke('open_update_releases');
}

export function startUpdateChecks(): void {
  if (!isTauri()) return;
  void checkForUpdate();
  window.addEventListener('online', () => {
    const state = desktopUpdate.getState();
    if (state.kind === 'checking') reconnectedWhileChecking = true;
    if (state.kind === 'error' && !state.version) void checkForUpdate();
  });
  window.setInterval(() => {
    const state = desktopUpdate.getState();
    if (state.kind === 'rolledBack' || (state.kind === 'error' && state.version)) return;
    void requestUpdate(undefined, true);
  }, 6 * 60 * 60 * 1000);
}
