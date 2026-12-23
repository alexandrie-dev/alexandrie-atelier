import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness, textOf } from './screens-a/component-harness.mjs';

const page = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/PluginsPage.tsx');
const creatorPage = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/PluginCreatorPage.tsx');
const creatorCss = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/plugin-creator.css');
const listings = JSON.parse(readFileSync(new URL('./fixtures/marketplace.json', import.meta.url), 'utf8'));
const useMarketplaceListings = () => ({ listings });
const pageMocks = {
  './ExternalUiPlugins': {
    ExternalUiPlugins: 'external-ui-plugins', ExternalUiPluginRemove: 'remove-external-ui-plugin',
  },
  './external-ui-sdk': { useMarketplaceListings, useExternalUiCatalog: () => ({ desktop: false, catalog: null }) },
};

test('Sidebar pages give focus to their headings once when mounted', () => {
  for (const [file, title] of [[page, 'Plugins'], [creatorPage, 'What should your plugin do?']]) {
    const source = readFileSync(file, 'utf8');
    assert.match(source, /pageTitle\.current\?\.focus\(\{ preventScroll: true \}\); \}, \[\]\);/);
    assert.match(source, /tabIndex=\{-1\}/);
    assert(source.includes(title));
  }
});

test('Plugin Creator has a themed keyboard focus ring and wraps submission controls at narrow widths', () => {
  const css = readFileSync(creatorCss, 'utf8');
  assert.match(css, /\.hoh-plugin-creator__composer:has\(textarea:focus-visible\)[\s\S]*?outline: 2px solid var\(--ring\)/);
  assert.match(css, /\.hoh-plugin-creator__actions\s*\{[^}]*flex-wrap: wrap/);
  assert.match(css, /@media \(max-width: 24rem\)[\s\S]*?\.hoh-plugin-creator__actions\s*\{[^}]*flex: 1 1 100%/);
  assert.match(css, /\.hoh-plugin-creator__options\s*\{[^}]*flex: 1 1 100%/);
});

test('sidebar follows page and panel contributions as plugins are installed and removed', () => {
  const sidebar = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/SidebarTop.tsx');
  const catalog = { packages: [{ id: 'standalone' }] };
  const h = componentHarness(sidebar, 'SidebarTop', {
    '@tanstack/react-router': { useLocation: () => false, useNavigate: () => () => {} },
    '~/components/sidebar/SidebarThreadHeader': { SidebarThreadHeader: 'thread-header' },
    '~/components/ui/sidebar': { SidebarMenuButton: 'button', useSidebar: () => ({}) },
    '~/components/ui/toast': {},
    '../../hoh-host/config': {},
    './SidebarPages': { PageLayer: 'page-layer', usePage: () => 'workspace:board' },
    './external-ui-sdk': { useExternalUiCatalog: () => ({ catalog }) },
    './HomeDesign': { useHomeDesign: () => false },
    './UsageDock': { UsageDock: 'usage-dock' },
    './SessionImport': { SessionImport: 'session-import' },
    '../DesktopUpdateNotice': { DesktopUpdateNotice: 'update' },
    './LanAccessSettings': { lanAddress: () => null },
  });
  const group = name => h.nodes().find(node => node.props.role === 'group' && node.props['aria-label'] === name);
  assert.equal(group('Workspaces'), undefined);
  const tools = textOf(group('Tools'));
  assert.ok(tools.includes('Plugins'));

  catalog.packages.push({ id: 'board', workspaceLabel: 'Board' }, { id: 'queue', chatPanel: { sidebarLabel: 'Queue' } });
  h.forceRender();
  assert.equal(textOf(group('Tools')), tools);
  assert.match(textOf(group('Workspaces')), /Board.*Queue/);
  assert.equal(h.button('Board').props['aria-current'], 'page');

  catalog.packages.splice(1, 1);
  h.forceRender();
  assert.ok(h.button('Queue'));
  assert.ok(group('Workspaces'));
  catalog.packages.pop();
  h.forceRender();
  assert.equal(group('Workspaces'), undefined);
  assert.equal(textOf(group('Tools')), tools);
  h.unmount();
});

test('adds recognized Marketplace releases to the installed puzzle grid as the catalog changes', async () => {
  const [cabinet] = listings;
  const carousel = { ...listings[1], id: 'new-carousel', name: 'New Carousel' };
  const catalog = { packages: [
    { id: cabinet.id, version: '0.0.3', digest: cabinet.previousDigests[0] },
    { id: carousel.id, version: carousel.version, digest: 'sha256:local-copy' },
  ] };
  const h = componentHarness(page, 'PluginsPage', {
    ...pageMocks,
    './external-ui-sdk': { useMarketplaceListings: () => ({ listings: [cabinet, carousel] }), useExternalUiCatalog: () => ({ desktop: true, catalog }) },
  }, { inventory: { list: async () => [] } });
  await h.settle();
  const card = id => h.nodes().find(node => node.props['data-plugin-id'] === id);
  assert.match(textOf(card(cabinet.id)), /Cabinet.*v0\.0\.3.*installed/);
  assert.equal(card(carousel.id), undefined);
  assert.deepEqual([...h.nodes().find(node => node.type === 'external-ui-plugins').props.excludedPackages], [cabinet.id]);

  catalog.packages[0] = { id: cabinet.id, version: cabinet.version, digest: cabinet.digest };
  catalog.packages[1] = { id: carousel.id, version: carousel.version, digest: 'sha256:entry', manifestDigest: carousel.digest };
  h.forceRender();
  assert.ok(textOf(card(cabinet.id)).includes(`v${cabinet.version}`));
  assert.ok(card(carousel.id));
  h.unmount();
});

test('counts and filters external plugins while counting each official release once', async () => {
  const [cabinet] = listings;
  const catalog = { packages: [
    { id: cabinet.id, name: cabinet.name, version: cabinet.version, digest: cabinet.digest },
    { id: 'local-tool', name: 'Local Tool', version: '1.2.0', digest: 'sha256:local' },
  ], rejected: [], prepared: null };
  const h = componentHarness(page, 'PluginsPage', {
    ...pageMocks,
    './external-ui-sdk': { useMarketplaceListings, useExternalUiCatalog: () => ({ desktop: true, catalog }) },
  }, { inventory: { list: async () => [] } });
  await h.settle();
  assert.match(h.text(), /2 installed/);
  const search = h.nodes().find(node => node.type === 'input');
  assert.ok(search, 'external-only inventory keeps search available');
  search.props.onChange({ target: { value: 'local' } });
  await h.settle();
  const external = h.nodes().find(node => node.type === 'external-ui-plugins');
  assert.equal(external.props.query, 'local');
  assert.deepEqual([...external.props.excludedPackages], ['cabinet']);
  h.unmount();
});

test('shows an installed memory provider and its session data on one card', async () => {
  const listing = { id: 'memory-provider', name: 'Official Memory', version: '1.0.0', digest: 'sha256:fixture' };
  const catalog = { packages: [{ id: listing.id, version: listing.version, digest: listing.digest }] };
  const runtime = {
    id: listing.id,
    manifest: { name: listing.name, version: listing.version, runtime: 'external-memory-provider',
      panel: { title: 'Conversation memory', fields: [{ key: 'status', label: 'Last memory action' }] } },
    status: 'configured', data: { status: 'Saved a project fact' },
  };
  for (const available of [[], [listing]]) {
    const h = componentHarness(page, 'PluginsPage', {
      ...pageMocks,
      './external-ui-sdk': {
        useMarketplaceListings: () => ({ listings: available }), useExternalUiCatalog: () => ({ desktop: true, catalog }),
      },
    }, { inventory: { list: async () => [runtime] }, session: 'chat-1' });
    await h.settle();
    const cards = h.nodes().filter(node => node.props['data-plugin-id'] === listing.id);
    assert.equal(cards.length, 1);
    const category = h.nodes().find(node => node.props.className === 'hoh-plugin-category');
    assert.equal(textOf(category), available.length ? 'Official' : 'Extension');
    const external = h.nodes().find(node => node.type === 'external-ui-plugins');
    assert.equal(external.props.excludedPackages.has(listing.id), true);
    cards[0].props.onClick();
    await h.settle();
    const detail = h.tree().props.children.find(node => node?.props.memoryProvider?.id === listing.id);
    assert.deepEqual(detail?.props.memoryProvider, runtime);
    assert.equal(detail?.props.session, 'chat-1');
    h.unmount();
  }
});

test('opens Marketplace from the installed plugins page', async () => {
  const opened = [];
  const h = componentHarness(page, 'PluginsPage', {
    ...pageMocks,
    './pages': { pages: { open: name => opened.push(name) } },
    './external-ui-sdk': { useMarketplaceListings, useExternalUiCatalog: () => ({ desktop: true, catalog: { packages: [], rejected: [] } }) },
  }, { inventory: { list: async () => [] } });
  await h.settle();
  h.nodes().find(node => node.props.className === 'hoh-plugins__marketplace').props.onClick();
  assert.deepEqual(opened, ['plugin-marketplace']);
  h.unmount();
});

test('opens a compiled plugin from the inventory for the selected session', async () => {
  const calls = [];
  const plugin = {
    id: 'turn-note',
    manifest: { name: 'Последний ход', version: '0.1.0', panel: { title: 'Итог', fields: [{ key: 'turn', label: 'Ход' }] } },
    status: 'mounted', diagnostic: null, data: { turn: 3 },
  };
  const inventory = { async list(id) { calls.push(id); return [plugin]; } };
  const h = componentHarness(page, 'PluginsPage', pageMocks, { inventory, session: 'chat-1' });
  await h.settle();
  assert.deepEqual(calls, ['chat-1']);
  assert.match(h.text(), /Последний ход/);
  assert.match(h.text(), /Active/);
  assert.match(h.text(), /Session panel/);
  h.nodes().find(node => node.props['data-plugin-id'] === 'turn-note').props.onClick();
  await h.settle();
  assert.doesNotMatch(h.text(), /Последний ход/);
  h.unmount();
});

test('recognizes service names and filters the catalog by description', async () => {
  const inventory = { list: async () => [
    { id: 'write-notion', manifest: { name: 'Write to Notion', description: 'Send notes from YouTube to Stripey.' }, status: 'mounted' },
    { id: 'turn-note', manifest: { name: 'Last turn' }, status: 'disabled' },
  ] };
  const h = componentHarness(page, 'PluginsPage', pageMocks, { inventory });
  await h.settle();
  const search = h.nodes().find(node => node.type === 'input');
  search.props.onChange({ target: { value: ' yOuTuBe ' } });
  await h.settle();
  assert.match(h.text(), /Write to Notion/);
  assert.doesNotMatch(h.text(), /Last turn/);
  assert.equal(h.nodes().find(node => node.props.className === 'hoh-plugin-artwork').props.children.props.children.props.entity, 'notion');
  const mentions = h.nodes().filter(node => node.props.className === 'hoh-plugin-entity');
  assert.deepEqual(mentions.map(node => node.props.children[0].props.entity), ['youtube', 'rust']);
  h.unmount();
});

test('keeps plugin cards searchable when an older manifest supplies non-string display fields', async () => {
  const inventory = { list: async () => [
    { id: 'fallback-plugin', manifest: { name: 42, description: 17 }, status: 'disabled' },
  ] };
  const h = componentHarness(page, 'PluginsPage', pageMocks, { inventory });
  await h.settle();
  const search = h.nodes().find(node => node.type === 'input');
  search.props.onChange({ target: { value: 'fallback' } });
  await h.settle();
  assert.match(h.text(), /fallback-plugin/);
  assert.match(h.text(), /disabled/);
  search.props.onChange({ target: { value: 'no match' } });
  await h.settle();
  assert.match(h.text(), /No matching plugins/);
  h.unmount();
});

test('reports inventory failure instead of claiming the plugin list is empty', async () => {
  let attempts = 0;
  const opened = [];
  const catalog = { packages: [{ id: 'local-tool', name: 'Local Tool', version: '1.0.0', digest: 'sha256:local' }], rejected: [] };
  const h = componentHarness(page, 'PluginsPage', {
    ...pageMocks,
    './pages': { pages: { open: name => opened.push(name) } },
    './external-ui-sdk': { useMarketplaceListings, useExternalUiCatalog: () => ({ desktop: true, catalog }) },
  }, { inventory: { list: async () => { attempts++; if (attempts === 1) throw new Error('offline'); return []; } } });
  await h.settle();
  assert.match(h.text(), /Could not load the built-in plugin inventory/);
  assert.match(h.text(), /Retry inventory/);
  assert.match(h.text(), /1 installed/);
  assert.doesNotMatch(h.text(), /No plugins installed/);
  assert.ok(h.nodes().some(node => node.props.className === 'hoh-plugins__marketplace'),
    'external plugin inventory and Marketplace remain available when built-in inventory fails');
  await h.click('Retry inventory');
  assert.equal(attempts, 2);
  assert.doesNotMatch(h.text(), /Could not load the built-in plugin inventory/);
  assert.match(h.text(), /1 installed/);
  h.nodes().find(node => node.props.className === 'hoh-plugins__marketplace').props.onClick();
  assert.deepEqual(opened, ['plugin-marketplace']);
  h.unmount();
});

test('shows the empty state only after the engine returns an empty inventory', async () => {
  const h = componentHarness(page, 'PluginsPage', pageMocks, { inventory: { list: async () => [] } });
  await h.settle();
  assert.match(h.text(), /No plugins installed/);
  assert(h.nodes().some(node => node.props['data-plugin-empty'] !== undefined));
  h.unmount();
});

const creatorMocks = {
  '@t3tools/client-runtime/voice-input': { VOICE_RECORDING_LIMIT_SECONDS: 300 },
  '@effect/atom-react': { useAtomValue: () => ({}) },
  '@tanstack/react-router': { useNavigate: () => () => {} },
  '~/state/server': { primaryServerKeybindingsAtom: {} },
  '~/speech/useDictationShortcut': { useDictationShortcut: () => 'Ctrl+Shift+Space' },
  '~/components/chat/ComposerSpeechButton': {
    ComposerSpeechButton: 'voice-start', ComposerSpeechRecordingPill: 'voice-recording',
  },
  './whisper/useComposerSpeechInput': {
    useWhisperDictation: () => ({ available: false, blocksSubmission: false }),
  },
  '../../t3/base/web/components/ui/select': {
    Select: 'select-root', SelectTrigger: 'button', SelectPopup: 'select-popup', SelectItem: 'select-item',
  },
};
const creatorOptions = {
  projects: [{ id: 'checkout', title: 'HoH worktree', path: '/work/hoh' }],
  harnesses: [
    { executor: 'claude', name: 'Claude', model: 'sonnet', available: false, reason: 'Sign in to Claude.' },
    { executor: 'codex', name: 'Codex', model: 'gpt', available: true },
  ],
};

async function filledForm(h) {
  h.byId('plugin-creator-brief').props.onChange({ target: { value: '  Add a clock tool.  ' } });
  await h.settle();
  return h.nodes().find(node => node.type === 'form');
}

test('Plugin Creator collects the checkout, harness and brief and opens the launched chat once', async () => {
  const launched = [];
  const opened = [];
  let added = 0;
  const creator = {
    options: async () => creatorOptions,
    subscribe: () => () => {},
    launch: async input => { launched.push(input); return 'plugin-chat'; },
  };
  const h = componentHarness(creatorPage, 'PluginCreatorPage', creatorMocks, {
    creator, onAddProject: () => added++, onOpenThread: id => opened.push(id),
  });
  await h.settle();
  assert(h.nodes().find(node => node.props['aria-label'] === 'Send plugin request').disabled);
  assert.equal(textOf(h.byId('plugin-creator-project')), 'HoH worktree');
  assert.equal(textOf(h.byId('plugin-creator-harness')), 'Codex');
  h.nodes().find(node => node.props['aria-label'] === 'Choose or create starting folder').props.onClick();
  assert.equal(added, 1);
  await h.click('Summarize session activity');
  assert.equal(h.byId('plugin-creator-brief').props.value, 'Summarize session activity');
  const form = await filledForm(h);
  const event = { preventDefault() {} };
  await Promise.all([form.props.onSubmit(event), form.props.onSubmit(event)]);
  await h.settle();
  assert.equal(launched.length, 1);
  assert.equal(launched[0].projectId, 'checkout');
  assert.equal(launched[0].executor, 'codex');
  assert.equal(launched[0].brief, 'Add a clock tool.');
  assert.deepEqual(opened, ['plugin-chat']);
  h.unmount();
});

test('Plugin Creator retries loading options in place and keeps the request draft', async () => {
  let attempts = 0;
  const creator = {
    options: async () => {
      attempts++;
      if (attempts === 1) throw new Error('Projects are temporarily unavailable.');
      return creatorOptions;
    },
    subscribe: () => () => {},
    launch: async () => assert.fail('The retry test must not launch a chat'),
  };
  const h = componentHarness(creatorPage, 'PluginCreatorPage', creatorMocks, {
    creator, onAddProject() {}, onOpenThread() {},
  });
  await h.settle();
  assert.match(h.text(), /Projects are temporarily unavailable/);
  assert.equal(attempts, 1);
  await h.click('Retry');
  await h.settle();
  assert.equal(attempts, 2);
  assert.equal(h.button('Retry'), undefined);
  assert.equal(textOf(h.byId('plugin-creator-project')), 'HoH worktree');
  assert.match(h.text(), /Permission changes still need your approval/);
  h.unmount();
});

test('Plugin Creator preserves the chosen folder and brief while opening Providers', async () => {
  const routes = [];
  const providersOnly = {
    projects: [
      { id: 'checkout', title: 'HoH worktree', path: '/work/hoh' },
      { id: 'other', title: 'Other project', path: '/work/other' },
    ],
    harnesses: [{ executor: 'claude', name: 'Claude', model: 'sonnet', available: false, reason: 'Claude CLI is not on PATH.' }],
  };
  const creator = {
    options: async () => providersOnly,
    subscribe: () => () => {},
    launch: async () => assert.fail('Creator launched without an available agent'),
  };
  const h = componentHarness(creatorPage, 'PluginCreatorPage', {
    ...creatorMocks,
    '@tanstack/react-router': { useNavigate: () => route => { routes.push(route); } },
  }, { creator, onAddProject() {}, onOpenThread() {} });
  await h.settle();
  const projectPicker = h.nodes().find(node => node.type === 'select-root' && node.props.value !== undefined);
  projectPicker.props.onValueChange('checkout');
  h.byId('plugin-creator-brief').props.onChange({ target: { value: 'Keep this description after setup.' } });
  await h.settle();
  assert.equal(h.button('Set up an agent')?.type, 'button');
  assert.equal(h.button('Send plugin request'), undefined);
  await h.click('Set up an agent');
  assert.equal(routes.length, 1);
  assert.equal(routes[0].to, '/settings/providers');
  assert.equal(routes[0].search.environmentId, 'hoh-local');
  const saved = JSON.parse(h.sessionStorage.getItem('hoh.plugin-creator.draft.v1'));
  assert.deepEqual(saved, { projectId: 'checkout', brief: 'Keep this description after setup.' });
  h.unmount();

  const resumed = componentHarness(creatorPage, 'PluginCreatorPage', creatorMocks, {
    creator, onAddProject() {}, onOpenThread() {}, __sessionStorage: { 'hoh.plugin-creator.draft.v1': JSON.stringify(saved) },
  });
  await resumed.settle();
  assert.equal(textOf(resumed.byId('plugin-creator-project')), 'HoH worktree');
  assert.equal(resumed.byId('plugin-creator-brief').props.value, 'Keep this description after setup.');
  resumed.unmount();
});

test('Plugin Creator keeps the request available when starting a harness fails', async () => {
  const creator = {
    options: async () => creatorOptions,
    subscribe: () => () => {},
    launch: async () => { throw new Error('Choose a folder for the plugin.'); },
  };
  const h = componentHarness(creatorPage, 'PluginCreatorPage', creatorMocks, {
    creator, onAddProject() {}, onOpenThread: () => assert.fail('Opened a failed launch'),
  });
  await h.settle();
  const form = await filledForm(h);
  await form.props.onSubmit({ preventDefault() {} });
  await h.settle();
  assert.match(h.text(), /Choose a folder for the plugin/);
  assert.equal(h.byId('plugin-creator-brief').props.value, '  Add a clock tool.  ');
  assert.equal(h.nodes().find(node => node.props['aria-label'] === 'Send plugin request').disabled, false);
  h.byId('plugin-creator-brief').props.onChange({ target: { value: 'A corrected request.' } });
  await h.settle();
  assert.doesNotMatch(h.text(), /Choose a folder for the plugin/);
  h.unmount();
});

test('Plugin Creator opens a successful chat when the page unmounts during launch', async () => {
  let finishLaunch;
  const opened = [];
  const creator = {
    options: async () => creatorOptions,
    subscribe: () => () => {},
    launch: () => new Promise(resolve => { finishLaunch = resolve; }),
  };
  const h = componentHarness(creatorPage, 'PluginCreatorPage', creatorMocks, {
    creator, onAddProject() {}, onOpenThread: id => opened.push(id),
  });
  await h.settle();
  const form = await filledForm(h);
  const pending = form.props.onSubmit({ preventDefault() {} });
  h.unmount();
  finishLaunch('created-chat');
  await pending;
  assert.deepEqual(opened, ['created-chat']);
});

test('Plugin Creator keeps dictated text in the draft until it is submitted', async () => {
  const launched = [];
  let dictation;
  let blocksSubmission = false;
  const h = componentHarness(creatorPage, 'PluginCreatorPage', {
    ...creatorMocks,
    './whisper/useComposerSpeechInput': {
      useWhisperDictation(options) {
        dictation = options;
        return {
          available: true, configured: true, blocksSubmission, freezesEditor: blocksSubmission,
          state: { phase: blocksSubmission ? 'recording' : 'idle' },
          start() { blocksSubmission = true; },
          stop() {
            blocksSubmission = false;
            options.commitDraft(options.readDraft().text + ' With a voice command.');
          },
        };
      },
    },
  }, {
    creator: {
      options: async () => creatorOptions,
      subscribe: () => () => {},
      launch: async input => { launched.push(input); return 'plugin-chat'; },
    },
    onAddProject() {},
    onOpenThread() {},
  });
  h.window.requestAnimationFrame = () => 0;
  await h.settle();
  await filledForm(h);
  h.nodes().find(node => node.type === 'voice-start').props.onStart();
  h.forceRender();
  await h.nodes().find(node => node.type === 'form').props.onSubmit({ preventDefault() {} });
  assert.equal(launched.length, 0);
  assert.equal(dictation.readDraft().text, '  Add a clock tool.  ');
  h.nodes().find(node => node.type === 'voice-recording').props.onStop();
  await h.settle();
  assert.equal(launched.length, 0);
  assert.match(h.byId('plugin-creator-brief').props.value, /With a voice command/);
  await h.nodes().find(node => node.type === 'form').props.onSubmit({ preventDefault() {} });
  assert.equal(launched.length, 1);
  h.unmount();
});

test('Plugin Creator binds the configured dictation shortcut to its request field', async () => {
  const bindings = [];
  const h = componentHarness(creatorPage, 'PluginCreatorPage', {
    ...creatorMocks,
    '~/speech/useDictationShortcut': {
      useDictationShortcut(input) { bindings.push(input); return 'Ctrl+Shift+Space'; },
    },
    './whisper/useComposerSpeechInput': {
      useWhisperDictation: () => ({
        available: true, configured: false, settingsStatus: 'ready', blocksSubmission: false,
        state: { phase: 'idle' }, start() {}, stop() {}, cancel() {},
      }),
    },
  }, {
    creator: { options: async () => creatorOptions, subscribe: () => () => {} },
    onAddProject() {}, onOpenThread() {},
  });
  await h.settle();
  assert.ok(bindings.length > 0);
  const binding = bindings.at(-1);
  assert.equal(binding.disabled, false);
  assert.equal(binding.terminalOpen, false);
  assert.equal(binding.modelPickerOpen, false);
  assert.equal(binding.targetRef.current, h.byId('plugin-creator-brief').props.ref.current);
  assert.equal(h.nodes().find(node => node.props['aria-label'] === 'Send plugin request').disabled, true);
  h.unmount();
});

test('keeps the active managed Mem0 service visible beside an older setup page', async () => {
  const listing = { id: 'mem0', name: 'Mem0 Memory', version: '0.1.0', digest: 'sha256:mem0-ui' };
  const catalog = { packages: [{ id: listing.id, version: listing.version, digest: listing.digest }] };
  const runtime = {
    id: 'mem0',
    manifest: { name: 'Mem0 Memory', version: '0.1.1', runtime: 'external-memory-provider', managed: true,
      panel: { title: 'Conversation memory', fields: [{ key: 'status', label: 'Last memory action' }] } },
    status: 'configured',
    data: { status: 'Saved a project fact' },
  };
  const h = componentHarness(page, 'PluginsPage', {
    ...pageMocks,
    './external-ui-sdk': {
      useMarketplaceListings: () => ({ listings: [listing], status: 'ready' }),
      useExternalUiCatalog: () => ({ desktop: true, catalog }),
    },
  }, { inventory: { list: async () => [runtime] }, session: 'chat-1' });
  await h.settle();
  const cards = h.nodes().filter(node => node.props['data-plugin-id'] === 'mem0');
  assert.equal(cards.length, 2);
  assert.match(textOf(cards[0]), /Mem0 Memory.*v0\.1\.1.*Service.*configured/);
  assert.match(textOf(cards[1]), /Mem0 Memory setup page.*v0\.1\.0/);
  catalog.packages[0].version = '0.1.1';
  h.forceRender();
  assert.equal(h.nodes().filter(node => node.props['data-plugin-id'] === 'mem0').length, 2);
  cards[0].props.onClick();
  await h.settle();
  const detail = h.tree().props.children.find(node => node?.props.plugin === runtime);
  assert.equal(detail?.props.session, 'chat-1');
  h.unmount();
});

test('plugin artwork ignores remote and non-image sources and recovers after a broken logo is replaced', () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/PluginLogo.tsx');
  const props = { logoKey: 'package:board', logo: 'https://example.org/logo.png', children: 'default icon' };
  const h = componentHarness(file, 'PluginLogo', {}, props);
  assert.equal(h.text(), 'default icon');
  props.logo = 'data:text/html;base64,AAAA';
  h.forceRender();
  assert.equal(h.text(), 'default icon');
  props.logo = 'data:image/png;base64,AAAA';
  h.forceRender();
  h.tree().props.onError();
  h.render();
  assert.equal(h.text(), 'default icon');
  props.logo = 'data:image/webp;base64,BBBB';
  h.forceRender();
  assert.equal(h.tree().props.src, props.logo);
  h.unmount();
});

test('a personal logo takes precedence until reset, then follows the current release', () => {
  const file = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/PluginLogo.tsx');
  const props = { logoKey: 'package:board', logo: 'data:image/png;base64,AAAA', children: 'default icon' };
  const custom = 'data:image/png;base64,BBBB';
  const module = { useLogoOverride: key => key === 'package:board' ? custom : null, isLogo: value => !!value };
  const h = componentHarness(file, 'PluginLogo', { './plugin-logo-store': module }, props);
  assert.equal(h.tree().props.src, custom);
  props.logo = 'data:image/webp;base64,CCCC';
  h.forceRender();
  assert.equal(h.tree().props.src, custom);
  props.logoKey = 'builtin:board';
  h.forceRender();
  assert.equal(h.tree().props.src, props.logo);
  props.logoKey = 'package:board';
  module.useLogoOverride = () => null;
  h.forceRender();
  assert.equal(h.tree().props.src, props.logo);
  h.unmount();
});
