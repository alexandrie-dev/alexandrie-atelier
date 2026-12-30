import { useSyncExternalStore } from 'react';
import type { HohEngine } from '../../hoh-host/engine';
import type { WhisperDictationFailure, WhisperDictationParams, WhisperDictationResult } from '../../protocol';

const METHOD = 'hoh/voice/whisper';

type WhisperSettingsState = {
  serverUrl: string | null | undefined;
  status: 'loading' | 'ready' | 'unavailable' | 'error';
  error?: WhisperDictationFailure;
};

// undefined means the plugin has not answered yet, null means no saved address.
let state: WhisperSettingsState = { serverUrl: undefined, status: 'loading' };
let change = 0;
let engine: Pick<HohEngine, 'request' | 'subscribeStatus'>;
const listeners = new Set<() => void>();

function publish(next: WhisperSettingsState) {
  if (state.serverUrl === next.serverUrl && state.status === next.status && state.error?.code === next.error?.code) return;
  state = next;
  listeners.forEach(listener => listener());
}

export function installWhisperClient(host: typeof engine) {
  engine = host;
  async function refreshWhisperSettings() {
    const request = ++change;
    publish({ ...state, status: 'loading', error: undefined });
    try {
      const result: WhisperDictationResult = await host.request(METHOD, { action: 'getSettings' });
      if (request !== change) return;
      if (result?.kind === 'settings') publish({ serverUrl: result.serverUrl ?? null, status: 'ready' });
      else if (result?.kind === 'error') publish({ serverUrl: undefined, status: 'error', error: result.failure });
      else publish({ serverUrl: undefined, status: 'error' });
    } catch (error) {
      if (request !== change) return;
      if (typeof error === 'object' && error !== null && 'code' in error && error.code === 'unavailable') {
        publish({ serverUrl: undefined, status: 'unavailable' });
      } else {
        publish({ serverUrl: undefined, status: 'error' });
      }
    }
  }
  refresh = refreshWhisperSettings;
  // Subscribe before probing so a slow engine startup also refreshes the setting.
  if (host.subscribeStatus) {
    void host.subscribeStatus(status => {
      if (status.state === 'ready') void refreshWhisperSettings();
      else publish({ ...state, status: 'loading', error: undefined });
    }).then(refreshWhisperSettings, refreshWhisperSettings);
  } else {
    void refreshWhisperSettings();
  }
}

let refresh: (() => Promise<void>) | undefined;

export function retryWhisperSettings() {
  return refresh?.() ?? Promise.resolve();
}

// A shortcut can open the desktop panel before the initial engine handshake.
// Join the in-flight refresh, including any superseding ready event.
export function waitForWhisperSettings(signal: AbortSignal): Promise<void> {
  const ready = () => state.status === 'ready' && !!state.serverUrl;
  if (ready() || signal.aborted) return Promise.resolve();
  return new Promise(resolve => {
    const finish = () => {
      if (!signal.aborted && !ready()) return;
      signal.removeEventListener('abort', finish);
      listeners.delete(finish);
      resolve();
    };
    signal.addEventListener('abort', finish, { once: true });
    listeners.add(finish);
  });
}

export function useWhisperSettings() {
  return useSyncExternalStore(
    listener => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    getWhisperSettingsSnapshot,
  );
}

export function getWhisperSettingsSnapshot() {
  return state;
}

export function useWhisperServer() {
  return useSyncExternalStore(
    listener => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => state.serverUrl,
  );
}

async function request(params: WhisperDictationParams): Promise<WhisperDictationResult> {
  const result: WhisperDictationResult = await engine.request(METHOD, params);
  return result;
}

export async function saveWhisperServer(url: string) {
  const result = await request({ action: 'setSettings', serverUrl: url });
  if (result.kind === 'settings') {
    change++;
    publish({ serverUrl: result.serverUrl ?? null, status: 'ready' });
  } else if (result.kind === 'error') {
    publish({ serverUrl: undefined, status: 'error', error: result.failure });
  }
  return result;
}

export function transcribeWhisperRecording(url: string, wavBase64: string) {
  return request({ action: 'transcribe', serverUrl: url, wavBase64 });
}

export function checkWhisperServer(url: string) {
  return request({ action: 'checkServer', serverUrl: url });
}

export function whisperFailureMessage(failure: WhisperDictationFailure, russian: boolean) {
  switch (failure.code) {
    case 'invalidAddress':
      return russian
        ? 'Укажите HTTP или HTTPS адрес без логина, пароля, параметров и фрагмента.'
        : 'Enter an HTTP or HTTPS address without credentials, a query or a fragment.';
    case 'saveFailed':
      return russian ? 'Не удалось сохранить адрес Whisper.' : 'Could not save the Whisper address.';
    case 'addressChanged':
      return russian ? 'Адрес Whisper изменился. Начните запись заново.' : 'The Whisper address changed. Start a new recording.';
    case 'invalidAudio':
      return russian ? 'Whisper не получил пригодную для распознавания запись.' : 'The recording could not be sent to Whisper.';
    case 'unreachable':
      return russian ? 'Whisper недоступен. Проверьте адрес и запущен ли сервер.' : 'Could not reach Whisper. Check the address and make sure the server is running.';
    case 'timeout':
      return russian ? 'Whisper не ответил вовремя.' : 'Whisper did not respond in time.';
    case 'serverRejected':
      return russian ? `Сервер Whisper ответил HTTP ${failure.status}.` : `Whisper returned HTTP ${failure.status}.`;
    case 'invalidResponse':
      return russian ? 'Whisper вернул некорректный ответ.' : 'Whisper returned an invalid response.';
  }
}
