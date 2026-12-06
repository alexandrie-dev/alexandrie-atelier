// Adapted to Atelier's wire API from T3 Code packages/shared/src/serverSettings.test.ts,
// commit 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let built, connect;
before(async () => {
  built = await buildHost({ 'local-settings': 'src/t3-entry/local-settings.ts' });
  const [{ createHohLocalSettings }, { HohHost }, { WireServer }, { HohWebSocket }] = await Promise.all([
    built.load('local-settings'), built.load('host'), built.load('wire'), built.load('socket'),
  ]);
  connect = storage => {
    const host = new HohHost({ engine: new FakeEngine(), storage, createLocalSettings: createHohLocalSettings });
    const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
    return { client, close() { client.close(); host.stop(); } };
  };
});
after(async () => { if (built) await rm(built.dir, { recursive: true, force: true }); });

function preferences() {
  const values = new Map();
  return { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
}

test('named projects retain independent defaults for the model, permissions and workspace', async () => {
  const storage = preferences();
  const first = connect(storage);
  const firstProject = {
    defaultModelSelection: { instanceId: 'codex', model: 'gpt-6-sol' },
    defaultRuntimeMode: 'auto-accept-edits', defaultThreadEnvMode: 'worktree', newWorktreesStartFromOrigin: true,
  };
  const secondProject = { defaultModelSelection: null, defaultRuntimeMode: 'approval-required', defaultThreadEnvMode: 'local' };
  try {
    const before = await first.client.call('server.getSettings', {});
    const saved = await first.client.call('server.updateSettings', { patch: { projectSettingsOverrides: {
      'p-first': firstProject, 'p-second': secondProject,
    } } });
    assert.deepEqual(saved.projectSettingsOverrides, { 'p-first': firstProject, 'p-second': secondProject });
    assert.deepEqual(saved.defaultModelSelection, before.defaultModelSelection);
    assert.equal(saved.defaultRuntimeMode, before.defaultRuntimeMode);
  } finally { first.close(); }
  const restarted = connect(storage);
  try {
    const settings = await restarted.client.call('server.getSettings', {});
    assert.deepEqual(settings.projectSettingsOverrides, { 'p-first': firstProject, 'p-second': secondProject });
  } finally { restarted.close(); }
});

test('prompt suggestions are opt-in and persist in the existing window preferences', async () => {
  const storage = preferences();
  const first = connect(storage);
  try {
    assert.equal((await first.client.call('server.getSettings')).promptSuggestionsEnabled, false);
    const changed = await first.client.call('server.updateSettings', { patch: { promptSuggestionsEnabled: true } });
    assert.equal(changed.promptSuggestionsEnabled, true);
  } finally { first.close(); }
  const reopened = connect(storage);
  try {
    assert.equal((await reopened.client.call('server.getSettings')).promptSuggestionsEnabled, true);
    assert.equal((await reopened.client.call('server.updateSettings', { patch: { promptSuggestionsEnabled: false } })).promptSuggestionsEnabled, false);
  } finally { reopened.close(); }
});

// T3: "keeps concurrent adds and removes of the same favorite idempotent".
test('favorite updates are idempotent across the wire and restart', async () => {
  const storage = preferences();
  const first = connect(storage);
  const favorite = { provider: 'codex', model: 'sol', favorite: true };
  try {
    for (let i = 0; i < 2; i++) {
      const settings = await first.client.call('server.updateSettings', { patch: { setModelFavorites: [favorite] } });
      assert.deepEqual(settings.favorites, [{ provider: 'codex', model: 'sol' }]);
    }
  } finally { first.close(); }
  const second = connect(storage);
  try {
    assert.deepEqual((await second.client.call('server.getSettings')).favorites, [{ provider: 'codex', model: 'sol' }]);
    for (let i = 0; i < 2; i++) {
      const settings = await second.client.call('server.updateSettings', { patch: { setModelFavorites: [{ ...favorite, favorite: false }] } });
      assert.deepEqual(settings.favorites, []);
    }
  } finally { second.close(); }
});

// T3: "keeps the same model on different provider instances as separate favorites".
test('same model favorites stay isolated by provider through edits and restart', async () => {
  const storage = preferences();
  const first = connect(storage);
  try {
    for (const provider of ['codex', 'claudeAgent']) {
      await first.client.call('server.updateSettings', { patch: { setModelFavorites: [{ provider, model: 'shared-model', favorite: true }] } });
    }
    const result = await first.client.call('server.updateSettings', { patch: { setModelFavorites: [{ provider: 'codex', model: 'shared-model', favorite: false }] } });
    assert.deepEqual(result.favorites, [{ provider: 'claudeAgent', model: 'shared-model' }]);
  } finally { first.close(); }
  const second = connect(storage);
  try {
    assert.deepEqual((await second.client.call('server.getSettings')).favorites, [{ provider: 'claudeAgent', model: 'shared-model' }]);
  } finally { second.close(); }
});

// T3: "preserves unrelated models and providers during bulk visibility and order edits".
test('bulk model visibility and order edits preserve other providers across restart', async () => {
  const storage = preferences();
  const first = connect(storage);
  try {
    await first.client.call('server.updateSettings', { patch: { providerModelPreferences: {
      codex: { hiddenModels: ['astra'], modelOrder: ['sol'] },
      claudeAgent: { hiddenModels: ['opus'], modelOrder: ['sonnet', 'opus'] },
    } } });
    await first.client.call('server.updateSettings', { patch: { setModelsHidden: [{ provider: 'codex', model: 'luna', hidden: true }] } });
    const updated = await first.client.call('server.updateSettings', { patch: {
      setModelsHidden: [{ provider: 'codex', model: 'astra', hidden: false }, { provider: 'codex', model: 'sol', hidden: true }],
      setProviderModelOrder: { provider: 'codex', modelOrder: ['sol', 'luna', 'astra'] },
    } });
    assert.deepEqual(updated.providerModelPreferences.codex, { hiddenModels: ['luna', 'sol'], modelOrder: ['sol', 'luna', 'astra'] });
    assert.deepEqual(updated.providerModelPreferences.claudeAgent, { hiddenModels: ['opus'], modelOrder: ['sonnet', 'opus'] });
    const cleared = await first.client.call('server.updateSettings', { patch: { setProviderModelOrder: { provider: 'codex', modelOrder: [] } } });
    assert.deepEqual(cleared.providerModelPreferences.codex, { hiddenModels: ['luna', 'sol'], modelOrder: [] });
  } finally { first.close(); }
  const second = connect(storage);
  try {
    const { providerModelPreferences } = await second.client.call('server.getSettings');
    assert.deepEqual(providerModelPreferences.codex, { hiddenModels: ['luna', 'sol'], modelOrder: [] });
    assert.deepEqual(providerModelPreferences.claudeAgent, { hiddenModels: ['opus'], modelOrder: ['sonnet', 'opus'] });
  } finally { second.close(); }
});

// T3: "keeps explicit clears when a delayed migration arrives from another device".
test('a delayed model preference migration cannot undo explicit clears', async () => {
  const storage = preferences();
  const first = connect(storage);
  try {
    await first.client.call('server.updateSettings', { patch: { favorites: [], providerModelPreferences: {} } });
    const result = await first.client.call('server.updateSettings', { patch: { migrateModelPreferences: {
      favorites: [{ provider: 'codex', model: 'sol' }],
      providerModelPreferences: { codex: { hiddenModels: ['astra'], modelOrder: ['sol'] } },
    } } });
    assert.deepEqual(result.favorites, []);
    assert.deepEqual(result.providerModelPreferences, {});
  } finally { first.close(); }
  const second = connect(storage);
  try {
    const settings = await second.client.call('server.getSettings');
    assert.deepEqual(settings.favorites, []);
    assert.deepEqual(settings.providerModelPreferences, {});
  } finally { second.close(); }
});

// T3: "sets favorites without losing changes from other clients".
test('a stale empty migration preserves previously added favorites', async () => {
  const storage = preferences();
  const connection = connect(storage);
  try {
    const add = model => ({ provider: 'codex', model, favorite: true });
    await connection.client.call('server.updateSettings', { patch: { setModelFavorites: [add('sol')] } });
    const result = await connection.client.call('server.updateSettings', { patch: {
      setModelFavorites: [add('astra')], migrateModelPreferences: { favorites: [] },
    } });
    assert.deepEqual(result.favorites, [{ provider: 'codex', model: 'sol' }, { provider: 'codex', model: 'astra' }]);
    const removed = await connection.client.call('server.updateSettings', { patch: { setModelFavorites: [{ ...add('sol'), favorite: false }] } });
    assert.deepEqual(removed.favorites, [{ provider: 'codex', model: 'astra' }]);
  } finally { connection.close(); }
});

test('project action settings keep project-specific edits and deliberate resets across restart', async () => {
  const storage = preferences();
  const standard = { id: 'check', name: 'Check', icon: 'play', command: 'pwd', runOnWorktreeCreate: false };
  const imported = { ...standard, id: 'build', name: 'Build', command: 'printf ok', runOnWorktreeCreate: true, runOnSettle: true };
  const manual = { ...standard, id: 'build', name: 'Build', command: 'printf ok' };
  const first = connect(storage);
  try {
    await first.client.call('server.updateSettings', { patch: {
      defaultProjectScripts: [standard],
      projectSettingsOverrides: { parcel: { defaultProjectScripts: [imported] }, empty: { defaultProjectScripts: [] } },
    } });
  } finally { first.close(); }

  const next = connect(storage);
  try {
    const saved = await next.client.call('server.getSettings', {});
    assert.deepEqual(saved.defaultProjectScripts, [standard]);
    assert.deepEqual(saved.projectSettingsOverrides, {
      parcel: { defaultProjectScripts: [manual] },
      empty: { defaultProjectScripts: [] },
    });
    const updated = await next.client.call('server.updateSettings', { patch: { projectScriptOverrides: { parcel: null } } });
    assert.deepEqual(updated.projectSettingsOverrides, { empty: { defaultProjectScripts: [] } });
  } finally { next.close(); }

  const restarted = connect(storage);
  try {
    const saved = await restarted.client.call('server.getSettings', {});
    assert.deepEqual(saved.defaultProjectScripts, [standard]);
    assert.deepEqual(saved.projectSettingsOverrides, { empty: { defaultProjectScripts: [] } });
  } finally { restarted.close(); }
});
