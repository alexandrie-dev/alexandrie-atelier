import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import { Button } from '~/components/ui/button';
import { Input } from '~/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '~/components/ui/select';
import type { ModelProbeResult, SettingsGetResult } from '../../protocol';

const LOCAL_DEFAULT = 'http://127.0.0.1:8080/v1';
const DEEPSEEK_MESSAGES = 'https://api.deepseek.com/anthropic';
type ModelProvider = 'openai-compatible' | 'deepseek-official';

function category(error: NonNullable<ModelProbeResult['error']>): string {
  switch (error.code.toUpperCase()) {
    case 'MISSING_CREDENTIAL': return 'Add your DeepSeek API key, then check the connection again.';
    case 'AUTH': case 'UNAUTHORIZED': case 'AUTHENTICATION': case 'INVALID_API_KEY':
      return 'The server rejected the key. Correct the API key, then check again.';
    case 'RATE_LIMIT': case 'RATE_LIMITED': case 'QUOTA': case 'QUOTA_EXCEEDED':
      return 'The server rejected this request for its rate limit. Wait, then check again.';
    case 'TIMEOUT':
      return 'The server did not respond in time. Check that it is running, then retry.';
    case 'TRANSPORT': case 'CONNECTION_REFUSED': case 'DNS':
      return 'The server could not be reached. Correct its address, then retry.';
    case 'UNKNOWN_MODEL':
      return 'DeepSeek rejected this model on the Messages endpoint. Check whether the official catalog marks it Messages-compatible.';
    case 'SERVER':
      return 'The server reported an internal failure. Retry after it recovers.';
    default:
      return 'The server could not complete the test. Review the diagnostic below and its configuration.';
  }
}

function safeErrorMessage(error: unknown, secret: string): string {
  const message = error instanceof Error ? error.message : typeof error === 'string' ? error : 'Try again.';
  return secret.trim() ? message.replaceAll(secret.trim(), '[redacted]') : message;
}

export function ModelConnectionSettings() {
  const [baseUrl, setBaseUrl] = useState(LOCAL_DEFAULT);
  const [model, setModel] = useState('local');
  const [provider, setProvider] = useState<ModelProvider>('openai-compatible');
  const [apiKey, setApiKey] = useState('');
  const [recovery, setRecovery] = useState(false);
  const [result, setResult] = useState<ModelProbeResult | null>(null);
  const [status, setStatus] = useState('');
  const [operation, setOperation] = useState<'checking' | 'saving' | null>(null);
  const busy = operation !== null;
  const [checked, setChecked] = useState(false);
  const pending = useRef(false);
  const checkRun = useRef(0);
  const [settingsAttempt, setSettingsAttempt] = useState(0);
  const [settingsState, setSettingsState] = useState<'loading' | 'ready' | 'failed'>('loading');
  const [routeReady, setRouteReady] = useState(false);

  useEffect(() => {
    let active = true;
    void Promise.allSettled([
      invoke<SettingsGetResult>('engine_request', { method: 'hoh/settings/get', params: {} }),
      invoke<{ provider: string; model: string }>('engine_request', { method: 'app/model-route/get', params: {} }),
    ])
      .then(([settingsResult, routeResult]) => {
        if (!active) return;
        if (routeResult.status === 'fulfilled') {
          const route = routeResult.value;
          setRouteReady(true);
          const selected = route.provider === 'deepseek-official' ? 'deepseek-official' : 'openai-compatible';
          setProvider(selected);
          setBaseUrl(selected === 'deepseek-official' ? DEEPSEEK_MESSAGES : LOCAL_DEFAULT);
          setModel(route.model || (selected === 'deepseek-official' ? 'deepseek-flash' : 'local'));
        }
        if (settingsResult.status === 'rejected' || routeResult.status === 'rejected') {
          setSettingsState('failed');
          return;
        }
        const settings = settingsResult.value;
        if (routeResult.status === 'fulfilled' && routeResult.value.provider !== 'deepseek-official') {
          setBaseUrl(settings.model.baseUrl);
          setModel(routeResult.value.model || settings.model.model || 'local');
        }
        setRecovery(Boolean(settings.modelRecoveryRequired));
        setSettingsState('ready');
      });
    return () => { active = false; };
  }, [settingsAttempt]);

  const send = async (method: string, params: unknown) =>
    invoke<unknown>('engine_request', { method, params });

  const checkConnection = async () => {
    if (pending.current || !routeReady) return;
    pending.current = true;
    const run = ++checkRun.current;
    setOperation('checking');
    setStatus('');
    try {
      setResult(null);
      setChecked(false);
      const probe = await send('hoh/model/probe', {
        baseUrl, model, ...(apiKey.trim() ? { apiKey } : {}),
      }) as ModelProbeResult;
      if (run !== checkRun.current) return;
      setResult(probe);
      if (probe.ok && probe.modelListed === true && (!apiKey.trim() || settingsState === 'ready')) {
        setOperation('saving');
        setStatus('Connection verified. Saving the model connection…');
        try {
          await persistSettings();
        } catch (error) {
          setStatus(`The connection passed, but its settings could not be saved. ${safeErrorMessage(error, apiKey)}`);
        }
      } else {
        setChecked(true);
        setStatus(apiKey.trim() && settingsState !== 'ready'
          ? 'Saved settings must load before this key can be stored. Retry loading settings first.'
          : probe.error
          ? category(probe.error)
          : probe.ok
            ? 'The server responded but did not confirm this model. Review the result before saving anyway.'
            : 'The connection test failed. Review the diagnostic before saving anyway.');
      }
    } catch (error) {
      if (run !== checkRun.current) return;
      setChecked(true);
      setStatus(`The check could not complete. Correct the connection, then retry. ${safeErrorMessage(error, apiKey)}`);
    } finally {
      if (run === checkRun.current) {
        pending.current = false;
        setOperation(null);
      }
    }
  };

  const stopWaiting = () => {
    if (!pending.current || operation !== 'checking') return;
    checkRun.current++;
    pending.current = false;
    setOperation(null);
    setChecked(false);
    setResult(null);
    setStatus('Stopped waiting for the probe. The connection settings were not changed.');
  };

  const saveSettings = async () => {
    if (pending.current || !routeReady || !checked) return;
    pending.current = true;
    setOperation('saving');
    setStatus('');
    try {
      await persistSettings();
    } catch (error) {
      setStatus(`Could not connect the model. ${safeErrorMessage(error, apiKey)}`);
    } finally {
      pending.current = false;
      setOperation(null);
    }
  };

  const persistSettings = async () => {
    if (apiKey.trim()) {
      if (settingsState !== 'ready') {
        throw new Error('The API key could not be stored. Reload the saved settings, then retry.');
      }
      await send('hoh/model/key/set', { baseUrl, apiKey });
    }
    // Desktop validates and persists provider, model, and address together before it restarts
    // the engine. Do not first mutate hoh/settings/set: that would change the live model even
    // when the durable route save fails.
    await send('app/model-route/save', { provider, baseUrl, model });
    setApiKey('');
    setRecovery(false);
    setStatus('Model connection saved and Atelier is restarting.');
  };

  const resetResult = () => { setResult(null); setChecked(false); setStatus(''); };
  const fieldsDisabled = busy || !routeReady;
  const canSaveAnyway = checked && !['AUTH', 'UNAUTHORIZED', 'AUTHENTICATION', 'INVALID_API_KEY']
    .includes(result?.error?.code.toUpperCase() ?? '');

  return <section className="space-y-4 rounded-xl border border-border/60 bg-card/40 p-4">
    <div>
      <h2 className="text-base font-semibold">Model connection</h2>
      <p className="mt-1 text-sm text-muted-foreground">Choose a provider and model. A confirmed connection is saved automatically.</p>
      {provider === 'deepseek-official' ? <p className="mt-1 text-sm text-muted-foreground">DeepSeek uses its official Messages endpoint. Its key is stored separately and sent only to api.deepseek.com.</p> : null}
    </div>
    {recovery ? <p role="alert" className="rounded-lg border border-warning/40 bg-warning-surface p-3 text-sm">Saved model settings could not be restored. No model requests will use the fallback address. Enter a replacement and connect it here.</p> : null}
    {settingsState === 'failed' ? <div role="alert" className="flex items-center gap-2 text-sm text-destructive">
      Could not load the saved model settings.
      <Button variant="outline" type="button" onClick={() => {
        setSettingsState('loading');
        setSettingsAttempt(attempt => attempt + 1);
      }}>Retry</Button>
    </div> : null}
    <label className="block space-y-1 text-sm">Provider
      <Select value={provider} disabled={fieldsDisabled} onValueChange={value => {
        if (value !== 'openai-compatible' && value !== 'deepseek-official') return;
        setProvider(value);
        setApiKey('');
        setBaseUrl(value === 'deepseek-official' ? DEEPSEEK_MESSAGES : LOCAL_DEFAULT);
        setModel(value === 'deepseek-official' ? 'deepseek-flash' : 'local');
        resetResult();
      }}>
        <SelectTrigger aria-label="Model provider"><SelectValue>{provider === 'deepseek-official' ? 'DeepSeek official' : 'OpenAI-compatible'}</SelectValue></SelectTrigger>
        <SelectPopup alignItemWithTrigger={false}>
          <SelectItem value="openai-compatible">OpenAI-compatible</SelectItem>
          <SelectItem value="deepseek-official">DeepSeek official</SelectItem>
        </SelectPopup>
      </Select>
    </label>
    <label className="block space-y-1 text-sm">Server address
      <Input value={baseUrl} disabled={fieldsDisabled || provider === 'deepseek-official'} onChange={event => { setBaseUrl(event.target.value); setApiKey(''); resetResult(); }} autoComplete="url" spellCheck={false} />
    </label>
    <label className="block space-y-1 text-sm">Model name
      <Input value={model} disabled={fieldsDisabled} onChange={event => { setModel(event.target.value); resetResult(); }} spellCheck={false} />
    </label>
    <label className="block space-y-1 text-sm">API key <span className="text-muted-foreground">{provider === 'deepseek-official' ? '(stored separately for DeepSeek)' : '(optional for local servers; re-enter after changing server)'}</span>
      <Input type="password" value={apiKey} disabled={fieldsDisabled} onChange={event => { setApiKey(event.target.value); resetResult(); }} autoComplete="new-password" />
    </label>
    <div className="flex flex-wrap gap-2">
      <Button type="button" disabled={fieldsDisabled || busy || !baseUrl.trim() || !model.trim()} onClick={() => void checkConnection()}>
        {operation === 'checking' ? 'Checking…' : 'Check and connect'}
      </Button>
      {operation === 'checking' ? <Button type="button" variant="outline" onClick={stopWaiting}>Stop waiting</Button> : null}
      {canSaveAnyway ? <Button type="button" variant="outline" disabled={fieldsDisabled || busy || (Boolean(apiKey.trim()) && settingsState !== 'ready')} onClick={() => void saveSettings()}>
        {operation === 'saving' ? 'Saving…' : 'Save settings anyway'}
      </Button>
        : null}
    </div>
    {result ? <div role={result.ok ? 'status' : 'alert'} className="space-y-1 text-sm">
      <p>{result.ok ? `Server responded in ${result.latencyMs} ms${result.toolCalls ? ' and accepts tool declarations' : ''}.` : 'Connection test failed.'}</p>
      {result.modelListed === true ? <p>{provider === 'deepseek-official' ? `DeepSeek accepted “${model}” in the Messages check.` : `The server lists “${model}”.`}</p> : null}
      {result.ok && result.modelListed !== true ? <p>The server list did not confirm “{model}”.</p> : null}
      {result.error ? <p className="break-words text-muted-foreground">{result.error.code} · {result.error.message}</p> : null}
    </div> : null}
    {status ? <p role="status" className="break-words text-sm text-muted-foreground">{status}</p> : null}
  </section>;
}
