import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let built;
let createHohLocalSettings;
let connect;
before(async () => {
  built = await buildHost({ 'local-settings': 'src/t3-entry/local-settings.ts' });
  ({ createHohLocalSettings } = await built.load('local-settings'));
  const [{ HohHost }, { WireServer }, { HohWebSocket }] = await Promise.all([
    built.load('host'), built.load('wire'), built.load('socket'),
  ]);
  connect = (storage, keybindingsDisk) => {
    const engine = new FakeEngine();
    if (keybindingsDisk) engine.keybindingsDisk = keybindingsDisk;
    const host = new HohHost({ engine, storage, createLocalSettings: createHohLocalSettings });
    const clients = [];
    const openClient = () => {
      const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
      clients.push(client);
      return client;
    };
    const close = () => {
      for (const client of clients) client.close();
      host.stop();
    };
    return { client: openClient(), openClient, close };
  };
});
after(async () => {
  if (built) await rm(built.dir, { recursive: true, force: true });
});

function preferences() {
  const values = new Map();
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  };
}

test('config subscribers on separate connections receive the same post-snapshot keybinding delta', async () => {
  const connected = connect(preferences());
  try {
    const { client, openClient } = connected;
    const other = openClient();
    const [first, second] = await Promise.all([
      client.stream('subscribeServerConfig'),
      other.stream('subscribeServerConfig'),
    ]);
    const snapshot = event => event.type === 'snapshot';
    const [before, peerBefore] = await Promise.all([first.until(snapshot), second.until(snapshot)]);
    assert.deepEqual(before.config.keybindings, peerBefore.config.keybindings);
    const updated = await client.call('server.upsertKeybinding', {
      key: 'cmd+k', command: 'commandPalette.toggle', when: '!terminalFocus',
    });
    assert.notDeepEqual(updated.keybindings, before.config.keybindings);
    const delta = event => event.type === 'keybindingsUpdated';
    const [firstDelta, secondDelta] = await Promise.all([first.until(delta, 1), second.until(delta, 1)]);
    assert.deepEqual(firstDelta.payload, updated);
    assert.deepEqual(secondDelta, firstDelta);
    assert.equal(first.values[0], before);
    assert.equal(second.values[0], peerBefore);
    assert.equal(first.values.filter(delta).length, 1);
    assert.equal(second.values.filter(delta).length, 1);
  } finally {
    connected.close();
  }
});

test('a late config subscriber gets the current keybindings before a subsequent removal', async () => {
  const connected = connect(preferences());
  try {
    const rule = { key: 'cmd+k', command: 'commandPalette.toggle', when: '!terminalFocus' };
    const updated = await connected.client.call('server.upsertKeybinding', rule);
    const subscriber = connected.openClient();
    const stream = await subscriber.stream('subscribeServerConfig');
    const snapshot = await stream.until(event => event.type === 'snapshot');
    assert.equal(stream.values[0], snapshot);
    assert.deepEqual(snapshot.config.keybindings, updated.keybindings);

    const removed = await connected.client.call('server.removeKeybinding', rule);
    const delta = await stream.until(event => event.type === 'keybindingsUpdated', 1);
    assert.deepEqual(delta.payload, removed);
    assert.notDeepEqual(removed.keybindings, updated.keybindings);
  } finally {
    connected.close();
  }
});

test('editing a keybinding streams the effective rules and persists them across a restart', async () => {
  const storage = preferences();
  const connected = connect(storage);
  const changedRule = { key: 'cmd+k', command: 'commandPalette.toggle', when: '!terminalFocus' };
  try {
    const { client } = connected;
    const stream = await client.stream('subscribeServerConfig', {});
    await stream.until(event => event.type === 'snapshot');
    const response = await client.call('server.upsertKeybinding', changedRule);
    const rows = response.keybindings.filter(binding => binding.command === changedRule.command);
    assert.equal(rows.length, 1);
    assert.equal(rows[0].shortcut.metaKey, true);
    assert.equal(rows[0].shortcut.modKey, false);
    const updated = await stream.until(event => event.type === 'keybindingsUpdated');
    assert.deepEqual(updated.payload, response);
  } finally {
    connected.close();
  }

  const reopened = connect(storage);
  try {
    const { client } = reopened;
    const config = await client.call('server.getConfig');
    const binding = config.keybindings.find(binding => binding.command === changedRule.command);
    assert.equal(binding.shortcut.metaKey, true);
    const removed = await client.call('server.removeKeybinding', { ...changedRule, key: 'meta+k', when: '! terminalFocus' });
    const restored = removed.keybindings.find(binding => binding.command === changedRule.command);
    assert.equal(restored.shortcut.modKey, true);
  } finally {
    reopened.close();
  }
});

test('unassigning one default shortcut preserves siblings and rejects invalid rules', async () => {
  const connected = connect(preferences());
  try {
    const { client } = connected;
    const disabled = await client.call('server.upsertKeybinding', {
      key: 'mod+n',
      command: 'chat.new',
      when: 'false',
      replace: { key: 'mod+n', command: 'chat.new', when: '!terminalFocus' },
    });
    const bindings = disabled.keybindings.filter(binding => binding.command === 'chat.new');
    assert.equal(bindings.length, 2);
    assert(bindings.some(binding => binding.shortcut.shiftKey && binding.shortcut.key === 'o'));
    assert(bindings.some(binding => binding.shortcut.key === 'n' && binding.whenAst?.name === 'false'));

    const invalid = await client.request('server.upsertKeybinding', {
      key: 'mod+',
      command: 'chat.new',
      when: 'terminalFocus &&',
    });
    assert.equal(invalid._tag, 'Failure');
    assert.equal(invalid.cause[0].error._tag, 'KeybindingsConfigParseError');
    assert.deepEqual((await client.call('server.getConfig')).keybindings, disabled.keybindings);
  } finally {
    connected.close();
  }
});

test('local model and provider preferences survive a restart without changing the harness', async () => {
  const storage = preferences();
  const connected = connect(storage);
  const favorite = { provider: 'codex', model: 'gpt-6-sol', favorite: true };
  try {
    const { client } = connected;
    await client.call('server.updateSettings', {
      patch: { setModelFavorites: [favorite], setModelsHidden: [{ provider: 'claudeAgent', model: 'claude-opus', hidden: true }] },
      providerInstanceMutation: {
        operation: 'upsert', instanceId: 'codex', instance: { driver: 'codex', displayName: 'Codex work' },
      },
    });
    const refreshed = await client.call('server.refreshProviders', { refreshModels: true });
    assert.equal(refreshed.providers.find(provider => provider.instanceId === 'codex').displayName, 'Codex work');
  } finally {
    connected.close();
  }

  const reopened = connect(storage);
  try {
    const { client } = reopened;
    const config = await client.call('server.getConfig');
    assert.equal(config.providers.find(provider => provider.instanceId === 'codex').displayName, 'Codex work');
    assert.deepEqual(config.settings.favorites, [{ provider: 'codex', model: 'gpt-6-sol' }]);
    assert.deepEqual(config.settings.providerModelPreferences.claudeAgent.hiddenModels, ['claude-opus']);
    assert.equal(config.settings.providerInstances.pi.enabled, true);
    const settings = await client.call('server.updateSettings', {
      patch: {},
      providerInstanceMutation: { operation: 'remove', instanceId: 'codex' },
    });
    assert.equal(settings.providerInstances.codex, undefined);
    assert.equal(settings.favorites.length, 1);
  } finally {
    reopened.close();
  }
});

test('Snooze presets and the default permission mode persist in window settings', async () => {
  const storage = preferences();
  const snoozePresets = [{ kind: 'after', minutes: 45 }, { kind: 'at', day: 'tomorrow', time: '08:00' }];
  const defaultRuntimeMode = 'approval-required';
  const connected = connect(storage);
  try {
    const settings = await connected.client.call('server.updateSettings', {
      patch: { snoozePresets, defaultRuntimeMode },
    });
    assert.deepEqual(settings.snoozePresets, snoozePresets);
    assert.equal(settings.defaultRuntimeMode, defaultRuntimeMode);
  } finally {
    connected.close();
  }

  const reopened = connect(storage);
  try {
    const settings = await reopened.client.call('server.getSettings');
    assert.deepEqual(settings.snoozePresets, snoozePresets);
    assert.equal(settings.defaultRuntimeMode, defaultRuntimeMode);
  } finally {
    reopened.close();
  }
});

test('desktop keybindings migrate old rules and reconcile direct edits with the settings grid', async () => {
  const storage = preferences();
  const custom = { key: 'ctrl+shift+y', command: 'chat.new', when: '!terminalFocus' };
  const future = { key: 'ctrl+shift+u', command: 'future.command' };
  storage.setItem('hoh.keybindings.v1', JSON.stringify([custom, future]));
  const path = '/home/fixture/.config/local.hoh.desktop/keybindings.json';
  let contents = null;
  let revision = null;
  let counter = 0;
  let anotherEdit;
  const opened = [];
  const update = text => { contents = text; revision = String(++counter); };
  const read = async () => ({ path, contents, revision });
  const disk = {
    read,
    async write(expected, text) {
      if (anotherEdit) {
        update(anotherEdit);
        anotherEdit = undefined;
      }
      if (expected !== revision) return null;
      update(text);
      return read();
    },
    async open(editor) { opened.push(editor); },
  };

  const connected = connect(storage, disk);
  try {
    const { client } = connected;
    const changes = await client.stream('subscribeServerConfig');
    const config = await changes.until(event => event.type === 'snapshot' && event.config.keybindingsConfigPath === path);
    assert.deepEqual(JSON.parse(contents).filter(rule => rule.command === 'chat.new'), [custom]);
    assert.deepEqual(JSON.parse(contents).at(-1), future);
    assert.equal(config.config.issues[0]?.kind, 'keybindings.invalid-entry');
    assert.equal(storage.getItem('hoh.keybindings.migrated.v1'), 'true');
    assert.deepEqual(JSON.parse(storage.getItem('hoh.keybindings.v1')), [custom, future]);

    await client.call('shell.openInEditor', { cwd: path, editor: 'vscode' });
    assert.deepEqual(opened, ['vscode']);
    const outside = await client.request('shell.openInEditor', { cwd: path + '.copy', editor: 'vscode' });
    assert.equal(outside._tag, 'Failure');
    assert.deepEqual(opened, ['vscode']);

    const priorEvents = changes.values.length;
    update('not json');
    await changes.until(event =>
      event.type === 'keybindingsUpdated'
        && event.payload.issues.some(issue => issue.kind === 'keybindings.malformed-config'), priorEvents);
    const refused = await client.request('server.upsertKeybinding', custom);
    assert.equal(refused._tag, 'Failure');
    assert.equal(contents, 'not json');

    const second = { key: 'ctrl+shift+y', command: 'commandPalette.toggle', when: 'composerFocus' };
    const external = { ...custom, key: 'ctrl+shift+q' };
    const next = changes.values.length;
    update(`[// direct editor save\n${JSON.stringify(custom)},${JSON.stringify(second)},]`);
    await changes.until(event => event.type === 'keybindingsUpdated' && event.payload.issues.length === 0, next);
    const effective = await client.call('server.getConfig');
    assert.deepEqual(effective.keybindings.slice(-2).map(rule => rule.command), ['chat.new', 'commandPalette.toggle']);

    anotherEdit = JSON.stringify([external, second]);
    const replacement = { ...second, key: 'ctrl+shift+z' };
    await client.call('server.upsertKeybinding', { ...replacement, replace: second });
    assert.deepEqual(JSON.parse(contents), [external, replacement]);
  } finally { connected.close(); }
});
