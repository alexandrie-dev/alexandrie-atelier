import { HohHost } from '../../src/hoh-host/host';
import { FakeEngine } from './fake-engine.mjs';

declare global {
  interface Window {
    __storageHost?: HohHost;
    __setStorageQuotaFailure?: (fail: boolean) => void;
    __createStorageHost?: () => void;
    __mutateProject?: (mutation: Record<string, unknown>) => Promise<unknown>;
  }
}

let failWrites = false;
const storage = {
  getItem: (key: string) => window.localStorage.getItem(key),
  removeItem: (key: string) => window.localStorage.removeItem(key),
  setItem: (key: string, value: string) => {
    if (failWrites) throw new DOMException('Synthetic quota exceeded', 'QuotaExceededError');
    window.localStorage.setItem(key, value);
  },
};

window.addEventListener('hoh-host.storage-warning', (event) => {
  const message = (event as CustomEvent<{ message?: string }>).detail?.message;
  const warning = document.querySelector<HTMLElement>('#storage-warning')!;
  if (message) {
    warning.textContent = message;
    warning.hidden = false;
    document.querySelector<HTMLButtonElement>('#retry-save')!.hidden = false;
  }
});

window.__setStorageQuotaFailure = (fail) => { failWrites = fail; };
window.__createStorageHost = () => {
  window.__storageHost?.stop();
  const host = new HohHost({ engine: new FakeEngine(), storage, throttleMs: 0 });
  window.__storageHost = host;
  window.__mutateProject = (mutation) => host.handlers().unary['projects.mutate'](mutation);
  document.querySelector<HTMLButtonElement>('#retry-save')!.onclick = () => {
    if (host.home.retrySave()) {
      document.querySelector<HTMLElement>('#storage-warning')!.hidden = true;
      document.querySelector<HTMLButtonElement>('#retry-save')!.hidden = true;
      document.querySelector<HTMLElement>('#fixture-result')!.textContent = 'Window data saved.';
    }
  };
};

window.__createStorageHost();
