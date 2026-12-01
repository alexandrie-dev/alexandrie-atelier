import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let build, HohHost, HohWebSocket, WireServer;
before(async () => {
  build = await buildHost();
  ({ HohHost } = await build.load('host'));
  ({ HohWebSocket } = await build.load('socket'));
  ({ WireServer } = await build.load('wire'));
});
after(async () => {
  if (build) await rm(build.dir, { recursive: true, force: true });
});

const threadId = 'bounded-timeline';
const sessionOptions = { threadId, requestCompletionMarker: true };
const boundedOptions = { ...sessionOptions, acceptBoundedSnapshot: true };

function transcript(turns) {
  return Array.from({ length: turns }, (_, i) => {
    const turn = i + 1;
    return [
      ['turn/start', { turn }],
      ['user/message', {
        id: `u${turn}`, source: { kind: 'user' },
        content: [{ type: 'text', text: `Prompt ${turn}` }],
      }],
      ['assistant/message', {
        turn, step: 1,
        message: { id: `a${turn}`, content: [{ type: 'text', text: `Answer ${turn}` }] },
      }],
      ['turn/end', { turn, reason: { kind: 'completed' } }],
    ];
  }).flat();
}

function connect(t, events) {
  const engine = new FakeEngine();
  engine.seed(threadId, 'Bounded timeline', events);
  const store = new Map();
  const host = new HohHost({
    engine, throttleMs: 0,
    storage: { getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) },
  });
  const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  t.after(() => {
    client.close();
    host.stop();
  });
  return { engine, host, client };
}

const loaded = value => value.kind === 'snapshot' && value.snapshotSequence > 0;
const ids = items => items.map(row => row.sourceItemId);

// T3 threadHistoryPaging.test.ts: a recent window plus earlier pages yields the full timeline.
// The Atelier host uses ordinal cursors and a row budget, rather than a byte budget.
for (const turns of [39, 40, 41, 120, 121, 171]) {
  test(`bounded timeline reconstructs all ${turns} turns in order without duplicate rows`, async t => {
    const { host, client } = connect(t, transcript(turns));
    const legacy = await client.stream('orchestration.subscribeThread', sessionOptions);
    const complete = await legacy.until(loaded);
    const recent = await host.readTimeline(threadId);
    const all = complete.projection.visibleTurnItems;
    assert.equal(all.length, turns * 2);
    assert.deepEqual(ids(recent.projection.visibleTurnItems), ids(all.slice(-80)));
    assert.equal(recent.hasMoreHistory, all.length > 80);

    let rows = recent.projection.visibleTurnItems;
    let cursor = recent.historyCursor;
    while (cursor !== null) {
      const page = await host.readTimeline(threadId, Number(cursor));
      assert(page.items.length > 0);
      assert.equal(page.items[0].item.type, 'user_message');
      assert(page.items.at(-1).item.ordinal < rows[0].item.ordinal);
      assert.equal(page.hasMoreHistory, page.nextCursor !== null);
      if (page.nextCursor !== null) assert(Number(page.nextCursor) < Number(cursor));
      rows = [...page.items, ...rows];
      cursor = page.nextCursor;
    }

    assert.deepEqual(ids(rows), ids(all));
    assert.equal(new Set(ids(rows)).size, turns * 2);
    assert.equal(rows[0].item.text, 'Prompt 1');
    assert.equal(rows.at(-1).item.text, `Answer ${turns}`);
    const expanded = await host.readTimeline(threadId);
    assert.deepEqual(ids(expanded.projection.visibleTurnItems), ids(all));
    assert.equal(expanded.historyCursor, null);
  });
}

// T3 boundedSnapshotTransport.test.ts: wire clients opt into a bounded view independently.
test('bounded and legacy subscriptions see the same live answer with independent window policies', async t => {
  const { engine, client } = connect(t, transcript(91));
  const legacy = await client.stream('orchestration.subscribeThread', sessionOptions);
  const bounded = await client.stream('orchestration.subscribeThread', boundedOptions);
  const [whole, recent] = await Promise.all([legacy.until(loaded), bounded.until(loaded)]);
  assert.equal(whole.historyCursor, undefined);
  assert.equal(whole.projection.visibleTurnItems.length, 182);
  assert.equal(recent.projection.visibleTurnItems.length, 80);
  assert.deepEqual(ids(recent.projection.visibleTurnItems), ids(whole.projection.visibleTurnItems.slice(-80)));
  assert.deepEqual(recent.projection.runs, whole.projection.runs);

  await bounded.until(value => value.kind === 'synchronized');
  const cancelledLength = bounded.values.length;
  client.interrupt(bounded);
  for (const [type, data] of transcript(92).slice(-4)) engine.emitEvent(threadId, type, data);
  const updated = await legacy.until(value => loaded(value) && value.snapshotSequence > whole.snapshotSequence
    && value.projection.visibleTurnItems.at(-1)?.item.text === 'Answer 92');
  assert.equal(updated.historyCursor, undefined);
  assert.equal(updated.projection.visibleTurnItems.length, 184);
  assert.equal(bounded.values.length, cancelledLength);
});

// T3 threadHistoryPaging.test.ts: appends after the original snapshot do not move an older cursor.
test('an original cursor returns the same earlier rows after a live append', async t => {
  const { engine, host, client } = connect(t, transcript(160));
  const bounded = await client.stream('orchestration.subscribeThread', boundedOptions);
  const recent = await bounded.until(loaded);
  const originalBoundary = Number(recent.historyCursor);
  assert(originalBoundary > 0);

  for (const [type, data] of transcript(161).slice(-4)) engine.emitEvent(threadId, type, data);
  const appended = await bounded.until(value => loaded(value) && value.snapshotSequence > recent.snapshotSequence
    && value.projection.visibleTurnItems.at(-1)?.item.text === 'Answer 161');
  assert.equal(appended.historyCursor, recent.historyCursor);
  const page = await host.readTimeline(threadId, originalBoundary);
  assert.equal(page.items[0].item.text, 'Prompt 41');
  assert.equal(page.items.at(-1).item.text, 'Answer 120');
  assert.equal(page.items.length, 160);
  assert(page.snapshotSequence >= appended.snapshotSequence);
  assert.equal(page.hasMoreHistory, true);
  assert(page.items.every(row => row.item.ordinal < originalBoundary));
});

// T3 threadHistoryPaging.test.ts: bounded snapshots preserve out-of-window control state.
test('an unanswered question above the recent window can still be answered from the bounded view', async t => {
  const { engine, client, host } = connect(t, transcript(1).slice(0, 2));
  const legacy = await client.stream('orchestration.subscribeThread', sessionOptions);
  await legacy.until(loaded);
  const requestId = 'old-question';
  engine.askQuestion({
    requestId, sessionId: threadId,
    questions: [{ id: 'target', question: 'Where should the report go?' }],
  });
  const first = await legacy.until(value => loaded(value)
    && value.projection.runtimeRequests.some(request => request.id === requestId));
  const card = first.projection.visibleTurnItems.find(row => row.item.requestId === requestId);
  assert.equal(card.item.type, 'user_input_request');

  for (let step = 1; step <= 98; step++) {
    engine.emitEvent(threadId, 'tool/call', {
      turn: 1, step, callId: `call-${step}`, name: 'read',
      arguments: { file_path: `report-${step}.txt` },
    });
  }
  const bounded = await client.stream('orchestration.subscribeThread', boundedOptions);
  const recent = await bounded.until(value => loaded(value) && value.hasMoreHistory);
  assert(Number(recent.historyCursor) > card.item.ordinal);
  assert.equal(recent.projection.visibleTurnItems.filter(row => row.item.requestId === requestId).length, 1);
  assert.equal(recent.projection.runtimeRequests.find(request => request.id === requestId).status, 'pending');
  assert(recent.projection.visibleTurnItems.every(row =>
    row.item.ordinal >= Number(recent.historyCursor) || row.item.requestId === requestId,
  ));

  await client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', commandId: 'answer-old-question', threadId,
    requestId, answers: { target: 'Reports' },
  });
  assert.deepEqual(engine.answers, [
    { requestId, answer: { answers: [{ id: 'target', selected: [], custom: 'Reports' }] } },
  ]);
  const answered = await host.readTimeline(threadId);
  assert.equal(answered.projection.runtimeRequests.find(request => request.id === requestId).status, 'resolved');
  assert(!answered.projection.visibleTurnItems.some(row => row.item.requestId === requestId));
});

for (const firstId of ['older-approval', 'recent-approval']) {
  test(`bounded attention settles ${firstId} without clearing the other approval`, { timeout: 5000 }, async t => {
    const { engine, client } = connect(t, transcript(1).slice(0, 2));
    const legacy = await client.stream('orchestration.subscribeThread', sessionOptions);
    await legacy.until(loaded);
    const ask = id => {
      engine.emitEvent(threadId, 'tool/call', { turn: 1, callId: id, name: 'Bash', arguments: { command: `echo ${id}` } });
      engine.askApproval(threadId, id, `Allow ${id}?`);
    };
    ask('older-approval');
    for (let step = 0; step < 85; step++) {
      engine.emitEvent(threadId, 'tool/call', { turn: 1, callId: `other-${step}`, name: 'Bash', arguments: { command: 'echo unaffected' } });
    }
    ask('recent-approval');
    const bounded = await client.stream('orchestration.subscribeThread', boundedOptions);
    const idsOf = value => value.projection.runtimeRequests.map(item => [item.id, item.status]);
    const both = await bounded.until(value => loaded(value) && value.hasMoreHistory && value.projection.runtimeRequests.length === 2);
    assert.deepEqual(idsOf(both), [['older-approval', 'pending'], ['recent-approval', 'pending']]);
    const older = both.projection.visibleTurnItems.find(row => row.item.requestId === 'older-approval');
    assert(older.item.ordinal < Number(both.historyCursor));

    const secondId = firstId === 'older-approval' ? 'recent-approval' : 'older-approval';
    const respond = requestId => client.call('orchestration.dispatchCommand', {
      type: 'runtime-request.respond', threadId, requestId, commandId: 'respond-' + requestId, decision: 'decline',
    });
    await respond(firstId);
    const hasOne = value => loaded(value) && value.projection.runtimeRequests.find(item => item.id === firstId)?.status === 'resolved';
    const [recent, whole] = await Promise.all([bounded.until(hasOne), legacy.until(hasOne)]);
    assert.deepEqual(idsOf(recent), idsOf(whole));
    assert.deepEqual(idsOf(recent).find(([id]) => id === secondId), [secondId, 'pending']);
    assert.equal(recent.projection.visibleTurnItems.filter(row => row.item.requestId === secondId).length, 1);

    await respond(secondId);
    assert.deepEqual(engine.decisions, [firstId, secondId].map(approvalId => ({ approvalId, outcome: 'rejected' })));
    const done = await bounded.until(value => loaded(value) && idsOf(value).length === 2
      && idsOf(value).every(([, status]) => status === 'resolved'));
    assert.equal(done.projection.runtimeRequests.length, 2);
  });
}

test('an older command keeps its bounded cursor position after late and duplicate result delivery', { timeout: 5000 }, async t => {
  const events = transcript(161);
  events.splice(3, 0, ['tool/call', { turn: 1, callId: 'old-command', name: 'Bash', arguments: { command: 'cat saved.txt' } }]);
  const { engine, host, client } = connect(t, events);
  const recent = await host.readTimeline(threadId);
  let cursor = recent.historyCursor;
  let older;
  const itemId = 'item-tool-1:old-command';
  while (cursor !== null) {
    older = await host.readTimeline(threadId, Number(cursor));
    if (older.items.some(row => row.sourceItemId === itemId)) break;
    cursor = older.nextCursor;
  }
  assert.notEqual(cursor, null);
  const original = older.items.find(row => row.sourceItemId === itemId);
  const outcome = engine.emitEvent(threadId, 'tool/result', { turn: 1, message: {
    toolCallId: 'old-command', content: [{ type: 'text', text: 'saved historical output' }],
  } });
  engine.notify('session.event', { sessionId: threadId, event: outcome });
  host.flush();

  const later = await host.readTimeline(threadId, Number(cursor));
  assert.deepEqual(ids(later.items), ids(older.items));
  assert.equal(later.nextCursor, older.nextCursor);
  assert.deepEqual(later.items.filter(row => row.sourceItemId === itemId).map(row => [row.item.ordinal, row.item.runId]),
    [[original.item.ordinal, original.item.runId]]);
  const { item } = await client.call('orchestration.getTurnItem', { threadId, itemId });
  assert.equal(item.output, 'saved historical output');
  assert.equal(item.ordinal, original.item.ordinal);
  assert.equal(item.runId, original.item.runId);
});

test('cold snoozes straddling midnight clear only the expired deadline when marked unread', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const first = 'before-midnight';
  const second = 'after-midnight';
  for (const id of [first, second]) engine.seed(id, id, transcript(1));
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  let now = Date.parse('2026-03-29T23:45:00.000Z');
  function open(engine) {
    const host = new HohHost({ engine, throttleMs: 0, storage, now: () => now });
    const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
    return { client, close: () => { client.close(); host.stop(); } };
  }
  let connection = open(engine);
  const projection = async threadId => (await connection.client.call('orchestration.getThreadProjection', { threadId })).thread;
  const command = (type, threadId, extra) => connection.client.call('orchestration.dispatchCommand', {
    type, threadId, commandId: type + '-' + threadId, ...extra,
  });
  const firstUntil = '2026-03-29T23:55:00.000Z';
  const secondUntil = '2026-03-30T00:15:00.000Z';

  try {
    await Promise.all([first, second].map(projection));
    await command('thread.snooze', first, { snoozedUntil: firstUntil });
    await command('thread.snooze', second, { snoozedUntil: secondUntil });
    connection.close();

    now = Date.parse('2026-03-30T00:00:00.000Z');
    connection = open(new FakeEngine({ store: engine.store }));
    assert.deepEqual((await Promise.all([first, second].map(projection))).map(thread => thread.snoozedUntil),
      [firstUntil, secondUntil]);
    await command('thread.mark-unread', first, {});
    await command('thread.mark-unread', second, {});
    const [expired, pending] = await Promise.all([first, second].map(projection));
    assert.deepEqual([expired.snoozedUntil, expired.lastSnoozeWakeAt], [null, firstUntil]);
    assert.deepEqual([pending.snoozedUntil, pending.lastSnoozeWakeAt], [secondUntil, null]);
  } finally { connection.close(); }
});
