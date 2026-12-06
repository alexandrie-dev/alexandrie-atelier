import { thrownErrorMessage } from '@t3tools/client-runtime/errors';
import { isAtomCommandInterrupted, squashAtomCommandFailure } from '@t3tools/client-runtime/state/runtime';
import { AuthSourceControlWriteScope, type EnvironmentId, type ThreadId } from '@t3tools/contracts';
import { useGT } from 'gt-react';
import { useRef, useState } from 'react';
import { Button } from '../../t3/base/web/components/ui/button';
import { toastManager } from '../../t3/base/web/components/ui/toast';
import { m } from '../../t3/base/web/i18n/messages';
import { readLocalApi } from '../../t3/base/web/localApi';
import { useEnvironmentScope } from '../../t3/base/web/state/session';
import { useAtomCommand } from '../../t3/base/web/state/use-atom-command';
import { vcsEnvironment } from '../../t3/base/web/state/vcs';

export function RemoveThreadWorktree({ environmentId, threadId, projectRoot, path }: {
  environmentId: EnvironmentId;
  threadId: ThreadId;
  projectRoot: string;
  path: string;
}) {
  const gt = useGT();
  const canWrite = useEnvironmentScope(environmentId, AuthSourceControlWriteScope);
  const removeWorktree = useAtomCommand(vcsEnvironment.removeWorktree, { reportFailure: false });
  const confirming = useRef(false);
  const [busy, setBusy] = useState(false);
  if (!canWrite) return null;

  const remove = async () => {
    const api = readLocalApi();
    if (!api || confirming.current) return;
    confirming.current = true;
    setBusy(true);
    try {
      const confirmed = await api.dialogs.confirm([
        gt('Remove this worktree?'),
        path,
        gt('Your branch and chat history are kept. Start a new chat to continue working.'),
      ].join('\n'), { variant: 'destructive' });
      if (!confirmed) return;
      const result = await removeWorktree({ environmentId, input: { cwd: projectRoot, path, threadId } });
      if (result._tag === 'Success') {
        toastManager.add({ type: 'success', title: gt('Worktree removed') });
      } else if (!isAtomCommandInterrupted(result)) {
        toastManager.add({ type: 'error', title: gt('Could not remove the worktree'),
          description: thrownErrorMessage(squashAtomCommandFailure(result), m) ?? gt('Try again.') });
      }
    } finally {
      confirming.current = false;
      setBusy(false);
    }
  };

  return (
    <Button size="xs" type="button" className="mx-2.5" variant="ghost-destructive"
      disabled={busy} onClick={() => void remove()}>
      {busy ? gt('Removing worktree…') : gt('Remove worktree…')}
    </Button>
  );
}
