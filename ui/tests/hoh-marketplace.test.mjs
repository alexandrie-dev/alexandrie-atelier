import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness, textOf } from './screens-a/component-harness.mjs';

const page = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/PluginMarketplace.tsx');
const listings = JSON.parse(readFileSync(new URL('./fixtures/marketplace.json', import.meta.url), 'utf8'));

function mocks({ catalog = { packages: [], rejected: [], prepared: null }, error = '', install = async () => {}, refresh = async () => {} } = {}) {
  return {
    '~/components/ui/alert-dialog': {
      AlertDialog: 'alert-dialog', AlertDialogClose: 'alert-dialog-close',
      AlertDialogDescription: 'alert-dialog-description', AlertDialogFooter: 'alert-dialog-footer',
      AlertDialogHeader: 'alert-dialog-header', AlertDialogPopup: 'alert-dialog-popup',
      AlertDialogTitle: 'alert-dialog-title',
    },
    '~/components/ui/button': { Button: 'button' },
    'lucide-react': new Proxy({}, { get: (_, name) => String(name) }),
    'react-markdown': { __esModule: true, default: 'markdown' },
    '~/state/environments': { usePrimaryEnvironment: () => ({ serverConfig: { environment: { platform: { os: 'linux' } } } }) },
    './external-ui-sdk': {
      externalUiError: failure => String(failure),
      installMarketplacePlugin: install,
      refreshExternalUiCatalog: refresh,
      refreshMarketplaceListings: async () => {},
      useMarketplaceListings: () => ({ listings, status: 'ready', error: '' }),
      useExternalUiCatalog: () => ({ desktop: true, catalog, error }),
    },
    './marketplace/cabinet.webp': 'cabinet-cover',
    './marketplace/carousel.webp': 'carousel-cover',
    './marketplace/cabinet.md?raw': '### Permissions\n- Secretary chat uses Atelier chat.',
    './marketplace/carousel.md?raw': '### Permissions\n- Review queue access.',
    './pages': { pages: { open() {} } },
    './Mem0Setup': { Mem0Setup: 'mem0-setup' },
  };
}

test('discovers a new publication on open and installs it after a failed check is retried', async () => {
  const release = { ...listings[0], id: 'release-board', repository: 'alexandrie-dev/release-board', name: 'Release Board', version: '2.0.0' };
  const plugin = { id: release.id, name: release.name, version: release.version, digest: 'sha256:entry', manifestDigest: release.digest };
  let packages = [];
  let checks = 0;
  const calls = [];
  const modules = mocks();
  delete modules['./external-ui-sdk'];
  modules['@tauri-apps/api/core'] = { invoke: async (command, args) => {
    if (command === 'list_marketplace_plugins') {
      if (++checks === 1) throw new Error('GitHub unavailable');
      return { listings: [release], warnings: ['Could not read the publication in alexandrie-dev/unavailable.'] };
    }
    if (command === 'install_marketplace_plugin') {
      calls.push(args);
      packages = [plugin];
      return { package: plugin, catalog: { packages, rejected: [], prepared: null } };
    }
    assert.equal(command, 'list_external_ui_plugins');
    return { packages, rejected: [], prepared: null };
  } };
  const h = componentHarness(page, 'PluginMarketplace', modules, {}, { __TAURI_INTERNALS__: {} });
  await h.settle();
  h.forceRender();
  assert.match(h.text(), /GitHub unavailable/);
  assert.ok(!h.nodes().some(node => node.props['aria-label']?.startsWith('Install ')),
    'a failed org scan must not expose a bundled plugin allowlist');
  h.nodes().find(node => node.type === 'button' && textOf(node).includes('Check for updates')).props.onClick();
  await h.settle();
  h.forceRender();
  assert.equal(checks, 2);
  assert.match(h.text(), /Could not read the publication in alexandrie-dev\/unavailable/);
  assert.doesNotMatch(h.text(), /GitHub unavailable|Review Carousel/);
  assert.ok(!h.nodes().some(node => node.type === 'img'));
  const install = h.nodes().find(node => node.props['aria-label'] === 'Install Release Board');
  assert.ok(install && !install.disabled);
  install.props.onClick();
  install.props.onClick();
  await h.settle();
  h.forceRender();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].release.commit, release.commit);
  assert.equal(calls[0].release.repository, release.repository);
  assert.equal(calls[0].release.version, '2.0.0');
  assert.ok(h.nodes().some(node => node.type === 'a' &&
    node.props.href === `https://github.com/${release.repository}/tree/${release.commit}`));
  assert.ok(h.nodes().some(node => node.props.role === 'status' && textOf(node).includes('Installed')));
  h.unmount();
});

test('shows release version and permissions before binding install to that exact release', async () => {
  let selected;
  let installedDigest;
  let installs = 0;
  const catalog = { packages: [{
    id: 'cabinet', version: '0.0.3', digest: 'sha256:page-entry', manifestDigest: listings[0].previousDigests[0],
    permissions: ['page', 'secretaryChat', 'storage'],
  }], rejected: [], prepared: null };
  const h = componentHarness(page, 'PluginMarketplace', mocks({
    catalog,
    install: async (release, digest) => {
      installs++;
      selected = release;
      installedDigest = digest;
    },
  }));
  await h.settle();
  assert.ok(h.text().includes('v' + listings[0].version));
  assert.match(h.text(), /Secretary chat — uses Atelier’s native chat/);
  assert.match(h.text(), /Storage — saves data in the current Atelier profile/);
  assert.match(h.text(), /Added: Report preview/);
  const button = h.nodes().find(node => node.type === 'button' && node.props['aria-label'] === 'Update Cabinet');
  assert.ok(button);
  button.props.onClick();
  button.props.onClick();
  await h.settle();
  assert.equal(installs, 1);
  assert.equal(selected.id, 'cabinet');
  assert.equal(selected.version, listings[0].version);
  assert.equal(selected.digest, listings[0].digest);
  assert.deepEqual(selected.permissions, ['page', 'secretaryChat', 'storage', 'reportPreview']);
  assert.equal(installedDigest, listings[0].previousDigests[0]);
  h.unmount();
});

test('cover requests send only the exact release fields accepted by the native bridge', async () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/external-ui-sdk.ts');
  let request;
  const h = componentHarness(file, 'useExternalUiCatalog', {
    '@tauri-apps/api/core': { invoke: async (method, args) => {
      assert.equal(method, 'read_marketplace_cover');
      request = args;
      throw new Error('optional cover unavailable');
    } },
  });
  await assert.rejects(h.exports.readMarketplaceCover(listings[0]), /optional cover unavailable/);
  assert.equal(request.release.repository, listings[0].repository);
  assert.equal(request.release.commit, listings[0].commit);
  assert.deepEqual(Object.keys(request.release).sort(), ['id', 'repository', 'version', 'commit', 'digest', 'permissions'].sort());
  h.unmount();
});

test('offers an update to installed Cabinet 0.0.4 with its existing permissions', async () => {
  const installed = {
    id: 'cabinet', version: '0.0.4', digest: 'sha256:d79053dab0bca62bab2069621323bdc344a005cdca0b1f62db436e7fb6fdbd9f',
    permissions: ['page', 'secretaryChat', 'storage', 'reportPreview'],
  };
  let update;
  const h = componentHarness(page, 'PluginMarketplace', mocks({
    catalog: { packages: [installed], rejected: [], prepared: null },
    install: async (release, digest) => { update = { release, digest }; },
  }));
  await h.settle();
  const button = h.nodes().find(node => node.props['aria-label'] === 'Update Cabinet');
  assert.ok(button && !button.props.disabled);
  button.props.onClick();
  await h.settle();
  assert.equal(update.digest, installed.digest);
  assert.equal(update.release.digest, listings[0].digest);
  assert.deepEqual(update.release.permissions, installed.permissions);
  h.unmount();
});

test('shows the catalog failure reason and one retry action', async () => {
  let retries = 0;
  const h = componentHarness(page, 'PluginMarketplace', mocks({
    catalog: null,
    error: 'network unavailable',
    refresh: async () => { retries++; },
  }));
  await h.settle();
  assert.match(h.text(), /network unavailable/);
  assert.equal(h.nodes().filter(node => node.type === 'button' && textOf(node).trim() === 'Retry').length, 1);
  assert.ok(h.nodes().find(node => node.props['aria-label'] === 'Install Cabinet').disabled,
    'Marketplace install stays unavailable until the catalog has been loaded');
  h.nodes().find(node => node.type === 'button' && textOf(node).trim() === 'Retry').props.onClick();
  await h.settle();
  assert.equal(retries, 1);
  h.unmount();
});

test('a withdrawn selection refreshes both inventories and keeps its failure visible', async () => {
  let published = listings;
  let localChecks = 0;
  const modules = mocks({
    refresh: async () => { localChecks++; },
    install: async () => { throw 'This plugin is no longer in the Marketplace.'; },
  });
  modules['./external-ui-sdk'].useMarketplaceListings = () => ({ listings: published, status: 'ready', error: '' });
  modules['./external-ui-sdk'].refreshMarketplaceListings = async () => { published = []; };
  const h = componentHarness(page, 'PluginMarketplace', modules);
  h.nodes().find(node => node.props['aria-label'] === 'Install Cabinet').props.onClick();
  await h.settle();
  assert.equal(localChecks, 1);
  assert.match(h.text(), /No plugins are currently published/);
  assert.match(h.text(), /This plugin is no longer in the Marketplace/);
  h.unmount();
});

test('repairs a rejected official plugin from Marketplace after explicit permission approval', async () => {
  let attempts = 0;
  const calls = [];
  const h = componentHarness(page, 'PluginMarketplace', mocks({
    catalog: { packages: [], rejected: [{ id: 'cabinet', reason: 'Unsupported manifest version.' }], prepared: null },
    install: async (...args) => {
      calls.push(args);
      attempts++;
      if (attempts === 1) throw new Error('verified download unavailable');
    },
  }));
  await h.settle();
  assert.match(h.text(), /Unavailable package blocks this ID/);
  const repair = h.nodes().find(node => node.type === 'button' && textOf(node).trim() === 'Repair Cabinet');
  assert.ok(repair);
  repair.props.onClick();
  await h.settle();
  assert.match(h.text(), /Repair Cabinet\?/);
  assert.match(h.text(), /Review the requested access and confirm/);
  assert.match(h.text(), /Storage — saves data in the current Atelier profile/);
  assert.match(h.text(), /Report preview — opens reports inside Atelier/);
  assert.equal(calls.length, 0, 'opening the confirmation does not install or approve permissions');

  await h.click('Allow permissions and repair');
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0].id, 'cabinet');
  assert.equal(calls[0][1], undefined);
  assert.equal(calls[0][2], true);
  assert.deepEqual(calls[0][3], listings[0].permissions);
  assert.match(h.text(), /verified download unavailable/);
  assert.ok(h.nodes().some(node => node.type === 'button' && textOf(node).trim() === 'Allow permissions and repair'),
    'a failed repair remains available for an explicit retry');

  await h.click('Allow permissions and repair');
  assert.equal(calls.length, 2);
  assert.doesNotMatch(h.text(), /Repair Cabinet\?/);
  h.unmount();
});

test('a changed repair release requires review of the newly published permissions', async () => {
  let published = listings;
  const modules = mocks({
    catalog: { packages: [], rejected: [{ id: 'cabinet', reason: 'Unreadable manifest' }], prepared: null },
    install: async () => { throw 'The Marketplace release changed'; },
  });
  modules['./external-ui-sdk'].useMarketplaceListings = () => ({ listings: published, status: 'ready', error: '' });
  modules['./external-ui-sdk'].refreshMarketplaceListings = async () => {
    published = [{ ...listings[0], version: '1.2.0', permissions: ['page'] }];
  };
  const h = componentHarness(page, 'PluginMarketplace', modules);
  h.nodes().find(node => node.type === 'button' && textOf(node).trim() === 'Repair Cabinet').props.onClick();
  await h.settle();
  await h.click('Allow permissions and repair');
  assert.doesNotMatch(h.text(), /Repair Cabinet\?/);
  assert.match(h.text(), /The Marketplace release changed/);
  h.nodes().find(node => node.type === 'button' && textOf(node).trim() === 'Repair Cabinet').props.onClick();
  await h.settle();
  assert.match(h.text(), /cabinet · v1\.2\.0/);
  assert.doesNotMatch(h.text(), /Secretary chat —/);
  h.unmount();
});

test('moving a release to another repository invalidates an open repair confirmation', async () => {
  let published = listings;
  const modules = mocks({
    catalog: { packages: [], rejected: [{ id: 'cabinet', reason: 'Unreadable manifest' }], prepared: null },
  });
  modules['./external-ui-sdk'].useMarketplaceListings = () => ({ listings: published, status: 'ready', error: '' });
  const h = componentHarness(page, 'PluginMarketplace', modules);
  h.nodes().find(node => node.type === 'button' && textOf(node).trim() === 'Repair Cabinet').props.onClick();
  await h.settle();
  assert.match(h.text(), /Repair Cabinet\?/);
  published = [{ ...listings[0], repository: 'alexandrie-dev/new-cabinet' }, ...listings.slice(1)];
  h.forceRender();
  assert.doesNotMatch(h.text(), /Repair Cabinet\?/);
  h.unmount();
});

test('a prepared page with only a new logo can replace the installed page without changing its script', () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/ExternalUiPlugins.tsx');
  const current = { id: 'cabinet', name: 'Cabinet', digest: 'sha256:script', manifestDigest: 'sha256:before' };
  const catalog = { packages: [current], prepared: { ...current }, rejected: [] };
  const h = componentHarness(file, 'ExternalUiPlugins', {
    ...mocks({ catalog }), '@tauri-apps/api/core': {},
  }, { excludedPackages: new Set(), releases: [] });
  const button = () => h.nodes().find(node => node.props['aria-label'] === 'Review replacement for Cabinet');
  assert.equal(button().disabled, true);
  catalog.prepared = { ...current, manifestDigest: 'sha256:after', logo: 'data:image/png;base64,AAAA' };
  h.forceRender();
  assert.equal(button().disabled, false);
  h.unmount();
});

test('blocks a prepared package when a rejected installed folder owns its ID', async () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/ExternalUiPlugins.tsx');
  const liveRelease = { ...listings[0], version: '1.2.0', digest: 'sha256:updated' };
  const h = componentHarness(file, 'ExternalUiPlugins', {
    '@tauri-apps/api/core': { invoke: async () => {} },
    '~/components/ui/alert-dialog': {
      AlertDialog: 'alert-dialog', AlertDialogClose: 'alert-dialog-close',
      AlertDialogDescription: 'alert-dialog-description', AlertDialogFooter: 'alert-dialog-footer',
      AlertDialogHeader: 'alert-dialog-header', AlertDialogPopup: 'alert-dialog-popup',
      AlertDialogTitle: 'alert-dialog-title',
    },
    '~/components/ui/button': { Button: 'button' },
    'lucide-react': new Proxy({}, { get: (_, name) => String(name) }),
    './external-ui-sdk': {
      externalUiError: failure => String(failure),
      installExternalUiPlugin: async () => { throw new Error('must not install'); },
      refreshExternalUiCatalog: async () => {},
      useExternalUiCatalog: () => ({ desktop: true, error: '', catalog: {
        prepared: { id: 'cabinet', name: 'Cabinet', version: '0.0.4' },
        packages: [],
        rejected: [{ id: 'cabinet', reason: 'Unsupported manifest version.' }],
      } }),
    },
    './pages': { pages: { open() {}, current: () => 'plugins' }, workspacePage: () => '' },
  }, { excludedPackages: new Set(), releases: [liveRelease] });
  await h.settle();
  assert.match(h.text(), /Unsupported manifest version/);
  const unavailable = h.nodes().find(node => node.type === 'button' && node.props['aria-label'] === 'Cannot install Cabinet');
  assert.ok(unavailable);
  assert.ok(unavailable.disabled);
  const repair = h.nodes().flatMap(node => [node.props.children].flat())
    .find(child => child?.type?.name === 'RejectedPluginRemove');
  assert.equal(repair.props.knownRelease, liveRelease);
  h.unmount();
});

test('removes a synthetic installed package after confirmation and refreshes the shared catalog', async () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/ExternalUiPlugins.tsx');
  const plugin = { id: 'synthetic-ui', name: 'Synthetic UI', version: '1.0.0', digest: 'sha256:installed' };
  let removed;
  const h = componentHarness(file, 'ExternalUiPluginRemove', {
    '@tauri-apps/api/core': { invoke: async () => {} },
    '~/components/ui/alert-dialog': {
      AlertDialog: 'alert-dialog', AlertDialogClose: 'alert-dialog-close',
      AlertDialogDescription: 'alert-dialog-description', AlertDialogFooter: 'alert-dialog-footer',
      AlertDialogHeader: 'alert-dialog-header', AlertDialogPopup: 'alert-dialog-popup',
      AlertDialogTitle: 'alert-dialog-title',
    },
    '~/components/ui/button': { Button: 'button' },
    'lucide-react': new Proxy({}, { get: (_, name) => String(name) }),
    './external-ui-sdk': {
      externalUiError: failure => failure instanceof Error ? failure.message : String(failure),
      installExternalUiPlugin: async () => null,
      PLUGIN_CHANGED_SINCE_CATALOG: 'The plugin changed since the catalog was read. Refresh the list before removing it.',
      refreshExternalUiCatalog: async () => {},
      removeExternalUiPlugin: async item => {
        removed = item;
      },
    },
    './pages': { pages: { open() {}, current: () => 'plugins' }, workspacePage: () => '' },
  }, { plugin });
  await h.settle();
  assert.ok(h.nodes().some(node => node.props['aria-label'] === 'Remove Synthetic UI'));
  assert.equal(removed, undefined);
  h.nodes().find(node => node.props['aria-label'] === 'Remove Synthetic UI').props.onClick();
  await h.settle();
  assert.match(h.text(), /Remove Synthetic UI\?/);
  assert.match(h.text(), /Plugin data and the source folder stay in place/);
  assert.equal(removed, undefined);
  h.nodes().find(node => node.type === 'button' && node.props.children === 'Remove plugin').props.onClick();
  await h.settle();
  assert.equal(removed, plugin);
  h.unmount();
});

test('does not remove a changed package and asks the user to refresh the list', async () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/ExternalUiPlugins.tsx');
  const plugin = { id: 'synthetic-ui', name: 'Synthetic UI', version: '1.0.0', digest: 'sha256:old' };
  let removals = 0;
  let refreshed = 0;
  const h = componentHarness(file, 'ExternalUiPluginRemove', {
    '@tauri-apps/api/core': { invoke: async () => {} },
    '~/components/ui/alert-dialog': {
      AlertDialog: 'alert-dialog', AlertDialogClose: 'alert-dialog-close',
      AlertDialogDescription: 'alert-dialog-description', AlertDialogFooter: 'alert-dialog-footer',
      AlertDialogHeader: 'alert-dialog-header', AlertDialogPopup: 'alert-dialog-popup',
      AlertDialogTitle: 'alert-dialog-title',
    },
    '~/components/ui/button': { Button: 'button' },
    'lucide-react': new Proxy({}, { get: (_, name) => String(name) }),
    './external-ui-sdk': {
      externalUiError: failure => failure instanceof Error ? failure.message : String(failure),
      installExternalUiPlugin: async () => null,
      PLUGIN_CHANGED_SINCE_CATALOG: 'The plugin changed since the catalog was read. Refresh the list before removing it.',
      refreshExternalUiCatalog: async () => {
        refreshed++;
      },
      removeExternalUiPlugin: async () => {
        removals++;
        throw new Error('The plugin changed since the catalog was read. Refresh the list before removing it.');
      },
    },
    './pages': { pages: { open() {}, current: () => 'plugins' }, workspacePage: () => '' },
  }, { plugin });
  await h.settle();
  h.nodes().find(node => node.props['aria-label'] === 'Remove Synthetic UI').props.onClick();
  await h.settle();
  h.nodes().find(node => node.type === 'button' && node.props.children === 'Remove plugin').props.onClick();
  await h.settle();
  assert.equal(removals, 1);
  assert.match(h.text(), /This plugin changed\. Refresh the list before removing it/);
  assert.equal(refreshed, 1);
  h.nodes().find(node => node.type === 'button' && node.props.children === 'Refresh list').props.onClick();
  await h.settle();
  assert.doesNotMatch(h.text(), /This plugin changed/);
  assert.equal(removals, 1);
  h.unmount();
});

test('external review queues only contain actionable questions, approvals and reviews', () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/external-ui-sdk.ts');
  const h = componentHarness(file, 'useExternalUiCatalog', {
    '@tauri-apps/api/core': { Channel: class Channel {}, invoke: async () => null },
  });
  const waiting = { state: 'waiting', canComplete: true, projectId: 'project', startedAt: 1 };
  const entries = [
    { ...waiting, id: 'review', title: 'Review' },
    { ...waiting, id: 'stopped', title: 'Stopped', stopped: true },
    { ...waiting, id: 'interrupted', title: 'Interrupted', interrupted: true },
    { ...waiting, id: 'question', title: 'Question', request: { kind: 'question' } },
    { ...waiting, id: 'approval', title: 'Approval', request: { kind: 'approval' } },
    { ...waiting, id: 'failed', title: 'Failed', state: 'ended', failed: true },
  ];
  const queue = h.exports.reviewQueue({ entries: () => entries, projectTitle: () => 'Project' });
  assert.deepEqual(Array.from(queue, entry => [entry.threadId, entry.state]), [
    ['approval', 'approval'], ['question', 'question'], ['review', 'review'],
  ]);
});

test('publishes the removed package catalog to Workspace and Marketplace subscribers', async () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/external-ui-sdk.ts');
  const plugin = { id: 'synthetic-ui', name: 'Synthetic UI', version: '1.0.0', digest: 'sha256:installed' };
  const before = { directory: '/active-profile/external_plugins', packages: [plugin], rejected: [], prepared: null };
  const after = { ...before, packages: [] };
  const calls = [];
  let removed = false;
  const h = componentHarness(file, 'useExternalUiCatalog', {
    '@tauri-apps/api/core': {
      Channel: class Channel {},
      invoke: async command => {
        calls.push(command);
        if (command === 'remove_external_ui_plugin') { removed = true; return after; }
        return removed ? after : before;
      },
    },
  });
  await h.settle();
  await h.exports.refreshExternalUiCatalog();
  assert.deepEqual(h.exports.useExternalUiCatalog().catalog.packages, [plugin]);
  await h.exports.removeExternalUiPlugin(plugin);
  await h.exports.refreshExternalUiCatalog();
  const catalog = h.exports.useExternalUiCatalog().catalog;
  assert.deepEqual(catalog.packages, []);
  assert.equal(catalog.directory, before.directory);
  assert.deepEqual(calls, ['list_external_ui_plugins', 'remove_external_ui_plugin', 'list_external_ui_plugins']);
  h.unmount();
});

test('Mem0 setup shows the actual download progress and waits for service readiness', async () => {
  const panel = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/Mem0Setup.tsx');
  const modules = mocks();
  let end;
  let progress;
  let installs = 0;
  modules['@tauri-apps/api/core'] = {
    Channel: class { constructor(receive) { progress = receive; } },
    invoke: async (method, args) => {
      if (method === 'memory_setup_plan') {
        return {
          version: '0.1.1', platform: 'windows-x86_64', endpoint: 'http://127.0.0.1:8888',
          credentialRef: null,
          steps: [
            { title: 'Download release', commands: ['curl.exe archive'] },
            { title: 'Extract verified release', commands: ['tar.exe archive'] },
            { title: 'Start Mem0', commands: ['atelier-mem0-<SHA256>.exe serve'] },
          ],
        };
      }
      assert.equal(method, 'memory_setup');
      assert.equal(args.connection.endpoint, 'http://127.0.0.1:8888');
      assert.equal(args.connection.credentialRef, null);
      installs++;
      await new Promise(resolve => { end = resolve; });
    },
  };
  const h = componentHarness(panel, 'Mem0Setup', modules);
  await h.settle();
  assert.match(h.text(), /curl\.exe archive/);
  const submit = h.nodes().find(node => node.type === 'form').props.onSubmit;
  submit({ preventDefault() {} });
  submit({ preventDefault() {} });
  progress({ step: 0, command: 'curl.exe archive', totalBytes: 100, receivedBytes: 32 });
  await h.settle();
  assert.equal(installs, 1);
  assert.equal(h.nodes().find(node => node.type === 'progress').props.value, 32);
  progress({ step: 1, command: 'tar.exe archive' });
  progress({ step: 2, command: 'atelier-mem0-verified.exe serve' });
  await h.settle();
  assert.match(h.text(), /atelier-mem0-verified\.exe serve/);
  assert.doesNotMatch(h.text(), /Mem0 connector started/);
  end();
  await h.settle();
  assert.match(h.text(), /Mem0 connector started/);
  h.unmount();
});
