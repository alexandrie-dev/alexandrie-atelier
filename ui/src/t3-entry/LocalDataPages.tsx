import { useEffect, useState } from 'react';
import type { HohHost } from '../hoh-host/host';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { Button } from '~/components/ui/button';
import {
  commitWindowTransfer, STORAGE_CORRUPT_BACKUP_KEY, THREAD_METADATA_CORRUPT_BACKUP_KEY, STORAGE_WARNING_EVENT, WINDOW_DATA_KEYS,
  WINDOW_TRANSFER_FORMAT, WINDOW_TRANSFER_VERSION,
} from '../hoh-host/local-transfer';

const MAX_IMPORT_BYTES = 8 * 1024 * 1024;

function safeStorage(): Storage | null {
  try { return window.localStorage; } catch { return null; }
}
function storageAvailable() {
  try { return safeStorage()?.length !== undefined; } catch { return false; }
}

export function DiagnosticsPage() {
  const [warning, setWarning] = useState(() => (globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string }).__HOH_STORAGE_WARNING__ ?? '');
  const [backup, setBackup] = useState(false);
  const available = storageAvailable();
  const summary = `Alexandrie Atelier diagnostics\nLocal window storage: ${available ? 'available' : 'unavailable'}\nDamaged data backup: ${backup ? 'available' : 'not detected'}\n`;
  useEffect(() => {
    const storage = safeStorage();
    try { setBackup(storage?.getItem(STORAGE_CORRUPT_BACKUP_KEY) != null || storage?.getItem(THREAD_METADATA_CORRUPT_BACKUP_KEY) != null); } catch { setBackup(false); }
    const update = (event: Event) => {
      const message = (event as CustomEvent<{ message?: unknown }>).detail?.message;
      if (typeof message === 'string') setWarning(message);
    };
    window.addEventListener(STORAGE_WARNING_EVENT, update);
    return () => window.removeEventListener(STORAGE_WARNING_EVENT, update);
  }, []);
  const copy = async () => {
    try { await navigator.clipboard.writeText(summary); setWarning('Safe diagnostic summary copied. It contains no paths, credentials, or keys.'); }
    catch { setWarning('Could not copy the safe diagnostic summary.'); }
  };
  return <section className="mx-auto grid w-full max-w-3xl gap-5 p-6" aria-labelledby="hoh-diagnostics-title">
    <header><h1 id="hoh-diagnostics-title" className="text-2xl font-semibold">Diagnostics</h1>
      <p className="mt-2 text-sm text-muted-foreground">Share this summary with support. It omits passwords, API keys, and file paths.</p></header>
    {warning ? <p role="status" className="rounded-md border border-warning/40 p-3 text-sm">{warning}</p> : null}
    <dl className="grid gap-2 rounded-md border p-4 text-sm">
      <div className="flex justify-between gap-4"><dt>Local window storage</dt><dd>{available ? 'Available' : 'Unavailable'}</dd></div>
      <div className="flex justify-between gap-4"><dt>Damaged data backup</dt><dd>{backup ? 'Available for recovery' : 'No backup detected'}</dd></div>
    </dl>
    <textarea aria-label="Safe diagnostic summary" readOnly rows={4} value={summary} className="w-full rounded-md border bg-background p-3 font-mono text-xs" />
    <div><Button type="button" onClick={() => void copy()}>Copy safe diagnostic summary</Button></div>
  </section>;
}

export function StorageTransferPage() {
  const [status, setStatus] = useState('');
  const [profileSelected, setProfileSelected] = useState(false);
  const [candidates, setCandidates] = useState<Array<{ id: string; createdAt?: number; project: string; title: string; status: { kind: string; message?: string } }>>([]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [chatQuery, setChatQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const [pendingRefresh, setPendingRefresh] = useState<string[]>([]);
  const visibleCandidates = candidates.filter(candidate => `${candidate.title} ${candidate.id} ${candidate.project}`.toLocaleLowerCase().includes(chatQuery.trim().toLocaleLowerCase())).slice(0, 200);
  const exportData = async () => {
    const storage = safeStorage();
    if (!storage) { setStatus('Local data is unavailable on this device.'); return; }
    try {
      const records = Object.fromEntries(WINDOW_DATA_KEYS.flatMap(key => {
        const value = storage.getItem(key);
        return value === null ? [] : [[key, value]];
      }));
      if (!Object.keys(records).length) {
        setStatus('There are no saved projects or chat labels to export yet.');
        return;
      }
      const filename = 'atelier-window-data.json';
      const contents = JSON.stringify({ format: WINDOW_TRANSFER_FORMAT, version: WINDOW_TRANSFER_VERSION, records }, null, 2);
      if (isTauri()) {
        const saved = await invoke<boolean>('save_chat_export', { filename, contents, purpose: 'windowData' });
        if (saved) setStatus('Window data was saved.');
        return;
      }
      const blob = new Blob([contents], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const link = document.createElement('a');
      link.href = url;
      link.download = filename;
      document.body.append(link);
      link.click();
      link.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
      setStatus('Window data was downloaded.');
    } catch { setStatus('Could not export local window data.'); }
  };
  const importData = async (file?: File) => {
    if (!file) return;
    const storage = safeStorage();
    if (!storage) { setStatus('Local data is unavailable on this device.'); return; }
    try {
      if (file.size > MAX_IMPORT_BYTES) throw new Error('The selected file is too large.');
      const parsed = JSON.parse(await file.text()) as { format?: unknown; version?: unknown; records?: unknown };
      if (parsed?.format !== WINDOW_TRANSFER_FORMAT || parsed.version !== WINDOW_TRANSFER_VERSION || !parsed.records || typeof parsed.records !== 'object' || Array.isArray(parsed.records)) {
        throw new Error('Choose a valid Atelier window data file.');
      }
      const entries = Object.entries(parsed.records as Record<string, unknown>);
      if (!entries.length || entries.length > WINDOW_DATA_KEYS.length || entries.some(([key, value]) => !WINDOW_DATA_KEYS.includes(key as typeof WINDOW_DATA_KEYS[number]) || typeof value !== 'string')) {
        throw new Error('The file contains unsupported data.');
      }
      commitWindowTransfer(storage, entries as [string, string][]);
      setStatus('Window data was imported. Restart Atelier to load it.');
    } catch (error) {
      setStatus(error instanceof Error ? error.message : 'Could not import the selected file.');
    }
  };
  const openChatStorage = async () => {
    if (!isTauri()) {
      setStatus('Open Storage in the Atelier desktop app to find the journal folder.');
      return;
    }
    try {
      await invoke('engine_request', { method: 'app/reveal-chat-storage', params: {} });
    } catch {
      setStatus('Atelier could not open the chat journal folder. Try again.');
    }
  };
  const chooseCliProfile = async () => {
    if (!isTauri()) {
      setStatus('Open this page in the Atelier desktop app to choose a local CLI profile folder.');
      return;
    }
    setBusy(true);
    try {
      const selected = await invoke<boolean>('select_cli_profile');
      if (!selected) return;
      setProfileSelected(true);
      setCandidates([]);
      setSelectedIds([]);
      const rows = await invoke<typeof candidates>('scan_cli_profile');
      setCandidates(rows);
      setStatus(rows.length ? `${rows.length} chat${rows.length === 1 ? '' : 's'} found. Choose which chats to import.` : 'No supported chat journals were found in that profile.');
    } catch {
      setStatus('Could not read the selected CLI profile. Atelier did not change it. Choose the folder again to retry.');
    }
    finally { setBusy(false); }
  };
  const refreshChats = async (ids: string[]) => {
    const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost['home'] }).__HOH_HOME__;
    const visible = await home?.refreshImportedSessions(ids).catch(() => false);
    setPendingRefresh(visible ? [] : ids);
    return visible === true;
  };
  const importSelected = async () => {
    if (!selectedIds.length || busy) return;
    setBusy(true);
    try {
      const results: Array<{ id: string; status: string; message?: string }> = [];
      for (let offset = 0; offset < selectedIds.length; offset += 500) {
        results.push(...await invoke<Array<{ id: string; status: string; message?: string }>>('import_cli_sessions', { ids: selectedIds.slice(offset, offset + 500) }));
      }
      const byId = new Map(results.map(result => [result.id, result]));
      setCandidates(current => current.map(candidate => {
        const result = byId.get(candidate.id);
        if (!result) return candidate;
        if (result.status === 'imported' || result.status === 'alreadyPresent') return { ...candidate, status: { kind: 'alreadyPresent' } };
        if (result.status === 'conflict') return { ...candidate, status: { kind: 'conflict', message: result.message } };
        return { ...candidate, status: { kind: 'failed', message: result.message } };
      }));
      const done = results.filter(result => result.status === 'imported' || result.status === 'alreadyPresent').map(result => result.id);
      setSelectedIds(current => current.filter(id => !done.includes(id)));
      const importedIds = results.filter(result => result.status === 'imported').map(result => result.id);
      const imported = importedIds.length;
      const conflicts = results.filter(result => result.status === 'conflict').length;
      const failed = results.filter(result => result.status === 'failed').length;
      setStatus(`${imported} imported; ${conflicts} ID conflict${conflicts === 1 ? '' : 's'}; ${failed} need retry. Successfully written chats were kept.`);
      if (imported > 0) {
        const visible = await refreshChats([...new Set([...pendingRefresh, ...importedIds])]);
        if (visible && conflicts === 0 && failed === 0) {
          setStatus(`${imported} chat${imported === 1 ? ' is' : 's are'} now in Recent chats.`);
        }
      }
    } catch {
      setStatus('The import did not finish. Journals already written were kept; retry the selected chats.');
    } finally { setBusy(false); }
  };
  return <section className="mx-auto grid w-full max-w-3xl gap-5 p-6" aria-labelledby="hoh-storage-title">
    <header><h1 id="hoh-storage-title" className="text-2xl font-semibold">Storage and transfer</h1>
    </header>
    <div className="flex flex-wrap gap-3">
      <Button type="button" onClick={() => void exportData()}>Export window data</Button>
      <label className="inline-flex cursor-pointer items-center rounded-md border px-3 py-2 text-sm font-medium hover:bg-muted">
        Choose data file to import<input className="sr-only" type="file" accept="application/json,.json" onChange={event => {
          const file = event.currentTarget.files?.[0]; event.currentTarget.value = ''; void importData(file);
        }} />
      </label>
    </div>
    <section className="grid gap-3 rounded-md border p-4" aria-labelledby="hoh-transfer-steps-title">
      <h2 id="hoh-transfer-steps-title" className="text-lg font-semibold">Move to another computer</h2>
      <ol className="list-decimal space-y-2 pl-5 text-sm text-muted-foreground">
        <li>Export window data above and open the chat journal folder below. Copy the exported JSON and the entire folder named <code>sessions</code> to the new computer.</li>
        <li>On the new computer, open Storage in a fresh Atelier profile and import the window data file. Restart Atelier to restore your projects and chat labels.</li>
        <li>Put the copied <code>sessions</code> folder inside its own folder, then choose that parent folder under Import saved chats. Select the chats you want to restore.</li>
      </ol>
      <div><Button variant="outline" type="button" onClick={() => void openChatStorage()}>Open chat journal folder</Button></div>
    </section>
    <p role="status" className="text-sm text-muted-foreground">{status}</p>
    <section className="grid gap-3 rounded-md border p-4" aria-labelledby="hoh-chat-transfer-title">
      <h2 id="hoh-chat-transfer-title" className="text-lg font-semibold">Import saved chats</h2>
      <p className="text-sm text-muted-foreground">Choose the local folder of your earlier CLI profile. Atelier reads it only after you choose it, and imports selected chat journals without changing the source. Provider settings, credentials, uploads, and automatic actions are not transferred. Text already present in a chat remains part of its journal.</p>
      <div><Button type="button" disabled={busy} onClick={() => void chooseCliProfile()}>{profileSelected ? 'Choose another CLI profile' : 'Choose CLI profile folder'}</Button></div>
      {pendingRefresh.length ? <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
        <span>The journals were saved. Refresh the chat list when the engine is ready.</span>
        <Button type="button" variant="outline" disabled={busy} onClick={() => {
          setBusy(true);
          void refreshChats(pendingRefresh).then(visible => {
            if (visible) setStatus('Imported chats are now in Recent chats.');
          }).finally(() => setBusy(false));
        }}>Refresh chat list</Button>
      </div> : null}
      {candidates.length ? <>
        {candidates.length > 200 ? <input aria-label="Search chats" value={chatQuery} onChange={event => setChatQuery(event.currentTarget.value)} placeholder="Search chats by title, ID, or project" className="w-full rounded-md border bg-background px-3 py-2 text-sm" /> : null}
        {candidates.length > 200 && visibleCandidates.length === 200 ? <p className="text-xs text-muted-foreground">Showing 200 matches. Search to narrow the list.</p> : null}
        <fieldset className="grid gap-2" disabled={busy}>
          <legend className="text-sm font-medium">Chats in the selected profile</legend>
          {visibleCandidates.map((candidate, index) => {
            const kind = candidate.status?.kind ?? 'ready';
            const disabled = kind === 'alreadyPresent' || kind === 'conflict' || kind === 'unavailable';
            const checked = selectedIds.includes(candidate.id);
            const toggleSelection = (checked: boolean) => setSelectedIds(current => checked ? [...current, candidate.id] : current.filter(id => id !== candidate.id));
            return <label key={`${candidate.id}:${candidate.project}:${index}`} className="flex items-start gap-3 rounded-md border p-3 text-sm">
              <input type="checkbox" className="mt-1" disabled={disabled} checked={checked} onChange={event => toggleSelection(event.currentTarget.checked)} />
              <span className="min-w-0 flex-1"><span className="block font-medium">{candidate.title}</span><span className="block text-xs text-muted-foreground">{candidate.createdAt ? new Date(candidate.createdAt).toLocaleString() : 'Date unavailable'} · {candidate.project}</span>
                {kind === 'alreadyPresent' ? <span className="block text-xs text-muted-foreground">Already imported; no duplicate will be created.</span> : null}
                {kind === 'conflict' || kind === 'failed' || kind === 'unavailable' ? <span className="block text-xs text-destructive">{candidate.status.message || 'This chat could not be imported.'}</span> : null}
              </span>
            </label>;
          })}
        </fieldset>
        <div><Button type="button" disabled={busy || selectedIds.length === 0} onClick={() => void importSelected()}>{busy ? 'Working…' : `Import selected (${selectedIds.length})`}</Button></div>
      </> : profileSelected ? <p className="text-sm text-muted-foreground">No supported chat journals were found in the selected profile.</p> : null}
    </section>
  </section>;
}
