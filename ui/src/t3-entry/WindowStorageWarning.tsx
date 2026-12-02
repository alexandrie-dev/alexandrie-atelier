import { useEffect } from 'react';
import { STORAGE_WARNING_EVENT } from '../hoh-host/local-transfer';
import { toastManager } from '~/components/ui/toast';

type Home = { retrySave(): boolean };
const home = () => (globalThis as typeof globalThis & { __HOH_HOME__?: Home }).__HOH_HOME__;

export function WindowStorageWarning() {
  useEffect(() => {
    const show = (message: string) => toastManager.add({
      id: 'hoh-window-save-failed', type: 'error', title: 'Window data may not be saved', description: message, timeout: 0,
      data: { secondaryActionProps: { children: 'Retry saving', onClick: () => {
        if (home()?.retrySave()) toastManager.close('hoh-window-save-failed');
      } } },
    });
    const initial = (globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string }).__HOH_STORAGE_WARNING__;
    if (initial) show(initial);
    const failed = (event: Event) => {
      const message = (event as CustomEvent<{ message?: unknown }>).detail?.message;
      if (typeof message === 'string') show(message);
    };
    window.addEventListener(STORAGE_WARNING_EVENT, failed);
    return () => window.removeEventListener(STORAGE_WARNING_EVENT, failed);
  }, []);
  return null;
}
