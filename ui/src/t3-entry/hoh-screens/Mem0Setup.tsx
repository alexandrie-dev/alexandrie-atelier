import { Channel, invoke } from '@tauri-apps/api/core';
import { Check, Download, Puzzle } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { externalUiError } from './external-ui-sdk';

type Plan = {
  version: string;
  platform: string;
  endpoint: string | null;
  credentialRef: string | null;
  steps: { title: string; commands: string[] }[];
};

type Progress = {
  step: number;
  command: string;
  receivedBytes?: number;
  totalBytes?: number;
};

export function Mem0Setup() {
  const [plan, setPlan] = useState<Plan>();
  const [endpoint, setEndpoint] = useState('');
  const [credentialRef, setCredentialRef] = useState('');
  const [error, setError] = useState('');
  const [progress, setProgress] = useState<Record<number, Progress>>({});
  const [active, setActive] = useState(-1);
  const [running, setRunning] = useState(false);
  const [done, setDone] = useState(false);
  const submitting = useRef(false);

  useEffect(() => {
    let current = true;
    void invoke<Plan>('memory_setup_plan').then(result => {
      if (!current) return;
      setPlan(result);
      setEndpoint(result.endpoint ?? '');
      setCredentialRef(result.credentialRef ?? '');
    }, failure => {
      if (current) setError(externalUiError(failure, 'Mem0 setup requires a supported Atelier desktop build.'));
    });
    return () => { current = false; };
  }, []);

  const install = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!plan || submitting.current || !endpoint.trim()) return;
    submitting.current = true;
    setError('');
    setDone(false);
    setRunning(true);
    setProgress({});
    setActive(-1);
    try {
      const onProgress = new Channel<Progress>(next => {
        setActive(next.step);
        setProgress(previous => ({ ...previous, [next.step]: next }));
      });
      await invoke('memory_setup', {
        connection: { endpoint, credentialRef: credentialRef.trim() || null },
        onProgress,
      });
      setDone(true);
    } catch (failure) {
      setError(externalUiError(failure, 'Could not set up Mem0.'));
    } finally {
      submitting.current = false;
      setRunning(false);
    }
  };

  return (
    <article className="hoh-marketplace-card hoh-mem0-setup" aria-labelledby="marketplace-mem0-setup">
      <div className="hoh-marketplace-card__body">
        <div className="hoh-marketplace-card__title">
          <h3 id="marketplace-mem0-setup"><Puzzle size={18} aria-hidden="true" /> Mem0 Memory</h3>
          {plan ? <span>v{plan.version} · {plan.platform}</span> : null}
        </div>
        <p>
          Connect a running Mem0 REST API to share personal and project memory across Codex,
          Claude Code, Pi, Kimi and Atelier Agent. Atelier installs and starts the connector.
        </p>
        {plan ? (
          <form onSubmit={install}>
            <label>
              Mem0 REST API URL
              <input type="url" required value={endpoint} disabled={running}
                placeholder="https://api.example.com" onChange={event => setEndpoint(event.target.value)} />
            </label>
            <label>
              Credential reference <span>(optional)</span>
              <input autoComplete="off" spellCheck={false} value={credentialRef} disabled={running}
                placeholder="MEM0_API_KEY" onChange={event => setCredentialRef(event.target.value)} />
            </label>
            <ol className="hoh-mem0-setup__steps" aria-label="Installation commands">
              {plan.steps.map((step, index) => {
                const state = done || index < active ? 'Done' : index > active ? 'Waiting'
                  : running ? 'Running' : error ? 'Failed' : 'Waiting';
                const current = progress[index];
                return (
                  <li key={step.title} data-state={state.toLowerCase()}
                    aria-current={running && index === active ? 'step' : undefined}>
                    <div className="hoh-mem0-setup__step-header">
                      <strong>{step.title}</strong><span>{state}</span>
                    </div>
                    {step.commands.map((command, commandIndex) => (
                      <code key={command}>
                        {index === 2 && commandIndex === 0 && current ? current.command : command}
                      </code>
                    ))}
                    {index === active && running && current?.totalBytes ? (
                      <progress aria-label="Release download progress" value={current.receivedBytes ?? 0}
                        max={current.totalBytes} />
                    ) : null}
                  </li>
                );
              })}
            </ol>
            <footer className="hoh-marketplace-card__actions">
              <button type="submit" className="hoh-marketplace-card__install" disabled={running || !endpoint.trim()}>
                <Download aria-hidden="true" /> {running ? 'Setting up…' : done ? 'Run setup again' : error ? 'Retry setup' : 'Set up Mem0'}
              </button>
              <span role="status">
                {done ? <><Check aria-hidden="true" /> Mem0 connector started</>
                  : running ? plan.steps[active]?.title ?? 'Preparing setup' : null}
              </span>
            </footer>
          </form>
        ) : null}
        {error ? <p className="hoh-marketplace-card__error" role="alert">{error}</p> : null}
      </div>
    </article>
  );
}
