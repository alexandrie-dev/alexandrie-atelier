import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient, tick } from './wire-client.mjs';

let build, HohHost, HohWebSocket, WireServer;
before(async () => {
  build = await buildHost();
  ({ HohHost } = await build.load('host'));
  ({ HohWebSocket } = await build.load('socket'));
  ({ WireServer } = await build.load('wire'));
});
after(async () => { if (build) await rm(build.dir, { recursive: true, force: true }); });

const iso = milliseconds => new Date(milliseconds).toISOString();
const user = (id, text) => ['user/message', { id, source: { kind: 'user' }, content: [{ type: 'text', text }] }];
const assistant = (id, text) => ['assistant/message', { message: { id, content: [{ type: 'text', text }] } }];
const turn = (index, prompt, answer) => [
  ['turn/start', { turn: index }],
  user('question-' + index, prompt),
  assistant('reply-' + index, answer),
  ['turn/end', { turn: index, reason: { kind: 'completed' } }],
];

function storage() {
  const data = new Map();
  return { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, value) };
}

function connect(engine, options = {}) {
  const host = new HohHost({ engine, storage: storage(), throttleMs: 0, ...options });
  const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  return { host, client, close: () => { client.close(); host.stop(); } };
}

const command = (client, type, extra = {}) => client.call('orchestration.dispatchCommand', {
  type, commandId: type, threadId: 'chat', ...extra,
});
const project = client => client.call('orchestration.getThreadProjection', { threadId: 'chat' });

test('Find uses rendered Markdown and can select and page to an older result', async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Older result', [
    ...turn(0, 'Introduction', 'A **copper** plate and a [copper plate](https://example.com/hidden-address).'),
    ...Array.from({ length: 90 }, (_, i) => turn(i + 1, 'Continue', 'Reply continues.')).flat(),
    ...turn(91, 'Another copper plate', 'Finished.'),
  ]);
  const { client, host, close } = connect(engine);
  try {
    const config = await client.call('server.getConfig');
    assert.equal(config.threadFind, true);
    assert.equal(config.threadFindProgressive, true);
    const initial = await host.readTimeline('chat');
    assert.equal(initial.hasMoreHistory, true);
    assert.equal(initial.projection.messages.some(message => message.id === 'msg-a-reply-0'), false);

    const find = input => client.call('orchestration.searchThread', { threadId: 'chat', query: 'COPPER PLATE', ...input });
    const first = await find({});
    assert.equal(first.totalMatches, 3);
    assert.deepEqual(first.match, { entryId: 'msg-a-reply-0', runId: 'run-msg-question-0', occurrence: 0 });
    assert.deepEqual((await find({ start: { entryId: 'msg-a-reply-0', occurrence: 1 } })).match,
      { ...first.match, occurrence: 1 });
    assert.equal((await find({ offset: -1 })).match.entryId, 'msg-question-91');
    assert.equal((await find({ query: 'hidden-address' })).totalMatches, 0);

    // A rename advances the projection without changing the transcript's matches.
    await command(client, 'thread.metadata.update', { title: 'Renamed during search' });
    const stream = await client.stream('orchestration.searchThreadStream', { threadId: 'chat', query: 'copper plate' });
    const progress = await stream.until(result => result.complete === false);
    assert.equal(progress.match.entryId, first.match.entryId);
    assert(progress.snapshotSequence > first.snapshotSequence);
    assert.deepEqual(await stream.until(result => result.totalMatches === 3), {
      ...first, snapshotSequence: progress.snapshotSequence,
    });
    for (let i = 0; i < 20 && !stream.exit; i++) await tick(5);
    assert.equal(stream.exit?._tag, 'Success');

    let cursor = initial.historyCursor;
    let foundOld = false;
    while (cursor !== null) {
      const earlier = await host.readTimeline('chat', Number(cursor));
      foundOld ||= earlier.items.some(row => row.item.messageId === first.match.entryId);
      cursor = earlier.nextCursor;
    }
    assert(foundOld);
  } finally { close(); }
});

test('the global search uses cold completed messages, ranks a real message ID and excludes archived chats', async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Unnamed transcript', [
    ...turn(1, 'Something unrelated', `${'Earlier details. '.repeat(50)}Café blueprint is ready.`),
    ...turn(2, 'Follow-up', 'Nothing here.'),
  ]);
  engine.seed('archive', 'Archived transcript', turn(1, 'Café blueprint', 'Done.'));
  const { client, close } = connect(engine);
  try {
    await command(client, 'thread.archive', { threadId: 'archive' });
    const search = input => client.call('orchestration.searchThreads', { query: 'cafe blueprint', ...input });
    const { matches } = await search({});
    assert.equal(matches.length, 1);
    assert.deepEqual([matches[0].threadId, matches[0].messageId, matches[0].source],
      ['chat', 'msg-a-reply-1', 'assistant']);
    assert.match(matches[0].snippet, /Café blueprint/);
    assert(matches[0].snippet.length <= 240);
    assert.equal(engine.requests.some(request => request.method === 'session/resume'), false);
    assert.deepEqual(await search({ titlesOnly: true }), { matches: [] });
    assert.deepEqual(await search({ projectIds: ['another-project'] }), { matches: [] });
  } finally { close(); }
});

test('visit, unread, snooze, settlement, tags and ordering survive reopening the host', async () => {
  const engine = new FakeEngine();
  const session = engine.seed('chat', 'Organization', turn(1, 'One', 'Done.'));
  const now = session.updatedAt + 60_000;
  const options = { storage: storage(), now: () => now };
  let connection = connect(engine, options);
  try {
    const run = (await project(connection.client)).runs[0];
    const wake = iso(now + 60_000);
    await command(connection.client, 'thread.visit', { visitedAt: run.completedAt, opened: true, searchQuery: 'plan' });
    await command(connection.client, 'thread.mark-unread');
    await command(connection.client, 'thread.tag.set', { tag: ' Review ', tagged: true });
    await command(connection.client, 'thread.active.reorder', { orderKey: 'a1' });
    const tagged = (await project(connection.client)).thread;
    assert.deepEqual(tagged.tags, ['Review']);
    assert.equal(tagged.activeOrderKey, 'a1');
    assert.equal(tagged.lastVisitedAt, iso(Date.parse(run.completedAt) - 1));
    assert.deepEqual(tagged.opens.picks, [{ query: 'plan', at: now }]);

    await command(connection.client, 'thread.snooze', { snoozedUntil: wake });
    connection.close();
    connection = connect(new FakeEngine({ store: engine.store }), options);
    const restored = (await project(connection.client)).thread;
    assert.deepEqual([restored.tags, restored.activeOrderKey, restored.lastVisitedAt, restored.snoozedUntil],
      [['Review'], 'a1', tagged.lastVisitedAt, wake]);
    await command(connection.client, 'thread.settle', { expectedLatestRunId: run.id });
    const settled = (await project(connection.client)).thread;
    assert.deepEqual([settled.settledOverride, settled.activeOrderKey, settled.snoozedUntil], ['settled', null, null]);
    await command(connection.client, 'thread.pin', { orderKey: 'b1' });
    assert.equal((await project(connection.client)).thread.settledOverride, 'active');
    await command(connection.client, 'thread.unpin');
    const rejected = await connection.client.request('orchestration.dispatchCommand', {
      type: 'thread.pin.reorder', commandId: 'raced-reorder', threadId: 'chat', orderKey: 'c1',
    });
    assert.equal(rejected._tag, 'Failure');
    assert.equal((await project(connection.client)).thread.pinnedAt, null);
  } finally { connection.close(); }
});

test('automatic rename reports the exact request outcome and a manual rename supersedes it', async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Old title', turn(1, 'Show the context window', 'Done.'));
  const request = engine.request.bind(engine);
  let resolveTitle, rejectTitle;
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    assert.equal(params.executor, 'claude');
    assert.match(params.prompt, /Show the context window/);
    return new Promise((resolve, reject) => { resolveTitle = resolve; rejectTitle = reject; });
  };
  const options = { storage: storage() };
  let connection = connect(engine, options);
  try {
    await project(connection.client);
    const shell = await connection.client.stream('orchestration.subscribeShell');
    await shell.until(value => value.kind === 'snapshot');
    const rename = commandId => command(connection.client, 'thread.metadata.update', { commandId, regenerateTitle: true });
    await rename('regenerate-one');
    await shell.until(value => value.thread?.titleRegeneration?.requestId === 'regenerate-one');
    resolveTitle({ title: 'Context window indicator' });
    const renamed = await shell.until(value => value.thread?.lastTitleRegeneration?.requestId === 'regenerate-one');
    assert.equal(renamed.thread.title, 'Context window indicator');
    assert.equal(renamed.thread.lastTitleRegeneration.status, 'renamed');

    await rename('regenerate-two');
    await shell.until(value => value.thread?.titleRegeneration?.requestId === 'regenerate-two');
    rejectTitle(new Error('engine detail'));
    const failed = await shell.until(value => value.thread?.lastTitleRegeneration?.requestId === 'regenerate-two');
    assert.equal(failed.thread.lastTitleRegeneration.status, 'failed');
    assert.equal(failed.thread.title, 'Context window indicator');

    await rename('regenerate-stale');
    await shell.until(value => value.thread?.titleRegeneration?.requestId === 'regenerate-stale');
    await command(connection.client, 'thread.metadata.update', { commandId: 'manual', title: 'My chat' });
    resolveTitle({ title: 'Stale title' });
    await tick(5);
    const current = (await project(connection.client)).thread;
    assert.deepEqual([current.title, current.titleRegeneration], ['My chat', null]);
    connection.close();
    connection = connect(new FakeEngine({ store: engine.store }), options);
    assert.equal((await project(connection.client)).thread.title, 'My chat');
  } finally { connection.close(); }
});

test('a folded tool row loads its retained output on demand, scoped to the chat', async () => {
  const engine = new FakeEngine();
  const output = 'Report line.\n'.repeat(1900) + 'End of report.\n';
  engine.seed('chat', 'Tool report', [
    ['turn/start', { turn: 1 }],
    user('question-1', 'Read the report'),
    ['tool/call', { turn: 1, callId: 'report', name: 'Bash', arguments: { command: 'cat report.txt' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'report', content: [{ type: 'text', text: output }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  engine.seed('other', 'Another chat', turn(1, 'Use another folder', 'Done.'));
  const { client, close } = connect(engine);
  try {
    const snapshot = await project(client);
    const row = snapshot.visibleTurnItems.find(entry => entry.item.type === 'command_execution');
    assert.equal(row.item.output, undefined);
    assert.equal(row.item.outputOmitted, true);
    const get = threadId => client.call('orchestration.getTurnItem', { threadId, itemId: row.sourceItemId });
    const { item } = await get('chat');
    assert.equal(item.output, output);
    assert.equal(item.status, 'completed');
    assert.deepEqual(await get('other'), { item: null });
  } finally { close(); }
});

test('a side chat leaves its running parent alone and uses a separate durable conversation', async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Primary', [
    ...turn(1, 'Parent-only question', 'Parent-only answer'),
    ['turn/start', { turn: 2 }],
    user('parent-next', 'The primary chat continues'),
  ]);
  let connection = connect(engine);
  const ask = (client, sourceThreadId = 'chat', targetThreadId = 'side') => command(client, 'thread.fork', {
    sourceThreadId, targetThreadId, title: 'Side chat', sideChat: true, sourcePoint: { type: 'latest_stable' },
  });
  try {
    await project(connection.client);
    engine.emitStatus('chat', 'running');
    await ask(connection.client);
    const inSide = () => connection.client.call('orchestration.getThreadProjection', { threadId: 'side' });
    assert.deepEqual((await inSide()).thread.lineage, {
      parentThreadId: 'chat', relationshipToParent: 'fork', rootThreadId: 'chat', sideChat: true,
    });
    assert.deepEqual((await inSide()).messages, []);
    const wanted = { threadId: 'side', messageId: 'side-q', text: 'Side-only question' };
    await command(connection.client, 'message.dispatch', wanted);
    await tick(20);
    await command(connection.client, 'thread.delete', { threadId: 'side', onlyIfUnused: true });
    assert.deepEqual((await inSide()).messages.map(message => message.text), ['Side-only question']);
    assert((await project(connection.client)).messages.every(message => message.text !== 'Side-only question'));
    assert((await project(connection.client)).runs.some(run => run.status === 'running'));
    assert.deepEqual((await connection.client.call('orchestration.getThreadFamily', { threadId: 'chat' })).threads.map(thread => thread.id), ['chat', 'side']);
    assert(!engine.requests.some(request => request.method === 'session/cancel'));
    assert.deepEqual(await connection.client.call('orchestration.searchThreads', { query: 'Side-only question' }), { matches: [] });
    await assert.rejects(ask(connection.client, 'side', 'nested'));
    connection.close();

    // Reopen with fresh window storage. The engine inventory supplies authoritative lineage.
    connection = connect(new FakeEngine({ store: engine.store }));
    const loaded = await inSide();
    assert.equal(loaded.thread.lineage.sideChat, true);
    assert.deepEqual(loaded.messages.map(message => message.text), ['Side-only question']);
  } finally {
    connection.close();
  }
});

for (const completionOrder of ['during replay', 'after rewind']) {
  test(`a cold unread watermark survives a newer completion ${completionOrder} and reopens independently`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const chat = engine.seed('chat', 'Cold unread', turn(1, 'First prompt', 'First answer'));
    const sibling = engine.seed('sibling', 'Sibling', turn(1, 'Sibling prompt', 'Sibling answer'));
    const firstCompletedAt = chat.events.at(-1).time;
    const siblingCompletedAt = sibling.events.at(-1).time;
    const options = { storage: storage(), now: () => engine.clock + 60_000 };
    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      const result = await request(method, params);
      if (method === 'session/events' && params.sessionId === 'chat') {
        entered.resolve();
        await release.promise;
      }
      return result;
    };
    let connection = connect(engine, options);
    try {
      const shell = await connection.client.stream('orchestration.subscribeShell', {});
      await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
      await entered.promise;
      await command(connection.client, 'thread.visit', { threadId: 'sibling', visitedAt: iso(siblingCompletedAt) });
      const markingUnread = command(connection.client, 'thread.mark-unread');
      const complete = () => {
        for (const [type, data] of turn(2, 'Second prompt', 'Second answer')) engine.emitEvent('chat', type, data);
        return chat.events.at(-1).time;
      };
      let secondCompletedAt;
      if (completionOrder === 'during replay') secondCompletedAt = complete();
      release.resolve();
      await markingUnread;
      if (completionOrder === 'after rewind') secondCompletedAt = complete();

      const expected = iso((completionOrder === 'during replay' ? secondCompletedAt : firstCompletedAt) - 1);
      await command(connection.client, 'thread.visit', { commandId: 'stale-visit', visitedAt: iso(firstCompletedAt - 10) });
      assert.equal((await project(connection.client)).thread.lastVisitedAt, expected);
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      const restored = await project(connection.client);
      assert.equal(restored.thread.lastVisitedAt, expected);
      assert.deepEqual(restored.runs.map(run => run.completedAt), [iso(firstCompletedAt), iso(secondCompletedAt)]);
      const restoredSibling = await connection.client.call('orchestration.getThreadProjection', { threadId: 'sibling' });
      assert.equal(restoredSibling.thread.lastVisitedAt, iso(siblingCompletedAt));
    } finally {
      release.resolve();
      connection.close();
    }
  });
}

for (const legacy of [true, false]) {
  test(`cold native metadata normalizes legacy settledOverride=${legacy} without changing a canonical sibling`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const chat = engine.seed('chat', 'Legacy metadata', turn(1, 'First', 'Done.'));
    const sibling = engine.seed('sibling', 'Canonical metadata', turn(1, 'Second', 'Done.'));
    const kv = storage();
    const key = 'hoh-host.thread-metadata.v1';
    const siblingMetadata = { settledOverride: 'active', unsettledAt: sibling.updatedAt, tags: ['Review'] };
    kv.setItem(key, JSON.stringify({
      chat: { settledOverride: legacy, settledAt: 'invalid-date', snoozedUntil: 'invalid-wake', tags: [' Old ', 'Old'] },
      sibling: siblingMetadata,
    }));
    const options = { storage: kv, now: () => engine.clock + 60_000 };
    let connection = connect(engine, options);
    try {
      const initial = await project(connection.client);
      assert.deepEqual([initial.thread.settledOverride, initial.thread.settledAt, initial.thread.snoozedUntil, initial.thread.tags], [null, null, null, ['Old']]);
      await command(connection.client, 'thread.settle', { expectedLatestRunId: initial.runs[0].id });
      assert.equal(JSON.parse(kv.getItem(key)).chat.settledOverride, 'settled');
      assert.deepEqual(JSON.parse(kv.getItem(key)).sibling, siblingMetadata);
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      const restored = await project(connection.client);
      assert.equal(restored.thread.settledOverride, 'settled');
      assert(Date.parse(restored.thread.settledAt) > chat.updatedAt);
      const canonical = await connection.client.call('orchestration.getThreadProjection', { threadId: 'sibling' });
      assert.deepEqual([canonical.thread.settledOverride, canonical.thread.unsettledAt, canonical.thread.tags],
        ['active', iso(sibling.updatedAt), ['Review']]);
    } finally { connection.close(); }
  });
}

test('a chat archived during an in-flight cold search stays excluded until unarchived after reopening', { timeout: 5000 }, async () => {
  const match = 'Watchtower codename';
  const engine = new FakeEngine();
  engine.seed('chat', 'Archived search', turn(1, 'First question', match));
  engine.seed('sibling', 'Active search', turn(1, match, 'Second answer'));
  const kv = storage();
  const options = { storage: kv };
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/events' && params.sessionId === 'chat') {
      entered.resolve();
      await release.promise;
    }
    return result;
  };
  let connection = connect(engine, options);
  const search = async () => {
    const { matches } = await connection.client.call('orchestration.searchThreads', { query: match });
    return matches.map(hit => [hit.threadId, hit.messageId]).sort(([a], [b]) => a.localeCompare(b));
  };
  const archived = async () => (await connection.client.call('orchestration.getArchivedShellSnapshot', {})).threads.map(row => row.id);
  try {
    const shell = await connection.client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
    const pending = search();
    await entered.promise;
    await command(connection.client, 'thread.archive');
    release.resolve();
    assert.deepEqual(await pending, [['sibling', 'msg-question-1']]);
    assert.deepEqual(await archived(), ['chat']);
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    assert.deepEqual(await archived(), ['chat']);
    assert.deepEqual(await search(), [['sibling', 'msg-question-1']]);
    await command(connection.client, 'thread.unarchive');
    assert.deepEqual(await archived(), []);
    assert.deepEqual(await search(), [['chat', 'msg-a-reply-1'], ['sibling', 'msg-question-1']]);
  } finally { release.resolve(); connection.close(); }
});

test('progressive Find locates the same older occurrence after a matching turn is appended', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Moving search cursor', [
    ...turn(1, 'First', 'Marble design, another marble design.'),
    ...Array.from({ length: 95 }, (_, index) => turn(index + 2, 'Filler', 'Other content.')).flat(),
  ]);
  const { client, host, close } = connect(engine);
  try {
    const initial = await host.readTimeline('chat');
    assert(initial.hasMoreHistory);
    assert(!initial.projection.messages.some(message => message.id === 'msg-a-reply-1'));
    const query = 'marble design';
    const start = { entryId: 'msg-a-reply-1', occurrence: 1 };
    const previous = await client.call('orchestration.searchThread', { threadId: 'chat', query, start });
    assert.equal(previous.totalMatches, 2);
    assert.deepEqual(previous.match, { ...start, runId: 'run-msg-question-1' });

    for (const [type, data] of turn(97, 'Another marble design', 'Finished.')) engine.emitEvent('chat', type, data);
    host.flush();
    const stream = await client.stream('orchestration.searchThreadStream', { threadId: 'chat', query, start });
    const final = await stream.until(result => result.complete !== false && result.totalMatches === 3);
    assert.deepEqual(final.match, previous.match);
    assert(final.snapshotSequence > previous.snapshotSequence);
    assert.equal((await client.call('orchestration.searchThread', { threadId: 'chat', query, offset: -1 })).match.entryId, 'msg-question-97');

    let cursor = initial.historyCursor;
    let seen = false;
    for (let page = 0; cursor !== null && page < 10; page++) {
      const earlier = await host.readTimeline('chat', Number(cursor));
      seen ||= earlier.items.some(row => row.item.messageId === previous.match.entryId);
      cursor = earlier.nextCursor;
    }
    assert(seen);
  } finally { close(); }
});

for (const outcome of ['completed', 'failed']) {
  test(`paged active tools preserve order and their retained output after a live ${outcome} result`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const tool = (callId, command) => ['tool/call', { turn: 1, callId, name: 'Bash', arguments: { command } }];
    const result = (toolCallId, text, isError = false) => ['tool/result', {
      turn: 1, message: { toolCallId, isError, content: [{ type: 'text', text }] },
    }];
    const begin = [['turn/start', { turn: 1 }], user('question-1', 'Run two tools')];
    engine.seed('chat', 'Paged active tools', [
      ...begin,
      tool('first', 'cat first.txt'),
      result('first', 'first output'),
      ...Array.from({ length: 996 }, () => ['padding', {}]),
      tool('second', 'cat second.txt'),
    ]);
    engine.seed('sibling', 'Sibling with its own call', [
      ...begin,
      tool('second', 'cat sibling.txt'),
      result('second', 'sibling output'),
    ]);
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      const response = await request(method, params);
      if (method === 'session/events' && params.sessionId === 'chat' && params.afterSeq === 999) {
        engine.emitStatus('chat', 'running');
      }
      return response;
    };
    const options = { storage: storage() };
    let connection = connect(engine, options);
    const detail = async (itemId, threadId = 'chat') => (await connection.client.call('orchestration.getTurnItem', { threadId, itemId })).item;
    const tools = projection => projection.turnItems.filter(item => item.type === 'command_execution');
    try {
      const initial = tools(await project(connection.client));
      assert.deepEqual(initial.map(item => [item.input, item.status]), [
        ['cat first.txt', 'completed'], ['cat second.txt', 'running'],
      ]);
      assert(engine.requests.some(call => call.method === 'session/events' && call.params.sessionId === 'chat' && call.params.afterSeq === 999));
      const [first, second] = initial.map(item => item.id);
      assert.equal((await detail(second, 'sibling')).output, 'sibling output');
      assert.equal((await detail(second)).status, 'running');

      const output = 'Retained second report.\n'.repeat(1600) + 'End of second report.';
      engine.emitEvent('chat', ...result('second', output, outcome === 'failed'));
      engine.emitEvent('chat', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
      connection.host.flush();
      const resolved = await project(connection.client);
      assert.deepEqual(tools(resolved).map(item => [item.id, item.status]), [[first, 'completed'], [second, outcome]]);
      assert.equal(resolved.visibleTurnItems.find(row => row.sourceItemId === second).item.outputOmitted, true);
      assert.equal((await detail(second)).output, output);
      assert.equal((await detail(second, 'sibling')).output, 'sibling output');
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      assert.deepEqual(tools(await project(connection.client)).map(item => [item.id, item.status]), [[first, 'completed'], [second, outcome]]);
      assert.equal((await detail(second)).output, output);
      assert.equal((await detail(first)).output, 'first output');
    } finally { connection.close(); }
  });
}

for (const wakeAction of ['expiry', 'manual']) {
  test(`${wakeAction === 'expiry' ? 'an expired' : 'a manually cleared'} snooze records a wake for only the selected chat across reopen`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const chat = engine.seed('chat', 'Snoozed', turn(1, 'One', 'Completed.'));
    engine.seed('sibling', 'Still snoozed', turn(1, 'Two', 'Completed.'));
    let now = engine.clock + 60_000;
    const expectedCompletion = chat.events.at(-1).time;
    const earlierWake = now + 60_000;
    const siblingWake = now + 120_000;
    const options = { storage: storage(), now: () => now };
    let connection = connect(engine, options);
    try {
      await command(connection.client, 'thread.snooze', { snoozedUntil: iso(earlierWake) });
      await command(connection.client, 'thread.snooze', { threadId: 'sibling', commandId: 'snooze-sibling', snoozedUntil: iso(siblingWake) });
      assert.equal((await project(connection.client)).thread.snoozedUntil, iso(earlierWake));
      now = wakeAction === 'expiry' ? earlierWake + 10_000 : earlierWake - 10_000;
      if (wakeAction === 'expiry') await command(connection.client, 'thread.mark-unread');
      else await command(connection.client, 'thread.unsnooze');
      const observed = (await project(connection.client)).thread;
      const expectedWake = iso(wakeAction === 'expiry' ? earlierWake : now);
      assert.deepEqual([observed.snoozedUntil, observed.lastSnoozeWakeAt, observed.lastVisitedAt],
        [null, expectedWake, wakeAction === 'expiry' ? iso(expectedCompletion - 1) : null]);
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      const restored = await project(connection.client);
      assert.deepEqual([restored.thread.snoozedUntil, restored.thread.lastSnoozeWakeAt, restored.thread.lastVisitedAt, restored.runs[0].completedAt],
        [null, expectedWake, observed.lastVisitedAt, iso(expectedCompletion)]);
      const sibling = (await connection.client.call('orchestration.getThreadProjection', { threadId: 'sibling' })).thread;
      assert.deepEqual([sibling.snoozedUntil, sibling.lastSnoozeWakeAt], [iso(siblingWake), null]);
    } finally { connection.close(); }
  });
}
