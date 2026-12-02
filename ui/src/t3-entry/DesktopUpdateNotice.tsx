import { useEffect } from 'react';
import { useStore } from 'zustand';

import { toastManager } from '~/components/ui/toast';
import { desktopUpdate } from './desktop-update';

let announcedUpdate: string | undefined;

export function DesktopUpdateNotice() {
  const update = useStore(desktopUpdate, state =>
    state.kind === 'available' || state.kind === 'manualUpdateAvailable'
      || state.kind === 'macosPreviewAvailable' || state.kind === 'rolledBack'
      || state.kind === 'error' ? state : undefined);
  useEffect(() => {
    if (!update) return;
    const key = update.kind === 'error' ? `${update.kind}:${update.version ?? ''}:${update.message}`
      : `${update.kind}:${update.version}`;
    if (key === announcedUpdate) return;
    announcedUpdate = key;
    if (update.kind === 'rolledBack') {
      toastManager.add({
        type: 'warning',
        title: 'The Atelier update was rolled back',
        description: `Your previous Atelier ${update.version} is running. Open Update to review the status.`,
      });
    } else if (update.kind === 'error') {
      toastManager.add({
        type: 'error',
        title: 'Atelier update failed',
        description: `${update.message} Open Update to try again.`,
      });
    } else {
      toastManager.add({
        type: 'info',
        title: `Atelier ${update.version} is available`,
        description: update.kind === 'manualUpdateAvailable'
          ? 'Use Update next to Settings to download the package for this system.'
          : update.kind === 'macosPreviewAvailable'
            ? 'Use Update next to Settings to open this macOS Preview release.'
            : 'Use Update next to Settings to install.',
      });
    }
  }, [update]);
  return null;
}
