import { invoke, isTauri } from '@tauri-apps/api/core';
import { toastManager } from '~/components/ui/toast';

export function isMacDesktop() {
  return isTauri() && navigator.platform.startsWith('Mac');
}

export function openExternalLink(target: string) {
  return invoke<void>('open_link', { kind: 'url', target, sessionId: '' });
}

// WKWebView has no default popup window in Atelier. Route only real user clicks
// from the main document to the system browser.
export function installMacExternalLinks() {
  if (!isMacDesktop()) return;
  const open = (event: MouseEvent) => {
    if (!event.isTrusted || event.defaultPrevented || event.button > 1) return;
    const link = event.target instanceof Element
      ? event.target.closest<HTMLAnchorElement>('a[href][target="_blank"]')
      : null;
    if (!link || link.hasAttribute('download') || !/^https?:$/.test(link.protocol)) return;
    event.preventDefault();
    void openExternalLink(link.href).catch(() => {
      toastManager.add({ type: 'error', title: 'Could not open link' });
    });
  };
  document.addEventListener('click', open);
  document.addEventListener('auxclick', open);
}
