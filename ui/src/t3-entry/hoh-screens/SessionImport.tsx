import { ProviderDriverKind } from '@t3tools/contracts';
import { CheckIcon, ChevronDownIcon, FileUpIcon, ImportIcon } from 'lucide-react';
import { useRef, useState } from 'react';
import { ClaudeAI, OpenAI } from '~/components/Icons';
import { ProviderInstanceIcon } from '~/components/chat/ProviderInstanceIcon';
import { Button } from '~/components/ui/button';
import { Dialog, DialogDescription, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '~/components/ui/dialog';
import { Menu, MenuItem, MenuPopup, MenuTrigger } from '~/components/ui/menu';
import { SidebarMenuButton } from '~/components/ui/sidebar';
import { toastManager } from '~/components/ui/toast';
import { useProjects } from '~/state/entities';
import { FULL_ACCESS_LABELS, HOH_EXECUTORS, isHohExecutor, type HohExecutor } from '../../hoh-host/config';
import { englishError } from '../../hoh-host/errors';
import type { HohHost } from '../../hoh-host/host';
import { HOH_PROJECT_ID, NO_PROJECT_TITLE } from '../../hoh-host/threads';
import type { SessionImportCandidate, SessionImportSource } from '../../protocol';

type Api = HohHost['sessionImport'];
type Candidate = SessionImportCandidate & { file?: File };
const names = { claude: 'Claude Code', codex: 'Codex', ...FULL_ACCESS_LABELS };

function Mark({ provider }: { provider: HohExecutor }) {
  if (provider === 'codex') return <OpenAI aria-hidden className="size-4" />;
  if (provider === 'claude') return <ClaudeAI aria-hidden className="size-4" />;
  return <ProviderInstanceIcon driverKind={ProviderDriverKind.make(provider)} displayName={names[provider]} showBadge={false} iconClassName="size-4" />;
}

export function SessionImport({ onOpen }: { onOpen(id: string): void }) {
  const api = (globalThis as { __HOH_SESSION_IMPORT__?: Api }).__HOH_SESSION_IMPORT__;
  const [open, setOpen] = useState(false);
  if (!api) return null;
  return <>
    <SidebarMenuButton type="button" className="hoh-side__action" aria-label="Import sessions" tooltip="Import sessions" onClick={() => setOpen(true)}>
      <ImportIcon aria-hidden /><span data-hoh-rail-label="">Import sessions</span>
    </SidebarMenuButton>
    {open && <ImportDialog api={api} close={() => setOpen(false)} onOpen={onOpen} />}
  </>;
}

function ImportDialog({ api, close, onOpen }: { api: Api; close(): void; onOpen(id: string): void }) {
  const input = useRef<HTMLInputElement>(null);
  const projects = useProjects().filter(p => !p.archivedAt && p.id !== HOH_PROJECT_ID);
  const [projectId, setProjectId] = useState<string>(HOH_PROJECT_ID);
  const [target, setTarget] = useState<HohExecutor | null>(null);
  const [selected, setSelected] = useState(new Set<string>());
  const [candidates, setCandidates] = useState<Candidate[]>([]);
  const [query, setQuery] = useState('');
  const [source, setSource] = useState<HohExecutor | 'files'>();
  const [busy, setBusy] = useState<'scan' | 'import'>();
  const [errors, setErrors] = useState<string[]>([]);
  const [skipped, setSkipped] = useState(0);
  const scanning = useRef(false);
  const visible = candidates.filter(item => [item.title, item.folder, item.file?.name].join(' ').toLowerCase().includes(query.trim().toLowerCase()));
  const all = visible.length > 0 && visible.every(item => selected.has(item.fingerprint));

  function toggle(items: Candidate[], checked: boolean) {
    setSelected(previous => {
      const next = new Set(previous);
      for (const item of items) {
        if (checked) next.add(item.fingerprint);
        else next.delete(item.fingerprint);
      }
      return next;
    });
  }

  async function scan(provider: HohExecutor | 'files', files: File[] = []) {
    setBusy('scan');
    scanning.current = true;
    setSource(provider);
    setErrors([]);
    setSkipped(0);
    setQuery('');
    setSelected(new Set());
    setCandidates([]);
    const found = new Map<string, Candidate>();
    async function read(source: SessionImportSource, file?: File) {
      const page = await api.scan(source);
      if (!scanning.current) return '';
      for (const row of page.candidates) found.set(row.fingerprint, file ? { ...row, file } : row);
      setCandidates([...found.values()].sort((a, b) => b.updatedAt - a.updatedAt));
      setSkipped(count => count + page.skipped);
      return page.nextCursor;
    }
    try {
      if (provider === 'files') {
        for (const file of files) {
          if (!scanning.current) break;
          try { await read({ kind: 'file', text: await file.text() }, file); }
          catch (error) { setErrors(prev => [...prev, file.name + ' — ' + englishError(error)]); }
        }
        setSelected(new Set(found.keys()));
      } else {
        let cursor = '';
        do { cursor = await read({ kind: 'local', provider, cursor }); }
        while (cursor && scanning.current);
      }
    } catch (error) { setErrors([englishError(error)]); }
    finally { scanning.current = false; setBusy(undefined); }
  }

  async function save() {
    setBusy('import');
    const issues: string[] = [];
    const saved: string[] = [];
    let created = 0;
    for (const item of candidates) {
      if (!selected.has(item.fingerprint)) continue;
      try {
        const executor = target ?? item.provider;
        if (!isHohExecutor(executor)) throw new Error('Choose a harness to continue with.');
        const source: SessionImportSource = item.file
          ? { kind: 'file', text: await item.file.text() }
          : { kind: 'local', provider: item.provider, cursor: item.locator };
        const result = await api.save(source, item.fingerprint, executor, projectId);
        if (result.created) created++;
        if (result.warning) issues.push(item.title + ' — ' + result.warning);
        saved.push(result.id);
        toggle([item], false);
      } catch (error) { issues.push(item.title + ' — ' + englishError(error)); }
    }
    setBusy(undefined);
    setErrors(issues);
    if (saved.length) toastManager.add({ type: 'success', title: [
      created && `Imported ${created} ${created === 1 ? 'session' : 'sessions'}`,
      saved.length > created && `${saved.length - created} already imported`,
    ].filter(Boolean).join(' · ') });
    if (!issues.length) {
      close();
      if (saved.length === 1) onOpen(saved[0]!);
    }
  }

  return <Dialog open onOpenChange={open => {
    if (!open && busy !== 'import') { scanning.current = false; close(); }
  }}>
    <DialogPopup className="max-w-2xl" showCloseButton={busy !== 'import'}>
      <DialogHeader>
        <DialogTitle>Import sessions</DialogTitle>
        <DialogDescription>Choose a local history or open JSONL files. Original sessions stay unchanged.</DialogDescription>
      </DialogHeader>
      <DialogPanel>
        <div className="flex flex-wrap gap-2">
          {HOH_EXECUTORS.map(id => <Button key={id} size="sm" variant={source === id ? 'secondary' : 'outline'}
            disabled={!!busy} aria-pressed={source === id} onClick={() => void scan(id)}>
            <Mark provider={id} />{names[id]}
          </Button>)}
          <Button size="sm" variant="outline" disabled={!!busy} onClick={() => input.current?.click()}><FileUpIcon />Files…</Button>
          <input ref={input} hidden type="file" multiple accept=".jsonl,.ndjson" onChange={event => {
            const files = Array.from(event.target.files ?? []);
            event.target.value = '';
            if (files.length) void scan('files', files);
          }} />
        </div>
        {source && <div className="space-y-2">
          <div className="flex items-center justify-between gap-3 text-xs text-muted-foreground" role="status">
            <span>{busy === 'scan' ? 'Scanning… ' : ''}{candidates.length} found{skipped > 0 ? ` · ${skipped} unreadable or empty` : ''}</span>
            {busy === 'scan' && <Button variant="ghost" size="compact" onClick={() => { scanning.current = false; }}>Stop scan</Button>}
          </div>
          {candidates.length > 0 && <>
            <div className="flex items-center gap-3 text-sm">
              <label className="flex items-center gap-2"><input type="checkbox" className="accent-primary" checked={all}
                disabled={!visible.length || !!busy} onChange={e => toggle(visible, e.target.checked)} />Select all</label>
              <input type="search" aria-label="Filter sessions" placeholder="Filter by title or folder" value={query} onChange={e => setQuery(e.target.value)}
                className="h-8 min-w-0 flex-1 rounded-lg border bg-background/50 px-3 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring" />
            </div>
            <div className="max-h-[34vh] divide-y overflow-y-auto rounded-xl border">
              {visible.map(item => <label key={item.fingerprint} className="flex cursor-pointer items-center gap-3 p-3 hover:bg-accent has-checked:bg-accent/70">
                <input type="checkbox" className="accent-primary" disabled={!!busy} checked={selected.has(item.fingerprint)}
                  onChange={event => toggle([item], event.target.checked)} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-medium" title={item.title}>{item.title}</span>
                  <span className="block truncate text-xs text-muted-foreground" title={item.folder}>
                    {isHohExecutor(item.provider) ? names[item.provider] : item.provider} · {item.messages} messages · {new Date(item.updatedAt).toLocaleDateString()}
                    {item.folder || item.file ? ' · ' + (item.folder || item.file?.name) : ''}
                  </span>
                </span>
              </label>)}
              {!visible.length && <p className="p-3 text-sm text-muted-foreground">No matching sessions.</p>}
            </div>
          </>}
        </div>}
        <div className="grid gap-3 sm:grid-cols-2">
          <div className="space-y-1 text-xs text-muted-foreground">Project
            <Menu>
              <MenuTrigger disabled={!!busy} aria-label="Destination project" className="mt-1 flex h-9 w-full items-center justify-between gap-2 rounded-lg border px-3 text-sm text-foreground focus-visible:ring-2 focus-visible:ring-ring">
                <span className="truncate">{projectId === HOH_PROJECT_ID ? NO_PROJECT_TITLE : projects.find(p => p.id === projectId)?.title ?? 'Choose project'}</span><ChevronDownIcon className="size-4" />
              </MenuTrigger>
              <MenuPopup align="start" className="max-w-xs">
                {[{ id: HOH_PROJECT_ID, title: NO_PROJECT_TITLE }, ...projects].map(p => <MenuItem key={p.id} onClick={() => setProjectId(p.id)}>
                  <span className="truncate">{p.title}</span>{p.id === projectId && <CheckIcon className="ml-auto" />}
                </MenuItem>)}
              </MenuPopup>
            </Menu>
          </div>
          <div className="space-y-1 text-xs text-muted-foreground">Continue with
            <Menu>
              <MenuTrigger disabled={!!busy} aria-label="Continue with" className="mt-1 flex h-9 w-full items-center justify-between gap-2 rounded-lg border px-3 text-sm text-foreground focus-visible:ring-2 focus-visible:ring-ring">
                {target ? names[target] : 'Original harness'}<ChevronDownIcon className="size-4" />
              </MenuTrigger>
              <MenuPopup align="start">
                <MenuItem onClick={() => setTarget(null)}>Original harness{!target && <CheckIcon className="ml-auto" />}</MenuItem>
                {HOH_EXECUTORS.map(id => <MenuItem key={id} onClick={() => setTarget(id)}><Mark provider={id} />{names[id]}{target === id && <CheckIcon className="ml-auto" />}</MenuItem>)}
              </MenuPopup>
            </Menu>
          </div>
        </div>
        <p className="text-xs text-muted-foreground">Only user and assistant text is copied. Your first reply sends that history to the selected harness. Import only conversations you trust. Pi Agent and Kimi Code require Full access in the composer before you send a message.</p>
        {errors.length > 0 && <div role="alert" className="space-y-1 text-sm break-words text-destructive">{errors.map((error, i) => <p key={i}>{error}</p>)}</div>}
      </DialogPanel>
      <DialogFooter>
        <Button variant="ghost" disabled={busy === 'import'} onClick={() => { scanning.current = false; close(); }}>Cancel</Button>
        <Button disabled={!!busy || !selected.size} onClick={() => void save()}>{busy === 'import' ? 'Importing…' : selected.size ? `Import selected (${selected.size})` : 'Import selected'}</Button>
      </DialogFooter>
    </DialogPopup>
  </Dialog>;
}
