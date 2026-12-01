import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { test } from 'node:test';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

function completedTurn(turn, text) {
  return [
    ['turn/start', { turn }],
    ['user/message', {
      id: 'prompt-' + turn,
      source: { kind: 'user' },
      content: [{ type: 'text', text }],
    }],
    ['turn/end', { turn, reason: { kind: 'completed' } }],
  ];
}

test('a stale settlement cannot settle a newer run or clear a sibling settlement after reopening', { timeout: 5000 }, async t => {
  const built = await buildHost();
  t.after(() => rm(built.dir, { recursive: true, force: true }));
  const [{ HohHost }, { WireServer }, { HohWebSocket }] = await Promise.all([
    built.load('host'), built.load('wire'), built.load('socket'),
  ]);
  const engine = new FakeEngine();
  engine.seed('changed', 'Newer work', completedTurn(1, 'Initial prompt'));
  engine.seed('sibling', 'Sibling', completedTurn(1, 'Sibling prompt'));
  const storageValues = new Map();
  const storage = {
    getItem: key => storageValues.get(key) ?? null,
    setItem: (key, value) => storageValues.set(key, value),
  };
  const now = engine.clock + 60_000;
  const connect = engine => {
    const host = new HohHost({ engine, storage, throttleMs: 0, now: () => now });
    const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
    return { client, host, close() { client.close(); host.stop(); } };
  };
  let connection = connect(engine);
  const read = threadId => connection.client.call('orchestration.getThreadProjection', { threadId });
  const settle = (threadId, updatedAt, commandId) => connection.client.call('orchestration.dispatchCommand', {
    type: 'thread.auto-settle', threadId, snapshotAt: updatedAt, commandId,
  });
  const state = ({ thread, runs }) => [thread.settledOverride, thread.settledAt, runs.at(-1).id];

  try {
    const [old, sibling] = await Promise.all(['changed', 'sibling'].map(read));
    for (const [kind, data] of completedTurn(2, 'Later prompt')) engine.emitEvent('changed', kind, data);
    connection.host.flush();
    const newer = await read('changed');
    assert(Date.parse(newer.thread.updatedAt) > Date.parse(old.thread.updatedAt));
    assert.deepEqual(newer.runs.map(run => [run.id, run.status]), [
      ['run-msg-prompt-1', 'completed'], ['run-msg-prompt-2', 'completed'],
    ]);

    await settle('sibling', sibling.thread.updatedAt, 'settle-sibling');
    await assert.rejects(settle('changed', old.thread.updatedAt, 'stale-settlement'), /changed before automatic settlement/);
    const settledAt = new Date(now).toISOString();
    const expected = [[null, null, 'run-msg-prompt-2'], ['settled', settledAt, 'run-msg-prompt-1']];
    assert.deepEqual((await Promise.all(['changed', 'sibling'].map(read))).map(state), expected);

    connection.close();
    connection = connect(new FakeEngine({ store: engine.store }));
    assert.deepEqual((await Promise.all(['changed', 'sibling'].map(read))).map(state), expected);
    await assert.rejects(settle('changed', old.thread.updatedAt, 'stale-settlement-after-reopen'), /changed before automatic settlement/);
    const restored = await read('changed');
    await settle('changed', restored.thread.updatedAt, 'current-settlement');
    assert.deepEqual((await Promise.all(['changed', 'sibling'].map(read))).map(state), [
      ['settled', settledAt, 'run-msg-prompt-2'], ['settled', settledAt, 'run-msg-prompt-1'],
    ]);
  } finally { connection.close(); }
});
