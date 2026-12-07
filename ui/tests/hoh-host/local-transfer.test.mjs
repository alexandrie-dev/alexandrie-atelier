import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';

let built, transfer, HohHost, ThreadModel;
before(async () => {
  built = await buildHost();
  transfer = await built.load('local-transfer');
  ({ HohHost } = await built.load('host'));
  ({ ThreadModel } = await built.load('threads'));
});
after(async () => { if (built) await rm(built.dir, { recursive: true, force: true }); });

function memoryStorage(initial = {}) {
  const values = new Map(Object.entries(initial));
  return {
    values,
    getItem: key => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
    removeItem: key => values.delete(key),
  };
}

test('import is explicit-data-only, refuses existing profile data, and completes a pending transaction idempotently', () => {
  const storage = memoryStorage();
  transfer.commitWindowTransfer(storage, [[transfer.STORAGE_KEY, '{"projects":[]}'], [transfer.THREAD_METADATA_KEY, '{}']]);
  assert.equal(storage.getItem(transfer.TRANSFER_PENDING_KEY), null);
  assert.equal(storage.getItem(transfer.STORAGE_KEY), '{"projects":[]}');
  assert.throws(() => transfer.commitWindowTransfer(storage, [[transfer.STORAGE_KEY, 'replacement']]), /already has window data/);
  assert.throws(() => transfer.commitWindowTransfer(storage, [['hoh.model-key.v1', 'secret']]), /unsupported window data/);

  const interrupted = memoryStorage({
    [transfer.TRANSFER_PENDING_KEY]: JSON.stringify({
      format: 'alexandrie-atelier-window-data', version: 1,
      entries: [[transfer.STORAGE_KEY, 'restored'], [transfer.THREAD_METADATA_KEY, '{}']],
    }),
    [transfer.STORAGE_KEY]: 'restored',
  });
  assert.equal(transfer.applyPendingWindowTransfer(interrupted), true);
  assert.equal(interrupted.getItem(transfer.THREAD_METADATA_KEY), '{}');
  assert.equal(interrupted.getItem(transfer.TRANSFER_PENDING_KEY), null);
});

test('project snapshots from two windows merge independent edits and keep the newer same-project revision', () => {
  const firstWindow = [
    { id: 'one', title: 'Renamed in window one', updatedAt: 20 },
    { id: 'two', title: 'Old title', updatedAt: 10 },
  ];
  const secondWindow = [
    { id: 'one', title: 'Old title', updatedAt: 10 },
    { id: 'two', title: 'Renamed in window two', updatedAt: 30 },
  ];
  const afterFirstSave = transfer.mergeProjectSnapshots(secondWindow, firstWindow);
  const afterSecondSave = transfer.mergeProjectSnapshots(afterFirstSave, secondWindow);
  assert.deepEqual(afterSecondSave, [
    { id: 'one', title: 'Renamed in window one', updatedAt: 20 },
    { id: 'two', title: 'Renamed in window two', updatedAt: 30 },
  ]);
});

test('corrupt saved window bytes are backed up verbatim before the empty fallback is loaded', () => {
  const damaged = '{"projects":[broken\u0000bytes';
  const storage = memoryStorage({ [transfer.STORAGE_KEY]: damaged });
  new HohHost({ engine: new FakeEngine(), storage });
  assert.equal(storage.getItem(transfer.STORAGE_KEY), damaged);
  assert.equal(storage.getItem(transfer.STORAGE_CORRUPT_BACKUP_KEY), damaged);
});

test('a failed localStorage write produces an explicit current-run warning', () => {
  const previous = globalThis.__HOH_STORAGE_WARNING__;
  const storage = {
    getItem: () => null,
    setItem: () => { throw new Error('quota exceeded'); },
    removeItem: () => {},
  };
  const host = new HohHost({ engine: new FakeEngine(), storage });
  host.save();
  assert.match(globalThis.__HOH_STORAGE_WARNING__, /only for this run and may be lost when the app closes/);
  host.stop();
  if (previous === undefined) delete globalThis.__HOH_STORAGE_WARNING__;
  else globalThis.__HOH_STORAGE_WARNING__ = previous;
});

test('an inaccessible localStorage read is reported without being treated as corrupt JSON', () => {
  const previous = globalThis.__HOH_STORAGE_WARNING__;
  let writes = 0;
  const storage = {
    getItem: () => { throw new Error('storage is disabled'); },
    setItem: () => { writes++; throw new Error('storage is disabled'); },
    removeItem: () => {},
  };
  const host = new HohHost({ engine: new FakeEngine(), storage });
  assert.match(globalThis.__HOH_STORAGE_WARNING__, /cannot read saved window data/);
  assert.equal(writes, 0);
  host.stop();
  if (previous === undefined) delete globalThis.__HOH_STORAGE_WARNING__;
  else globalThis.__HOH_STORAGE_WARNING__ = previous;
});

test('uncertain send failure tells the user to check the chat before another attempt', () => {
  for (const error of [new Error('transport disconnected after dispatch'), { code: 'refused' }]) {
    const thread = new ThreadModel({ id: 'send-status', title: 'Send status', createdAt: 1, model: 'test', mode: 'confirm' });
    thread.sendFailed('msg-1', 2, error);
    const failure = thread.projection().turnItems.find(item => item.type === 'error');
    assert.equal(failure.title, 'Delivery unconfirmed');
    assert.equal(failure.failure.message, 'Atelier could not confirm whether this message was sent. Check the conversation before trying again.');
  }
});
