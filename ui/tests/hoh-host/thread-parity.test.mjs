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
    ...turn(92, `${'x'.repeat(200)}RIGHT END`, 'Long query match.'),
    ...turn(93, `${'x'.repeat(200)}WRONG END`, 'Different long query.'),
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
    const final = await stream.until(result => result.totalMatches === 3);
    assert(final.snapshotSequence >= progress.snapshotSequence);
    assert.deepEqual(final, { ...first, snapshotSequence: final.snapshotSequence });
    for (let i = 0; i < 20 && !stream.exit; i++) await tick(5);
    assert.equal(stream.exit?._tag, 'Success');

    const longQuery = await find({ query: `${'x'.repeat(200)}RIGHT END` });
    assert.equal(longQuery.totalMatches, 1);
    assert.equal(longQuery.match.entryId, 'msg-question-92');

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

test('background job lifecycle remains a separate timeline item after its originating turn settles', async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Synthetic background job', [
    ['turn/start', { turn: 1 }],
    user('question-job', 'Run the local fixture task.'),
    ['job/registered', {
      jobId: 'fixture-job-17-24', owner: 'chat', kind: 'command', label: 'Synthetic fixture work', startedAt: 1_700_000_000_001,
    }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ['job/settled', {
      jobId: 'fixture-job-17-24', owner: 'chat', kind: 'command', label: 'Synthetic fixture work',
      startedAt: 1_700_000_000_001, finishedAt: 1_700_000_000_002,
      status: 'failed', cause: 'producer', producerReported: true, detail: 'Synthetic fixture failure.',
    }],
  ]);
  const { host, close } = connect(engine);
  try {
    const timeline = await host.readTimeline('chat');
    const job = timeline.projection.visibleTurnItems.map(row => row.item).find(item => item.jobId === 'fixture-job-17-24');
    assert.ok(job, 'job has its own row after the conversation turn completed');
    assert.equal(job.title, 'Synthetic fixture work');
    assert.equal(job.status, 'failed');
    assert.equal(job.output, 'Synthetic fixture failure.');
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
    const { matches, hasMore, scannedMessages } = await search({});
    assert.equal(matches.length, 1);
    assert.deepEqual([matches[0].threadId, matches[0].messageId, matches[0].source],
      ['chat', 'msg-a-reply-1', 'assistant']);
    assert.match(matches[0].snippet, /Café blueprint/);
    assert(matches[0].snippet.length <= 240);
    assert.equal(engine.requests.some(request => request.method === 'session/resume'), false);
    assert.equal(hasMore, false);
    assert.equal(scannedMessages > 0, true);
    assert.deepEqual(await search({ titlesOnly: true }), { matches: [] });
    const emptyScope = await search({ projectIds: ['another-project'] });
    assert.equal(emptyScope.matches.length, 0);
    assert.equal(emptyScope.hasMore, false);
  } finally { close(); }
});

test('global chat search continues the same phrase in bounded pages and reaches an older message', async () => {
  const { searchThreadMessages } = await build.load('thread-search');
  const messages = Array.from({ length: 20_005 }, (_, index) => ({
    id: `message-${index}`,
    role: 'assistant',
    text: index === 20_004 ? 'The ancient amethyst register is here.' : 'Recent routine update.',
    createdAt: 1_700_000_000_000 + index,
  }));
  const sources = async function* () {
    yield {
      threadId: 'old-chat',
      projectId: 'project',
      subject: { title: 'Old conversation', activityAt: 1_700_000_000_000, opens: 0 },
      messages,
    };
  };
  const first = await searchThreadMessages(sources(), 'ancient amethyst', 50, Date.now());
  assert.equal(first.matches.length, 0);
  assert.equal(first.scannedMessages, 20_000);
  assert.equal(first.scannedChars < 16 * 1024 * 1024, true);
  assert.equal(first.hasMore, true);
  assert.equal(typeof first.cursor, 'string');

  const second = await searchThreadMessages(sources(), 'ancient amethyst', 50, Date.now(), first.cursor);
  assert.equal(second.matches[0]?.threadId, 'old-chat');
  assert.equal(second.matches[0]?.messageId, 'message-20004');
  assert.equal(second.hasMore, false);
  await assert.rejects(
    searchThreadMessages(sources(), 'different phrase', 50, Date.now(), first.cursor),
    /Invalid search cursor/,
  );

  const controller = new AbortController();
  const slowSources = async function* () {
    yield {
      threadId: 'cancelled-chat', projectId: 'project',
      subject: { title: 'Cancelled conversation', activityAt: 1_700_000_000_000 },
      messages: Array.from({ length: 10_000 }, (_, index) => ({
        id: `cancel-${index}`, role: 'assistant', text: 'x'.repeat(2_000), createdAt: index,
      })),
    };
  };
  const cancelled = searchThreadMessages(slowSources(), 'missing phrase', 50, Date.now(), undefined, controller.signal);
  setTimeout(() => controller.abort(), 0);
  await assert.rejects(
    cancelled,
    { name: 'AbortError' },
  );
});

test('the chat search RPC carries its same-phrase cursor through to the older chat result', async () => {
  const engine = new FakeEngine();
  engine.seed('old-chat', 'Old conversation', turn(1, 'Routine', 'Ready.'));
  const { host, client, close } = connect(engine);
  const messages = Array.from({ length: 20_005 }, (_, index) => ({
    id: `rpc-message-${index}`,
    role: 'assistant',
    text: index === 20_004 ? 'The ancient garnet notebook.' : 'Recent routine update.',
    createdAt: 1_700_000_000_000 + index,
  }));
  host.searchSources = async function* () {
    yield {
      threadId: 'old-chat', projectId: 'hoh-project',
      subject: { title: 'Old conversation', activityAt: 1_700_000_000_000 },
      messages,
    };
  };
  try {
    const first = await client.call('orchestration.searchThreads', { query: 'ancient garnet' });
    assert.equal(first.hasMore, true);
    assert.equal(first.scannedMessages, 20_000);
    const second = await client.call('orchestration.searchThreads', { query: 'ancient garnet', cursor: first.cursor });
    assert.equal(second.matches[0]?.threadId, 'old-chat');
    assert.equal(second.matches[0]?.messageId, 'rpc-message-20004');
    assert.equal(second.hasMore, false);
  } finally { close(); }
});

test('global chat search resumes inside a message after its 16 MiB text budget', async () => {
  const { searchThreadMessages } = await build.load('thread-search');
  const text = 'z'.repeat(16 * 1024 * 1024) + '\nAncient citrine ledger.';
  const sources = async function* () {
    yield {
      threadId: 'old-chat', projectId: 'project',
      subject: { title: 'Old conversation', activityAt: 1_700_000_000_000 },
      messages: [{ id: 'large-old-message', role: 'assistant', text, createdAt: 1_700_000_000_000 }],
    };
  };
  const first = await searchThreadMessages(sources(), 'citrine ledger', 50, Date.now());
  assert.equal(first.scannedMessages, 1);
  assert.equal(first.scannedChars, 16 * 1024 * 1024);
  assert.equal(first.hasMore, true);
  const second = await searchThreadMessages(sources(), 'citrine ledger', 50, Date.now(), first.cursor);
  assert.equal(second.matches[0]?.messageId, 'large-old-message');
  assert.equal(second.hasMore, false);
});

test('global chat search finds a cold chat older than the initially loaded settled shelf', async () => {
  const engine = new FakeEngine();
  engine.seed('oldest-chat', 'Old archive', turn(1, 'Routine note', 'Sapphire docket is filed.'));
  for (let index = 0; index < 96; index++) {
    engine.seed(`recent-${index}`, `Recent ${index}`, turn(1, 'Routine note', 'Nothing to search here.'));
  }
  const { client, close } = connect(engine);
  try {
    const result = await client.call('orchestration.searchThreads', { query: 'sapphire docket', limit: 10 });
    assert.deepEqual(result.matches.map(match => [match.threadId, match.messageId]), [
      ['oldest-chat', 'msg-a-reply-1'],
    ]);
    assert.equal(engine.requests.some(request => request.method === 'session/resume'), false);
  } finally { close(); }
});

test('Interrupt cancels an in-flight unary history search without sending its late result', async () => {
  let observedSignal;
  let release;
  const server = new WireServer({ unary: {
    'orchestration.searchThreads': (_payload, signal) => {
      observedSignal = signal;
      return new Promise(resolve => { release = resolve; });
    },
  }, stream: {} });
  const client = new WireClient(HohWebSocket, server);
  try {
    await client.opened;
    const pending = client.request('orchestration.searchThreads', { query: 'legacy chat' });
    await tick();
    assert.ok(observedSignal instanceof AbortSignal);
    client.send({ _tag: 'Interrupt', requestId: '1', interruptors: [] });
    assert.equal(observedSignal.aborted, true);
    release({ matches: [{ threadId: 'stale-result' }] });
    await tick();
    assert.equal(client.frames.some(frame => frame._tag === 'Exit'), false);
    void pending; // The interrupted Effect RPC deliberately receives no terminal frame.
  } finally { client.close(); }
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

test('long step details and file search outcomes remain distinct in a completed turn', async () => {
  const engine = new FakeEngine();
  const longOutput = 'BEGIN\n' + 'x'.repeat(300_000) + '\nFINAL: completed with warning';
  const dynamicOutput = 'DYNAMIC BEGIN\n' + 'd'.repeat(300_000) + '\nDYNAMIC FINAL';
  engine.seed('chat', 'Long step and searches', [
    ['turn/start', { turn: 1 }],
    user('question-1', 'Run a long step and search files'),
    ['tool/call', { turn: 1, callId: 'long', name: 'Bash', arguments: { command: 'synthetic-long-step' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'long', content: [{ type: 'text', text: longOutput }] } }],
    ['tool/call', { turn: 1, callId: 'dynamic', name: 'SyntheticTool', arguments: { value: 'synthetic' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'dynamic', content: [{ type: 'text', text: dynamicOutput }] } }],
    ['tool/call', { turn: 1, callId: 'found', name: 'Grep', arguments: { pattern: 'needle' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'found', content: [{ type: 'text', text: 'src/answer.ts:7: needle is here' }] } }],
    ['tool/call', { turn: 1, callId: 'empty', name: 'Glob', arguments: { pattern: '**/*.missing' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'empty', content: [{ type: 'text', text: 'No matches found' }] } }],
    ['tool/call', { turn: 1, callId: 'failed', name: 'Grep', arguments: { pattern: 'denied' } }],
    ['tool/result', { turn: 1, message: { toolCallId: 'failed', isError: true, content: [{ type: 'text', text: 'Workspace permission denied' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  const { client, close } = connect(engine);
  try {
    const snapshot = await project(client);
    const items = snapshot.visibleTurnItems.map(entry => entry.item);
    const long = items.find(item => item.type === 'command_execution');
    const dynamic = items.find(item => item.type === 'dynamic_tool');
    assert.equal(long.status, 'completed');
    assert.equal(long.output, undefined);
    assert.equal(long.outputOmitted, true);
    assert.equal(long.outputTruncatedChars > 0, true);
    assert.equal(dynamic.output, undefined);
    assert.equal(dynamic.outputOmitted, true);
    const { item: detail } = await client.call('orchestration.getTurnItem', { threadId: 'chat', itemId: long.id });
    assert.equal(detail.output.length, 131_072);
    assert.match(detail.output, /^BEGIN/);
    assert.match(detail.output, /FINAL: completed with warning$/);
    assert.equal(detail.outputTruncatedChars, long.outputTruncatedChars);
    assert.match(detail.output, /\n\n…\n\n/);
    assert.equal(detail.outputTruncatedChars, longOutput.length - detail.output.replace('\n\n…\n\n', '').length);

    const pageSize = 16_384;
    for (const [item, fullText] of [[long, longOutput], [dynamic, dynamicOutput]]) {
      const lastOffset = Math.floor((fullText.length - 1) / pageSize) * pageSize;
      for (const offset of [0, Math.floor((lastOffset / 2) / pageSize) * pageSize, lastOffset]) {
        const { item: page } = await client.call('orchestration.getTurnItem', {
          threadId: 'chat', itemId: item.id, revision: `full-output:${offset}`,
        });
        assert.equal(page.output, fullText.slice(offset, offset + pageSize));
      }
      const { item: lastPage } = await client.call('orchestration.getTurnItem', {
        threadId: 'chat', itemId: item.id, revision: `full-output:${lastOffset}`,
      });
      assert.equal(lastPage.output.endsWith(fullText.split('\n').at(-1)), true);
    }
    assert.deepEqual(await client.call('orchestration.getTurnItem', {
      threadId: 'other', itemId: long.id, revision: 'full-output:0',
    }), { item: null });

    const searches = items.filter(item => item.type === 'file_search');
    const found = searches.find(item => item.status === 'completed' && item.results?.length);
    assert.deepEqual(found.results, [{ fileName: 'src/answer.ts', line: 7, preview: 'needle is here' }]);
    const empty = searches.find(item => item.status === 'completed' && !item.results?.length);
    assert.equal(empty.output, 'No matches found');
    const failed = searches.find(item => item.status === 'failed');
    assert.equal(failed.output, 'Workspace permission denied');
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
    const sideSearch = await connection.client.call('orchestration.searchThreads', { query: 'Side-only question' });
    assert.equal(sideSearch.matches.length, 0);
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

for (const staleField of ['snapshot', 'run']) {
  test(`automatic settlement rejects a stale ${staleField} without rewriting a manual sibling timestamp`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const chat = engine.seed('chat', 'Automatic', turn(1, 'First', 'Done.'));
    const sibling = engine.seed('sibling', 'Manual', turn(1, 'Other', 'Done.'));
    const before = chat.updatedAt;
    const manualAt = sibling.updatedAt + 100;
    const options = { storage: storage(), now: () => engine.clock + 60_000 };
    let connection = connect(engine, options);
    const siblingState = async () => (await connection.client.call('orchestration.getThreadProjection', { threadId: 'sibling' })).thread;
    try {
      const first = await project(connection.client);
      await command(connection.client, 'thread.settle', { threadId: 'sibling', settledAt: iso(manualAt) });
      for (const [type, data] of turn(2, 'Second', 'New completion')) engine.emitEvent('chat', type, data);
      const current = await project(connection.client);
      const latest = current.runs.at(-1);
      const stale = {
        snapshotAt: iso(staleField === 'snapshot' ? before : chat.updatedAt),
        expectedLatestRunId: staleField === 'run' ? first.runs[0].id : latest.id,
      };
      await assert.rejects(command(connection.client, 'thread.auto-settle', stale), staleField === 'snapshot' ? /changed before/ : /another run/);
      assert.equal((await project(connection.client)).thread.settledAt, null);
      assert.equal((await siblingState()).settledAt, iso(manualAt));

      await command(connection.client, 'thread.auto-settle', {
        commandId: 'fresh-auto-settle', snapshotAt: iso(chat.updatedAt), settledAt: latest.completedAt, expectedLatestRunId: latest.id,
      });
      assert.equal((await project(connection.client)).thread.settledAt, latest.completedAt);
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      const restored = await project(connection.client);
      assert.equal(restored.thread.settledAt, latest.completedAt);
      assert.equal(restored.runs.at(-1).id, latest.id);
      assert.equal((await siblingState()).settledAt, iso(manualAt));
    } finally { connection.close(); }
  });
}

test('repeated manual settlement preserves its initial timestamp until explicitly restored to active', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const chat = engine.seed('chat', 'Manual timestamp', turn(1, 'First', 'Done.'));
  const firstAt = chat.updatedAt + 100;
  const restoration = firstAt + 200;
  const options = { storage: storage(), now: () => engine.clock + 60_000 };
  let connection = connect(engine, options);
  try {
    await command(connection.client, 'thread.settle', { settledAt: iso(firstAt) });
    await command(connection.client, 'thread.settle', { commandId: 'retry-manual', settledAt: iso(firstAt + 100) });
    assert.equal((await project(connection.client)).thread.settledAt, iso(firstAt));
    await assert.rejects(command(connection.client, 'thread.unsettle', { restoreUnsettledAt: 'impossible' }), /Invalid chat unsettle time/);
    assert.equal((await project(connection.client)).thread.settledAt, iso(firstAt));
    await command(connection.client, 'thread.unsettle', { commandId: 'restore-manual', restoreUnsettledAt: iso(restoration) });
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    const restored = await project(connection.client);
    assert.deepEqual([restored.thread.settledOverride, restored.thread.settledAt, restored.thread.unsettledAt],
      ['active', null, iso(restoration)]);
    assert.equal(restored.runs[0].completedAt, iso(chat.events.at(-1).time));
  } finally { connection.close(); }
});

for (const restoreSnooze of ['unexpired', 'expired']) {
  test(`settlement restoration preserves pin scope and handles an ${restoreSnooze} prior snooze`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    engine.seed('chat', 'Restore', turn(1, 'First', 'Done.'));
    engine.seed('sibling', 'Other pin', turn(1, 'Other', 'Done.'));
    let now = engine.clock + 60_000;
    const wake = now + 30_000;
    const options = { storage: storage(), now: () => now };
    let connection = connect(engine, options);
    try {
      await command(connection.client, 'thread.pin', { orderKey: 'b1' });
      await command(connection.client, 'thread.pin', { commandId: 'pin-other', threadId: 'sibling', orderKey: 'b2' });
      await command(connection.client, 'thread.snooze', { snoozedUntil: iso(wake) });
      const original = (await project(connection.client)).thread;
      assert.deepEqual([original.pinOrderKey, original.snoozedUntil], ['b1', iso(wake)]);

      await command(connection.client, 'thread.settle');
      const settled = (await project(connection.client)).thread;
      assert.deepEqual([settled.pinOrderKey, settled.snoozedUntil], [null, null]);
      if (restoreSnooze === 'expired') now = wake + 1;
      await command(connection.client, 'thread.unsettle', { restoreUnsettledAt: null });
      await command(connection.client, 'thread.pin', { commandId: 'restore-pin', orderKey: original.pinOrderKey });
      const snooze = command(connection.client, 'thread.snooze', { commandId: 'restore-snooze', snoozedUntil: original.snoozedUntil });
      if (restoreSnooze === 'expired') await assert.rejects(snooze, /snooze time in the future/);
      else await snooze;
      connection.close();

      connection = connect(new FakeEngine({ store: engine.store }), options);
      const restored = (await project(connection.client)).thread;
      assert.deepEqual([restored.settledOverride, restored.pinOrderKey, restored.snoozedUntil],
        ['active', 'b1', restoreSnooze === 'expired' ? null : iso(wake)]);
      const sibling = (await connection.client.call('orchestration.getThreadProjection', { threadId: 'sibling' })).thread;
      assert.deepEqual([sibling.pinOrderKey, sibling.snoozedUntil, sibling.settledOverride], ['b2', null, null]);
    } finally { connection.close(); }
  });
}

test('a refused delete preserves an independently archived chat in shell deltas and a cold snapshot', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Refused delete', turn(1, 'First', 'Done.'));
  engine.seed('sibling', 'To archive', turn(1, 'Second', 'Done.'));
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/delete' && params.sessionId === 'chat') {
      entered.resolve();
      await release.promise;
      throw new Error('test deletion refused');
    }
    return request(method, params);
  };
  const options = { storage: storage() };
  let connection = connect(engine, options);
  try {
    const shell = await connection.client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
    const rejected = assert.rejects(command(connection.client, 'thread.delete'), /test deletion refused/);
    await entered.promise;
    await command(connection.client, 'thread.archive', { threadId: 'sibling' });
    const moved = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'sibling' && value.location === 'archive');
    release.resolve();
    await rejected;
    assert.equal(shell.values.some(value => value.kind === 'thread.removed' && value.threadId === 'chat'), false);
    assert.deepEqual((await connection.client.call('orchestration.getArchivedShellSnapshot', {})).threads.map(row => row.id), ['sibling']);
    assert.equal((await project(connection.client)).runs.length, 1);
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    const reopened = await connection.client.stream('orchestration.subscribeShell', {});
    const { snapshot } = await reopened.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 1);
    assert.deepEqual(snapshot.threads.map(row => row.id), ['chat']);
    assert.deepEqual(snapshot.archivedThreads.map(row => [row.id, row.archivedAt]), [['sibling', moved.thread.archivedAt]]);
  } finally { release.resolve(); connection.close(); }
});

for (const [attention, resolution] of [
  ['approval', 'pending'], ['question', 'pending'],
  ['approval', 'answered before replay'], ['question', 'answered before replay'],
  ['approval', 'lost'], ['question', 'lost'],
  ['approval', 'answered before engine loss'], ['question', 'answered before engine loss'],
]) {
  const lostGeneration = resolution === 'lost' || resolution === 'answered before engine loss';
  const answeredEarly = resolution.startsWith('answered');
  const title = resolution === 'pending'
    ? `a live ${attention} stays pending in its current run while older pages replay`
    : `a live ${attention} ${resolution} is not revived by the held history page`;
  test(title, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const earlier = turn(1, 'Earlier prompt', 'Earlier answer');
    engine.seed('chat', 'Pending attention', [
      ...earlier.slice(0, -1),
      ...Array.from({ length: 997 }, () => ['padding', {}]),
      earlier.at(-1),
      ['turn/start', { turn: 2 }],
      user('question-2', 'Current prompt'),
    ]);
    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      const result = await request(method, params);
      if (method === 'session/events' && params.sessionId === 'chat' && params.afterSeq === 999) {
        engine.emitStatus('chat', 'running');
        entered.resolve();
        await release.promise;
      }
      return result;
    };
    const { host, client, close } = connect(engine);
    try {
      const stream = await client.stream('orchestration.subscribeThread', { threadId: 'chat' });
      await entered.promise;
      engine.emitEvent('chat', ...assistant('reply-2', 'Current live answer'));
      const requestId = attention === 'approval' ? 'approval-2' : 'question-card-2';
      const itemType = attention === 'approval' ? 'approval_request' : 'user_input_request';
      const cards = projection => projection.turnItems.filter(item => item.type === itemType);
      const requests = projection => projection.runtimeRequests.map(item => [item.id, item.status]);
      const respond = () => command(client, 'runtime-request.respond', {
        requestId, ...(attention === 'approval' ? { decision: 'decline' } : { answers: { color: 'blue' } }),
      });
      if (attention === 'approval') {
        engine.emitEvent('chat', 'tool/call', { turn: 2, callId: 'tool-current', name: 'Bash', arguments: { command: 'cat notes.txt' } });
        engine.emitEvent('chat', 'approval/asked', { turn: 2, id: requestId, callId: 'tool-current', toolName: 'Bash' });
        engine.askApproval('chat', requestId, 'Read notes?');
        engine.askApproval('chat', requestId, 'Read notes?');
      } else {
        const question = { sessionId: 'chat', requestId, questions: [{ id: 'color', question: 'Choose a color' }] };
        engine.askQuestion(question);
        engine.askQuestion(question);
      }
      const stillLoading = host.thread('chat').projection();
      assert.equal(stillLoading.runs.length, 1);
      assert.deepEqual(requests(stillLoading), [[requestId, 'pending']]);
      assert.deepEqual(cards(stillLoading).map(card => [card.requestId, card.runId]), [[requestId, null]]);

      if (answeredEarly) {
        await respond();
        assert.deepEqual(requests(host.thread('chat').projection()), [[requestId, 'resolved']]);
      }
      const finalStatus = resolution === 'pending' ? 'pending' : answeredEarly ? 'resolved' : 'cancelled';
      if (lostGeneration) {
        engine.setStatus('unavailable');
        assert.deepEqual(requests(host.thread('chat').projection()), [[requestId, finalStatus]]);
      }
      release.resolve();
      if (lostGeneration) engine.setStatus('ready');
      const { projection } = lostGeneration
        ? { projection: await project(client) }
        : await stream.until(value => value.kind === 'snapshot' && value.projection.runs.length === 2);
      assert.deepEqual(requests(projection), [[requestId, finalStatus]]);
      const [old, current] = projection.runs;
      assert.deepEqual([old.status, current.status], ['completed', resolution === 'pending' ? 'waiting' : 'running']);
      if (resolution !== 'lost') {
        assert.deepEqual(projection.turnItems.filter(item => item.type === 'assistant_message').map(item => [item.runId, item.text]),
          [[old.id, 'Earlier answer'], [current.id, 'Current live answer']]);
      }
      if (resolution === 'pending') {
        assert.deepEqual(cards(projection).map(card => [card.requestId, card.runId]), [[requestId, current.id]]);
        await respond();
        assert.deepEqual(requests(await project(client)), [[requestId, 'resolved']]);
      } else if (answeredEarly) {
        assert.deepEqual(cards(projection).map(card => [card.requestId, card.runId, card.status]),
          [[requestId, lostGeneration ? null : current.id, 'completed']]);
      } else {
        assert.deepEqual(cards(projection).map(card => [card.requestId, card.runId, card.status]),
          attention === 'approval' ? [] : [[requestId, null, 'cancelled']]);
      }
      const repliedIds = () => attention === 'approval' ? engine.decisions.map(item => item.approvalId) : engine.answers.map(item => item.requestId);
      assert.deepEqual(repliedIds(), resolution === 'lost' ? [] : [requestId]);

      if (answeredEarly && lostGeneration) {
        const freshId = 'replacement-request';
        if (attention === 'approval') engine.askApproval('chat', freshId, 'Allow replacement action?');
        else engine.askQuestion({ sessionId: 'chat', requestId: freshId, questions: [{ id: 'value', question: 'Choose a new value' }] });
        const afterFresh = await project(client);
        assert.deepEqual(requests(afterFresh), [[requestId, 'resolved'], [freshId, 'pending']]);
        const original = afterFresh.runtimeRequests[0];
        if (attention === 'approval') assert.equal(original.decision, 'decline');
        else assert.deepEqual(original.answers, { color: 'blue' });
        assert.deepEqual(cards(afterFresh).map(card => [card.requestId, card.runId, card.status]),
          [[requestId, null, 'completed'], [freshId, current.id, 'waiting']]);
        await command(client, 'runtime-request.respond', {
          requestId: freshId, commandId: 'answer-replacement',
          ...(attention === 'approval' ? { decision: 'accept' } : { answers: { value: 'fresh' } }),
        });
        assert.deepEqual(requests(await project(client)), [[requestId, 'resolved'], [freshId, 'resolved']]);
        assert.deepEqual(repliedIds(), [requestId, freshId]);
      }
    } finally { release.resolve(); close(); }
  });
}

for (const stage of ['before the first read', 'after a failed read']) {
  test(`cold approval arriving ${stage} joins the current run without closing on the older turn`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    engine.seed('chat', 'Cold approval', [
      ...turn(1, 'Earlier prompt', 'Earlier answer'),
      ['turn/start', { turn: 2 }],
      user('question-2', 'Current prompt'),
      ['tool/call', { turn: 2, callId: 'native-tool', name: 'Bash', arguments: { command: 'cat notes.txt' } }],
      ['approval/asked', { turn: 2, id: 'cold-approval', callId: 'native-tool', toolName: 'Bash' }],
    ]);
    const failFirst = stage === 'after a failed read';
    let reads = 0;
    let refuseReads = failFirst;
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      if (method === 'session/events' && params.sessionId === 'chat') {
        reads++;
        if (refuseReads) throw new Error('test journal read refused');
      }
      return request(method, params);
    };
    const { host, client, close } = connect(engine, { loadRetries: 0 });
    try {
      await host.start();
      const awaitingReplay = () => host.thread('chat').projection();
      if (failFirst) {
        await assert.rejects(project(client), /test journal read refused|Could not read conversation/i);
        assert(reads > 0);
      } else {
        assert.equal(reads, 0);
      }
      const priorReads = reads;
      engine.askApproval('chat', 'cold-approval', 'Read notes?');
      assert.deepEqual(awaitingReplay().runtimeRequests.map(item => [item.id, item.status]), [['cold-approval', 'pending']]);
      refuseReads = false;
      engine.emitStatus('chat', 'running');
      const projection = await project(client);
      assert(reads > priorReads);
      const [old, current] = projection.runs;
      assert.deepEqual([old.status, current.status], ['completed', 'waiting']);
      assert.deepEqual(projection.turnItems.filter(item => item.type === 'approval_request').map(item => [item.requestId, item.runId]),
        [['cold-approval', current.id]]);
      await command(client, 'runtime-request.respond', { requestId: 'cold-approval', decision: 'accept' });
      assert.deepEqual(engine.decisions, [{ approvalId: 'cold-approval', outcome: 'allowed-once' }]);
    } finally { close(); }
  });
}

test('cold auto-settle preference remains disabled only for the selected chat until explicitly enabled', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const disabled = engine.seed('chat', 'Disabled', turn(1, 'First', 'Done.'));
  const omitted = engine.seed('sibling', 'Default preference', turn(1, 'Second', 'Done.'));
  const now = engine.clock + 60_000;
  const options = { storage: storage(), now: () => now };
  let connection = connect(engine, options);
  const preference = async threadId => (await connection.client.call('orchestration.getThreadProjection', { threadId })).thread;
  try {
    await command(connection.client, 'thread.auto-settle.set', { enabled: false });
    assert.equal((await preference('chat')).autoSettleDisabledAt, iso(now));
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    assert.deepEqual([(await preference('chat')).autoSettleDisabledAt, (await preference('sibling')).autoSettleDisabledAt], [iso(now), null]);
    await assert.rejects(command(connection.client, 'thread.auto-settle', { snapshotAt: iso(disabled.updatedAt) }), /changed before/);
    await command(connection.client, 'thread.auto-settle', { threadId: 'sibling', snapshotAt: iso(omitted.updatedAt) });
    assert.deepEqual([(await preference('chat')).settledAt, (await preference('sibling')).settledAt], [null, iso(now)]);
    await command(connection.client, 'thread.auto-settle.set', { commandId: 'enable-again', enabled: true });
    await command(connection.client, 'thread.auto-settle', { commandId: 'settle-with-enabled-preference', snapshotAt: iso(disabled.updatedAt) });
    assert.deepEqual([(await preference('chat')).autoSettleDisabledAt, (await preference('chat')).settledAt], [null, iso(now)]);
  } finally { connection.close(); }
});

test('interleaved visits reject older watermarks independently and preserve explicit active order after reopen', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const a = engine.seed('chat', 'Manual order', turn(1, 'First', 'Done.'));
  const b = engine.seed('sibling', 'Default order', turn(1, 'Second', 'Done.'));
  const options = { storage: storage() };
  let connection = connect(engine, options);
  const state = async threadId => (await connection.client.call('orchestration.getThreadProjection', { threadId })).thread;
  try {
    await command(connection.client, 'thread.active.reorder', { orderKey: 'a2' });
    for (const [threadId, at] of [['chat', a.updatedAt], ['sibling', b.updatedAt], ['chat', a.updatedAt - 50], ['sibling', b.updatedAt - 50]]) {
      await command(connection.client, 'thread.visit', { commandId: `${threadId}-visit-${at}`, threadId, visitedAt: iso(at) });
    }
    const before = await Promise.all(['chat', 'sibling'].map(state));
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    for (const [index, [threadId, session, order]] of [['chat', a, 'a2'], ['sibling', b, null]].entries()) {
      const after = await state(threadId);
      assert.equal(after.updatedAt, before[index].updatedAt);
      assert.deepEqual([after.lastVisitedAt, after.activeOrderKey], [iso(session.updatedAt), order]);
    }
  } finally { connection.close(); }
});

test('bounded wire retains exact multibyte failed tool output in its own session only', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const output = 'héritage 日本語 🌿\n'.repeat(1600) + '[Command finished with exit code 7]';
  for (const [id, text, failed] of [['chat', output, true], ['sibling', 'independent sibling output', false]]) {
    engine.seed(id, id, [
      ['turn/start', { turn: 1 }],
      user('question-1', 'Run the command'),
      ['tool/call', { turn: 1, callId: 'tool', name: 'Bash', arguments: { command: 'cat report.txt' } }],
      ['tool/result', { turn: 1, message: { toolCallId: 'tool', isError: failed, content: [{ type: 'text', text }] } }],
      ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ]);
  }
  const { client, close } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'chat', acceptBoundedSnapshot: true });
    const { projection } = await stream.until(value => value.kind === 'snapshot' && value.projection.visibleTurnItems.some(row => row.item.type === 'command_execution'));
    const row = projection.visibleTurnItems.find(entry => entry.item.type === 'command_execution');
    assert.deepEqual([row.item.outputOmitted, row.item.output, row.item.exitCode, row.item.status], [true, undefined, 7, 'failed']);
    const get = async threadId => (await client.call('orchestration.getTurnItem', { threadId, itemId: row.sourceItemId })).item;
    assert.deepEqual([(await get('chat')).output, (await get('chat')).outputIndicatesFailure], [output, true]);
    assert.deepEqual([(await get('sibling')).output, (await get('sibling')).status], ['independent sibling output', 'completed']);
  } finally { close(); }
});

test('cold shell summarizes completed history without reviving approval details beside a live request', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const answer = 'Visible preview. '.repeat(60) + 'private-tail-marker';
  const complete = engine.seed('chat', 'Earlier completed', [
    ['turn/start', { turn: 1 }],
    user('question-1', 'Finished prompt'),
    ['approval/asked', { turn: 1, id: 'expired-approval', toolName: 'Bash' }],
    assistant('reply-1', answer),
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  engine.seed('sibling', 'Waiting now', []);
  const { host, client, close } = connect(engine, { throttleMs: 0 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
    const parsed = await project(client);
    assert.deepEqual(parsed.runtimeRequests, []);
    engine.emitEvent('sibling', ...user('question-1', 'Current sibling prompt'));
    engine.emitEvent('sibling', 'turn/start', { turn: 1 });
    engine.askApproval('sibling', 'current-approval', 'Allow current action?');
    host.flush();
    const [closed, live] = await Promise.all([
      shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'chat' && value.thread.status === 'completed'),
      shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'sibling' && value.thread.pendingRuntimeRequest?.id === 'current-approval'),
    ]);
    assert.deepEqual([closed.thread.pendingRuntimeRequest, closed.thread.latestUserMessageAt, closed.thread.latestRunCompletedAt],
      [null, iso(complete.events[1].time), iso(complete.events.at(-1).time)]);
    assert.deepEqual([closed.thread.latestVisibleMessage.id, closed.thread.latestVisibleMessage.text], ['msg-a-reply-1', answer.slice(0, 400)]);
    assert.equal(JSON.stringify(closed).includes('private-tail-marker'), false);
    assert.equal(live.thread.pendingRuntimeRequest.blocking, true);
    assert.equal((await project(client)).messages.at(-1).text, answer);
  } finally { close(); }
});

test('shell consumers agree on ordered archive and removal deltas and a later sibling update', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Main', turn(1, 'First', 'Done.'));
  engine.seed('sibling', 'Sibling', turn(1, 'Other', 'Done.'));
  const { host, client, close } = connect(engine, { throttleMs: 600000 });
  const slowClient = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  try {
    const fast = await client.stream('orchestration.subscribeShell', {});
    const slow = await slowClient.stream('orchestration.subscribeShell', {});
    const bootstrap = value => value.kind === 'snapshot' && value.snapshot.threads.length === 2;
    await Promise.all([fast.until(bootstrap), slow.until(bootstrap)]);
    const baseline = fast.values.length;
    const slowBaseline = slow.values.length;
    const operations = [
      ['thread.metadata.update', { title: 'Before archive' }],
      ['thread.archive', {}],
      ['thread.delete', {}],
      ['thread.metadata.update', { threadId: 'sibling', title: 'Still active' }],
    ];
    for (const [type, fields] of operations) {
      await command(client, type, { ...fields, commandId: fields.title ?? type });
      host.flush();
    }
    const last = value => value.kind === 'thread.updated' && value.thread.id === 'sibling' && value.thread.title === 'Still active';
    await Promise.all([fast.until(last, baseline), slow.until(last, slowBaseline)]);
    const relevant = (stream, start) => stream.values.slice(start).flatMap(value => {
      if (value.kind === 'thread.removed' && value.threadId === 'chat') return [[value.sequence, 'removed', value.location]];
      if (value.kind !== 'thread.updated') return [];
      if (value.thread.title === 'Before archive') return [[value.sequence, 'chat', value.location]];
      if (last(value)) return [[value.sequence, 'sibling', value.location]];
      return [];
    });
    const deltas = relevant(fast, baseline);
    assert.deepEqual(relevant(slow, slowBaseline), deltas);
    assert.deepEqual(deltas.map(([, id, location]) => [id, location]),
      [['chat', 'active'], ['chat', 'archive'], ['removed', 'archive'], ['sibling', 'active']]);
    assert(deltas.every(([seq], index) => index === 0 || seq > deltas[index - 1][0]));

    const current = await client.stream('orchestration.subscribeShell', {});
    const { snapshot } = await current.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 1);
    assert.deepEqual(snapshot.threads.map(row => [row.id, row.title]), [['sibling', 'Still active']]);
    assert.deepEqual(snapshot.archivedThreads, []);
  } finally { slowClient.close(); close(); }
});

test('cold side-chat families keep renamed surviving members and lineage after source removal', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Source', turn(1, 'Source question', 'Source answer'));
  const options = { storage: storage() };
  let connection = connect(engine, options);
  const family = async threadId => (await connection.client.call('orchestration.getThreadFamily', { threadId })).threads
    .map(row => [row.id, row.title]).sort(([a], [b]) => a.localeCompare(b));
  try {
    await project(connection.client);
    for (const id of ['kept', 'archived', 'deleted']) {
      await command(connection.client, 'thread.fork', {
        commandId: 'fork-' + id, sourceThreadId: 'chat', targetThreadId: id,
        title: 'Side chat', sideChat: true, sourcePoint: { type: 'latest_stable' },
      });
    }
    await command(connection.client, 'thread.metadata.update', { threadId: 'kept', title: 'Still here' });
    await command(connection.client, 'thread.archive', { threadId: 'archived' });
    await command(connection.client, 'thread.delete', { threadId: 'deleted' });
    assert.deepEqual(await family('chat'), [['chat', 'Source'], ['kept', 'Still here']]);
    await command(connection.client, 'thread.delete');
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), options);
    assert.deepEqual(await family('chat'), []);
    assert.deepEqual(await family('kept'), [['kept', 'Still here']]);
    const child = await connection.client.call('orchestration.getThreadProjection', { threadId: 'kept' });
    assert.deepEqual(child.thread.lineage, {
      parentThreadId: 'chat', relationshipToParent: 'fork', rootThreadId: 'chat', sideChat: true,
    });
    assert.deepEqual((await connection.client.call('orchestration.getArchivedShellSnapshot', {})).threads.map(row => row.id), ['archived']);
  } finally { connection.close(); }
});

test('a refused draft launch stays out of the cold inventory while an independent first send is retained', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const entered = Promise.withResolvers();
  const reject = Promise.withResolvers();
  engine.request = async (method, params) => {
    if (method === 'session/working-directory/get' && params.sessionId === 'refused') {
      entered.resolve();
      await reject.promise;
      throw new Error('test draft folder refused');
    }
    return request(method, params);
  };
  const opts = { storage: storage() };
  let connection = connect(engine, opts);
  const launch = (id, text) => connection.client.call('orchestration.launchThread', {
    threadId: id, projectId: 'hoh-project', commandId: 'start-' + id, title: 'Title for ' + id,
    initialMessage: { messageId: 'first-' + id, text, attachments: [] },
  });
  try {
    const refused = assert.rejects(launch('refused', 'Do not persist'), /test draft folder refused/);
    await entered.promise;
    const succeeded = launch('accepted', 'Retain this first send');
    reject.resolve();
    await refused;
    assert.equal((await succeeded).threadId, 'accepted');
    connection.host.flush();
    assert.deepEqual(engine.requests.filter(item => item.method === 'session/prompt').map(item => item.params.sessionId), ['accepted']);
    assert.equal(engine.store.has('refused'), false);
    connection.close();

    connection = connect(new FakeEngine({ store: engine.store }), opts);
    const shell = await connection.client.stream('orchestration.subscribeShell', {});
    const { snapshot } = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length > 0);
    assert.deepEqual(snapshot.threads.map(row => [row.id, row.title]), [['accepted', 'Title for accepted']]);
    const accepted = await connection.client.call('orchestration.getThreadProjection', { threadId: 'accepted' });
    assert.deepEqual(accepted.messages.filter(message => message.role === 'user').map(message => message.text), ['Retain this first send']);
  } finally { reject.resolve(); connection.close(); }
});

for (const heldId of ['chat', 'sibling']) {
  test(`cold history for ${heldId} does not block the other saved selection or transcript`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const sessions = [
      ['chat', 'claude', 'claude-opus', 'First answer'],
      ['sibling', 'codex', 'gpt-6-sol', 'Independent answer'],
    ];
    for (const [id, executor, model, answer] of sessions) {
      Object.assign(engine.seed(id, id, turn(1, 'Prompt ' + id, answer)), { executor, model, runtimeMode: 'confirm' });
    }
    const before = Promise.withResolvers();
    const release = Promise.withResolvers();
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      const result = await request(method, params);
      if (method === 'session/events' && params.sessionId === heldId) {
        before.resolve();
        await release.promise;
      }
      return result;
    };
    const { client, close } = connect(engine);
    const read = threadId => client.call('orchestration.getThreadProjection', { threadId });
    const check = ({ thread, messages }, id) => {
      const [, executor, model, answer] = sessions.find(([session]) => session === id);
      assert.equal(thread.modelSelection.model, model);
      assert.equal(thread.providerInstanceId, executor === 'claude' ? 'claudeAgent' : 'codex');
      assert.deepEqual(messages.map(message => [message.id, message.text]),
        [['msg-question-1', 'Prompt ' + id], ['msg-a-reply-1', answer]]);
    };
    try {
      const shell = await client.stream('orchestration.subscribeShell', {});
      await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
      const held = read(heldId);
      await before.promise;
      const readyId = heldId === 'chat' ? 'sibling' : 'chat';
      check(await read(readyId), readyId);
      release.resolve();
      check(await held, heldId);
      check(await read(readyId), readyId);
    } finally { release.resolve(); close(); }
  });
}

test('a held cold child transcript survives parent removal without adding the parent suffix', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Source', turn(1, 'Shared prompt', 'Shared answer'));
  const opts = { storage: storage() };
  let connection = connect(engine, opts);
  const started = Promise.withResolvers();
  const release = Promise.withResolvers();
  try {
    await project(connection.client);
    await command(connection.client, 'thread.fork', {
      sourceThreadId: 'chat', targetThreadId: 'kept-child',
      title: 'Child', sideChat: true, sourcePoint: { type: 'latest_stable' },
    });
    for (const [type, data] of turn(2, 'Parent suffix', 'Parent-only answer')) engine.persist('chat', type, data);
    for (const [type, data] of turn(2, 'Child continuation', 'Child-only answer')) engine.persist('kept-child', type, data);
    connection.close();

    const cold = new FakeEngine({ store: engine.store });
    const request = cold.request.bind(cold);
    cold.request = async (method, params) => {
      const result = await request(method, params);
      if (method === 'session/events' && params.sessionId === 'kept-child') {
        started.resolve();
        await release.promise;
      }
      return result;
    };
    connection = connect(cold, opts);
    const shell = await connection.client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
    const child = connection.client.call('orchestration.getThreadProjection', { threadId: 'kept-child' });
    await started.promise;
    await command(connection.client, 'thread.delete');
    release.resolve();

    const { thread, messages } = await child;
    assert.equal(thread.lineage.parentThreadId, 'chat');
    assert.deepEqual(messages.map(message => message.text), ['Child continuation', 'Child-only answer']);
    const family = await connection.client.call('orchestration.getThreadFamily', { threadId: 'kept-child' });
    assert.deepEqual(family.threads.map(member => member.id), ['kept-child']);
  } finally { release.resolve(); connection.close(); }
});

test('settling one ordered chat clears its rank and leaves sibling ranks intact across reopen', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const ids = ['chat', 'sibling', 'other'];
  for (const id of ids) engine.seed(id, id, turn(1, 'Prompt ' + id, 'Finished'));
  const opts = { storage: storage() };
  let connection = connect(engine, opts);
  const projection = threadId => connection.client.call('orchestration.getThreadProjection', { threadId });
  const state = async () => Promise.all(ids.map(async id => {
    const { thread } = await projection(id);
    return [id, thread.activeOrderKey, thread.settledOverride];
  }));

  try {
    for (const [index, threadId] of ids.entries()) {
      await projection(threadId);
      await command(connection.client, 'thread.active.reorder', { commandId: 'rank-' + threadId, threadId, orderKey: 'a' + index });
    }
    const before = await state();
    assert.deepEqual(before, [['chat', 'a0', null], ['sibling', 'a1', null], ['other', 'a2', null]]);
    const { runs } = await projection('sibling');
    await command(connection.client, 'thread.settle', { threadId: 'sibling', expectedLatestRunId: runs[0].id });
    await assert.rejects(command(connection.client, 'thread.active.reorder', {
      threadId: 'sibling', commandId: 'stale-order-after-settlement', orderKey: 'a3',
    }), /Only active chats can be reordered/);

    connection.close();
    connection = connect(new FakeEngine({ store: engine.store }), opts);
    assert.deepEqual(await state(), [['chat', 'a0', null], ['sibling', null, 'settled'], ['other', 'a2', null]]);
    await command(connection.client, 'thread.unsettle', { threadId: 'sibling' });
    await command(connection.client, 'thread.active.reorder', { threadId: 'sibling', commandId: 'new-order-after-unsettle', orderKey: 'a4' });
    assert.deepEqual(await state(), [['chat', 'a0', null], ['sibling', 'a4', 'active'], ['other', 'a2', null]]);
  } finally { connection.close(); }
});

test('a failed cold read stays scoped while a sibling synchronizes and the failed chat retries', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  engine.seed('chat', 'Retry', turn(1, 'Retry prompt', 'Retry answer'));
  engine.seed('sibling', 'Sibling', turn(1, 'Sibling prompt', 'Sibling answer'));
  const entered = Promise.withResolvers();
  const reject = Promise.withResolvers();
  const request = engine.request.bind(engine);
  let failedReads = 0;
  let siblingReads = 0;
  engine.request = async (method, params) => {
    if (method === 'session/events') {
      if (params.sessionId === 'chat' && ++failedReads === 1) {
        entered.resolve();
        await reject.promise;
        throw new Error('test cold journal read failed');
      }
      if (params.sessionId === 'sibling') siblingReads++;
    }
    return request(method, params);
  };
  const { host, client, close } = connect(engine, { loadRetries: 0 });
  const read = threadId => client.call('orchestration.getThreadProjection', { threadId });
  const contents = projection => projection.messages.map(message => [message.id, message.text]);
  try {
    await host.start();
    const failing = assert.rejects(read('chat'), /test cold journal read failed|Could not read conversation/i);
    await entered.promise;
    const savedSibling = contents(await read('sibling'));
    assert.deepEqual(savedSibling, [['msg-question-1', 'Sibling prompt'], ['msg-a-reply-1', 'Sibling answer']]);
    reject.resolve();
    await failing;
    assert.deepEqual(contents(await read('chat')), [['msg-question-1', 'Retry prompt'], ['msg-a-reply-1', 'Retry answer']]);
    assert.deepEqual(contents(await read('sibling')), savedSibling);
    assert.deepEqual([failedReads, siblingReads], [2, 1]);
  } finally { reject.resolve(); close(); }
});
