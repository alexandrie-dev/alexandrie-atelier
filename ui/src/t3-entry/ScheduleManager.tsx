import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { Button } from '~/components/ui/button';
import { SettingsPageContainer } from '~/components/settings/settingsLayout';
import { HOH_ENVIRONMENT_ID } from '../hoh-host/config';

type Entry = {
  id: string;
  title: string;
  prompt: string;
  kind: string;
  scheduledAt: string;
  everySeconds?: number;
  status: 'active' | 'paused' | 'ended';
  executionActive?: boolean;
  lastDelivery?: { scheduledAt: string; deliveredAt: string; targetSessionId: string };
};
type History = { records?: Array<{ scheduledAt: string; deliveredAt: string; targetSessionId: string; prompt?: string }>; code?: string };
type List = { items: Entry[]; total: number };

const request = <T,>(method: string, params: unknown) =>
  invoke<T>('engine_request', { method, params });

export function ScheduleManager() {
  const navigate = useNavigate();
  const busyRef = useRef(false);
  const [items, setItems] = useState<Entry[]>([]);
  const [selected, setSelected] = useState<Entry | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [state, setState] = useState<'loading' | 'ready' | 'failed'>('loading');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');

  const refresh = useCallback(async () => {
    setState('loading');
    setMessage('');
    try {
      const result = await request<List>('hoh/schedule/list', {});
      setItems(result.items);
      setState('ready');
      return result.items;
    } catch (error) {
      setState('failed');
      setMessage(error instanceof Error ? error.message : 'Could not load saved schedules.');
      return [];
    }
  }, []);
  useEffect(() => { void refresh(); }, [refresh]);

  const manage = async (entry: Entry) => {
    setSelected(entry);
    setHistory(null);
    setMessage('');
  };
  const mutate = async (method: string, params: unknown, pendingText: string) => {
    if (!selected || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setMessage(pendingText);
    try {
      const result = await request<{ code?: string; executionActive?: boolean }>(method, params);
      let outcome: string;
      if (result.code === 'schedule_execution_pending') {
        outcome = 'A run is already pending or active. Refresh to see its latest state.';
      } else if (result.code) {
        outcome = `Request not completed (${result.code}). Refresh the schedule list and try again.`;
      } else if (method.endsWith('run-now') && result.executionActive) {
        outcome = 'Run started and is still running.';
      } else {
        outcome = method.endsWith('run-now') ? 'Run requested.' : 'Schedule updated.';
      }
      const updated = await refresh();
      setSelected(current => current ? updated.find(item => item.id === current.id) ?? current : null);
      setMessage(outcome);
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'Unknown error';
      setMessage(detail.includes('schedule_execution_pending')
        ? 'A run is already pending or active. Refresh to see its latest state.'
        : `Could not complete the request: ${detail}`);
    } finally { busyRef.current = false; setBusy(false); }
  };

  const readHistory = async () => {
    if (!selected || busyRef.current) return;
    busyRef.current = true;
    setBusy(true); setHistory(null); setMessage('Loading run history…');
    try {
      const result = await request<History>('hoh/schedule/history', { id: selected.id });
      setHistory(result); setMessage('');
    } catch (error) {
      setMessage(`Could not load run history: ${error instanceof Error ? error.message : 'Unknown error'}`);
    } finally { busyRef.current = false; setBusy(false); }
  };

  return <SettingsPageContainer><section className="space-y-4">
    <header className="flex flex-wrap items-start justify-between gap-3">
      <div><h1 className="text-xl font-semibold">Scheduled tasks</h1>
      <p className="mt-1 text-sm text-muted-foreground">Manage schedules already saved by Atelier. Creating schedules is not available in this screen.</p></div>
      <Button variant="outline" onClick={() => void refresh()} disabled={state === 'loading' || busy}>Refresh</Button>
    </header>
    {state === 'loading' ? <p role="status">Loading saved schedules…</p> : null}
    {state === 'failed' ? <p role="alert" className="text-sm text-destructive">{message}</p> : null}
    {state === 'ready' && items.length === 0 ? <p role="status" className="rounded-lg border p-4 text-sm text-muted-foreground">No saved schedules yet.</p> : null}
    {items.map(item => <article key={item.id} className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4">
      <div className="min-w-0"><h2 className="font-medium">{item.title}</h2>
        <p className="mt-1 text-sm text-muted-foreground">{item.executionActive ? 'Running' : item.status === 'active' ? 'Active' : item.status === 'paused' ? 'Paused' : 'Ended'} · {item.kind === 'every' && item.everySeconds ? `Every ${Math.round(item.everySeconds / 60)} min` : item.kind.replaceAll('_', ' ')}</p>
        {item.lastDelivery ? <p className="mt-1 text-xs text-muted-foreground">Last delivered {new Date(item.lastDelivery.deliveredAt).toLocaleString()}</p> : null}</div>
      <Button variant="outline" disabled={busy || state === 'loading'} onClick={() => void manage(item)}>Manage schedule</Button>
    </article>)}
    {selected ? <section aria-label={`Manage ${selected.title}`} className="space-y-3 rounded-lg border bg-card p-4">
      <div><h2 className="font-semibold">{selected.title}</h2><p className="mt-1 text-sm text-muted-foreground">{selected.prompt}</p></div>
      <div className="flex flex-wrap gap-2">
        <Button disabled={busy || selected.status === 'ended'} onClick={() => void mutate('hoh/schedule/update', { id: selected.id, patch: { enabled: selected.status !== 'active' } }, 'Saving schedule…')}>{selected.status === 'active' ? 'Pause' : 'Resume'}</Button>
        <Button variant="outline" disabled={busy || selected.status !== 'active' || selected.executionActive === true} onClick={() => void mutate('hoh/schedule/run-now', { id: selected.id }, 'Requesting run…')}>Run now</Button>
        <Button variant="outline" disabled={busy} onClick={() => void readHistory()}>Run history</Button>
      </div>
      {message ? <p role={/Could not|not completed|no longer/.test(message) ? 'alert' : 'status'} className="text-sm">{message}</p> : null}
      {history?.records ? <ol className="space-y-2 border-t pt-3 text-sm">{history.records.map((run, index) => <li key={`${run.deliveredAt}:${index}`} className="flex flex-wrap items-center justify-between gap-2">
        <span>Delivered {new Date(run.deliveredAt).toLocaleString()} · chat {run.targetSessionId}</span>
        <Button type="button" variant="outline" size="sm" onClick={() => void navigate({
          to: '/$environmentId/$threadId',
          params: { environmentId: HOH_ENVIRONMENT_ID, threadId: run.targetSessionId },
        })}>Open chat</Button>
      </li>)}</ol> : null}
      {history?.code ? <p role="status" className="text-sm text-muted-foreground">{history.code === 'schedule_not_found' ? 'This schedule no longer exists.' : 'Run history is unavailable.'}</p> : null}
    </section> : null}
  </section></SettingsPageContainer>;
}
