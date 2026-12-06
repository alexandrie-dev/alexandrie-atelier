import type { SidebarProjectGroupMember } from '../../t3/base/web/sidebarProjectGrouping';
import { useGT, T } from 'gt-react';
import { FolderIcon } from 'lucide-react';
import { useRef, useState } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { readLocalApi } from '../../t3/base/web/localApi';
import { Button } from '../../t3/base/web/components/ui/button';
import { SettingsRow, SettingsSection } from '../../t3/base/web/components/settings/settingsLayout';
import { useProjectGroupUpdate } from '../../t3/base/web/hooks/useProjectGroupUpdate';
import { toastManager } from '../../t3/base/web/components/ui/toast';
import { pickNativeProjectFolder } from '../native-project-picker';

export function ChangeProjectFolder({
  project,
  visible,
}: {
  project: SidebarProjectGroupMember;
  visible: boolean;
}) {
  const gt = useGT();
  const { updateProjectGroup } = useProjectGroupUpdate();
  const [busy, setBusy] = useState(false);
  const choosing = useRef(false);
  if (!visible) return null;

  const changeFolder = async () => {
    if (choosing.current) return;
    const api = readLocalApi();
    if (!api || !isTauri()) {
      toastManager.add({ type: 'warning', title: gt('Choose a project folder in the Atelier desktop app.') });
      return;
    }
    choosing.current = true;
    setBusy(true);
    try {
      const selected = await pickNativeProjectFolder(project.workspaceRoot);
      if (!selected || selected === project.workspaceRoot) return;
      const confirmed = await api.dialogs.confirm(gt(
        'Use {folder} for new chats? Existing chats will keep their working directory.',
        { folder: selected },
      ));
      if (!confirmed) return;
      await updateProjectGroup([project], { workspaceRoot: selected }, gt('Failed to change project folder'));
    } catch {
      toastManager.add({ type: 'error', title: gt('Could not select a project folder. Try again.') });
    } finally {
      choosing.current = false;
      setBusy(false);
    }
  };

  return (
    <SettingsSection title={gt('Project folder')}>
      <SettingsRow
        title={gt('Working directory')}
        description={project.workspaceRoot}
        control={
          <Button size="sm" variant="outline" disabled={busy} onClick={() => void changeFolder()}>
            <FolderIcon aria-hidden />
            <T>Change folder</T>
          </Button>
        }
      />
    </SettingsSection>
  );
}
