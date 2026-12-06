import { invoke } from '@tauri-apps/api/core';
import type { EnvironmentId, ServerProvider } from '@t3tools/contracts';
import { useEffect, useRef, useState } from 'react';
import { Button } from '~/components/ui/button';
import { Dialog, DialogDescription, DialogHeader, DialogPanel, DialogPopup, DialogTitle, DialogTrigger } from '~/components/ui/dialog';
import { Input } from '~/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '~/components/ui/select';
import { Switch } from '~/components/ui/switch';
import { serverEnvironment } from '~/state/server';
import { useAtomCommand } from '~/state/use-atom-command';
import { retryProviderSetupCheck } from './provider-setup.logic';

type PiModel = { id: string; name: string | null; baseUrl: string | null; api: string | null };
type PiProvider = {
  storedKey: boolean; otherLogin: boolean; modelsFileKey: boolean;
  models: PiModel[]; baseUrl: string | null; api: string | null;
};
type Profile = {
  directory: string; providers: Record<string, PiProvider>;
  defaultProvider: string | null; defaultModel: string | null;
  defaultThinkingLevel: string | null; compactionEnabled: boolean;
};
type Change =
  | { kind: 'setKey'; provider: string; key: string }
  | { kind: 'removeKey'; provider: string }
  | { kind: 'saveModel'; provider: string; id: string; name: string; api?: string; baseUrl?: string }
  | { kind: 'removeModel'; provider: string; id: string }
  | { kind: 'defaults'; model?: string; thinking?: string; compaction?: boolean };
type Save = (change: Change, message: string, onSaved?: () => void) => Promise<void>;
type Option = { value: string; label: string };
const builtinProviders = new Map([
  ['anthropic', 'Anthropic'], ['openai', 'OpenAI'], ['google', 'Google Gemini'],
  ['openrouter', 'OpenRouter'], ['deepseek', 'DeepSeek'],
]);
const apiFormats = [
  { value: 'openai-completions', label: 'OpenAI Chat Completions' },
  { value: 'openai-responses', label: 'OpenAI Responses' },
  { value: 'anthropic-messages', label: 'Anthropic Messages' },
  { value: 'google-generative-ai', label: 'Google Generative AI' },
];
const fieldClass = 'grid min-w-0 gap-1.5 text-sm font-medium';
const hintClass = 'text-xs leading-5 text-muted-foreground';

function Picker({ label, value, options, onChange }: {
  label: string; value: string; options: Option[]; onChange: (value: string) => void;
}) {
  return <div className={fieldClass}>
    <span>{label}</span>
    <Select value={value} items={options} onValueChange={(next) => { if (next !== null) onChange(next); }}>
      <SelectTrigger aria-label={label}><SelectValue /></SelectTrigger>
      <SelectPopup alignItemWithTrigger={false} style={{ backgroundColor: 'var(--popover)' }}>
        {options.map(item => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}
      </SelectPopup>
    </Select>
  </div>;
}

function KeyForm({ id, provider, save }: { id: string; provider?: PiProvider; save: Save }) {
  const [key, setKey] = useState('');
  if (provider?.otherLogin) return <p className={hintClass}>Pi already has a sign-in for this provider.</p>;
  return <form className="grid gap-3" onSubmit={event => {
    event.preventDefault();
    if (id && key.trim()) void save({ kind: 'setKey', provider: id, key }, 'API key saved.', () => setKey(''));
  }}>
    <label className={fieldClass}>API key
      <Input type="password" autoComplete="new-password" spellCheck={false} value={key}
        placeholder={provider?.storedKey ? 'Enter a replacement key' : 'Paste your API key'}
        onChange={event => setKey(event.currentTarget.value)} />
    </label>
    <p className={hintClass}>{provider?.storedKey ? 'A key is saved in Pi’s auth.json.' :
      provider?.modelsFileKey ? 'Pi has a key configured in models.json. A saved key takes precedence.' :
      'Saved locally in Pi’s auth.json. Pi uses this key for the provider’s models.'}</p>
    <div className="flex flex-wrap gap-2">
      <Button type="submit" size="sm" disabled={!id || !key.trim()}>Save key</Button>
      {provider?.storedKey && <Button type="button" size="sm" variant="outline"
        onClick={() => void save({ kind: 'removeKey', provider: id }, 'Saved key removed.', () => setKey(''))}>Remove saved key</Button>}
    </div>
  </form>;
}

function ModelForm({ id: providerId, provider, model, save, onSaved }: {
  id: string; provider?: PiProvider; model?: PiModel; save: Save; onSaved: (id: string) => void;
}) {
  const inheritedApi = model?.api ?? provider?.api;
  const inheritedUrl = model?.baseUrl ?? provider?.baseUrl ?? '';
  const [id, setId] = useState(model?.id ?? '');
  const [name, setName] = useState(model?.name ?? '');
  const [url, setUrl] = useState(inheritedUrl);
  const initialApi = inheritedApi ?? (model ? '' : 'openai-completions');
  const [api, setApi] = useState(initialApi);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const formats = apiFormats.some(item => item.value === initialApi) ? apiFormats : [
    { value: initialApi, label: initialApi || 'Pi provider default' }, ...apiFormats,
  ];
  const duplicate = !model && provider?.models.some(m => m.id === id.trim());
  return <form className="grid gap-3" onSubmit={event => {
    event.preventDefault();
    if (duplicate) return;
    void save({
      kind: 'saveModel', provider: providerId, id: id.trim(), name,
      ...(url.trim() && url.trim() !== inheritedUrl ? { baseUrl: url.trim() } : {}),
      ...(api !== initialApi || (!model && !provider?.api) ? { api } : {}),
    }, 'Model saved.', () => onSaved(id.trim()));
  }}>
    <div className="grid gap-3 sm:grid-cols-2">
      <label className={fieldClass}>Model ID
        <Input required value={id} readOnly={!!model} placeholder="e.g. qwen3-coder" spellCheck={false} onChange={e => setId(e.currentTarget.value)} />
      </label>
      <label className={fieldClass}>Display name (optional)
        <Input value={name} onChange={e => setName(e.currentTarget.value)} />
      </label>
    </div>
    {duplicate && <p className={hintClass}>Select this model above to edit it.</p>}
    <label className={fieldClass}>Base URL
      <Input type="url" required={!model || !!inheritedUrl} value={url} placeholder={model ? 'Keep Pi’s endpoint' : 'Paste the full server address'}
        spellCheck={false} onChange={e => setUrl(e.currentTarget.value)} />
    </label>
    <Picker label="API format" value={api} options={formats} onChange={setApi} />
    <div className="flex flex-wrap gap-2">
      <Button type="submit" size="sm" disabled={!providerId || !id.trim() || Boolean(duplicate)}>{model ? 'Save model' : 'Add model'}</Button>
      {model && <Button type="button" size="sm" variant="outline" onClick={() => {
        if (!confirmRemove) { setConfirmRemove(true); return; }
        void save({ kind: 'removeModel', provider: providerId, id }, 'Custom model removed.', () => onSaved(''));
      }}>{confirmRemove ? 'Confirm removal' : 'Remove model'}</Button>}
    </div>
  </form>;
}

function DefaultsForm({ profile, catalog, save }: { profile: Profile; catalog: ServerProvider['models']; save: Save }) {
  const current = profile.defaultModel && profile.defaultProvider ? profile.defaultProvider + '/' + profile.defaultModel : '';
  const [model, setModel] = useState(current);
  const [thinking, setThinking] = useState(profile.defaultThinkingLevel ?? '');
  const [compaction, setCompaction] = useState(profile.compactionEnabled);
  const choices = new Map([['', 'Let Pi choose']]);
  for (const item of catalog) if (item.slug.includes('/')) choices.set(item.slug, item.slug);
  for (const [provider, p] of Object.entries(profile.providers)) {
    for (const m of p.models) choices.set(provider + '/' + m.id, provider + '/' + m.id);
  }
  if (current && !choices.has(current)) choices.set(current, current);
  const levels = ['', 'off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
  if (thinking && !levels.includes(thinking)) levels.push(thinking);
  const change: Change = { kind: 'defaults' };
  if (model !== current) change.model = model;
  if (thinking !== (profile.defaultThinkingLevel ?? '')) change.thinking = thinking;
  if (compaction !== profile.compactionEnabled) change.compaction = compaction;
  return <form className="grid gap-4" onSubmit={e => { e.preventDefault(); void save(change, 'Pi defaults saved.'); }}>
    <Picker label="Default model" value={model} options={Array.from(choices, ([value, label]) => ({ value, label }))} onChange={setModel} />
    <Picker label="Thinking level" value={thinking} onChange={setThinking}
      options={levels.map(value => ({ value, label: value || 'Pi default' }))} />
    <label className="flex items-center justify-between gap-4 text-sm">Automatic context compaction
      <Switch aria-label="Automatic context compaction" checked={compaction} onCheckedChange={setCompaction} />
    </label>
    <Button className="justify-self-start" type="submit" size="sm" disabled={Object.keys(change).length === 1}>Save defaults</Button>
  </form>;
}

function PiEditor({ provider, environmentId }: { provider: ServerProvider; environmentId: EnvironmentId }) {
  const refresh = useAtomCommand(serverEnvironment.refreshProviders, { reportFailure: false, reportDefect: false });
  const [profile, setProfile] = useState<Profile>();
  const [attempt, setAttempt] = useState(0);
  const [section, setSection] = useState('API key');
  const [selection, setSelection] = useState('openai');
  const [custom, setCustom] = useState('');
  const [modelId, setModelId] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const pending = useRef(false);
  useEffect(() => {
    let active = true;
    setError('');
    void invoke<Profile>('pi_setup_read').then(value => {
      if (!active) return;
      setProfile(value);
      setSelection(value.defaultProvider ?? Object.keys(value.providers)[0] ?? 'openai');
    }, err => { if (active) setError(typeof err === 'string' ? err : 'Could not load the Pi profile.'); });
    return () => { active = false; };
  }, [attempt]);

  const save: Save = async (change, message, onSaved) => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true); setError(''); setStatus('');
    try {
      await invoke('pi_setup_save', { change });
      onSaved?.();
      setStatus(message);
      setProfile(await invoke<Profile>('pi_setup_read'));
      const checked = await retryProviderSetupCheck(refresh, environmentId, provider.instanceId);
      if (checked === 'failed') setError('Saved to Pi. Refresh the provider status to reload the model list.');
    } catch (err) {
      // Only our native errors contain user-facing diagnostics. Never echo IPC arguments.
      setError(typeof err === 'string' && !(change.kind === 'setKey' && err.includes(change.key.trim())) ? err : 'Could not update the Pi configuration.');
    } finally { pending.current = false; setBusy(false); }
  };
  if (!profile) return <div className="grid gap-3">
    {error ? <><p role="alert">{error}</p><Button variant="outline" onClick={() => setAttempt(n => n + 1)}>Retry</Button></> :
      <p role="status">Reading Pi settings…</p>}
  </div>;
  const providers = new Map(builtinProviders);
  for (const id of [...Object.keys(profile.providers), ...(profile.defaultProvider ? [profile.defaultProvider] : []),
    ...provider.models.filter(m => m.slug.includes('/')).map(m => m.slug.split('/')[0]!)]) {
    if (!providers.has(id)) providers.set(id, id);
  }
  const providerId = selection || custom.trim();
  const entry = Object.hasOwn(profile.providers, providerId) ? profile.providers[providerId] : undefined;
  const model = entry?.models.find(m => m.id === modelId);
  return <fieldset disabled={busy} aria-busy={busy} className="grid min-w-0 gap-4">
    <div className="flex flex-wrap gap-1 rounded-lg bg-muted/60 p-1" role="group" aria-label="Pi settings">
      {['API key', 'Custom models', 'Defaults'].map(label =>
        <Button type="button" size="sm" variant={label === section ? 'outline' : 'ghost'} key={label} aria-pressed={section === label}
          onClick={() => { setSection(label); setStatus(''); setError(''); }}>{label}</Button>)}
    </div>
    {section === 'Defaults' ? <DefaultsForm profile={profile} catalog={provider.models} save={save} /> : <>
      <Picker label="Provider" value={selection} options={[
        ...Array.from(providers, ([value, label]) => ({ value, label })), { value: '', label: 'Other provider…' },
      ]} onChange={id => { setSelection(id); setModelId(''); setStatus(''); setError(''); }} />
      {!selection && <label className={fieldClass}>Provider ID
        <Input placeholder="e.g. local-ollama" value={custom} spellCheck={false}
          onChange={e => { setCustom(e.currentTarget.value); setModelId(''); }} />
      </label>}
      {section === 'API key' ? <KeyForm key={providerId} id={providerId} provider={entry} save={save} /> : <>
        {!!entry?.models.length && <Picker label="Custom model" value={model?.id ?? ''}
          options={[{ value: '', label: 'New model' }, ...entry.models.map(m => ({ value: m.id, label: m.name ? m.name + ' · ' + m.id : m.id }))]}
          onChange={id => { setModelId(id); setStatus(''); setError(''); }} />}
        <ModelForm key={JSON.stringify([providerId, model?.id])} id={providerId} provider={entry} model={model} save={save} onSaved={setModelId} />
      </>}
    </>}
    {busy && <p role="status" className={hintClass}>Updating Pi…</p>}
    {status && <p role="status" className={hintClass}>{status}</p>}
    {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
    <p className="select-text break-all border-t pt-3 font-mono text-xs text-muted-foreground">{profile.directory}</p>
  </fieldset>;
}

export function PiSetup({ provider, environmentId, readOnly }: {
  provider: ServerProvider; environmentId: EnvironmentId; readOnly: boolean;
}) {
  const [open, setOpen] = useState(false);
  return <Dialog open={open} onOpenChange={setOpen}>
    <DialogTrigger render={<Button size="sm" variant="outline" disabled={readOnly} />}>Configure Pi</DialogTrigger>
    <DialogPopup style={{ backgroundColor: 'var(--popover)' }}>
      <DialogHeader><DialogTitle>Configure Pi</DialogTitle>
        <DialogDescription>These settings apply to Pi in Atelier and in your terminal.</DialogDescription>
      </DialogHeader>
      <DialogPanel>{open && <PiEditor provider={provider} environmentId={environmentId} />}</DialogPanel>
    </DialogPopup>
  </Dialog>;
}
