import { useState, type FormEvent } from 'react';
import { useGT, useMessages } from 'gt-react';
import { CommandId, NodeId, RunId, ThreadId, type EnvironmentId, type ModelSelection, type RuntimeMode } from '@t3tools/contracts';
import { isAtomCommandInterrupted, squashAtomCommandFailure } from '@t3tools/client-runtime/state/runtime';
import { GitBranchPlusIcon } from 'lucide-react';
import { ProviderModelPicker } from '~/components/chat/ProviderModelPicker';
import { resolveRuntimeModeOptions, runtimeModeOptions } from '~/components/chat/runtimeModeConfig';
import { Button } from '~/components/ui/button';
import { Dialog, DialogClose, DialogDescription, DialogFooter, DialogHeader, DialogPopup, DialogTitle, DialogTrigger } from '~/components/ui/dialog';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '~/components/ui/select';
import { randomUUID } from '~/lib/utils';
import { getAppModelOptionsForInstance } from '~/modelSelection';
import type { ProviderInstanceEntry } from '~/providerInstances';
import { orchestrationEnvironment } from '~/state/orchestration';
import { useEnvironmentQuery } from '~/state/query';
import { useAtomCommand } from '~/state/use-atom-command';
import { vcsEnvironment } from '~/state/vcs';
import { delegatedThreadId } from '../../hoh-host/delegated-tasks';
import type { HohHost } from '../../hoh-host/host';

export function DelegateTask({ environmentId, threadId, currentModel, entries, settings, onOpenThread }: {
  environmentId: EnvironmentId;
  threadId: ThreadId;
  currentModel: ModelSelection;
  entries: readonly ProviderInstanceEntry[];
  settings: Parameters<typeof getAppModelOptionsForInstance>[0];
  onOpenThread: (id: ThreadId) => void;
}) {
  const gt = useGT();
  const messages = useMessages();
  const dispatch = useAtomCommand(orchestrationEnvironment.v2.dispatchCommand, { reportFailure: false });
  const home = (globalThis as { __HOH_HOME__?: HohHost['home'] }).__HOH_HOME__;
  const point = home?.delegationParentPoint(threadId);
  const [open, setOpen] = useState(false);
  const [selection, setSelection] = useState(currentModel);
  const [runtimeMode, setRuntimeMode] = useState<RuntimeMode>('approval-required');
  const [workspace, setWorkspace] = useState<'shared' | 'worktree'>('shared');
  const [task, setTask] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [commandId, setCommandId] = useState(() => CommandId.make(randomUUID()));
  const available = entries.filter(entry => entry.enabled && entry.isAvailable);
  const provider = available.find(entry => entry.instanceId === selection.instanceId);
  const models = new Map(available.map(entry => [entry.instanceId, getAppModelOptionsForInstance(settings, entry)]));
  const modes = resolveRuntimeModeOptions(runtimeModeOptions.filter(mode => provider?.snapshot.supportedRuntimeModes?.includes(mode)), undefined, messages);
  const access = modes.find(option => option.mode === runtimeMode);
  const modelAvailable = models.get(selection.instanceId)?.some(option => option.slug === selection.model) === true;
  const gitStatus = useEnvironmentQuery(open && point?.gitProjectRoot
    ? vcsEnvironment.branch({ environmentId, input: { cwd: point.gitProjectRoot } }) : null);
  const canCreateWorktree = gitStatus.data?.isRepo === true;
  const isolated = workspace === 'worktree';
  const canStart = Boolean(access && modelAvailable && task.trim()) && (!isolated || canCreateWorktree) && !busy;
  if (!point || available.length === 0) return null;

  function edited() {
    setError('');
    setCommandId(CommandId.make(randomUUID()));
  }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!point || !canStart) return;
    setBusy(true);
    setError('');
    const result = await dispatch({ environmentId, input: {
      type: 'delegated_task.request', commandId, createdBy: 'user', creationSource: 'web',
      parentThreadId: threadId, parentRunId: RunId.make(point.runId), parentNodeId: NodeId.make(point.nodeId),
      task: task.trim(), modelSelection: selection, runtimeMode, interactionMode: 'default',
      ...(isolated ? { workspaceStrategy: { type: 'worktree', baseRef: 'HEAD', startFromOrigin: false } as const } : {}),
    } });
    setBusy(false);
    if (result._tag === 'Success') {
      setOpen(false);
      onOpenThread(ThreadId.make(delegatedThreadId(commandId)));
    } else if (!isAtomCommandInterrupted(result)) {
      const failure = squashAtomCommandFailure(result);
      setError(failure instanceof Error ? failure.message : gt('Could not delegate this task.'));
    }
  }
  return <Dialog open={open} onOpenChange={next => {
    if (busy) return;
    if (next) {
      setSelection(currentModel);
      setRuntimeMode('approval-required');
      setWorkspace('shared');
      setTask('');
      edited();
    }
    setOpen(next);
  }}>
    <DialogTrigger render={<Button type="button" size="icon-sm" variant="ghost" title={gt('Delegate task')} aria-label={gt('Delegate task')} className="shrink-0 [-webkit-app-region:no-drag]" />}>
      <GitBranchPlusIcon />
    </DialogTrigger>
    <DialogPopup>
      <form className="grid gap-4" onSubmit={submit}>
        <DialogHeader>
          <DialogTitle>{gt('Delegate task')}</DialogTitle>
          <DialogDescription>
            {isolated ? gt('Start a new worktree from the parent’s current Git commit.') : gt('The delegate gets your task and starts in this folder.')}
            <span className="block break-all font-mono">{point.cwd}</span>
          </DialogDescription>
        </DialogHeader>
        <label className="grid gap-1.5 text-sm">
          {gt('Task')}
          <textarea rows={5} value={task} maxLength={32_000} required disabled={busy}
            onChange={event => { setTask(event.target.value); edited(); }}
            className="rounded-md border bg-background p-2 text-sm" />
        </label>
        <div className="flex flex-wrap gap-2">
          <ProviderModelPicker environmentId={environmentId} workspaceCwd={point.cwd} activeInstanceId={selection.instanceId} model={selection.model}
            lockedProvider={null} instanceEntries={available} modelOptionsByInstance={models} disabled={busy}
            triggerAriaLabel={gt('Delegate model')} onInstanceModelChange={(instanceId, model) => {
              setSelection({ instanceId, model }); setRuntimeMode('approval-required'); edited();
            }} />
          <Select value={access?.mode ?? null} disabled={busy || modes.length === 0}
            onValueChange={mode => { if (mode) { setRuntimeMode(mode); edited(); } }}>
            <SelectTrigger aria-label={gt('Delegate permissions')} size="sm">
              <SelectValue>{access?.label ?? gt('Choose permissions')}</SelectValue>
            </SelectTrigger>
            <SelectPopup alignItemWithTrigger={false}>
              {modes.map(option => <SelectItem key={option.mode} value={option.mode}>{option.label}</SelectItem>)}
            </SelectPopup>
          </Select>
          {canCreateWorktree || isolated ? (
            <Select value={workspace} disabled={busy}
              onValueChange={choice => { if (choice) { setWorkspace(choice); edited(); } }}>
              <SelectTrigger aria-label={gt('Delegate working folder')} size="sm">
                <SelectValue>{isolated ? gt('New Git worktree') : gt('Current folder')}</SelectValue>
              </SelectTrigger>
              <SelectPopup alignItemWithTrigger={false}>
                <SelectItem value="shared">{gt('Current folder')}</SelectItem>
                <SelectItem value="worktree" disabled={!canCreateWorktree}>{gt('New Git worktree')}</SelectItem>
              </SelectPopup>
            </Select>
          ) : null}
        </div>
        {error ? <p role="alert" className="text-sm text-destructive">{error}</p> : null}
        <DialogFooter>
          <DialogClose render={<Button type="button" variant="outline" disabled={busy} />}>{gt('Cancel')}</DialogClose>
          <Button type="submit" disabled={!canStart}>{busy ? gt('Delegating…') : gt('Start task')}</Button>
        </DialogFooter>
      </form>
    </DialogPopup>
  </Dialog>;
}
