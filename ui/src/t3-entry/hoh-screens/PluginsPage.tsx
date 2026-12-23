import { Tabs } from '@base-ui/react/tabs';
import { ArrowLeft, ArrowUpRight, AudioLines, ChevronRight, CircleAlert, Eye, GitBranch, PanelsTopLeft, Puzzle, Search, Store, Wrench } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode, type Ref } from 'react';
import type { PluginInventoryItem } from '../../hoh-host/plugin-inventory';
import { EntityLogo, entityText, pluginEntity } from './plugin-entities';
import { ExternalUiPluginRemove, ExternalUiPlugins, openInstalledUiPlugin } from './ExternalUiPlugins';
import { externalUiError, rollbackExternalUiPlugin, useExternalUiCatalog, useMarketplaceListings, type PagePlugin } from './external-ui-sdk';
import { PluginLogo, PluginLogoSettings } from './PluginLogo';
import { pages } from './pages';
import './plugins.css';

type Inventory = { list(sessionId?: string): Promise<PluginInventoryItem[]> };
declare global { interface Window { __HOH_PLUGINS__?: Inventory } }

const kinds = {
  panel: { label: 'Session panel', Icon: PanelsTopLeft },
  voice: { label: 'Voice', Icon: AudioLines },
  tool: { label: 'Tool', Icon: Wrench },
  observer: { label: 'Observer', Icon: Eye },
  extension: { label: 'Extension', Icon: Puzzle },
};

function pluginKind({ id, manifest }: PluginInventoryItem): keyof typeof kinds {
  if (manifest.panel) return 'panel';
  if (id === 'whisper-dictation') return 'voice';
  if (Array.isArray(manifest.permissions?.tools) && manifest.permissions.tools.length) return 'tool';
  if (Array.isArray(manifest.permissions?.observe) && manifest.permissions.observe.length) return 'observer';
  return 'extension';
}

function pluginStatus(status: string) {
  const label = status === 'mounted' ? 'Active' : status.replaceAll('-', ' ');
  return <span className="hoh-plugin-status" data-status={status}>{label}</span>;
}

function pluginIdentity(plugin: PluginInventoryItem) {
  const { name, description } = plugin.manifest;
  const displayName = typeof name === 'string' ? name : plugin.id;
  const kind = pluginKind(plugin);
  const { Icon } = kinds[kind];
  const entity = pluginEntity(displayName, plugin.id);
  return {
    kind,
    displayName,
    title: entityText(displayName, entity),
    description: typeof description === 'string' ? description : undefined,
    artwork: (
      <span className="hoh-plugin-artwork" aria-hidden="true">
        <PluginLogo logoKey={`builtin:${plugin.id}`} logo={plugin.manifest.logo}>
          {entity ? <EntityLogo entity={entity} /> : <Icon />}
        </PluginLogo>
      </span>
    ),
  };
}

function PluginPermissions({ manifest }: { manifest: PluginInventoryItem['manifest'] }) {
  const permissions = [
    { label: 'Observed events', values: manifest.permissions?.observe },
    { label: 'Tools', values: manifest.permissions?.tools },
    { label: 'Journal records', values: manifest.permissions?.journal },
    { label: 'Network', values: manifest.permissions?.network },
  ].flatMap(({ label, values }) => {
    const entries = Array.isArray(values) ? [...new Set(values.filter(value => typeof value === 'string'))] : [];
    return entries.length ? [{ label, entries }] : [];
  });

  return (
    <section className="hoh-plugin-section">
      <h2>Permissions</h2>
      {permissions.length ? (
        <dl className="hoh-plugin-data">
          {permissions.map(({ label, entries }) => (
            <div key={label}>
              <dt>{label}</dt>
              <dd className="hoh-plugin-permissions">
                {entries.map(value => <code key={value}>{entityText(value)}</code>)}
              </dd>
            </div>
          ))}
        </dl>
      ) : <p>No permissions declared.</p>}
    </section>
  );
}

function PluginSessionData({ plugin, session }: { plugin: PluginInventoryItem; session?: string }) {
  const panel = plugin.manifest.panel;
  const fields = Array.isArray(panel?.fields)
    ? panel.fields.filter(field => typeof field?.key === 'string')
    : [];
  return (
    <section className="hoh-plugin-section">
      <h2>{entityText(panel?.title ?? 'Session data')}</h2>
      {!session ? <p>Select a conversation to see its data.</p> : !plugin.data ? (
        <p>{entityText(plugin.diagnostic ?? 'No finished turns yet.')}</p>
      ) : (
        <dl className="hoh-plugin-data">
          {fields.map(field => (
            <div key={field.key}>
              <dt>{entityText(field.label)}</dt>
              <dd>{entityText(String(plugin.data?.[field.key] ?? '—'))}</dd>
            </div>
          ))}
        </dl>
      )}
    </section>
  );
}

interface PluginDetailProps {
  plugin: PluginInventoryItem;
  session?: string;
  backRef: Ref<HTMLButtonElement>;
  onBack(): void;
}

function repositoryUrl(value: unknown): URL | null {
  if (typeof value !== 'string' || !/^https:\/\//i.test(value)) return null;
  try {
    const url = new URL(value);
    if (!url.hostname || url.hostname.startsWith('-') || url.username || url.password ||
        new TextEncoder().encode(url.href).byteLength > 2048) return null;
    return url;
  } catch {
    return null;
  }
}

function PluginDetail({ plugin, session, backRef, onBack }: PluginDetailProps) {
  const { kind, displayName, title, description, artwork } = pluginIdentity(plugin);
  const repository = repositoryUrl(plugin.manifest.repository);
  const github = repository?.hostname === 'github.com';
  return (
    <article className="hoh-plugin-detail" data-plugin-detail={plugin.id} data-kind={kind}>
      <header className="hoh-plugins__top">
        <button ref={backRef} className="hoh-plugin-back" type="button"
          onClick={onBack}>
          <ArrowLeft aria-hidden="true" /> All plugins
        </button>
        <div className="hoh-plugin-detail__hero">
          {artwork}
          <div className="hoh-plugin-detail__identity">
            <h1 className="hoh-plugins__title">{title}</h1>
            {description ? <p>{entityText(description)}</p> : null}
            <div className="hoh-plugin-detail__meta">
              {pluginStatus(plugin.status)}
              <span className="hoh-plugin-detail__kind">{kinds[kind].label}</span>
              <PluginLogoSettings logoKey={`builtin:${plugin.id}`} name={displayName} />
              {repository ? (
                <a className="hoh-plugin-source" href={repository.href} target="_blank" rel="noopener noreferrer">
                  {github ? <EntityLogo entity="github" /> : <GitBranch aria-hidden="true" />}
                  {github ? 'View on GitHub' : 'Source repository'}
                  <ArrowUpRight aria-hidden="true" />
                </a>
              ) : null}
            </div>
          </div>
        </div>
      </header>
      {plugin.diagnostic ? (
        <p className="hoh-plugin-diagnostic" role="status">
          <CircleAlert aria-hidden="true" /> <span>{entityText(plugin.diagnostic)}</span>
        </p>
      ) : null}
      <Tabs.Root defaultValue="overview" className="hoh-plugin-detail__tabs">
        <Tabs.List className="hoh-plugin-tabs" aria-label="Plugin details" activateOnFocus>
          <Tabs.Tab value="overview">Overview</Tabs.Tab>
          {plugin.manifest.panel ? <Tabs.Tab value="session">Session data</Tabs.Tab> : null}
        </Tabs.List>
        <div className="hoh-plugin-detail__body">
          <div className="hoh-plugin-detail__content">
            <Tabs.Panel value="overview"><PluginPermissions manifest={plugin.manifest} /></Tabs.Panel>
            {plugin.manifest.panel ? <Tabs.Panel value="session">
              <PluginSessionData plugin={plugin} session={session} />
            </Tabs.Panel> : null}
          </div>
          <aside className="hoh-plugin-info" aria-label="Plugin information">
            <h2>Plugin information</h2>
            <dl className="hoh-plugin-data">
              <div><dt>Identifier</dt><dd><code>{plugin.id}</code></dd></div>
              <div><dt>Version</dt><dd>{plugin.manifest.version ?? 'Unknown'}</dd></div>
              <div><dt>Language</dt><dd>{entityText('Rust')}</dd></div>
            </dl>
          </aside>
        </div>
      </Tabs.Root>
    </article>
  );
}

function InstalledPluginDetail({ plugin, title, description, artwork, backRef, onBack, canRollback, memoryProvider, session }: {
  plugin: PagePlugin;
  title: string;
  description?: string;
  artwork: ReactNode;
  canRollback: boolean;
  memoryProvider?: PluginInventoryItem;
  session?: string;
  backRef: Ref<HTMLButtonElement>;
  onBack(): void;
}) {
  const [opening, setOpening] = useState(false);
  const [restoring, setRestoring] = useState(false);
  const [error, setError] = useState('');
  const open = async () => {
    setOpening(true);
    setError('');
    try {
      await openInstalledUiPlugin(plugin);
    } catch (failure) {
      setError(externalUiError(failure, 'The plugin page could not be opened.'));
    } finally {
      setOpening(false);
    }
  };
  return (
    <article className="hoh-plugin-detail" data-plugin-detail={plugin.id} data-kind="extension">
      <header className="hoh-plugins__top">
        <button ref={backRef} className="hoh-plugin-back" type="button" onClick={onBack}>
          <ArrowLeft aria-hidden="true" /> All plugins
        </button>
        <div className="hoh-plugin-detail__hero">
          {artwork}
          <div className="hoh-plugin-detail__identity">
            <h1 className="hoh-plugins__title">{title}</h1>
            {description ? <p>{description}</p> : null}
            <div className="hoh-plugin-detail__meta">
              <span className="hoh-plugin-version">v{plugin.version}</span>
              {memoryProvider ? pluginStatus(memoryProvider.status) : null}
              {plugin.homeReviewCarousel ? <span className="hoh-plugin-detail__kind">Shown on Home</span>
                : plugin.chatPanel ? <span className="hoh-plugin-detail__kind">Open from Workspaces</span>
                : <button className="hoh-plugin-source" type="button" disabled={opening || restoring} onClick={() => void open()}>
                  {opening ? 'Opening…' : 'Open'} <ArrowUpRight aria-hidden="true" />
                </button>}
              <PluginLogoSettings logoKey={`package:${plugin.id}`} name={title} />
              {canRollback ? <button className="hoh-plugin-source" type="button" disabled={opening || restoring}
                onClick={() => {
                  setRestoring(true);
                  setError('');
                  void rollbackExternalUiPlugin(plugin)
                    .catch(failure => setError(externalUiError(failure, 'The previous plugin version could not be restored.')))
                    .finally(() => setRestoring(false));
                }}>{restoring ? 'Restoring…' : 'Restore previous version'}</button> : null}
              <ExternalUiPluginRemove plugin={plugin} disabled={restoring} />
            </div>
          </div>
        </div>
      </header>
      {error ? <p className="hoh-plugin-diagnostic" role="alert">{error}</p> : null}
      {plugin.permissions?.length ? <section className="hoh-plugin-section" aria-label="Requested permissions">
        <h2>Permissions</h2>
        <ul>{plugin.permissions.map(permission => <li key={permission}>{permission}</li>)}</ul>
      </section> : null}
      {memoryProvider ? <PluginSessionData plugin={memoryProvider} session={session} /> : null}
    </article>
  );
}

export function PluginsPage({ inventory, session }: { inventory?: Inventory; session?: string } = {}) {
  const { desktop, catalog } = useExternalUiCatalog();
  const { listings, status: marketplaceStatus } = useMarketplaceListings(desktop && catalog !== null);
  const [plugins, setPlugins] = useState<PluginInventoryItem[] | null>(null);
  const [error, setError] = useState('');
  const [inventoryAttempt, setInventoryAttempt] = useState(0);
  const [query, setQuery] = useState('');
  const [selection, setSelection] = useState<{ key: string; open: boolean } | null>(null);
  const back = useRef<HTMLButtonElement>(null);
  const returningCard = useRef<HTMLButtonElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const pageTitle = useRef<HTMLHeadingElement>(null);

  useEffect(() => { pageTitle.current?.focus({ preventScroll: true }); }, []);

  useEffect(() => {
    let stopped = false;
    let refreshing = false;
    const source = inventory ?? window.__HOH_PLUGINS__;
    if (!source) {
      setPlugins(null);
      setError('Built-in plugin inventory is unavailable. Retry when the engine connection is ready.');
      return;
    }

    const refresh = async () => {
      if (refreshing) return;
      refreshing = true;
      try {
        const result = await source.list(session);
        if (!stopped) {
          setPlugins(result);
          setError('');
        }
      } catch {
        if (!stopped) setError('Could not load the built-in plugin inventory. Retry to diagnose installed built-in plugins.');
      } finally {
        refreshing = false;
      }
    };
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5000);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
  }, [inventory, session, inventoryAttempt]);

  const packages = catalog?.packages ?? [];
  const packageCards = packages.flatMap(plugin => {
    const digest = plugin.manifestDigest ?? plugin.digest;
    const listing = listings.find(item => item.id === plugin.id &&
      (item.digest === digest || item.previousDigests?.includes(digest)));
    const activeProvider = plugins?.find(item => item.id === plugin.id &&
      item.manifest.runtime === 'external-memory-provider');
    const memoryProvider = activeProvider && !activeProvider.manifest.managed &&
      activeProvider.manifest.version === plugin.version ? activeProvider : undefined;
    if (!listing && !activeProvider) return [];
    const name = listing?.name ?? activeProvider?.manifest.name ?? plugin.name ?? plugin.id;
    const title = activeProvider && !memoryProvider ? `${name} setup page` : name;
    return [{
      source: 'package' as const,
      official: !!listing,
      key: `package:${plugin.id}`,
      plugin,
      kind: 'extension' as const,
      title,
      description: listing?.description ?? activeProvider?.manifest.description,
      memoryProvider,
      artwork: (
        <span className="hoh-plugin-artwork" aria-hidden="true">
          <PluginLogo logoKey={`package:${plugin.id}`} logo={plugin.logo}><Puzzle /></PluginLogo>
        </span>
      ),
      name,
      version: plugin.version,
      status: 'installed',
    }];
  });
  const packageCardIds = new Set(packageCards.map(({ plugin }) => plugin.id));
  const externalPackages = packages.filter(plugin => !packageCardIds.has(plugin.id));
  const pairedProviders = new Set(packageCards.map(({ memoryProvider }) => memoryProvider));
  const installed = [
    ...(plugins ?? []).filter(plugin => !pairedProviders.has(plugin)).map(plugin => ({
      source: 'builtin' as const,
      official: false,
      key: `builtin:${plugin.id}`,
      plugin,
      ...pluginIdentity(plugin),
      name: plugin.manifest.name,
      version: plugin.manifest.version,
      status: plugin.status,
    })),
    ...packageCards,
  ];
  const selected = selection?.open ? installed.find(item => item.key === selection.key) : undefined;
  const detailOpen = !!selected;
  useEffect(() => {
    if (detailOpen) back.current?.focus();
    else if (selection) (returningCard.current ?? search.current)?.focus();
  }, [detailOpen, selection]);

  const filter = query.trim().toLowerCase();
  const visible = installed.filter(({ plugin, name, description }) => [plugin.id, name, description]
    .some(value => typeof value === 'string' && value.toLowerCase().includes(filter)));
  const visibleExternalCount = externalPackages.filter(plugin =>
    [plugin.id, plugin.name, plugin.version].some(value => typeof value === 'string' && value.toLowerCase().includes(filter))).length;
  const installedCount = new Set([...installed.map(({ plugin }) => plugin.id), ...externalPackages.map(plugin => plugin.id)]).size;
  const backToList = () => { if (selected) setSelection({ key: selected.key, open: false }); };

  return (
    <main className="hoh-plugins">
      {error ? <p className="hoh-plugin-diagnostic" role="alert">{error}{' '}
        <button type="button" onClick={() => { setError(''); setInventoryAttempt(attempt => attempt + 1); }}>Retry inventory</button>
      </p> : null}
      {selected?.source === 'package' ? (
        <InstalledPluginDetail {...selected} session={session} backRef={back} onBack={backToList}
          canRollback={catalog?.rollbackAvailable?.includes(selected.plugin.id) ?? false} />
      ) : selected ? (
        <PluginDetail plugin={selected.plugin} session={session} backRef={back} onBack={backToList} />
      ) : (
        <>
          <header className="hoh-plugins__top hoh-plugins__catalog-header">
            <div>
              <h1 ref={pageTitle} className="hoh-plugins__title" tabIndex={-1}>Plugins</h1>
              {plugins || installedCount ? <p>{installedCount} installed</p> : null}
            </div>
            <div className="hoh-plugins__catalog-actions">
              {installedCount ? (
                <label className="hoh-plugins__search">
                  <Search aria-hidden="true" />
                  <input ref={search} type="search" aria-label="Search installed plugins"
                    placeholder="Search plugins" value={query} onChange={event => setQuery(event.target.value)} />
                </label>
              ) : null}
              {desktop ? <button className="hoh-plugins__marketplace" type="button"
                onClick={() => pages.open('plugin-marketplace')}>
                <Store aria-hidden="true" /> Marketplace
              </button> : null}
            </div>
          </header>
          {!plugins && !error ? <p role="status">Loading plugins…</p> : null}
          {plugins || installedCount ? (
            <section className="hoh-plugin-board" aria-label="Installed plugins">
              {visible.length ? (
                <div className="hoh-plugin-grid" data-plugin-list>
                  {visible.map(({ plugin, source, official, key, kind, title, description, artwork, version, status }) => {
                    const { label, Icon } = kinds[kind];
                    return (
                      <article key={key} className="hoh-plugin-tile" data-kind={kind}>
                        <span className="hoh-plugin-category"><Icon aria-hidden="true" />{official ? 'Official' : label}</span>
                        <button type="button" className="hoh-plugin-card" data-plugin-id={plugin.id}
                          ref={key === selection?.key ? returningCard : undefined}
                          onClick={() => setSelection({ key, open: true })}>
                          <span className="hoh-plugin-card__header">
                            {artwork}
                            <strong>{title}</strong>
                            <ChevronRight className="hoh-plugin-card__arrow" aria-hidden="true" />
                          </span>
                          {description ? <span className="hoh-plugin-card__summary">
                            <span>{entityText(description)}</span>
                          </span> : null}
                          <span className="hoh-plugin-card__footer">
                            {version ? <span className="hoh-plugin-version">v{version}</span> : null}
                            {source === 'builtin' ? <span className="hoh-plugin-card__language">
                              {plugin.manifest.runtime === 'external-memory-provider' ? 'Service' : entityText('Rust')}
                            </span> : null}
                            {pluginStatus(status)}
                          </span>
                        </button>
                      </article>
                    );
                  })}
                </div>
              ) : visibleExternalCount === 0 ? (
                <div className="hoh-plugins-empty" data-plugin-empty={installedCount === 0 ? '' : undefined}>
                  <Puzzle aria-hidden="true" />
                  <h2>{installedCount ? 'No matching plugins' : 'No plugins installed'}</h2>
                  {installedCount ? <button type="button" onClick={() => {
                    setQuery('');
                    search.current?.focus();
                  }}>Clear search</button> : null}
                </div>
              ) : null}
            </section>
          ) : null}
          <ExternalUiPlugins excludedPackages={packageCardIds} query={filter}
            releases={marketplaceStatus === 'ready' ? listings : null} />
        </>
      )}
    </main>
  );
}
