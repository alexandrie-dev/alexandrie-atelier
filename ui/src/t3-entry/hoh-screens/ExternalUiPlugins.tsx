import { invoke } from '@tauri-apps/api/core';
import {
  AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter,
  AlertDialogHeader, AlertDialogPopup, AlertDialogTitle,
} from '~/components/ui/alert-dialog';
import { Button } from '~/components/ui/button';
import { ArrowUpRight, Download, Puzzle, RefreshCw, Trash2 } from 'lucide-react';
import { useRef, useState } from 'react';
import {
  confirmExternalUiReplacement, externalUiError, installExternalUiPlugin, PLUGIN_CHANGED_SINCE_CATALOG,
  installMarketplacePlugin, previewExternalUiPlugin, refreshExternalUiCatalog, removeExternalUiPlugin, removeRejectedExternalUiPlugin,
  rollbackExternalUiPlugin, useExternalUiCatalog, type MarketplaceRelease, type PagePlugin, type ReplacementPreview,
} from './external-ui-sdk';
import { PluginLogo, PluginLogoSettings } from './PluginLogo';
import { pages, workspacePage } from './pages';
import './external-ui-plugins.css';

export async function openInstalledUiPlugin(item: PagePlugin) {
  if (item.workspaceLabel) {
    pages.open(workspacePage(item.id));
  } else {
    await invoke('open_external_ui_plugin', { package: item });
  }
}

export function ExternalUiPluginRemove({ plugin, disabled = false }: { plugin: PagePlugin; disabled?: boolean }) {
  const [open, setOpen] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [error, setError] = useState('');
  const [changed, setChanged] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);

  const remove = async () => {
    if (removing) return;
    setRemoving(true);
    setError('');
    try {
      await removeExternalUiPlugin(plugin);
      setOpen(false);
      setChanged(false);
    } catch (failure) {
      const message = externalUiError(failure, 'The plugin could not be removed.');
      if (message === PLUGIN_CHANGED_SINCE_CATALOG) {
        setChanged(true);
        setOpen(false);
        void refreshExternalUiCatalog();
      } else {
        setError(message);
      }
    } finally {
      setRemoving(false);
    }
  };

  const refresh = async () => {
    await refreshExternalUiCatalog();
    setChanged(false);
  };

  return (
    <>
      <button ref={trigger} className="hoh-plugin-source" type="button"
        aria-label={`Remove ${plugin.name}`} disabled={disabled || removing}
        onClick={() => { setError(''); setOpen(true); }}>
        <Trash2 aria-hidden="true" /> Remove
      </button>
      {changed && <p role="status">
        This plugin changed. Refresh the list before removing it.{' '}
        <Button type="button" variant="outline" onClick={() => void refresh()}>Refresh list</Button>
      </p>}
      {open && <AlertDialog open onOpenChange={next => {
        if (!next && !removing) { setOpen(false); setError(''); }
      }}>
        <AlertDialogPopup finalFocus={trigger}>
          <AlertDialogHeader>
            <AlertDialogTitle>Remove {plugin.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              This removes the installed code from this profile. Plugin data and the source folder stay in place, and the ID becomes available to install again.
            </AlertDialogDescription>
            {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={removing} />}>
              Cancel
            </AlertDialogClose>
            <Button type="button" variant="destructive" disabled={removing} onClick={() => void remove()}>
              {removing ? 'Removing…' : 'Remove plugin'}
            </Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
    </>
  );
}

function RejectedPluginRemove({ id, reason, knownRelease }: { id: string; reason: string; knownRelease?: MarketplaceRelease | null }) {
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const [repairReview, setRepairReview] = useState(false);
  const [permissionReview, setPermissionReview] = useState(false);
  const repair = async () => {
    if (!knownRelease || pending) return;
    setPending(true);
    setError('');
    try {
      await installMarketplacePlugin(knownRelease, undefined, true, knownRelease.permissions);
      setRepairReview(false);
      setPermissionReview(false);
    } catch (failure) {
      setError(externalUiError(failure, 'The official package could not repair this entry. Refresh Plugins and try again.'));
    } finally { setPending(false); }
  };
  const remove = async () => {
    if (pending) return;
    setPending(true);
    setError('');
    try {
      await removeRejectedExternalUiPlugin(id);
      setOpen(false);
    } catch (failure) {
      setError(externalUiError(failure, 'The unavailable plugin could not be removed.'));
    } finally {
      setPending(false);
    }
  };
  return (
    <div>
      <p>{reason}</p>
      {knownRelease
        ? <button type="button" disabled={pending} onClick={() => { setError(''); setRepairReview(true); }}>{pending ? 'Repairing…' : 'Repair'}</button>
        : knownRelease === null ? <button type="button" onClick={() => pages.open('plugin-marketplace')}>Check Marketplace for a repair</button>
          : <p role="note">Atelier cannot verify a repair package for this third-party plugin. Ask its publisher for a corrected package, then use Install from folder.</p>}
      {error && <p role="alert">{error}</p>}
      <button type="button" onClick={() => { setError(''); setOpen(true); }}>Remove unavailable plugin</button>
      {repairReview && knownRelease && !permissionReview && <AlertDialog open onOpenChange={next => {
        if (!next && !pending) setRepairReview(false);
      }}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>Repair {knownRelease.id}?</AlertDialogTitle>
            <AlertDialogDescription>
              Atelier will download the exact official release, verify its SHA-256, version, and declared permissions, then replace only the damaged {id} code. Saved plugin data stays in place.
            </AlertDialogDescription>
            <p>{knownRelease.id} · v{knownRelease.version}</p>
            <details><summary>SHA-256</summary><code>{knownRelease.digest}</code></details>
            <p>Declared permissions: {knownRelease.permissions.join(', ') || 'none'}</p>
            {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={pending} />}>Cancel</AlertDialogClose>
            <Button type="button" disabled={pending} onClick={() => {
              if (knownRelease.permissions.length) setPermissionReview(true);
              else void repair();
            }}>{knownRelease.permissions.length ? 'Review new permissions' : 'Repair plugin'}</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
      {repairReview && permissionReview && knownRelease && <AlertDialog open onOpenChange={next => {
        if (!next && !pending) { setPermissionReview(false); setRepairReview(false); }
      }}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>Allow access for {knownRelease.id}?</AlertDialogTitle>
            <AlertDialogDescription>These permissions come from the verified official manifest. Confirm this new access separately before Atelier repairs the package. Its saved data stays in place.</AlertDialogDescription>
            <ul aria-label="New permissions">{knownRelease.permissions.map(permission => <li key={permission}>{permission}</li>)}</ul>
            {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={pending} />}>Cancel</AlertDialogClose>
            <Button type="button" disabled={pending} onClick={() => void repair()}>{pending ? 'Repairing…' : 'Allow permissions and repair'}</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
      {open && <AlertDialog open onOpenChange={next => { if (!next && !pending) setOpen(false); }}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>Remove unavailable plugin {id}?</AlertDialogTitle>
            <AlertDialogDescription>
              This removes the invalid installed code from this profile so you can install a repaired package with the same ID. Plugin data stays in place. The reason shown is: {reason}
            </AlertDialogDescription>
            {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={pending} />}>Cancel</AlertDialogClose>
            <Button type="button" variant="destructive" disabled={pending} onClick={() => void remove()}>
              {pending ? 'Removing…' : 'Remove plugin'}
            </Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
    </div>
  );
}

export function ExternalUiPlugins({ excludedPackages, query = '', releases }: {
  excludedPackages: ReadonlySet<string>; query?: string; releases: MarketplaceRelease[] | null;
}) {
  const { desktop, catalog, error } = useExternalUiCatalog();
  const [openError, setOpenError] = useState('');
  const [opening, setOpening] = useState<string | null>(null);
  const [installing, setInstalling] = useState<'prepared' | 'folder' | 'rollback' | null>(null);
  const [installedName, setInstalledName] = useState('');
  const [replaceTarget, setReplaceTarget] = useState<PagePlugin | null>(null);
  const [replaceOpen, setReplaceOpen] = useState(false);
  const [folderPreview, setFolderPreview] = useState<ReplacementPreview | null>(null);
  if (!desktop) return null;
  const prepared = catalog?.prepared ?? undefined;
  const preparedConflict = prepared && catalog?.rejected.find(item => item.id === prepared.id);
  const preparedInstalled = prepared && catalog?.packages.find(item => item.id === prepared.id);
  // For a plain page the script digest stays the same when only the logo changes.
  const alreadyInstalled = preparedInstalled && prepared &&
    (preparedInstalled.manifestDigest ?? preparedInstalled.digest) === (prepared.manifestDigest ?? prepared.digest);
  const changedPermissions = preparedInstalled && prepared
    ? {
      added: (prepared.permissions ?? []).filter(permission => !(preparedInstalled.permissions ?? []).includes(permission)),
      removed: (preparedInstalled.permissions ?? []).filter(permission => !(prepared.permissions ?? []).includes(permission)),
    }
    : null;
  const packages = catalog?.packages.filter(item => !excludedPackages.has(item.id) &&
    [item.id, item.name, item.version].some(value => value.toLowerCase().includes(query)));
  const folderPermissionChanges = folderPreview ? {
    added: (folderPreview.candidate.permissions ?? []).filter(permission => !(folderPreview.installed?.permissions ?? []).includes(permission)),
    removed: (folderPreview.installed?.permissions ?? []).filter(permission => !(folderPreview.candidate.permissions ?? []).includes(permission)),
  } : null;

  const installPrepared = async (replace?: PagePlugin, approvedPermissions: string[] = []) => {
    setInstalling('prepared');
    setOpenError('');
    setInstalledName('');
    try {
      const item = await installExternalUiPlugin(prepared, replace, approvedPermissions);
      if (item?.workspaceLabel && pages.current() === 'plugins') pages.open(workspacePage(item.id));
      else if (item) setInstalledName(`${item.name} installed`);
    } catch (failure) {
      setOpenError(externalUiError(failure, 'The plugin could not be installed.'));
    } finally {
      setInstalling(null);
    }
  };

  const previewFolder = async () => {
    setInstalling('folder');
    setOpenError('');
    try {
      const preview = await previewExternalUiPlugin();
      if (preview) setFolderPreview(preview);
    } catch (failure) {
      setOpenError(externalUiError(failure, 'The plugin folder could not be reviewed.'));
    } finally { setInstalling(null); }
  };

  const confirmFolderReplacement = async () => {
    if (!folderPreview) return;
    setInstalling('folder');
    setOpenError('');
    try {
      const item = await confirmExternalUiReplacement(folderPreview, folderPermissionChanges?.added ?? []);
      setFolderPreview(null);
      if (item.workspaceLabel && pages.current() === 'plugins') pages.open(workspacePage(item.id));
      else setInstalledName(`${item.name} installed`);
    } catch (failure) {
      setOpenError(externalUiError(failure, 'The plugin could not be replaced.'));
      setFolderPreview(null);
      void refreshExternalUiCatalog();
    } finally { setInstalling(null); }
  };

  const open = async (item: PagePlugin) => {
    setOpening(item.id);
    setOpenError('');
    try {
      await openInstalledUiPlugin(item);
    } catch (failure) {
      setOpenError(externalUiError(failure, 'The plugin page could not be opened.'));
    } finally {
      setOpening(null);
    }
  };

  return (
    <section className="hoh-external-ui" aria-label="External UI plugins" aria-busy={!catalog && !error}>
      <div className="hoh-external-ui__header">
        <h2>External UI plugins</h2>
        <div className="hoh-external-ui__actions">
          {catalog && <button type="button" disabled={installing !== null} onClick={() => void previewFolder()}>
            <Download aria-hidden="true" /> {installing === 'folder' ? 'Reviewing…' : 'Install from folder'}
          </button>}
          <button type="button" disabled={installing !== null}
            onClick={() => { setOpenError(''); void refreshExternalUiCatalog(); }}>
            <RefreshCw aria-hidden="true" /> Refresh
          </button>
        </div>
      </div>
      {!catalog && !error && <p role="status">Checking installed folder plugins…</p>}
      {catalog && !catalog.packages.length && !catalog.rejected.length && !prepared && !catalog.preparedError && (
        <p>No folder plugins installed. Choose the folder containing <code>hoh-package.json</code> to install one.</p>
      )}
      {(openError || error) && <p role="alert">{openError || error}</p>}
      {catalog?.preparedError && <p role="alert">{catalog.preparedError}</p>}
      {installedName && <p role="status">{installedName}</p>}
      {folderPreview && <AlertDialog open onOpenChange={open => { if (!open && installing === null) setFolderPreview(null); }}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>{folderPreview.installed ? `Replace ${folderPreview.installed.name}?` : `Install ${folderPreview.candidate.name}?`}</AlertDialogTitle>
            <AlertDialogDescription>
              Review the selected folder package before installation. Existing plugin data stays in this profile. Atelier will recheck the selected package and installed version when you confirm.
            </AlertDialogDescription>
            {folderPreview.installed && <p>{folderPreview.installed.id} · v{folderPreview.installed.version} → v{folderPreview.candidate.version}</p>}
            {!folderPreview.installed && <p>{folderPreview.candidate.id} · v{folderPreview.candidate.version}</p>}
            {folderPreview.installed && <p>Current permissions: {(folderPreview.installed.permissions ?? []).join(', ') || 'none'}</p>}
            <p>Requested permissions: {(folderPreview.candidate.permissions ?? []).join(', ') || 'none'}</p>
            {folderPermissionChanges && (folderPermissionChanges.added.length > 0 || folderPermissionChanges.removed.length > 0) && <p>
              Permission changes: {folderPermissionChanges.added.length ? `added ${folderPermissionChanges.added.join(', ')}` : ''}
              {folderPermissionChanges.added.length && folderPermissionChanges.removed.length ? '. ' : ''}
              {folderPermissionChanges.removed.length ? `removed ${folderPermissionChanges.removed.join(', ')}` : ''}
            </p>}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button type="button" variant="outline" disabled={installing !== null} />}>Cancel</AlertDialogClose>
            <Button type="button" variant="destructive" disabled={installing !== null} onClick={() => void confirmFolderReplacement()}>
              {installing === 'folder' ? 'Checking…' : folderPreview.installed ? 'Replace installed plugin' : 'Install plugin'}
            </Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>}
      {catalog && (
        <>
          {prepared && <ul aria-label="Prepared plugin">
            <li>
              <div><strong>{prepared.name}</strong><p>{prepared.id} · v{prepared.version}</p>
                {preparedConflict ? <p role="status">
                  The installed package is unavailable ({preparedConflict.reason}). Use Repair below with a valid package folder whose name and manifest ID match {prepared.id}; if you do not have that source, ask its publisher for a repaired package.
                </p> : null}
              </div>
              <button type="button" aria-label={preparedConflict ? `Cannot install ${prepared.name}` : preparedInstalled ? `Review replacement for ${prepared.name}` : `Install ${prepared.name}`}
                disabled={installing !== null || !!preparedConflict || alreadyInstalled}
                onClick={() => {
                  if (preparedInstalled) {
                    setReplaceTarget(preparedInstalled);
                    setReplaceOpen(true);
                  } else {
                    void installPrepared();
                  }
                }}>
                <Download aria-hidden="true" /> {preparedConflict ? 'Unavailable' : installing === 'prepared' ? 'Installing…' : preparedInstalled ? 'Review replacement' : 'Install'}
              </button>
            </li>
          </ul>}
          {preparedInstalled && prepared && changedPermissions && <AlertDialog open={replaceOpen} onOpenChange={setReplaceOpen}>
            <AlertDialogPopup>
              <AlertDialogHeader>
                <AlertDialogTitle>Replace {preparedInstalled.name}?</AlertDialogTitle>
                <AlertDialogDescription>
                  The installed snapshot and its permissions stay active while Atelier validates this package. Confirming replaces its code only after validation; plugin data is kept.
                </AlertDialogDescription>
                <p>Installed v{preparedInstalled.version} → prepared v{prepared.version}</p>
                <p>Current permissions: {(preparedInstalled.permissions ?? []).join(', ') || 'none'}</p>
                <p>Requested permissions: {(prepared.permissions ?? []).join(', ') || 'none'}</p>
                {(changedPermissions.added.length > 0 || changedPermissions.removed.length > 0) && <p>
                  Permission changes: {changedPermissions.added.length ? `added ${changedPermissions.added.join(', ')}` : ''}
                  {changedPermissions.added.length && changedPermissions.removed.length ? '; ' : ''}
                  {changedPermissions.removed.length ? `removed ${changedPermissions.removed.join(', ')}` : ''}
                </p>}
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogClose render={<Button type="button" variant="outline" />}>Cancel</AlertDialogClose>
                <Button type="button" variant="destructive" disabled={installing !== null || !replaceTarget}
                  onClick={() => {
                    const target = replaceTarget;
                    setReplaceOpen(false);
                    setReplaceTarget(null);
                    if (target) void installPrepared(target, changedPermissions.added);
                  }}>Replace installed plugin</Button>
              </AlertDialogFooter>
            </AlertDialogPopup>
          </AlertDialog>}
          {packages && packages.length > 0 && <ul>
            {packages.map(item => (
              <li key={item.id}>
                <span className="hoh-plugin-artwork" aria-hidden="true">
                  <PluginLogo logoKey={`package:${item.id}`} logo={item.logo}><Puzzle /></PluginLogo>
                </span>
                <div className="hoh-external-ui__identity">
                  <strong>{item.name}</strong>
                  <p>{item.id} · {item.version}</p>
                  <details>
                    <summary>Package details</summary>
                    <code>{item.digest}</code>
                  </details>
                </div>
                <div className="hoh-external-ui__plugin-actions">
                  {item.homeReviewCarousel ? <span>Shown on Home</span> : item.chatPanel ? <span>Open from Workspaces</span> : <button type="button" aria-label={`Open ${item.name}`}
                    disabled={opening !== null} onClick={() => void open(item)}>
                    <ArrowUpRight aria-hidden="true" /> {opening === item.id ? 'Opening…' : 'Open'}
                  </button>}
                  <PluginLogoSettings logoKey={`package:${item.id}`} name={item.name} />
                  <ExternalUiPluginRemove plugin={item} disabled={opening !== null} />
                  {catalog.rollbackAvailable?.includes(item.id) ? <button type="button" aria-label={`Restore previous version of ${item.name}`}
                    disabled={installing !== null} onClick={() => {
                      setInstalling('rollback');
                      setOpenError('');
                      void rollbackExternalUiPlugin(item).then(previous => setInstalledName(`${previous.name}: previous version restored`))
                        .catch(failure => setOpenError(externalUiError(failure, 'The previous plugin version could not be restored.')))
                        .finally(() => setInstalling(null));
                    }}>Restore previous version</button> : null}
                </div>
              </li>
            ))}
          </ul>}
          {catalog.rejected.length > 0 && <ul aria-label="Unavailable external plugins">
            {catalog.rejected.map(item => {
              const release = releases ? releases.find(listing => listing.id === item.id) : null;
              return <li key={item.id}><div><strong>{item.id}</strong>
                <RejectedPluginRemove key={release?.digest} id={item.id} reason={item.reason} knownRelease={release} />
              </div></li>;
            })}
          </ul>}
        </>
      )}
    </section>
  );
}
