// Модули, которые подставляет сборка входа T3 (src/t3-entry/vite.ts).
declare module 'virtual:hoh-host' {
  export const installHohHost: import('./host').InstallHohHost;
  export const tauriEngine: import('./host').TauriEngine;
  export function installLanClient(browser?: boolean): void;
}
// Только контракт запуска: основной tsc не импортирует дерево веб-клиента T3.
declare module 'virtual:t3-main' {
  export const startup: Promise<void>;
}
