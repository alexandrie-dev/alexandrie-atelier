import { useGT } from 'gt-react';
import { useEffect, useState } from 'react';
import { Button } from '../../t3/base/web/components/ui/button';
import type { ProjectActionSnapshot } from '../../hoh-host/engine';
import { PROJECT_ACTION_STARTED, projectActionError, readProjectActions } from '../project-actions';

export function ProjectActionOutput({ environmentId, threadId }: { environmentId: string; threadId: string }) {
  const gt = useGT();
  const actions = readProjectActions(environmentId);
  const [snapshot, setSnapshot] = useState<ProjectActionSnapshot | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    if (!actions) return;
    let active = true;
    let revision = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      clearTimeout(timer);
      const current = ++revision;
      try {
        const run = await actions.status(threadId);
        if (!active || current !== revision) return;
        setSnapshot(run);
        if (run?.status === 'running' || run?.status === 'stopping') timer = setTimeout(refresh, 450);
      } catch (error) {
        if (active && current === revision) setFailure(projectActionError(error) ?? 'Could not load action output.');
      }
    };
    void refresh();
    window.addEventListener(PROJECT_ACTION_STARTED, refresh);
    return () => {
      active = false;
      clearTimeout(timer);
      window.removeEventListener(PROJECT_ACTION_STARTED, refresh);
    };
  }, [actions, threadId]);

  if (!snapshot) return failure ? <p role="alert" className="px-2.5 text-xs text-destructive">{failure}</p> : null;

  const stop = async () => {
    if (!actions) return;
    setFailure(null);
    try {
      setSnapshot(await actions.status(threadId, snapshot.id));
    } catch (error) {
      setFailure(projectActionError(error) ?? gt('Could not stop the action.'));
    }
  };

  const status = snapshot.status === 'running' ? gt('Running')
    : snapshot.status === 'stopping' ? gt('Stopping…')
    : snapshot.status === 'stopped' ? gt('Stopped')
    : snapshot.error ? gt('Failed')
    : snapshot.exitCode === null ? gt('Terminated')
    : snapshot.exitCode === 0 ? gt('Completed')
    : gt('Exit code {code}', { code: snapshot.exitCode });
  return (
    <div className="min-w-0 space-y-1 px-2.5 py-1 text-xs" aria-label={gt('Project action output')}>
      <div className="flex items-center justify-between gap-2">
        <p role="status" className="min-w-0 break-words">{snapshot.name} · {status}</p>
        {snapshot.status === 'running' ? (
          <Button size="xs" type="button" variant="outline" onClick={() => void stop()}>{gt('Stop action')}</Button>
        ) : null}
      </div>
      <p className="select-text break-all text-muted-foreground">{snapshot.cwd}</p>
      {failure || snapshot.error ? <p role="alert" className="text-destructive">{failure || snapshot.error}</p> : null}
      {snapshot.truncated ? <p className="text-muted-foreground">{gt('Earlier output was truncated.')}</p> : null}
      {snapshot.output ? (
        <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-md bg-muted/40 p-2 font-mono">
          {snapshot.output}
        </pre>
      ) : null}
    </div>
  );
}
