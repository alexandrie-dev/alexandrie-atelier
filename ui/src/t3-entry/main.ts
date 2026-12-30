import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
// Install Atelier’s in-page transport before T3 starts its services and router.
import { installHohHost, installLanClient, tauriEngine } from 'virtual:hoh-host';
import pluginAuthoringGuide from '../../../docs/plugin-authoring-kit.md?raw';
import pluginAuthoringSkill from './skills/hoh-plugin-authoring/SKILL.md?raw';
import type { HohEngineLike } from './host';
import type { EngineStatus } from '../hoh-host/engine';
import { HIDDEN_SELECTORS } from './features';
import { createHohLocalSettings } from './local-settings';
import { startUpdateChecks } from './desktop-update';
import './brand.css';
import './appearance.css';
import './hoh-screens/sidebar.css';
import './grid/tokens.css';
import './grid/frame.css';
import './hoh-screens/atelier-design.css';
import './hoh-screens/studio-design.css';
import './hoh-screens/liquid-glass.css';
import './hoh-screens/studio-themes.css';
import './hoh-screens/wallpaper.css';
import { restoreWallpaper } from './hoh-screens/wallpaper';
import { installGridCheck } from './grid/check';
import { configureNativeProjectPicker } from './native-project-picker';
import { installMacExternalLinks } from './external-links';
import voiceSkill from '../../../plugins/voice-control/skills/atelier-voice-brief/SKILL.md?raw';
import { installVoiceControl } from './voice-control/runtime';
import { installWhisperClient } from './whisper/client';
import { publishApprovalTheme } from '../styles/approval-theme';
import './overlay-theme.css';

declare global {
  // Только снимки и проверки в браузере без Tauri (scripts/snapshot-t3.mjs): подделка движка.
  interface Window {
    __HOH_T3_TEST_ENGINE__?: HohEngineLike;
    __HOH_T3_TEST_REQUESTS__?: { method: string; payload: unknown }[];
    __TAURI_INTERNALS__?: unknown;
    __HOH_TRUST_ENGINE__?: HohEngineLike;
    __HOH_RESTART_ENGINE__?: () => Promise<void>;
    __HOH_ENGINE_STATUS__?: EngineStatus;
  }
}

async function installLocalHost() {
  const testEngine = !window.__TAURI_INTERNALS__ ? window.__HOH_T3_TEST_ENGINE__ : undefined;
  const engine = testEngine ?? tauriEngine();
  if (!testEngine && window.__TAURI_INTERNALS__) {
    void listen('hoh-desktop-closing', () => {
      if (document.getElementById('atelier-closing')) return;
      const notice = document.createElement('p');
      notice.id = 'atelier-closing';
      notice.setAttribute('role', 'status');
      notice.textContent = document.documentElement.lang === 'ru' ? 'Atelier завершает работу…' : 'Atelier is closing…';
      document.body.append(notice);
    }).catch(() => undefined);
    window.__HOH_RESTART_ENGINE__ = () => engine.request('app/restart-engine', {}).then(() => undefined);
    void engine.subscribeStatus?.(status => {
      window.__HOH_ENGINE_STATUS__ = status;
      window.dispatchEvent(new CustomEvent('hoh-engine-status', { detail: status }));
    }).catch(() => undefined);
  }
  const platform = await engine.environmentPlatform?.().catch(() => undefined);
  configureNativeProjectPicker(platform);
  installWhisperClient(engine);
  installHohHost({
    engine,
    platform,
    createLocalSettings: createHohLocalSettings,
    voiceBrief: voiceSkill.trim() + '\n\n',
    pluginAuthoringSkill,
    pluginAuthoringGuide,
    lanSharing: Boolean(window.__TAURI_INTERNALS__),
    ...(testEngine ? { onRequest: (method: string, payload: unknown) => window.__HOH_T3_TEST_REQUESTS__?.push({ method, payload }) } : {}),
  });
  installVoiceControl(engine);
  startUpdateChecks();
  installMacExternalLinks();
}

export async function installDesktopHost() {
  void restoreWallpaper();
  const address = window.__TAURI_INTERNALS__
    ? await invoke<string | null>('lan_client_address').catch(() => null)
    : null;
  if (!window.__TAURI_INTERNALS__ && location.protocol === 'https:' && document.documentElement.hasAttribute('data-atelier-browser')) {
    document.documentElement.dataset.atelierLan = location.hostname;
    installLanClient(true);
  } else if (address) {
    document.documentElement.dataset.atelierLan = address;
    installLanClient();
  } else {
    await installLocalHost();
  }
  // Элементы, которые T3 рисует без условия (features.ts, HIDDEN_SELECTORS), скрываются стилем входа.
  const hidden = document.createElement('style');
  hidden.textContent = HIDDEN_SELECTORS.map((selector) => `${selector} { display: none !important; }`).join('\n');
  // Шапка 40 px, как у настольного T3 на Linux/Windows: их окно задаёт полосе заголовка высоту 40 (TITLEBAR_HEIGHT), и класс
  // `.wco` берёт её через env(titlebar-area-height); у веб-клиента без этого класса — 52 px (index.css, :root).
  hidden.textContent += '\nhtml:root { --workspace-topbar-height: 40px; }';
  document.head.append(hidden);
  installGridCheck();
  publishApprovalTheme();
  if (import.meta.env.VITE_HOH_GRID_OVERLAY === '1') void import('./grid/overlay').then(({ installGridOverlay }) => installGridOverlay());
}
