import { ArrowLeft, ArrowUpRight, Check, ChevronDown, Download, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import {
  AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter,
  AlertDialogHeader, AlertDialogPopup, AlertDialogTitle,
} from '~/components/ui/alert-dialog';
import { Button } from '~/components/ui/button';
import { usePrimaryEnvironment } from '~/state/environments';
import {
  externalUiError, installMarketplacePlugin, readMarketplaceCover, refreshExternalUiCatalog, refreshMarketplaceListings,
  useExternalUiCatalog, useMarketplaceListings, type MarketplaceListing,
} from './external-ui-sdk';
import cabinetCover from './marketplace/cabinet.webp';
import carouselCover from './marketplace/carousel.webp';
import cabinetReadme from './marketplace/cabinet.md?raw';
import carouselReadme from './marketplace/carousel.md?raw';
import { pages } from './pages';
import { Mem0Setup } from './Mem0Setup';
import './plugin-marketplace.css';

const organization = 'https://github.com/alexandrie-dev';
const bundledCovers: Record<string, string> = { cabinet: cabinetCover, carousel: carouselCover };
const readmes: Record<string, string> = { cabinet: cabinetReadme, carousel: carouselReadme };

function MarketplaceCover({ plugin, enabled }: { plugin: MarketplaceListing; enabled: boolean }) {
  const [cover, setCover] = useState<{ plugin: MarketplaceListing; url: string } | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let url: string | undefined;
    void readMarketplaceCover(plugin.id).then(result => {
      if (active) {
        url = result;
        setCover({ plugin, url });
      } else {
        URL.revokeObjectURL(result);
      }
    }).catch(() => { /* Covers are optional. */ });
    return () => {
      active = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [plugin, enabled]);

  const remoteCover = enabled && cover?.plugin === plugin ? cover.url : undefined;
  const src = remoteCover ?? (Object.hasOwn(bundledCovers, plugin.id) ? bundledCovers[plugin.id] : undefined);
  return src ? <img className="hoh-marketplace-card__cover" src={src} alt=""
    onError={remoteCover ? () => setCover(current => current?.url === remoteCover ? null : current) : undefined} /> : null;
}

export function PluginMarketplace() {
  const { desktop, catalog, error: catalogError } = useExternalUiCatalog();
  const platform = usePrimaryEnvironment()?.serverConfig?.environment.platform.os;
  const supported = platform === 'linux' || (platform === undefined && catalog !== null);
  const { listings, status, warnings = [], error: marketplaceError } = useMarketplaceListings(desktop && supported);
  const [pending, setPending] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ id: string; message: string } | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [repairTarget, setRepairTarget] = useState<MarketplaceListing | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const installing = useRef(false);
  useEffect(() => { heading.current?.focus(); }, []);
  useEffect(() => {
    if (!repairTarget || status !== 'ready') return;
    const current = listings.find(item => item.id === repairTarget.id);
    if (!current || current.repository !== repairTarget.repository ||
        current.commit !== repairTarget.commit || current.digest !== repairTarget.digest ||
        current.version !== repairTarget.version || current.permissions.length !== repairTarget.permissions.length ||
        current.permissions.some((permission, index) => permission !== repairTarget.permissions[index])) {
      setRepairTarget(null);
    }
  }, [listings, status, repairTarget]);
  if (!desktop) return null;
  const canInstall = supported && status === 'ready' && catalog !== null && !catalogError;
  const checkForUpdates = () => Promise.all([refreshExternalUiCatalog(), refreshMarketplaceListings()]);

  const install = async (release: MarketplaceListing, installedDigest?: string, repairRejected = false) => {
    if (installing.current || !canInstall) return;
    installing.current = true;
    setPending(release.id);
    setFailure(null);
    try {
      await installMarketplacePlugin(release, installedDigest, repairRejected,
        repairRejected ? release.permissions : []);
      if (repairRejected) setRepairTarget(null);
    } catch (error) {
      setFailure({
        id: release.id,
        message: externalUiError(error, installedDigest
          ? 'The plugin could not be updated. Try again.'
          : 'The plugin could not be installed. Try again.'),
      });
      void checkForUpdates();
    } finally {
      installing.current = false;
      setPending(null);
    }
  };

  const retryCatalog = async () => {
    setRetrying(true);
    try { await checkForUpdates(); }
    finally { setRetrying(false); }
  };

  const permissionNames: Record<string, string> = {
    page: 'Page — adds a page to Workspace.',
    secretaryChat: 'Secretary chat — uses Atelier’s native chat.',
    storage: 'Storage — saves data in the current Atelier profile.',
    reportPreview: 'Report preview — opens reports inside Atelier.',
    homeReviewCarousel: 'Home carousel — adds the review queue to Home.',
    reviewQueue: 'Review queue — reads conversations waiting for review.',
    openQuickView: 'Quick View — opens the selected conversation.',
  };
  const permissionLabel = (permission: string) =>
    Object.hasOwn(permissionNames, permission) ? permissionNames[permission] : permission;

  return (
    <main className="hoh-plugins hoh-marketplace" aria-labelledby="hoh-marketplace-heading">
      <button className="hoh-plugin-back" type="button" onClick={() => pages.open('plugins')}>
        <ArrowLeft aria-hidden="true" /> Installed plugins
      </button>
      <header className="hoh-plugins__catalog-header">
        <h1 className="hoh-plugins__title" id="hoh-marketplace-heading" tabIndex={-1} ref={heading}>Marketplace</h1>
        <div className="hoh-plugins__catalog-actions">
          {supported ? <button className="hoh-plugins__marketplace" type="button"
            disabled={status === 'checking' || pending !== null} onClick={() => void checkForUpdates()}>
            <RefreshCw aria-hidden="true" /> {status === 'checking' ? 'Checking…' : 'Check for updates'}
          </button> : null}
          <a className="hoh-marketplace__source" href={organization} target="_blank" rel="noopener noreferrer">
            Official plugins <ArrowUpRight aria-hidden="true" />
          </a>
        </div>
      </header>
      <Mem0Setup />
      {platform && !supported ? <p className="hoh-marketplace__notice">Other Marketplace plugins are available in Atelier for Linux.</p> : null}
      {marketplaceError && supported ? <p className="hoh-marketplace__notice" role="alert">{marketplaceError}</p> : null}
      {supported ? warnings.map(warning => <p className="hoh-marketplace__notice" role="status" key={warning}>{warning}</p>) : null}
      {failure && !listings.some(plugin => plugin.id === failure.id) ? <p className="hoh-marketplace__notice" role="alert">{failure.message}</p> : null}
      {catalogError ? <div className="hoh-marketplace__catalog-error" role="alert">
        <p>{catalogError}</p>
        <button type="button" disabled={retrying} onClick={() => void retryCatalog()}>
          <RefreshCw aria-hidden="true" /> {retrying ? 'Retrying…' : 'Retry'}
        </button>
      </div> : null}
      {status === 'ready' && listings.length === 0 ? <p>No plugins are currently published.</p> : null}
      <div className="hoh-marketplace__grid" aria-busy={status === 'checking'}>
        {listings.filter(plugin => plugin.id !== 'mem0').map(plugin => {
          const readme = Object.hasOwn(readmes, plugin.id) ? readmes[plugin.id] : undefined;
          const installed = catalog?.packages.find(item => item.id === plugin.id);
          const rejected = catalog?.rejected.find(item => item.id === plugin.id);
          const installedDigest = installed?.manifestDigest ?? installed?.digest;
          const matches = installed?.version === plugin.version && installedDigest === plugin.digest;
          const occupied = !!installed || catalog?.rejected.some(item => item.id === plugin.id);
          const update = installed && !matches && installedDigest && plugin.previousDigests?.includes(installedDigest)
            ? installed : undefined;
          const currentPermissions = installed?.permissions;
          const changedPermissions = update && Array.isArray(currentPermissions)
            ? {
              added: plugin.permissions.filter(permission => !currentPermissions.includes(permission)),
              removed: currentPermissions.filter(permission => !plugin.permissions.includes(permission)),
            }
            : null;
          const working = pending === plugin.id;
          const action = update ? (working ? 'Updating…' : 'Update') : (working ? 'Installing…' : 'Install');
          const ActionIcon = update ? RefreshCw : Download;
          return (
            <article className="hoh-marketplace-card" key={plugin.id} aria-labelledby={`marketplace-${plugin.id}`}>
              <div className="hoh-marketplace-card__main">
                <MarketplaceCover plugin={plugin} enabled={supported && status === 'ready'} />
                <div className="hoh-marketplace-card__body">
                  <div className="hoh-marketplace-card__title">
                    <h3 id={`marketplace-${plugin.id}`}>{plugin.name}</h3>
                    <span>v{plugin.version}</span>
                  </div>
                  <p>{plugin.description}</p>
                  <section className="hoh-marketplace-card__permissions" aria-label={`${plugin.name} permissions`}>
                    <h4>Access requested for v{plugin.version}</h4>
                    <ul>{plugin.permissions.map(permission => <li key={permission}>
                      {permissionLabel(permission)}
                    </li>)}</ul>
                    {changedPermissions && (changedPermissions.added.length || changedPermissions.removed.length) ? (
                      <p className="hoh-marketplace-card__permission-change">
                        {changedPermissions.added.length ? <>Added: {changedPermissions.added.map(permissionLabel).join('; ')}</> : null}
                        {changedPermissions.added.length && changedPermissions.removed.length ? ' ' : null}
                        {changedPermissions.removed.length ? <>Removed: {changedPermissions.removed.join(', ')}</> : null}
                      </p>
                    ) : null}
                  </section>
                  <footer className="hoh-marketplace-card__actions">
                    {occupied && !update ? (
                      <span className="hoh-marketplace-card__status" role="status">
                        {matches ? <><Check aria-hidden="true" /> Installed</> :
                          installed ? `Different package installed (v${installed.version})` : rejected ? (
                            <>Unavailable package blocks this ID.{' '}
                              <button type="button" disabled={pending !== null || !canInstall}
                                onClick={() => { setFailure(null); setRepairTarget(plugin); }}>
                                Repair {plugin.name}
                              </button>
                            </>
                          ) : 'Plugin ID in use'}
                      </span>
                    ) : (
                      <>
                        <button className="hoh-marketplace-card__install" type="button"
                          aria-label={`${action} ${plugin.name}`}
                          disabled={pending !== null || !canInstall}
                          onClick={() => void install(plugin, update ? installedDigest : undefined)}>
                          <ActionIcon aria-hidden="true" /> {action}
                        </button>
                        {update ? <span className="hoh-marketplace-card__installed-version">
                          Installed v{update.version}
                        </span> : null}
                      </>
                    )}
                  </footer>
                  {failure?.id === plugin.id ? <p className="hoh-marketplace-card__error" role="alert">{failure.message}</p> : null}
                </div>
              </div>
              <details className="hoh-marketplace-card__readme">
                <summary aria-label={`${readme ? 'README' : 'Source'} for ${plugin.name}`}>{readme ? 'README' : 'Source'} <ChevronDown aria-hidden="true" /></summary>
                <div className="hoh-marketplace-card__markdown">
                  {readme ? <ReactMarkdown skipHtml>{readme}</ReactMarkdown> : null}
                  <a href={`https://github.com/${plugin.repository}/tree/${plugin.commit}`}
                    target="_blank" rel="noopener noreferrer">View source <ArrowUpRight aria-hidden="true" /></a>
                </div>
              </details>
              <details className="hoh-marketplace-card__digest">
                <summary>Release details</summary>
                <dl><div><dt>Version</dt><dd>{plugin.version}</dd></div>
                  <div><dt>Commit</dt><dd><code>{plugin.commit}</code></dd></div>
                  <div><dt>Manifest SHA-256</dt><dd><code>{plugin.digest}</code></dd></div></dl>
              </details>
            </article>
          );
        })}
      </div>
      {repairTarget && <AlertDialog open onOpenChange={open => {
        if (!open && pending !== repairTarget.id) setRepairTarget(null);
      }}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>Repair {repairTarget.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              Atelier will download this exact official release, verify its SHA-256, version, and declared permissions, then replace only the damaged plugin code. Saved plugin data stays in place. Review the requested access and confirm to continue.
            </AlertDialogDescription>
            <p>{repairTarget.id} · v{repairTarget.version}</p>
            <details><summary>SHA-256</summary><code>{repairTarget.digest}</code></details>
            <section aria-label={`${repairTarget.name} requested permissions`}>
              <h3>Permissions to allow</h3>
              <ul>{repairTarget.permissions.map(permission => <li key={permission}>
                {permissionLabel(permission)}
              </li>)}</ul>
            </section>
            {failure?.id === repairTarget.id ? <p role="alert">{failure.message}</p> : null}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={pending === repairTarget.id} />}>
              Cancel
            </AlertDialogClose>
            <Button type="button" disabled={pending !== null || !canInstall}
              onClick={() => void install(repairTarget, undefined, true)}>
              {pending === repairTarget.id ? 'Repairing…' : 'Allow permissions and repair'}
            </Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
    </main>
  );
}
