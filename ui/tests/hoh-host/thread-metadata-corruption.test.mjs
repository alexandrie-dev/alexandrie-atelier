import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';

let built; let storeModule; let transferModule;
before(async () => { built = await buildHost(); [storeModule, transferModule] = await Promise.all(['thread-metadata', 'local-transfer'].map(name => built.load(name))); });
after(async () => { await rm(built.dir, { recursive: true, force: true }); });

test('damaged thread metadata is copied byte-for-byte before current state can be saved again', () => {
  const data = new Map([[storeModule.THREAD_METADATA_KEY, '{"chat":{"archivedAt":null},BROKEN']]);
  const storage = { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, String(value)) };
  const exactCorruption = data.get(storeModule.THREAD_METADATA_KEY);
  const metadata = new storeModule.ThreadMetadataStore(storage);
  assert.deepEqual(metadata.get('chat'), {});
  assert.equal(data.get(transferModule.THREAD_METADATA_CORRUPT_BACKUP_KEY), exactCorruption);
  metadata.update('new-chat', { archivedAt: 123 });
  assert.equal(JSON.parse(data.get(storeModule.THREAD_METADATA_KEY))['new-chat'].archivedAt, 123);
  assert.equal(data.get(transferModule.THREAD_METADATA_CORRUPT_BACKUP_KEY), exactCorruption);
});

test('metadata recovery refuses to replace corrupt bytes when it cannot preserve a backup', () => {
  const original = '{nope';
  const storage = {
    getItem: key => key === storeModule.THREAD_METADATA_KEY ? original : null,
    setItem: key => { if (key === transferModule.THREAD_METADATA_CORRUPT_BACKUP_KEY) throw new Error('quota'); },
  };
  const metadata = new storeModule.ThreadMetadataStore(storage);
  assert.throws(() => metadata.update('chat', { archivedAt: 123 }), /could not be saved/);
  assert.equal(storage.getItem(storeModule.THREAD_METADATA_KEY), original);
});
