import { useMemo, useState, useSyncExternalStore } from 'react';
import { T, useGT } from 'gt-react';
import { Button } from '~/components/ui/button';
import { toastManager } from '~/components/ui/toast';
import { readLocalApi } from '~/localApi';

type TrashedChat = { entryId: string; id: string; title: string; createdAt: number; projectId: string; archivedAt: number | null };
type TrashHome = {
  version(): number;
  subscribe(listener: () => void): () => void;
  trashEntries(): TrashedChat[];
  projectTitle(projectId: string): string;
  restoreTrashEntry(entryId: string): Promise<string>;
};
const noSubscription = () => () => {};
const noVersion = () => 0;
const home = () => (globalThis as typeof globalThis & { __HOH_HOME__?: TrashHome }).__HOH_HOME__;

export function TrashThreadsSection() {
  const host = home();
  const gt = useGT();
  const version = useSyncExternalStore(host?.subscribe ?? noSubscription, host?.version ?? noVersion, noVersion);
  const [pending, setPending] = useState<ReadonlySet<string>>(() => new Set());
  const [error, setError] = useState('');
  const [restoredTitle, setRestoredTitle] = useState('');
  const entries = useMemo(() => host?.trashEntries() ?? [], [host, version]);
  const restore = async (entry: TrashedChat) => {
    if (!host || pending.has(entry.entryId)) return;
    setError('');
    setRestoredTitle('');
    setPending(new Set([...pending, entry.entryId]));
    try {
      await host.restoreTrashEntry(entry.entryId);
      setRestoredTitle(entry.title);
    }
    catch (failure) { setError(failure instanceof Error ? failure.message : 'Could not restore this chat.'); }
    finally { setPending(current => { const next = new Set(current); next.delete(entry.entryId); return next; }); }
  };
  return <section className="mt-8 grid gap-2 border-t pt-6" aria-labelledby="hoh-trash-title">
    <header><h2 id="hoh-trash-title" className="text-base font-semibold"><T>Recently deleted</T></h2>
      <p className="text-sm text-muted-foreground"><T>Restore chats from this device’s trash.</T></p></header>
    {error ? <p role="alert" className="text-sm text-destructive">{error}</p> : null}
    {restoredTitle ? <p role="status" className="text-sm">{gt('Restored {title}', { title: restoredTitle })}</p> : null}
    {entries.length === 0 ? <p className="py-3 text-sm text-muted-foreground"><T>Trash is empty.</T></p> : entries.map(entry => (
      <div key={entry.entryId} className="flex min-w-0 items-center justify-between gap-3 rounded-md border px-3 py-2">
        <div className="min-w-0"><p className="truncate text-sm font-medium">{entry.title}</p>
          <p className="truncate text-xs text-muted-foreground">{new Date(entry.createdAt).toLocaleDateString()} · {host?.projectTitle(entry.projectId)}</p></div>
        <Button type="button" variant="outline" size="sm" aria-label={gt('Restore {title}', { title: entry.title })} disabled={pending.has(entry.entryId)} onClick={() => void restore(entry)}>
          {pending.has(entry.entryId) ? <T>Restoring…</T> : <T>Restore</T>}
        </Button>
      </div>
    ))}
  </section>;
}

export function QuarantineDamagedChatButton({ threadId, title }: { threadId: string; title: string }) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const host = home() as (TrashHome & { isDamagedChat(id: string): boolean; quarantineChat(id: string, title: string): Promise<void> }) | undefined;
  const version = useSyncExternalStore(host?.subscribe ?? noSubscription, host?.version ?? noVersion, noVersion);
  const isDamaged = useMemo(() => host?.isDamagedChat(threadId), [host, threadId, version]);
  if (!host || !isDamaged) return null;
  const quarantine = async () => {
    if (pending) return;
    const api = readLocalApi();
    const confirmed = await api?.dialogs.confirm(
      gt('Move damaged chat “{title}” to recoverable trash? Its original journal bytes will be kept.', { title }),
      { variant: 'destructive' },
    );
    if (confirmed !== true) return;
    setPending(true); setError('');
    try {
      await host.quarantineChat(threadId, title);
      toastManager.add({
        type: 'success',
        title: gt('Damaged chat moved to recoverable trash'),
        description: gt('The original journal bytes were kept.'),
      });
    }
    catch (failure) { setError(failure instanceof Error ? failure.message : 'Could not move this chat to trash.'); }
    finally { setPending(false); }
  };
  return <div className="grid justify-items-end gap-1">
    <Button type="button" variant="destructive-outline" size="sm" disabled={pending} onClick={() => void quarantine()}>
      {pending ? <T>Moving…</T> : <T>Quarantine damaged chat</T>}
    </Button>
    {error ? <span role="alert" className="text-xs text-destructive">{error}</span> : null}
  </div>;
}
