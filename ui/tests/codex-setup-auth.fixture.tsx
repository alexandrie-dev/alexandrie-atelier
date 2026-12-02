import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { claimCodexAuthOpen, codexAuthRetryState } from '../src/t3-entry/codex-setup-auth';

declare global {
  interface Window {
    __authFixture: { opened: string[]; selectedModel: string; discoveryRetries: number };
  }
}

const openedFlows = new Set<string>();
const callback = 'http://127.0.0.1:4173/authorize?flow=fixture-1';

function AuthFixture() {
  const [flow, setFlow] = useState<{ phase: string; flowId: string; expiresAt?: string } | null>(null);
  const [selection, setSelection] = useState('gpt-stub');
  const [retries, setRetries] = useState(0);
  const [message, setMessage] = useState('');

  const openSignIn = () => {
    if (!claimCodexAuthOpen(openedFlows, flow?.flowId ?? callback)) {
      setMessage('Вход уже ожидается в браузере.');
      return;
    }
    window.__authFixture.opened.push(callback);
    window.open(callback, '_blank');
  };

  const retryState = codexAuthRetryState(flow, Date.now());
  const canRetry = !flow || retryState !== null;
  const kimiStale = "Could not refresh Kimi Code's model catalog. The last known choices are shown as stale; retry the provider check or choose Kimi Code default before starting a session.";
  const claudeSkillsError = "Claude Code's skill list could not be loaded. Slash commands are still available. Retry the workspace check to refresh skills.";

  return (
    <section aria-label="Настройки входа Codex">
      <h1>Настройки · Провайдеры</h1>
      <p>Codex · Управляется Atelier</p>
      <p>Вход в Codex</p>
      {canRetry ? (
        <button onClick={() => {
          setMessage('');
          setFlow({ phase: 'waiting', flowId: `fixture-${Date.now()}` });
        }}>Начать вход</button>
      ) : <button onClick={openSignIn}>Открыть страницу входа</button>}
      <button onClick={() => {
        setRetries((count) => {
          window.__authFixture.discoveryRetries = count + 1;
          return count + 1;
        });
        // A status retry is not a model preference edit.
        setSelection((selected) => selected);
      }}>Повторить проверку</button>
      <button onClick={() => setFlow({ phase: 'waiting', flowId: 'expired', expiresAt: '2020-01-01T00:00:00Z' })}>Срок действия истёк</button>
      <button onClick={() => setFlow({ phase: 'cancelled', flowId: 'cancelled' })}>Отменить вход</button>
      <label>Модель<select value={selection} onChange={(event) => {
        window.__authFixture.selectedModel = event.target.value;
        setSelection(event.target.value);
      }}>
        <option value="gpt-stub">GPT Stub</option><option value="gpt-next">GPT Next</option>
      </select></label>
      {retryState === 'expired' ? <p>Срок входа истёк. Повторите вход.</p> : null}
      {retryState === 'cancelled' ? <p>Вход отменён. Повторите вход.</p> : null}
      <section aria-label="Проверка провайдеров">
        <h2>Sign in to Kimi Code</h2>
        <p>Run kimi login in a terminal, then check the provider status here.</p>
        <code>kimi login</code>
        <button type="button" onClick={() => setRetries((count) => count + 1)}>Retry check</button>
        <h2>Kimi Code</h2>
        <p role="status">{kimiStale}</p>
        <h2>Claude Code</h2>
        <p role="status">{claudeSkillsError}</p>
        <p>Команда /review остаётся доступной.</p>
      </section>
      <section aria-label="Перед отправкой">
        <h2>Доступ</h2>
        <p role="status">Выберите Full access в композере, чтобы использовать Kimi Code.</p>
        <p role="status">Выберите Full access в композере, чтобы использовать Pi Agent.</p>
      </section>
      {message ? <p role="status">{message}</p> : null}
      <output>{`Повторных проверок: ${retries}`}</output>
    </section>
  );
}

window.__authFixture = { opened: [], selectedModel: 'gpt-stub', discoveryRetries: 0 };
createRoot(document.getElementById('root')!).render(<AuthFixture />);
