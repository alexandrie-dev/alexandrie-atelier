import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';

let built; let Host;
before(async () => { built = await buildHost(); Host = (await built.load('host')).HohHost; });
after(async () => { await rm(built.dir, { recursive: true, force: true }); });

test('session inventory removes a cached row only after a newer complete generation; creation time remains separate', async () => {
  const engine = new FakeEngine();
  const original = engine.seed('inventory-chat', 'Original title', []);
  original.createdAt = 1_600_000_000_000;
  const baseRequest = engine.request.bind(engine);
  let inventoryParams;
  let response = {
    sessions: [{ id: 'inventory-chat', title: 'Original title', employeeId: 'employee-1', createdAt: original.createdAt, updatedAt: original.updatedAt }],
    diagnostics: [], inventoryComplete: true, inventoryGeneration: 1,
  };
  engine.request = (method, params) => {
    if (method === 'session/list') { inventoryParams = params; return Promise.resolve(response); }
    return baseRequest(method, params);
  };
  const host = new Host({ engine, throttleMs: 0, storage: null });
  await host.start();
  assert.deepEqual(inventoryParams, { headersOnly: true });
  assert.equal(host.thread('inventory-chat').createdAt, original.createdAt);

  response = { sessions: [], diagnostics: [{ id: 'inventory-chat', state: 'corrupt-generation' }], inventoryComplete: false, inventoryGeneration: 2 };
  await host.readSessions();
  assert(host.thread('inventory-chat'), 'damage diagnostics must not imply absence');

  response = { sessions: [], diagnostics: [], inventoryComplete: false, inventoryGeneration: 3 };
  await host.readSessions();
  assert(host.thread('inventory-chat'), 'an unconfirmed partial result must not remove the cached row');

  response = { sessions: [], inventoryComplete: true, inventoryGeneration: 4 };
  await host.readSessions();
  assert.equal(host.thread('inventory-chat'), undefined);

  response = { sessions: [{ id: 'legacy-chat', title: 'Legacy', employeeId: 'employee-1', updatedAt: 1_700_000_000_000 }], diagnostics: [] };
  await host.readSessions();
  assert.equal(host.thread('legacy-chat').createdAt, 1_700_000_000_000, 'old engines keep their updatedAt fallback');
  host.stop();
});

test('damaged chat quarantine removes the working row and exposes a restorable trash result', async () => {
  const engine = new FakeEngine();
  const id = 'damaged-tail-chat';
  engine.seed(id, 'Readable header with broken tail', []);
  let quarantined = false;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/list') return {
      sessions: quarantined ? [] : [{ id, title: 'Readable header with broken tail', createdAt: 1_700_000_000_000, updatedAt: 1_700_000_000_001 }],
      diagnostics: quarantined ? [] : [{ id, state: 'unreadable-session' }], inventoryComplete: true, inventoryGeneration: quarantined ? 2 : 1,
    };
    if (method === 'session/quarantine') { quarantined = true; return {}; }
    if (method === 'session/trash/list') return { entries: quarantined ? [{ entryId: 'damaged-tail-entry', id, createdAt: 1_700_000_000_000 }] : [] };
    if (method === 'session/trash/restore') { quarantined = false; return { sessionId: id }; }
    return request(method, params);
  };
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const host = new Host({ engine, storage, throttleMs: 0 });
  try {
    await host.start();
    assert.equal(host.thread(id)?.titleText(), 'Readable header with broken tail');
    assert.equal(host.home.isDamagedChat(id), true);
    await host.home.quarantineChat(id, 'Readable header with broken tail');
    assert.equal(host.thread(id), undefined, 'the damaged journal is removed from the working chat list');
    assert.deepEqual(host.home.trashEntries().map(entry => ({ id: entry.id, entryId: entry.entryId })), [{ id, entryId: 'damaged-tail-entry' }],
      'the recoverable result is visible in the trash list');
    assert.equal(await host.home.restoreTrashEntry('damaged-tail-entry'), id);
    assert.ok(host.thread(id), 'restore returns the same chat to the working list');
  } finally { host.stop(); }
});
