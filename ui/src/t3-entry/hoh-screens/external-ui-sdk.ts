import { Channel, invoke } from '@tauri-apps/api/core';
import { useEffect, useSyncExternalStore } from 'react';
import type { HomeEntry } from '../../hoh-host/threads';
import { isHomeReviewEntry } from './home-review-queue';
import { createPanelQueueDelivery } from './panel-queue-delivery.mjs';

export interface PagePlugin {
  id: string;
  name: string;
  version: string;
  digest: string;
  logo?: string;
  manifestDigest?: string;
  permissions?: string[];
  chatPanel?: { title: string; sidebarLabel: string };
  homeReviewCarousel?: { title: string };
  workspaceLabel?: string;
  secretaryChat?: true;
}

interface Catalog {
  packages: PagePlugin[];
  rejected: { id: string; reason: string }[];
  prepared: PagePlugin | null;
  preparedError: string | null;
  rollbackAvailable?: string[];
}

export function externalUiError(error: unknown, fallback: string) {
  if (typeof error === 'string') return error;
  return error instanceof Error ? error.message : fallback;
}

let catalogState: { catalog: Catalog | null; error: string } = { catalog: null, error: '' };
const listeners = new Set<() => void>();
const readCatalog = () => catalogState;
function subscribeCatalog(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
let catalogRequest: Promise<void> | undefined;
function publishCatalog(catalog: Catalog) {
  catalogState = { catalog, error: '' };
  for (const listener of listeners) listener();
}

export function refreshExternalUiCatalog() {
  if (catalogRequest) return catalogRequest;
  const request: Promise<void> = invoke<Catalog>('list_external_ui_plugins')
    .then(catalog => {
      if (catalogRequest === request) publishCatalog(catalog);
    })
    .catch(error => {
      if (catalogRequest !== request) return;
      catalogState = { ...catalogState, error: externalUiError(error, 'The plugin catalog could not be loaded.') };
      for (const listener of listeners) listener();
    })
    .finally(() => {
      if (catalogRequest === request) catalogRequest = undefined;
    });
  catalogRequest = request;
  return request;
}

interface InstalledPlugin {
  package: PagePlugin;
  catalog: Catalog;
}

export interface ReplacementPreview {
  token: string;
  candidate: PagePlugin;
  installed: PagePlugin | null;
}

export async function previewExternalUiPlugin() {
  return invoke<ReplacementPreview | null>('preview_external_ui_plugin');
}

export async function confirmExternalUiReplacement(preview: ReplacementPreview, approvedPermissions: string[] = []) {
  const installed = await invoke<InstalledPlugin>('confirm_external_ui_replacement', {
    token: preview.token,
    installed: preview.installed,
    approvedPermissions,
  });
  return completeInstall(installed);
}

export async function rollbackExternalUiPlugin(current: PagePlugin) {
  const installed = await invoke<InstalledPlugin>('rollback_external_ui_plugin', { current });
  return completeInstall(installed);
}

export async function installExternalUiPlugin(prepared?: PagePlugin, replace?: PagePlugin, approvedPermissions: string[] = []) {
  const installed = await invoke<InstalledPlugin | null>(
    'install_external_ui_plugin',
    { prepared: prepared ?? null, replace: replace ?? null, approvedPermissions },
  );
  return installed ? completeInstall(installed) : null;
}

export interface MarketplaceRelease {
  id: string;
  repository: string;
  version: string;
  commit: string;
  digest: string;
  permissions: string[];
}

export interface MarketplaceListing extends MarketplaceRelease {
  name: string;
  description: string;
  previousDigests?: string[];
}

function expectedMarketplaceRelease(release: MarketplaceRelease) {
  return {
    id: release.id, repository: release.repository, version: release.version,
    commit: release.commit, digest: release.digest, permissions: release.permissions,
  };
}

export async function readMarketplaceCover(release: MarketplaceRelease) {
  const bytes = await invoke<ArrayBuffer | number[]>('read_marketplace_cover', { release: expectedMarketplaceRelease(release) });
  const image = bytes instanceof ArrayBuffer ? bytes : Uint8Array.from(bytes);
  return URL.createObjectURL(new Blob([image], { type: 'image/webp' }));
}

interface MarketplaceCatalog {
  listings: MarketplaceListing[];
  warnings: string[];
  status: 'initial' | 'checking' | 'ready' | 'error';
  error: string;
}

let marketplace: MarketplaceCatalog = { listings: [], warnings: [], status: 'initial', error: '' };
let marketplaceRequest: Promise<void> | undefined;
const marketplaceListeners = new Set<() => void>();
const readMarketplace = () => marketplace;
function subscribeMarketplace(listener: () => void) {
  marketplaceListeners.add(listener);
  return () => { marketplaceListeners.delete(listener); };
}
function publishMarketplace(state: MarketplaceCatalog) {
  marketplace = state;
  for (const listener of marketplaceListeners) listener();
}

export function refreshMarketplaceListings() {
  if (marketplaceRequest) return marketplaceRequest;
  marketplaceRequest = invoke<{ listings: MarketplaceListing[]; warnings: string[] }>('list_marketplace_plugins')
    .then(({ listings, warnings }) => publishMarketplace({ listings, warnings, status: 'ready', error: '' }))
    .catch(error => publishMarketplace({
      ...marketplace, status: 'error',
      error: externalUiError(error, 'Could not check the Marketplace on GitHub.'),
    }))
    .finally(() => { marketplaceRequest = undefined; });
  publishMarketplace({ ...marketplace, status: 'checking', error: '' });
  return marketplaceRequest;
}

export function useMarketplaceListings(enabled: boolean) {
  const state = useSyncExternalStore(subscribeMarketplace, readMarketplace, readMarketplace);
  useEffect(() => { if (enabled) void refreshMarketplaceListings(); }, [enabled]);
  return state;
}

export async function installMarketplacePlugin(
  release: MarketplaceRelease,
  installedDigest?: string,
  repairRejected = false,
  approvedPermissions: string[] = [],
) {
  const expectedRelease = expectedMarketplaceRelease(release);
  return completeInstall(await invoke<InstalledPlugin>('install_marketplace_plugin', {
    release: expectedRelease,
    installedDigest,
    repairRejected,
    approvedPermissions,
  }));
}

export const PLUGIN_CHANGED_SINCE_CATALOG =
  'The plugin changed since the catalog was read. Refresh the list before removing it.';

export async function removeExternalUiPlugin(plugin: PagePlugin) {
  // Ignore any older in-flight catalog read so it cannot put the removed entry back.
  catalogRequest = undefined;
  const catalog = await invoke<Catalog>('remove_external_ui_plugin', { package: plugin });
  publishCatalog(catalog);
  void refreshExternalUiCatalog();
}

export async function removeRejectedExternalUiPlugin(id: string) {
  catalogRequest = undefined;
  const catalog = await invoke<Catalog>('remove_rejected_external_ui_plugin', { id });
  publishCatalog(catalog);
  void refreshExternalUiCatalog();
}

function completeInstall({ package: plugin, catalog }: InstalledPlugin) {
  // Merge the confirmed install into the current view before re-reading the directory.
  const current = readCatalog().catalog;
  const visible = current ?? catalog;
  const packages = new Map(visible.packages.map(item => [item.id, item]));
  packages.set(plugin.id, plugin);
  catalogRequest = undefined;
  publishCatalog({
    ...visible,
    packages: [...packages.values()].sort((a, b) => a.id.localeCompare(b.id)),
    rollbackAvailable: catalog.rollbackAvailable,
    rejected: visible.rejected.filter(item => item.id !== plugin.id),
    prepared: visible.prepared?.id === plugin.id ? null : visible.prepared,
  });
  void refreshExternalUiCatalog();
  return plugin;
}

export function useExternalUiCatalog() {
  const desktop = Boolean(globalThis.window?.__TAURI_INTERNALS__ && !document.documentElement.dataset.atelierLan);
  const state = useSyncExternalStore(subscribeCatalog, readCatalog, readCatalog);
  useEffect(() => {
    if (desktop && !readCatalog().catalog && !readCatalog().error) void refreshExternalUiCatalog();
  }, [desktop]);
  return { desktop, ...state };
}

interface QueueHost {
  entries(): HomeEntry[];
  projectTitle(id: string): string;
  subscribe(listener: () => void): () => void;
}

type QueueState = 'question' | 'approval' | 'review';

export function reviewQueue(host: Pick<QueueHost, 'entries' | 'projectTitle'>) {
  return host.entries()
    .filter(isHomeReviewEntry)
    .sort((left, right) => left.startedAt - right.startedAt || left.id.localeCompare(right.id))
    .slice(0, 512)
    .map(entry => ({
      threadId: entry.id,
      title: Array.from(entry.title).slice(0, 240).join(''),
      project: Array.from(host.projectTitle(entry.projectId)).slice(0, 120).join(''),
      startedAt: entry.startedAt,
      state: (entry.request?.kind ?? 'review') satisfies QueueState,
    }));
}

type PanelEvent = { type: 'closed' } | { type: 'openChat'; threadId: string };

let nextPanelId = 0;
let activePanelId: number | undefined;
let disposeActivePanel: (() => void) | undefined;
let opening = false;

export async function openExternalUiPanel(item: PagePlugin, openChat: (id: string) => void) {
  if (opening) return;
  const host = (globalThis as { __HOH_HOME__?: QueueHost }).__HOH_HOME__;
  if (!host) throw new Error('The current profile is still loading.');
  opening = true;
  const panelId = ++nextPanelId;
  const channel = new Channel<PanelEvent>();
  let closed = false;
  channel.onmessage = (event) => {
    if (event.type === 'closed') {
      closed = true;
      if (activePanelId === panelId) {
        disposeActivePanel?.();
        disposeActivePanel = undefined;
        activePanelId = undefined;
      }
      return;
    }
    if (activePanelId === panelId && reviewQueue(host).some(item => item.threadId === event.threadId)) {
      openChat(event.threadId);
    }
  };

  try {
    await invoke('open_external_ui_plugin', { package: item, panelId, onEvent: channel });
    if (closed) return;
    disposeActivePanel?.();
    activePanelId = panelId;
    let unsubscribe = () => {};
    const delivery = createPanelQueueDelivery(
      (revision, queue) => invoke('update_external_ui_panel', { panelId, revision, queue }),
      error => {
        if (activePanelId === panelId) console.error('Could not update the external plugin queue', error);
      },
    );
    const publish = () => delivery.publish(reviewQueue(host));
    const dispose = () => {
      delivery.dispose();
      unsubscribe();
    };
    disposeActivePanel = dispose;
    unsubscribe = host.subscribe(publish);
    publish();
  } finally {
    opening = false;
  }
}
