// Страницы боковой панели: каталог «Plugins» и пользовательские рабочие экраны.
// Это не маршруты T3 (дерево маршрутов не трогаем): страница — слой поверх области справа от боковой панели (SidebarPages.tsx).
type BuiltinPage = 'plugins' | 'plugin-marketplace' | 'plugin-creator' | 'usage';
export type PageKey = BuiltinPage | `workspace:${string}`;
export const PAGE_TITLES: Readonly<Record<BuiltinPage, string>> = {
  plugins: 'Plugins', 'plugin-marketplace': 'Marketplace',
  'plugin-creator': 'Plugin Creator', usage: 'Usage',
};

export function workspacePage(id: string): PageKey { return `workspace:${id}`; }

export interface PageStore {
  current(): PageKey | null;
  open(page: PageKey): void;
  close(): void;
  preserveOnNavigationTo(path: string): void;
  onPathChanged(path: string): void;
  subscribe(listener: () => void): () => void;
}
export function createPageStore(): PageStore {
  let page: PageKey | null = null;
  let preservedPath: string | null = null;
  const listeners = new Set<() => void>();
  const set = (next: PageKey | null) => { if (next !== page) { page = next; for (const listener of listeners) listener(); } };
  return {
    current: () => page,
    open: (next) => set(next),
    close: () => { preservedPath = null; set(null); },
    preserveOnNavigationTo: (path) => { if (page !== null) preservedPath = path; },
    onPathChanged: (path) => {
      const keepPage = path === preservedPath;
      preservedPath = null;
      if (!keepPage) set(null);
    },
    subscribe: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  };
}
export const pages = createPageStore();
