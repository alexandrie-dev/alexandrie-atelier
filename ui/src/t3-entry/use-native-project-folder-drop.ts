import { listen } from '@tauri-apps/api/event';
import { DESKTOP_APP_ACTIVATION_PROTOCOL_VERSION } from '@t3tools/contracts';
import { useGT } from 'gt-react';
import { useEffect, useEffectEvent, useRef } from 'react';
import { toastManager } from '../t3/base/web/components/ui/toast';
import type { useOpenLocalWorkspace } from '../t3/base/web/hooks/useOpenLocalWorkspace';
import { randomUUID } from '../t3/base/web/lib/utils';
import { readLocalApi } from '../t3/base/web/localApi';
import { canDropNativeProjectFolder } from './native-project-picker';

interface ProjectFolderDrop {
  x: number;
  y: number;
  paths: readonly string[];
}

export function useNativeProjectFolderDrop(openLocal: ReturnType<typeof useOpenLocalWorkspace>) {
  const enabled = canDropNativeProjectFolder();
  const gt = useGT();
  const zone = useRef<HTMLDivElement>(null);
  const adding = useRef(false);

  const handleDrop = useEffectEvent(async ({ x, y, paths }: ProjectFolderDrop) => {
    if (!zone.current?.contains(document.elementFromPoint(x, y))) return;
    if (!openLocal.ready) {
      toastManager.add({ type: 'error', title: gt("This computer's server is not connected yet") });
      return;
    }
    const api = readLocalApi();
    if (!api || adding.current) return;
    adding.current = true;
    try {
      for (const workspaceRoot of paths) {
        const confirmed = await api.dialogs.confirm(
          [gt('Open this folder as a project?'), workspaceRoot].join('\n'),
        );
        if (!confirmed) continue;
        const response = await openLocal.open({
          version: DESKTOP_APP_ACTIVATION_PROTOCOL_VERSION,
          requestId: randomUUID(),
          type: 'open-workspace',
          workspaceRoot,
          platform: 'linux',
        });
        if (!response.ok) {
          toastManager.add({ type: 'error', title: gt('Could not open project'), description: response.message });
        }
      }
    } finally {
      adding.current = false;
    }
  });

  useEffect(() => {
    if (!enabled) return;
    let active = true;
    const subscription = listen<ProjectFolderDrop>('atelier-project-folder-drop', ({ payload }) => {
      if (active) void handleDrop(payload);
    });
    void subscription.catch(() => undefined);
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, [enabled]);

  return { enabled, zone };
}
