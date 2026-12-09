import { invoke, isTauri } from '@tauri-apps/api/core';
import { useRouterState } from '@tanstack/react-router';
import { useEffect } from 'react';
import { toastManager } from '~/components/ui/toast';
import { useDesktopUiReady } from './desktop-ready';

let checkedConfigRecovery = false;

export function DesktopUpdateReady() {
  const ready = useRouterState({
    select: (state) => state.status === 'idle' && !state.isLoading && state.matches.length > 0
      && state.matches.every((match) => match.status === 'success' && !match.globalNotFound),
  });
  const remote = Boolean(document.documentElement.dataset.atelierLan);
  useDesktopUiReady(ready && !remote);
  useEffect(() => {
    if (!ready || remote || !isTauri() || checkedConfigRecovery) return;
    checkedConfigRecovery = true;
    const request = (method: string) => invoke<string | null>('engine_request', { method, params: {} });
    void request('app/engine-config-warning').then(warning => {
      if (!warning) return;
      toastManager.add({
        type: 'warning',
        title: 'Engine settings',
        description: warning,
        timeout: 0,
        actionProps: {
          children: 'Open settings folder',
          onClick: () => void request('app/reveal-engine-config').catch(() => {
            toastManager.add({ type: 'error', title: 'Could not open the settings folder' });
          }),
        },
      });
    }).catch(() => undefined);
  }, [ready, remote]);
  return null;
}
