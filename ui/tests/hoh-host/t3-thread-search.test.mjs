import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let build, HohHost, HohWebSocket, WireServer, serializeAssistantCitation;
before(async () => {
  build = await buildHost({
    'assistant-citations': 'src/t3/base/shared/assistantCitations.ts',
  });
  ({ HohHost } = await build.load('host'));
  ({ HohWebSocket } = await build.load('socket'));
  ({ WireServer } = await build.load('wire'));
  ({ serializeAssistantCitation } = await build.load('assistant-citations'));
});
after(async () => {
  if (build) await rm(build.dir, { recursive: true, force: true });
});

function connect(t, engine) {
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
  return client;
}

function messages(...contents) {
  return contents.flatMap(([role, id, text], i) => {
    const turn = i + 1;
    const content = [{ type: 'text', text }];
    return [
      ['turn/start', { turn }],
      role === 'user'
        ? ['user/message', { id, source: { kind: 'user' }, content }]
        : ['assistant/message', { turn, step: 1, message: { id, content } }],
      ['turn/end', { turn, reason: { kind: 'completed' } }],
    ];
  });
}

const search = (client, query, options = {}) =>
  client.call('orchestration.searchThreads', { query, ...options }).then(result => result.matches);

function quotedMessage() {
  const text = "The kittiwake's résumé mentions 灯台の光 twice.";
  return serializeAssistantCitation({
    version: 1, environmentId: 'hoh-local', threadId: 'unreadable-thread-id',
    messageId: 'unreadable-message-id', text, comment: 'naïve question в логах',
    start: 0, end: text.length, prefix: '', suffix: '',
  });
}

// T3 ThreadSearch.test.ts: a quote and its comment are indexed as the reader sees them.
// The Atelier window host scans its journal-backed messages instead of using T3's SQL index.
for (const [query, visibleText] of [
  ["kittiwake's", "kittiwake's"],
  ['kittiwake’s', "kittiwake's"],
  ['RESUME', 'résumé'],
  ['灯台の光', '灯台の光'],
  ['naive', 'naïve'],
  ['логах в', 'в логах'],
]) {
  test(`matches visible quote text and comments for ${query}`, async t => {
    const engine = new FakeEngine();
    engine.seed('quoted', 'Field notes', messages(['user', 'quote', quotedMessage()]));
    const client = connect(t, engine);
    const hits = await search(client, query);
    assert.deepEqual(hits.map(hit => [hit.threadId, hit.messageId, hit.source]), [
      ['quoted', 'msg-quote', 'user'],
    ]);
    assert(hits[0].snippet.includes(visibleText));
    assert(!hits[0].snippet.includes('t3-citation:'));
    assert(!engine.requests.some(request => request.method === 'session/resume'));
  });
}

test('finds rendered link labels while excluding the URL and internal quote identifiers', async t => {
  const engine = new FakeEngine();
  engine.seed('readable', 'Field notes', messages(
    ['user', 'quote', quotedMessage()],
    ['assistant', 'link', 'Open [the safety checklist](https://example.invalid/internal-route).'],
  ));
  const client = connect(t, engine);
  for (const hidden of ['unreadable-thread-id', 'unreadable-message-id', 'internal-route']) {
    assert.deepEqual(await search(client, hidden), []);
  }
  const [hit] = await search(client, 'safety checklist');
  assert.equal(hit.messageId, 'msg-a-link');
  assert.equal(hit.snippet, 'Open the safety checklist.');
});

test('counts only a thread’s best-quality matches and applies the limit after ranking', async t => {
  const engine = new FakeEngine();
  engine.seed('incidental', 'Field notes', messages(
    ['user', 'whole-word', 'Lark once'],
    ...Array.from({ length: 31 }, (_, i) => ['assistant', `partial-${i}`, 'Clark the plan']),
  ));
  engine.seed('frequent', 'Observation log', messages(
    ...Array.from({ length: 8 }, (_, i) => ['assistant', `whole-${i}`, 'Lark again']),
  ));
  const client = connect(t, engine);
  const hits = await search(client, 'lark');
  assert.deepEqual(hits.map(hit => [hit.threadId, hit.hits]), [['frequent', 8], ['incidental', 1]]);
  assert.equal(hits[1].messageId, 'msg-whole-word');
  assert.deepEqual(await search(client, 'lark', { limit: 1 }), hits.slice(0, 1));
});

test('does not expose in-progress assistant text in global search before the message commits', async t => {
  const engine = new FakeEngine();
  const threadId = 'progress';
  engine.seed(threadId, 'Streaming reference', messages(['user', 'question', 'Check the report.']).slice(0, 2));
  const client = connect(t, engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot' && value.snapshotSequence > 0);
  engine.emitFrame(threadId, { type: 'start', attemptId: 'active', revision: 1, turn: 1, step: 1 });
  engine.emitFrame(threadId, {
    type: 'chunk', attemptId: 'active', revision: 1, index: 0,
    chunk: { type: 'text-delta', text: 'provisional orchid' },
  });
  await stream.until(value => value.kind === 'snapshot'
    && value.projection.turnItems.some(item => item.streaming && item.text === 'provisional orchid'));
  assert.deepEqual(await search(client, 'orchid'), []);

  engine.emitFrame(threadId, { type: 'end', attemptId: 'active', revision: 1, index: 1, outcome: 'committed' });
  engine.emitEvent(threadId, 'assistant/message', {
    turn: 1, step: 1, message: { id: 'committed', content: [{ type: 'text', text: 'Final orchid reference' }] },
  });
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await stream.until(value => value.kind === 'snapshot'
    && value.projection.messages.some(message => message.id === 'msg-a-committed' && !message.streaming));
  const [hit] = await search(client, 'orchid');
  assert.deepEqual([hit.threadId, hit.messageId, hit.snippet], [threadId, 'msg-a-committed', 'Final orchid reference']);
  assert.deepEqual(await search(client, 'provisional'), []);
});

test('search snippets keep the match visible and preserve Unicode at their truncation boundary', async t => {
  const engine = new FakeEngine();
  engine.seed('snippet', 'Long report', messages([
    'assistant', 'details', `${'earlier words '.repeat(34)}target phrase ${'🚀'.repeat(160)}`,
  ]));
  const client = connect(t, engine);
  const [hit] = await search(client, 'target phrase');
  assert(hit.snippet.startsWith('…'));
  assert(hit.snippet.endsWith('…'));
  assert(hit.snippet.includes('target phrase'));
  assert(hit.snippet.length <= 240);
  assert(hit.snippet.isWellFormed());
});
