// The HoH host for T3's client, end to end over its in-memory socket, on a fake engine.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { buildHost } from './build.mjs';
import { DEFAULT_FOLDER, FakeEngine } from './fake-engine.mjs';
import { WireClient, tick } from './wire-client.mjs';

let built; let mod;
before(async () => {
  built = await buildHost({
    'visual-output': 'src/t3/base/shared/toolOutput.ts',
    'thread-errors': 'src/t3/base/shared/orchestrationV2ThreadError.ts',
    'timeline-position': 'src/t3/base/web/components/chat/timelineScrollAnchoring.ts',
  });
  mod = {
    threads: await built.load('threads'), host: await built.load('host'), wire: await built.load('wire'), socket: await built.load('socket'),
    http: await built.load('http'), config: await built.load('config'), index: await built.load('index'), errors: await built.load('errors'),
    threadErrors: await built.load('thread-errors'),
  };
});

test('timeline position reloads by chat key with stable row ID, offset, and disclosures', async () => {
  const previousStorage = globalThis.localStorage;
  const values = new Map();
  globalThis.localStorage = {
    get length() { return values.size; },
    key(index) { return [...values.keys()][index] ?? null; },
    getItem(key) { return values.get(key) ?? null; },
    setItem(key, value) { values.set(key, String(value)); },
    removeItem(key) { values.delete(key); },
  };
  try {
    const position = await built.load('timeline-position');
    const threadKey = 'hoh-local:thread-stable-42';
    position.rememberTimelinePosition(threadKey, {
      rowId: 'message-assistant-stable-42', fallbackRowId: 'message-user-stable-42',
      offsetWithinRow: -31.5, atEnd: false,
      disclosures: {
        runs: new Set(['run-42']), workGroups: new Set(['group-42']), attempts: new Set(['attempt-42']),
        workGroupState: {
          scrollPositions: new Map([['group-42', { entryId: 'message-assistant-stable-42', offset: 19 }]]),
          expandedEntries: new Set(['entry-42']),
        },
      },
    }, false);
    const reloaded = await import(`${pathToFileURL(join(built.dir, 'timeline-position.js')).href}?restart=1`);
    const restored = reloaded.readTimelinePosition(threadKey);
    assert.equal(restored.rowId, 'message-assistant-stable-42');
    assert.equal(restored.fallbackRowId, 'message-user-stable-42');
    assert.equal(restored.offsetWithinRow, -31.5);
    assert.equal(restored.atEnd, false);
    assert.deepEqual([...restored.disclosures.runs], ['run-42']);
    assert.deepEqual([...restored.disclosures.workGroupState.expandedEntries], ['entry-42']);
    assert.deepEqual([...restored.disclosures.workGroupState.scrollPositions], [
      ['group-42', { entryId: 'message-assistant-stable-42', offset: 19 }],
    ]);
    assert.equal([...values.keys()].filter(key => key.startsWith('hoh.timeline-position.v1:')).length, 1);
  } finally {
    if (previousStorage === undefined) delete globalThis.localStorage;
    else globalThis.localStorage = previousStorage;
  }
});
test('streaming checkpoints coalesce per chat, flush on hide, and preserve the saved-position limit', async t => {
  const values = new Map(Array.from({ length: 100 }, (_, i) => [`hoh.timeline-position.v1:old${i}`, '{}']));
  values.set('other-setting', 'keep');
  let writes = 0;
  let keyReads = 0;
  const storage = {
    get length() { return values.size; },
    key(index) { keyReads++; return [...values.keys()][index] ?? null; },
    getItem(key) { return values.get(key) ?? null; },
    setItem(key, value) { writes++; values.set(key, value); },
    removeItem(key) { values.delete(key); },
  };
  const hostWindow = Object.assign(new EventTarget(), { document: new EventTarget() });
  const savedStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const savedWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: storage });
  Object.defineProperty(globalThis, 'window', { configurable: true, value: hostWindow });
  try {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const moduleUrl = pathToFileURL(join(built.dir, 'timeline-position.js')).href;
    const timeline = await import(moduleUrl + '?stream-checkpoint');
    const remember = (key, offset, follow = true) => timeline.rememberTimelinePosition(key, {
      rowId: 'message', offsetWithinRow: offset, atEnd: follow,
    }, follow);
    remember('a', 0);
    remember('b', 0);
    const coldKeyReads = keyReads;
    for (let offset = 1; offset <= 120; offset++) {
      remember('a', offset);
      remember('b', -offset);
    }
    assert.equal(writes, 2);
    assert.equal(timeline.readTimelinePosition('a').offsetWithinRow, 120);
    t.mock.timers.tick(250);
    assert.equal(writes, 4);
    assert.equal(JSON.parse(values.get('hoh.timeline-position.v1:b')).offsetWithinRow, -120);
    remember('a', 120);
    t.mock.timers.tick(250);
    assert.equal(writes, 4, 'identical checkpoints do not rewrite storage');
    remember('b', -121);
    hostWindow.dispatchEvent(new Event('pagehide'));
    const reopened = await import(moduleUrl + '?after-hide');
    assert.equal(reopened.readTimelinePosition('b').offsetWithinRow, -121);
    remember('a', 150);
    remember('a', -12, false);
    const manual = () => JSON.parse(values.get('hoh.timeline-position.v1:a'));
    assert.equal(manual().atEnd, false, 'leaving the live tail checkpoints immediately');
    remember('a', -20, false);
    assert.equal(manual().offsetWithinRow, -20, 'manual scrolling persists the exact offset');
    t.mock.timers.tick(250);
    assert.equal(manual().offsetWithinRow, -20, 'a previous live checkpoint cannot overwrite the manual position');
    assert.equal(keyReads, coldKeyReads, 'updating existing chats never scans other storage keys');
    assert.equal(values.size, 101);
    assert.equal(values.get('other-setting'), 'keep');
  } finally {
    if (savedStorage) Object.defineProperty(globalThis, 'localStorage', savedStorage);
    else delete globalThis.localStorage;
    if (savedWindow) Object.defineProperty(globalThis, 'window', savedWindow);
    else delete globalThis.window;
  }
});
after(async () => { await rm(built.dir, { recursive: true, force: true }); });

function connect(engine, options = {}) {
  const host = new mod.host.HohHost({ engine, throttleMs: 0, ...options });
  const server = new mod.wire.WireServer(host.handlers());
  const client = new WireClient(mod.socket.HohWebSocket, server);
  return { host, server, client };
}
const lastSnapshot = stream => stream.values.filter(value => value.kind === 'snapshot').at(-1);
const itemsOf = snapshot => snapshot.projection.turnItems;
const finishTitleTurn = async (engine, threadId, answer) => {
  await tick(5); // Let the fake engine deliver its accepted user message first.
  if (answer) engine.emitEvent(threadId, 'assistant/message', {
    turn: 1, step: 1, message: { id: 'title-answer-' + engine.counter, content: [{ type: 'text', text: answer }] },
  });
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await tick(0);
};
const titleExcerpts = prompt => JSON.parse(prompt.split('\n').at(-1));

test('the palette restarts only a known chat and surfaces a busy provider', async t => {
  const engine = new FakeEngine();
  engine.seed('restart-target', 'Restart target', []);
  engine.seed('restart-sibling', 'Sibling', []);
  const request = engine.request.bind(engine);
  const calls = [];
  engine.request = async (method, params) => {
    if (method !== 'hoh/executor/session/restart') return request(method, params);
    calls.push(params);
    if (params.sessionId === 'restart-sibling') throw new Error('Wait for the current agent turn.');
    return { restarted: true };
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  await host.home.restartAgentSession('restart-target');
  await assert.rejects(host.home.restartAgentSession('restart-sibling'), /Wait for the current agent turn/);
  await assert.rejects(host.home.restartAgentSession('missing'), /no longer available/);
  assert.deepEqual(calls, [{ sessionId: 'restart-target' }, { sessionId: 'restart-sibling' }]);
  assert.equal(engine.requests.some(entry => ['session/cancel', 'session/resume', 'session/prompt'].includes(entry.method)), false);
});

test('Codex feedback uses the current native chat binding and never starts a turn', async t => {
  const engine = new FakeEngine();
  const seed = (id, executor, nativeSessionId) => Object.assign(
    engine.seed(id, id, [['plugin:external-harness/session', { harness: executor, nativeSessionId }]]),
    { executor, model: executor === 'codex' ? 'gpt-stub' : 'claude-sonnet', runtimeMode: 'confirm' },
  );
  seed('feedback-target', 'codex', 'superseded-native');
  engine.persist('feedback-target', 'plugin:external-harness/session', { harness: 'codex', nativeSessionId: 'target-native' });
  seed('feedback-sibling', 'codex', 'sibling-native');
  seed('feedback-unbound', 'codex', null);
  seed('feedback-claude', 'claude', 'claude-native');

  const request = engine.request.bind(engine);
  const calls = [];
  engine.request = async (method, params) => {
    if (method !== 'hoh/executor/feedback/upload') return request(method, params);
    calls.push(params);
    if (params.sessionId === 'feedback-sibling') throw new Error('Feedback was declined.');
    return { feedbackId: 'fake-openai-feedback' };
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  await client.call('orchestration.getThreadProjection', { threadId: 'feedback-target' });
  await client.call('orchestration.getThreadProjection', { threadId: 'feedback-sibling' });
  engine.requests.length = 0;
  assert.deepEqual(await client.call('provider.uploadFeedback', {
    threadId: 'feedback-target', reason: '  Slow refresh  ', nativeSessionId: 'sibling-native',
  }), { feedbackId: 'fake-openai-feedback' });
  for (const id of ['feedback-sibling', 'feedback-unbound', 'feedback-claude', 'missing']) {
    await assert.rejects(client.call('provider.uploadFeedback', { threadId: id }), /ProviderUploadFeedbackError/);
  }
  assert.deepEqual(calls, [
    { sessionId: 'feedback-target', nativeSessionId: 'target-native', reason: 'Slow refresh' },
    { sessionId: 'feedback-sibling', nativeSessionId: 'sibling-native' },
  ]);
  assert.equal(engine.requests.some(entry => ['session/create', 'session/resume', 'session/prompt'].includes(entry.method)), false);
});

test('engine subscription failure rolls back listeners and recovers the first streams in the same window', async () => {
  const engine = new FakeEngine();
  const subscribeStatus = engine.subscribeStatus.bind(engine);
  let statusAttempts = 0;
  engine.subscribeStatus = async listener => {
    statusAttempts++;
    if (statusAttempts === 1) throw new Error('temporary status subscription failure');
    return subscribeStatus(listener);
  };
  const { host, client } = connect(engine);
  try {
    const recovered = [
      await client.stream('subscribeServerConfig', {}),
      await client.stream('subscribeServerLifecycle', {}),
      await client.stream('orchestration.subscribeShell', {}),
    ];
    await recovered[0].until(value => value.type === 'snapshot');
    await recovered[1].until(value => value.type === 'welcome');
    await recovered[2].until(value => value.kind === 'snapshot');
    assert.equal(statusAttempts, 2);
    assert.equal(engine.listeners.size, 1);
    assert.equal(engine.questionListeners.size, 1);
    assert.equal(engine.statusListeners.size, 1);
  } finally {
    host.stop();
    client.close();
  }
});

test('closing the host while an engine subscription is pending unregisters its late result', async () => {
  const engine = new FakeEngine();
  let release;
  let unsubscribeCalls = 0;
  const gate = new Promise(resolve => { release = resolve; });
  engine.subscribe = async listener => {
    await gate;
    engine.listeners.add(listener);
    return () => { unsubscribeCalls++; engine.listeners.delete(listener); };
  };
  const host = new mod.host.HohHost({ engine });
  const starting = host.start();
  await tick(0);
  host.stop();
  release();
  await assert.rejects(starting, /stopped/);
  assert.equal(unsubscribeCalls, 1);
  assert.equal(engine.listeners.size, 0);
  assert.equal(engine.questionListeners.size, 0);
  assert.equal(engine.statusListeners.size, 0);
});

test('a permanent engine subscription failure ends streams without an automatic retry loop', async () => {
  const engine = new FakeEngine();
  let statusAttempts = 0;
  engine.subscribeStatus = async () => { statusAttempts++; throw new Error('permanent status subscription failure'); };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeShell', {});
    await tick(10);
    assert.equal(stream.exit?._tag, 'Failure');
    assert.equal(statusAttempts, 2);
    assert.equal(engine.listeners.size, 0);
    assert.equal(engine.questionListeners.size, 0);
    assert.equal(engine.statusListeners.size, 0);
  } finally {
    host.stop();
    client.close();
  }
});

test('a terminal engine failure settles the old run and disables stale running state', async () => {
  const engine = new FakeEngine();
  const threadId = 'terminal-engine-failure';
  Object.assign(engine.seed(threadId, 'Active chat', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'live-message', threadId, messageId: 'live-message', text: 'Still working', attachments: [],
    });
    await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');
    engine.setStatus('failed');
    const stopped = await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
    assert.equal(stopped.projection.runs[0].status, 'interrupted');
    assert.equal(host.home.entries().find(entry => entry.id === threadId)?.state, 'waiting');
    assert.equal(host.home.entries().find(entry => entry.id === threadId)?.interrupted, true);
  } finally {
    host.stop();
    client.close();
  }
});

test('session inventory retries after a list failure on startup and again for a new engine generation', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let listFailures = 1;
  let listCalls = 0;
  engine.request = async (method, params) => {
    if (method === 'session/list' && !params.sessionId) {
      listCalls++;
      if (listFailures > 0) { listFailures--; throw new Error('temporary inventory failure'); }
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 1, loadRetryMs: 5 });
  try {
    const lifecycle = await client.stream('subscribeServerLifecycle', {});
    const complete = await lifecycle.until(value => value.type === 'welcome' && value.payload.bootstrapStatus === 'complete');
    assert.equal(complete.payload.bootstrapStatus, 'complete', 'an authoritative empty list completes startup');
    assert.equal(listCalls, 2, 'the first failed list is retried once');

    listFailures = 1;
    const beforeReconnect = listCalls;
    engine.setStatus('restarting');
    engine.setStatus('ready');
    for (let attempt = 0; attempt < 20 && listCalls < beforeReconnect + 2; attempt++) await tick(5);
    assert.equal(listCalls, beforeReconnect + 2, 'a new ready generation gets its own bounded retry');
  } finally {
    host.stop();
    client.close();
  }
});

test('terminal session inventory failure is exposed in server config', async () => {
  const engine = new FakeEngine();
  let listCalls = 0;
  engine.request = async (method, params) => {
    if (method === 'session/list' && !params.sessionId) { listCalls++; throw new Error('fixture inventory failure'); }
    return requestEngine(method, params);
  };
  const requestEngine = FakeEngine.prototype.request.bind(engine);
  const { host, client } = connect(engine, { loadRetries: 1, loadRetryMs: 1 });
  try {
    await client.stream('subscribeServerLifecycle', {});
    let config;
    for (let attempt = 0; attempt < 20; attempt++) {
      config = await client.call('server.getConfig', {});
      if (config.sessionListFailure) break;
      await tick(2);
    }
    assert.match(config.sessionListFailure, /could not confirm the chat list/i);
    assert.equal(listCalls, 2);
  } finally {
    host.stop();
    client.close();
  }
});

test('session recovery sends only the selected opaque version and refreshes the new chat', async () => {
  const engine = new FakeEngine();
  engine.seed('healthy-neighbor', 'Neighbor', []);
  const request = engine.request.bind(engine);
  const restoreCalls = [];
  engine.request = async (method, params) => {
    if (method === 'session/recovery/restore') {
      assert.deepEqual(params, { sessionId: 'duplicate', version: 'sha256:' + 'a'.repeat(64) });
      restoreCalls.push({ method, params });
      engine.seed('recovered-copy', 'Recovered chat', []);
      return { sessionId: 'recovered-copy' };
    }
    return request(method, params);
  };
  const { host } = connect(engine);
  try {
    await host.start();
    const restored = await host.restoreSessionCopy('duplicate', 'sha256:' + 'a'.repeat(64));
    assert.equal(restored, 'recovered-copy');
    assert.ok(host.threads.has('recovered-copy'));
    assert.ok(host.threads.has('healthy-neighbor'));
    assert.deepEqual(restoreCalls, [{ method: 'session/recovery/restore', params: { sessionId: 'duplicate', version: 'sha256:' + 'a'.repeat(64) } }]);
  } finally {
    host.stop();
  }
});


test('the secretary uses an ordinary selected harness and returns a completed proposal for the current cabinet', async () => {
  const engine = new FakeEngine();
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const { host, client } = connect(engine, { storage });
  const threadId = 'hoh-secretary-12345678-1234-1234-1234-123456789abc';
  const input = { revision: 'current', instructions: 'Use the cabinet changes format.', context: { focus: 'Roadmap' } };
  const proposal = JSON.stringify({ revision: input.revision, reply: 'Доска готова.', changes: [] });
  try {
    host.secretaryChat.bind(threadId, input);
    assert.equal(await host.secretaryChat.hasThread(threadId), false);
    assert.equal(engine.requests.some(request => request.method === 'session/prompt'), false);

    const launched = await client.call('orchestration.launchThread', {
      commandId: 'launch-secretary', threadId, projectId: 'hoh-project', title: 'Draft title',
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' },
      runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
      initialMessage: { messageId: 'secretary-user', text: 'Обнови роадмап.', attachments: [] },
    });
    assert.equal(launched.projection.thread.title, 'Секретарь');
    assert.equal(launched.projection.thread.modelSelection.instanceId, 'codex');
    assert.equal(launched.projection.messages[0].text, 'Обнови роадмап.');
    assert.equal(await host.secretaryChat.hasThread(threadId), true);
    const sent = engine.requests.find(request => request.method === 'session/prompt').params;
    assert.ok(!('memoryScope' in sent));
    assert.match(sent.contentBlocks[0].text, /"context":\{"focus":"Roadmap"\}/);
    assert.match(sent.contentBlocks[0].text, /User message:\nОбнови роадмап\.$/);

    await tick(5); // Replay must later read the real prompt and its context from the fake journal.
    engine.emitEvent(threadId, 'assistant/message', { turn: 1, step: 1, message: {
      id: 'secretary-assistant', content: [{ type: 'text', text: ['Готово.', '', '```cabinet-changes', proposal, '```'].join('\n') }],
    } });
    assert.equal(await host.secretaryChat.getProposal(threadId), null);
    engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    assert.equal(await host.secretaryChat.getProposal(threadId), proposal);
    assert.equal(await host.secretaryChat.getProposal('unrelated-chat'), null);

    host.secretaryChat.bind(threadId, { ...input, revision: 'newer' });
    assert.equal(await host.secretaryChat.getProposal(threadId), null);
    engine.store.get(threadId).title = 'Engine-generated title';
  } finally {
    host.stop();
    client.close();
  }

  const restarted = connect(new FakeEngine({ store: engine.store }), { storage });
  try {
    assert.equal(await restarted.host.secretaryChat.hasThread(threadId), true);
    const history = await restarted.client.call('orchestration.getThreadProjection', { threadId });
    assert.equal(history.thread.title, 'Секретарь');
    assert.equal(history.messages[0].text, 'Обнови роадмап.');
    assert.equal(await restarted.host.secretaryChat.getProposal(threadId), null, 'workspace context is window-local');
  } finally {
    restarted.host.stop();
    restarted.client.close();
  }
});

test('editing sends the replacement and retained attachment to a separate branch with the earlier history', async () => {
  const engine = new FakeEngine();
  const user = (id, text, attachments = []) => ['user/message', {
    id, source: { kind: 'user' }, content: [...attachments, { type: 'text', text }],
  }];
  const assistant = (id, text) => ['assistant/message', { message: { id, content: [{ type: 'text', text }] } }];
  const end = turn => ['turn/end', { turn, reason: { kind: 'completed' } }];
  const picture = { type: 'image', attachment: { sha256: 'test' } };
  const source = engine.seed('original-edit', 'Original chat', [
    ['turn/start', { turn: 1 }], user('first', 'First prompt'), assistant('first-a', 'First answer'), end(1),
    ['plugin:hoh-window/chat-title', { kind: 'automatic', title: 'Legacy title' }],
    ['plugin:hoh-window/chat-title', { sessionId: 'original-edit', kind: 'manual', title: 'Original chat' }],
    ['turn/start', { turn: 2 }], user('second', 'Old prompt', [picture]), assistant('second-a', 'Old answer'), end(2),
    ['turn/start', { turn: 3 }], user('third', 'Later prompt'), end(3),
  ]);
  source.model = 'claude-sonnet';
  const { host, client } = connect(engine);
  try {
    const original = await client.stream('orchestration.subscribeThread', { threadId: 'original-edit' });
    await original.until(value => value.kind === 'snapshot' && value.projection.messages.some(message => message.id === 'msg-third'));
    assert(host.canEditUserMessage('original-edit', 'msg-second'));
    const branchId = await host.editUserMessage('original-edit', 'msg-second', 'Changed prompt');
    assert.notEqual(branchId, 'original-edit');
    const branch = await client.stream('orchestration.subscribeThread', { threadId: branchId });
    await branch.until(value => value.kind === 'snapshot' && value.projection.messages.some(message => message.text === 'Changed prompt'));
    assert.equal(lastSnapshot(branch).projection.thread.title, 'Original chat (edited)');
    assert.deepEqual(lastSnapshot(branch).projection.messages.map(message => message.text), ['First prompt', 'First answer', 'Changed prompt']);
    assert.deepEqual(lastSnapshot(original).projection.messages.map(message => message.text), ['First prompt', 'First answer', 'Old prompt', 'Old answer', 'Later prompt']);
    const prompt = engine.requests.find(entry => entry.method === 'session/prompt' && entry.params.sessionId === branchId);
    assert.deepEqual(prompt.params.contentBlocks, [picture, { type: 'text', text: 'Changed prompt' }]);
  } finally {
    host.stop();
    client.close();
  }
});

test('retry after an accepted edit prompt loses its reply opens the same saved branch without a second prompt', async () => {
  const engine = new FakeEngine();
  const sourceSession = engine.seed('edit-retry-source', 'Original chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'edit-retry-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Original prompt' }] }],
    ['assistant/message', { message: { id: 'edit-retry-answer', content: [{ type: 'text', text: 'Answer' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  sourceSession.model = 'claude-sonnet';
  const request = engine.request.bind(engine);
  let loseReply = true;
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/prompt' && loseReply) {
      loseReply = false;
      throw { code: 'connecting', message: 'lost reply after acceptance' };
    }
    return result;
  };
  const storage = new Map();
  const { host, client } = connect(engine, {
    storage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key) },
  });
  try {
    const source = await client.stream('orchestration.subscribeThread', { threadId: 'edit-retry-source' });
    await source.until(value => value.kind === 'snapshot' && value.projection.messages.some(message => message.id === 'msg-edit-retry-user'));
    await assert.rejects(host.editUserMessage('edit-retry-source', 'msg-edit-retry-user', 'Replacement prompt'), /Retry to open that same chat/);
    const firstBranchId = engine.requests.find(entry => entry.method === 'session/fork-for-edit').params.targetSessionId;
    const persistedBeforeRetry = JSON.parse(storage.get(mod.host.STORAGE_KEY));
    assert.equal(persistedBeforeRetry.editOperations && Object.values(persistedBeforeRetry.editOperations)[0], firstBranchId);
    const retryBranchId = await host.editUserMessage('edit-retry-source', 'msg-edit-retry-user', 'Replacement prompt');
    assert.equal(retryBranchId, firstBranchId);
    const branch = await client.stream('orchestration.subscribeThread', { threadId: retryBranchId });
    await branch.until(value => value.kind === 'snapshot' && value.projection.messages.some(message => message.text === 'Replacement prompt'));
    assert.equal(engine.requests.filter(entry => entry.method === 'session/fork-for-edit').length, 1);
    assert.equal(engine.requests.filter(entry => entry.method === 'session/prompt' && entry.params.sessionId === firstBranchId).length, 1);
    const reopened = connect(new FakeEngine({ store: engine.store }), { storage: {
      getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key),
    } });
    try {
      assert.equal(await reopened.host.editUserMessage('edit-retry-source', 'msg-edit-retry-user', 'Replacement prompt'), firstBranchId);
    } finally {
      reopened.host.stop();
      reopened.client.close();
    }
  } finally {
    host.stop();
    client.close();
  }
});

test('uncertain send retry uses the original message ID and never delivers the same request twice', async () => {
  for (const [acceptedBeforeFailure, freshContext] of [[false, false], [true, false], [false, true], [true, true]]) {
    const engine = new FakeEngine();
    engine.discovery.supportsFreshContext = true;
    const request = engine.request.bind(engine);
    let fail = true;
    engine.request = async (method, params) => {
      if (method === 'session/prompt' && fail) {
        fail = false;
        if (acceptedBeforeFailure) await request(method, params);
        else engine.requests.push({ method, params });
        throw { code: 'request-timeout' };
      }
      return request(method, params);
    };
    const storage = new Map();
    const { host, client } = connect(engine, {
      storage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) },
    });
    try {
      await client.call('orchestration.dispatchCommand', {
        type: 'thread.create', commandId: 'retry-create', threadId: 'retry-conversation', projectId: 'hoh-project', title: 'Retry',
        modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
      });
      if (freshContext) engine.emitEvent('retry-conversation', 'user/message', {
        id: 'old-message', source: { kind: 'user' }, content: [{ type: 'text', text: 'Previous transcript' }],
      });
      const result = await client.request('orchestration.dispatchCommand', {
        type: 'message.dispatch', commandId: 'retry-command', threadId: 'retry-conversation', messageId: 'exact-request',
        text: 'Keep my exact request', attachments: [], runtimeMode: 'approval-required',
        ...(freshContext ? { freshContext: true } : {}),
      });
      if (result._tag === 'Failure') {
        const [attempt] = host.home.pendingSendAttempts('retry-conversation');
        await host.home.retrySend('retry-conversation', attempt?.messageId ?? 'exact-request');
      }
      const prompts = engine.requests.filter(entry => entry.method === 'session/prompt');
      assert.ok(prompts.length >= 1 && prompts.length <= 2);
      if (!acceptedBeforeFailure) assert.equal(prompts.length, 2);
      for (const prompt of prompts) {
        assert.equal(prompt.params.messageId, 'exact-request');
        assert.deepEqual(prompt.params.contentBlocks, prompts[0].params.contentBlocks);
        assert.equal(prompt.params.freshContext, freshContext || undefined);
      }
      await tick(25);
      assert.equal(engine.store.get('retry-conversation').events.filter(event => event.type === 'user/message' && event.data.id === 'exact-request').length, 1);
      assert.deepEqual(host.home.pendingSendAttempts('retry-conversation'), []);
      if (freshContext) {
        const replay = connect(new FakeEngine({ store: engine.store, discovery: engine.discovery }));
        try {
          const projection = await replay.client.call('orchestration.getThreadProjection', { threadId: 'retry-conversation' });
          const userItems = projection.turnItems.filter(item => item.type === 'user_message');
          assert.deepEqual(userItems.map(item => [item.text, item.freshContext]), [
            ['Previous transcript', undefined], ['Keep my exact request', true],
          ]);
          assert.deepEqual(projection.runs.map(run => run.freshContext), [undefined, true]);
        } finally { replay.host.stop(); replay.client.close(); }
      }
    } finally { host.stop(); client.close(); }
  }
});

test('Fresh context requires the exact chat executor to advertise the engine capability', async () => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportsFreshContext = true;
  engine.seed('old-claude-engine', 'Claude chat', []);
  Object.assign(engine.seed('pi-no-fresh', 'Pi chat', []), { executor: 'pi', runtimeMode: 'full', model: 'default' });
  const { host, client } = connect(engine);
  try {
    const config = await client.call('server.getConfig', {});
    assert.equal(config.environment.capabilities.freshContext, true);
    assert.equal(config.providers.find(provider => provider.instanceId === 'codex').supportsFreshContext, true);
    assert.equal(config.providers.find(provider => provider.instanceId === 'claudeAgent').supportsFreshContext, false);
    for (const threadId of ['old-claude-engine', 'pi-no-fresh']) {
      const sent = await client.request('orchestration.dispatchCommand', {
        type: 'message.dispatch', commandId: 'fresh-unsupported-' + threadId, threadId,
        messageId: 'fresh-' + threadId, text: 'This must stay unsent', attachments: [], freshContext: true,
      });
      assert.equal(sent._tag, 'Failure');
      assert.ok(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === threadId));
    }
  } finally { host.stop(); client.close(); }
});

test('a Pi model replacement retries only the saved request with the newly selected model', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'pi', model: 'missing/model' } } });
  const threadId = 'pi-model-retry';
  Object.assign(engine.seed(threadId, 'Pi chat', []), { executor: 'pi', model: 'missing/model', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  let first = true;
  engine.request = async (method, params) => {
    if (method === 'session/prompt' && first) {
      first = false;
      engine.requests.push({ method, params });
      throw { code: 'request-timeout', message: 'provider outcome is unknown' };
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const sent = await client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'send-saved-pi-message', threadId,
      messageId: 'saved-pi-message', text: 'Keep this exact request', attachments: [],
    });
    assert.equal(sent._tag, 'Failure');
    assert.equal(engine.requests.filter(item => item.method === 'session/prompt').length, 1,
      'the failed provider request is not retried automatically');
    const [attempt] = host.home.pendingSendAttempts(threadId);
    assert.equal(attempt.text, 'Keep this exact request');
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.model-selection.set', commandId: 'choose-pi-replacement', threadId,
      modelSelection: { instanceId: 'pi', model: 'available/model' },
    });
    await host.home.retrySend(threadId, attempt.messageId);

    const prompts = engine.requests.filter(item => item.method === 'session/prompt');
    assert.equal(prompts.length, 2);
    assert.equal(prompts[1].params.messageId, 'saved-pi-message');
    assert.deepEqual(prompts[1].params.contentBlocks, prompts[0].params.contentBlocks);
    assert.equal(prompts[1].params.contentBlocks[0].text, 'Keep this exact request');
    assert.equal(prompts[1].params.executorModel, 'available/model');
    assert.deepEqual(host.home.pendingSendAttempts(threadId), []);
  } finally { host.stop(); client.close(); }
});

test('a chat held by another engine preserves the reason and the exact message across a window restart', async () => {
  const engine = new FakeEngine();
  const threadId = 'chat-with-a-writer';
  const messageId = 'saved-follow-up';
  const text = 'Keep this exact follow-up';
  const code = 'session-write-lease-unavailable';
  const store = new Map();
  const storage = { getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) };
  const request = engine.request.bind(engine);
  let locked = true;
  const prompts = [];
  engine.request = async (method, params) => {
    if (method === 'session/prompt') {
      prompts.push(params);
      if (locked) throw { code, message: 'private engine detail /secret' };
    }
    return request(method, params);
  };

  let { host, client } = connect(engine, { storage });
  try {
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.create', commandId: 'lease-create', threadId, projectId: 'hoh-project', title: 'Existing chat',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    });
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(frame => frame.kind === 'snapshot');
    const dispatch = await client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'lease-send', threadId, messageId, text, attachments: [], runtimeMode: 'approval-required',
    });
    assert.equal(dispatch._tag, 'Failure');
    const projection = await client.call('orchestration.getThreadProjection', { threadId });
    const failure = projection.turnItems.find(item => item.failure?.code === code);
    assert.equal(failure?.title, 'Message not sent');
    assert.match(failure.failure.message, /another Atelier process/i);
    assert.ok(!failure.failure.message.includes('/secret'));
    assert.equal(host.home.pendingSendAttempts(threadId)[0]?.failureCode, code);
  } finally { client.close(); host.stop(); }

  ({ host, client } = connect(engine, { storage }));
  try {
    assert.deepEqual(host.home.pendingSendAttempts(threadId), [{ messageId, text, canRetry: true, pending: false, failureCode: code }]);
    assert.equal(prompts.length, 1, 'reopening must not submit the command');
    await assert.rejects(host.home.retrySend(threadId, messageId), error => error.code === code);
    assert.equal(host.home.pendingSendAttempts(threadId)[0]?.failureCode, code);
    const admissions = () => engine.store.get(threadId).events.filter(event => event.type === 'user/message' && event.data.id === messageId);
    assert.equal(admissions().length, 0);
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    locked = false;
    await host.home.retrySend(threadId, messageId);
    assert.equal(prompts.length, 3);
    for (const prompt of prompts) {
      assert.equal(prompt.messageId, messageId);
      assert.deepEqual(prompt.contentBlocks, [{ type: 'text', text }]);
    }
    await stream.until(frame => frame.kind === 'snapshot' && frame.projection.turnItems.some(item => item.type === 'user_message' && item.text === text));
    assert.equal(admissions().length, 1);
    assert.deepEqual(host.home.pendingSendAttempts(threadId), []);
  } finally { client.close(); host.stop(); }
});

test('Kimi keeps a failed text send for an explicit restart-safe retry with the same durable ID', async () => {
  const engine = new FakeEngine({
    access: { mode: 'full', selected: { executor: 'kimi', model: 'kimi-code/pro' } },
    kimiDiscovery: { executor: 'kimi', installed: true, version: '2.7.2', versionStatus: 'supported', auth: 'authenticated',
      models: [{ id: 'kimi-code/pro', displayName: 'Kimi Pro', isDefault: true }], detail: null },
  });
  const storage = new Map();
  const storageApi = { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) };
  let first = true;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/prompt' && first) {
      first = false;
      engine.requests.push({ method, params: structuredClone(params) });
      throw { code: 'request-timeout', message: 'synthetic local disconnect' };
    }
    return request(method, params);
  };

  let { host, client } = connect(engine, { storage: storageApi });
  try {
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.create', commandId: 'kimi-retry-create', threadId: 'kimi-retry-thread',
      projectId: 'hoh-project', title: 'Kimi retry',
      modelSelection: { instanceId: 'kimi', model: 'kimi-code/pro' }, runtimeMode: 'full-access',
    });
    await client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'kimi-retry-send', threadId: 'kimi-retry-thread',
      messageId: 'kimi-stable-message', text: 'Keep this draft after restart', attachments: [], runtimeMode: 'full-access',
    });
    assert.equal(host.home.pendingSendAttempts('kimi-retry-thread')[0]?.messageId, 'kimi-stable-message');
    assert.equal(engine.requests.find(entry => entry.method === 'session/prompt').params.messageId, 'kimi-stable-message');
    assert.equal(engine.store.get('kimi-retry-thread').events.some(event => event.type === 'user/message'), false,
      'the failed first request was not admitted by the fake engine');
  } finally { client.close(); host.stop(); }

  ({ host, client } = connect(engine, { storage: storageApi }));
  try {
    const [attempt] = host.home.pendingSendAttempts('kimi-retry-thread');
    assert.equal(attempt.text, 'Keep this draft after restart');
    assert.equal(attempt.canRetry, true);
    await host.home.retrySend('kimi-retry-thread', attempt.messageId);
    const retries = engine.requests.filter(entry => entry.method === 'session/prompt');
    assert.equal(retries.length, 2);
    assert.equal(retries[1].params.messageId, 'kimi-stable-message');
    assert.equal(retries[1].params.executorModel, 'kimi-code/pro');
    assert.equal(retries[1].params.kimiStopGeneration.generation, 0);
    await tick(25);
    assert.equal(engine.store.get('kimi-retry-thread').events.filter(event =>
      event.type === 'user/message' && event.data.id === 'kimi-stable-message').length, 1);
    assert.deepEqual(host.home.pendingSendAttempts('kimi-retry-thread'), []);
  } finally { client.close(); host.stop(); }
});

test('retry after reopening never sends the text of a missing picture attachment alone', async () => {
  const engine = new FakeEngine();
  const storage = new Map([['hoh-host.send-attempts.v1', JSON.stringify([{
    threadId: 'image-conversation', messageId: 'image-request', text: 'Describe this picture', executor: 'claude', hasAttachments: true,
  }])]]);
  const { host, client } = connect(engine, {
    storage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) },
  });
  try {
    assert.equal(host.home.pendingSendAttempts('image-conversation')[0].canRetry, false);
    await assert.rejects(host.home.retrySend('image-conversation', 'image-request'), /pictures are unavailable/i);
    assert.equal(engine.requests.filter(entry => entry.method === 'session/prompt').length, 0);
  } finally { host.stop(); client.close(); }
});

test('a lost fork acknowledgement opens the exact saved edit without a second branch or submission', async () => {
  const engine = new FakeEngine();
  const threadId = 'edit-missing-fork-receipt';
  const source = engine.seed(threadId, 'Original chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'to-edit', source: { kind: 'user' }, content: [{ type: 'text', text: 'Original request' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  source.model = 'claude-sonnet';
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/fork-for-edit') throw { code: 'request-timeout', message: 'lost fork receipt' };
    return result;
  };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(frame => frame.kind === 'snapshot' && frame.projection.messages.some(message => message.id === 'msg-to-edit'));
    const id = await host.editUserMessage(threadId, 'msg-to-edit', 'Replacement');
    assert.equal(id, await host.editUserMessage(threadId, 'msg-to-edit', 'Replacement'));
    assert.equal(engine.requests.filter(request => request.method === 'session/fork-for-edit').length, 1);
    assert.equal(engine.requests.filter(request => request.method === 'session/prompt').length, 0);
    assert(engine.requests.some(request => request.method === 'session/list' && request.params.sessionId === id));
    assert(engine.store.has(id));
  } finally {
    host.stop();
    client.close();
  }
});

test('changed-folder refusal is explained without exposing an engine error', () => {
  const failure = mod.errors.providerFailure({ code: 'folder-changed', message: 'internal error -32603' }, 'transport_error', 'Failed');
  assert.match(failure.message, /folder for this chat has changed/i);
  assert.match(failure.message, /rebind/i);
  assert.doesNotMatch(failure.message, /-32603/);
});

test('engine startup, reconnect, and lost confirmation have distinct safe window wording', () => {
  assert.equal(mod.errors.englishError({ code: 'connecting', message: 'secret' }), 'Atelier is connecting to the assistant.');
  assert.equal(mod.errors.englishError({ code: 'reconnecting', message: 'secret' }),
    'Atelier is reconnecting to the assistant. Your request was not repeated.');
  assert.match(mod.errors.englishError({ code: 'connection-interrupted', message: 'secret' }), /not repeated.*check the chat history/i);
  for (const code of ['reconnecting', 'connection-interrupted']) {
    const failure = mod.errors.providerFailure({ code, message: 'secret' }, 'transport_error', 'Failed');
    assert.equal(failure.code, code);
    assert.doesNotMatch(failure.message, /secret/);
  }
});

test('a busy chat cannot be deleted and the reason reaches the window', () => {
  assert.equal(mod.errors.englishError({ code: 'chat-delete-busy', message: 'secret engine details' }),
    'Chat is running or waiting for a response. Stop it before deleting.');
});

test('handshake: config snapshot, probe, settings, ping; Claude and Codex are offered', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const config = await client.stream('subscribeServerConfig', { environmentThemes: true, workspaceSnapshotsOnDemand: true });
  const first = await config.until(value => value.type === 'snapshot'
    && value.config.providers[0].status === 'ready'
    && value.config.settings.defaultRuntimeMode === 'full-access'
    && value.config.providers[0].models.some(model => model.slug === 'claude-sonnet')
    && value.config.providers[1].models.some(model => model.slug === 'gpt-6-sol'));
  assert.equal(first.version, 1);
  assert.equal(first.config.environment.environmentId, 'hoh-local');
  assert.equal(first.config.environment.orchestrationProtocolVersion, 2);
  assert.deepEqual(first.config.providers.map(provider => provider.instanceId), ['claudeAgent', 'codex', 'pi', 'kimi']);
  assert.deepEqual(first.config.providers[0].models.map(model => model.slug), ['claude-sonnet', 'claude-opus']);
  assert.equal(first.config.providers[0].status, 'ready');
  assert.deepEqual(first.config.providers[0].supportedRuntimeModes, ['approval-required', 'auto-accept-edits', 'auto', 'full-access']);
  assert.deepEqual(first.config.providers[1].models.map(model => model.slug), ['gpt-6-sol']);
  assert.deepEqual(first.config.providers[1].supportedRuntimeModes, ['approval-required', 'auto-accept-edits', 'auto', 'full-access']);
  assert.deepEqual(first.config.settings.defaultModelSelection, { instanceId: 'claudeAgent', model: 'claude-sonnet' });
  assert.equal(first.config.settings.defaultRuntimeMode, 'full-access');
  assert.deepEqual(Object.keys(first.config.environment.capabilities).sort(), [
    'commandOutputStreaming', 'connectionProbe', 'fileAttachments', 'inlineMessageContext', 'projectOrganization', 'providerWorkspaceSnapshotsOnDemand',
    'repositoryIdentity', 'sideChats', 'threadActiveReorder', 'threadForceStop', 'threadPinReorder', 'threadPinning',
    'threadSettlement', 'threadSnooze', 'threadVisitedTracking', 'usageModelAliases', 'usagePriceOverrides',
  ]);
  assert.equal(first.config.environment.capabilities.commandOutputStreaming, true);
  assert.deepEqual(await client.call('server.probe', {}), {});
  assert.deepEqual(await client.request('server.reportClientActivity', {}), { _tag: 'Success', value: null });
  assert.equal((await client.call('server.getConfig', {})).environment.label, 'Atelier');
  assert.equal((await client.call('server.getSettings', {})).defaultRuntimeMode, 'full-access');
  client.send({ _tag: 'Ping' });
  await tick(5);
  assert(client.frames.some(frame => frame._tag === 'Pong'));
});

test('a clean profile defaults to its ready Codex agent and can launch the first chat', async () => {
  const unavailableClaude = { executor: 'claude', installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [], detail: 'Claude CLI is unavailable.' };
  const engine = new FakeEngine({ discovery: unavailableClaude });
  const { host, client } = connect(engine);
  try {
    await client.call('server.getConfig', {});
    await tick(10);
    const config = await client.call('server.getConfig', {});
    assert.deepEqual(config.settings.defaultModelSelection, { instanceId: 'codex', model: 'gpt-6-sol' });
    assert.equal(config.providers.find(provider => provider.instanceId === 'claudeAgent').availability, 'unavailable');
    assert.equal(config.providers.find(provider => provider.instanceId === 'codex').availability, 'available');
    const launched = await client.call('orchestration.launchThread', {
      commandId: 'first-codex-chat', threadId: 'first-codex-chat', projectId: 'hoh-project',
      runtimeMode: 'approval-required',
      initialMessage: { messageId: 'first-prompt', text: 'Start with Codex', attachments: [] },
    });
    assert.equal(launched.projection.thread.modelSelection.instanceId, 'codex');
    assert.equal(engine.requests.find(request => request.method === 'session/prompt')?.params.sessionId, 'first-codex-chat');
  } finally {
    host.stop();
    client.close();
  }
});

test('a saved explicit provider choice is not replaced by the clean-profile fallback', async () => {
  const unavailableClaude = { executor: 'claude', installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [], detail: 'Claude CLI is unavailable.' };
  const saved = new Map([['hoh-host.projects.v1', JSON.stringify({ version: 2, providerSelectionExplicit: true })]]);
  const { host, client } = connect(new FakeEngine({ discovery: unavailableClaude }), {
    storage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) },
  });
  try {
    await client.call('server.getConfig', {});
    await tick(10);
    const config = await client.call('server.getConfig', {});
    assert.deepEqual(config.settings.defaultModelSelection, { instanceId: 'claudeAgent', model: 'default' });
  } finally {
    host.stop();
    client.close();
  }
});

test('without a ready agent, starting a chat is blocked before creating an engine session', async () => {
  const unavailable = { installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [], detail: 'CLI unavailable.' };
  const engine = new FakeEngine({ discovery: { ...unavailable, executor: 'claude' }, codexDiscovery: { ...unavailable, executor: 'codex' } });
  const { host, client } = connect(engine);
  try {
    const configChanges = await client.stream('subscribeServerConfig', {});
    await configChanges.until(value => value.config.providers.every(provider => provider.availability === 'unavailable'));
    await assert.rejects(() => client.call('orchestration.launchThread', {
      commandId: 'blocked-chat', threadId: 'blocked-chat', projectId: 'hoh-project',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
      initialMessage: { messageId: 'retained-prompt', text: 'Keep this draft', attachments: [] },
    }), /No ready agent is available.*Settings → Providers/);
    assert.equal(engine.requests.some(request => request.method === 'session/working-directory/get' && request.params.sessionId === 'blocked-chat'), false);
    assert.equal(engine.requests.some(request => request.method === 'session/prompt' && request.params.sessionId === 'blocked-chat'), false);
    assert.equal(engine.store.has('blocked-chat'), false);
  } finally {
    host.stop();
    client.close();
  }
});

test('methods HoH does not have: typed "not supported", defect without the typed error, hidden streams stay quiet', async () => {
  const { client } = connect(new FakeEngine());
  const terminal = await client.request('terminal.open', { threadId: 't', terminalId: 'x' });
  assert.equal(terminal._tag, 'Failure');
  assert.deepEqual(terminal.cause[0], { _tag: 'Fail', error: { _tag: 'EnvironmentAuthorizationError', message: 'Not available in HoH.', requiredScope: 'orchestration:operate' } });
  const issues = await client.request('issues.list', {});
  assert.equal(issues.cause[0]._tag, 'Die');
  const device = await client.stream('subscribeDeviceState', {});
  await tick(20);
  assert.equal(device.values.length, 0); assert.equal(device.exit, undefined);
});

test('HTTP before the socket: session is signed in, the descriptor names the same environment', async () => {
  const session = await mod.http.hohHttpResponse('GET', '/api/auth/session').json();
  assert.equal(session.authenticated, true);
  assert(session.scopes.includes('orchestration:operate'));
  assert(!session.scopes.includes('filesystem:write'));
  const writable = await mod.http.hohHttpResponse('GET', '/api/auth/session', { os: 'linux', arch: 'x64' }, { canSaveWorkspacePlan: true }).json();
  const gitSession = await mod.http.hohHttpResponse('GET', '/api/auth/session', { os: 'linux', arch: 'x64' }, { localGitWrite: true }).json();
  assert.ok(gitSession.scopes.includes('source-control:write'));
  assert.ok(!gitSession.scopes.includes('filesystem:write'));
  assert(writable.scopes.includes('filesystem:write'));
  const descriptor = await mod.http.hohHttpResponse('GET', '/.well-known/t3/environment').json();
  assert.equal(descriptor.environmentId, 'hoh-local');
  assert.equal(descriptor.orchestrationProtocolVersion, 2);
  assert.equal(mod.http.hohHttpResponse('GET', '/api/orchestration/shell').status, 503);
  const target = { fetch: async () => new Response('asset') };
  const restore = mod.http.installHohFetch(mod.socket.socketMatcher('hoh.local'), target);
  assert.equal((await (await target.fetch('http://hoh.local/api/auth/session')).json()).authenticated, true);
  assert.equal(await (await target.fetch('http://localhost/assets/app.js')).text(), 'asset');
  restore();
});

test('the HTTP descriptor and RPC config describe the same execution platform', async () => {
  const platform = { os: 'darwin', arch: 'arm64' };
  const target = { fetch: async () => new Response('asset') };
  const installed = mod.index.installHohHost({ engine: new FakeEngine(), platform, target });
  try {
    const descriptor = await (await target.fetch('http://hoh.local/.well-known/t3/environment')).json();
    const client = new WireClient(mod.socket.HohWebSocket, installed.server);
    const { environment } = await client.call('server.getConfig', {});
    assert.deepEqual(descriptor.platform, platform);
    assert.deepEqual(environment, descriptor);
  } finally {
    installed.uninstall();
  }
});

test('the list: chats of the engine, newest first, with the completion marker', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-old', 'Первый разговор', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Привет' }] }]]);
  engine.seed('chat-new', 'Второй', []);
  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', { requestCompletionMarker: true });
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(snapshot.snapshot.threads.map(thread => thread.id), ['chat-new', 'chat-old']);
  assert.equal(snapshot.snapshot.threads[1].title, 'Первый разговор');
  assert.equal(snapshot.snapshot.projects[0].id, 'hoh-project');
  assert.deepEqual(snapshot.snapshot.archivedThreads, []);
  await shell.until(value => value.kind === 'synchronized');
});

test('a built-in agent session remains in the inventory when it has no external binding', async () => {
  const engine = new FakeEngine();
  engine.seed('built-in', 'Built-in conversation', []);
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'built-in')
      return { session: { executor: null, runtimeMode: null, builtin: true } };
    return original(method, params);
  };
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert(snapshot.snapshot.threads.some(thread => thread.id === 'built-in'));
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'builtin-send', threadId: 'built-in', messageId: 'builtin-message', text: 'hello', attachments: [], runtimeMode: 'approval-required' });
  assert(engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === 'built-in'));
  assert(!engine.requests.some(entry => entry.method === 'hoh/executor/access/set' && entry.params.sessionId === 'built-in'));
  engine.emitEvent('built-in', 'session/title', { title: 'Session setup', source: { kind: 'provider' } });
  await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'built-in' && value.thread.title === 'Session setup');
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'built-in' })).thread.title, 'Session setup');
  host.stop();
});

test('an unbound session is not treated as a built-in agent', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } } });
  engine.seed('unbound', 'Unbound', []);
  const original = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'unbound'
    ? Promise.resolve({ session: { executor: null, runtimeMode: null } }) : original(method, params);
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === 'unbound'));
  assert.equal(snapshot.snapshot.threads.find(row => row.id === 'unbound').runtimeMode, 'unknown');
  const sent = await client.request('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'unbound-send', threadId: 'unbound', messageId: 'm', text: 'hello', attachments: [], runtimeMode: 'approval-required' });
  assert.equal(sent._tag, 'Failure');
  assert(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === 'unbound'));
  host.stop();
});

test('a running turn projects its captured mode rather than the next selected mode', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('mode-running', 'Running', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await original(method, params);
    if (method === 'hoh/executor/access/get' && params.sessionId === 'mode-running')
      return { ...result, session: { ...result.session, runningRuntimeMode: 'confirm', pending: true } };
    return result;
  };
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'mode-running' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus('mode-running', 'running');
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'approval-required');
  assert.equal(snapshot.projection.thread.runtimeMode, 'approval-required');
  host.stop();
});

test('a delayed running-mode read does not block forced stop', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('delayed-running', 'Running', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const original = engine.request.bind(engine);
  let delay = false, release;
  const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    const result = await original(method, params);
    if (delay && method === 'hoh/executor/access/get' && params.sessionId === 'delayed-running') {
      await gate;
      return { ...result, session: { ...result.session, runningRuntimeMode: 'confirm', pending: true } };
    }
    return result;
  };
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'delayed-running' });
  await stream.until(value => value.kind === 'snapshot');
  await tick(50);
  delay = true;
  engine.emitStatus('delayed-running', 'running');
  engine.emitEvent('delayed-running', 'turn/start', { turn: 1 });
  engine.emitEvent('delayed-running', 'user/message', { id: 'target', source: { kind: 'user' }, content: [{ type: 'text', text: 'Current prompt' }] });
  engine.askApproval('delayed-running', 'delay-approval', 'Allow command?');
  await tick(30);
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'delay-answer', threadId: 'delayed-running', requestId: 'delay-approval', decision: 'accept' });
  assert.deepEqual(engine.decisions, [{ approvalId: 'delay-approval', outcome: 'allowed-once' }]);
  await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'delay-stop', threadId: 'delayed-running' });
  assert.deepEqual(await client.call('orchestration.forceStopThread', { threadId: 'delayed-running', runId: 'run-msg-target' }), { outcome: 'released', sharedWithThreadIds: [] });
  assert.deepEqual(engine.requests.findLast(request => request.method === 'session/force-stop').params, { sessionId: 'delayed-running', messageId: 'target' });
  release();
  host.stop();
});

test('Claude acceptEdits launch is projected as auto-accept-edits', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('native-edits', 'Edits', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', runningRuntimeMode: 'acceptEdits' });
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'native-edits' });
  await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'auto-accept-edits');
  engine.emitEvent('native-edits', 'plugin:external-harness/launch', { runtimeMode: 'acceptEdits' });
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'auto-accept-edits');
  assert.equal(snapshot.projection.thread.runtimeMode, 'auto-accept-edits');
  host.stop();
});

test('the actual running interaction stays separate from the next selected interaction', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('interaction-running', 'Running', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'interaction-running' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent('interaction-running', 'plugin:external-harness/launch', { runtimeMode: 'full', interactionMode: 'default' });
  await client.call('orchestration.dispatchCommand', { type: 'thread.interaction-mode.set', commandId: 'choose-plan-next', threadId: 'interaction-running', interactionMode: 'plan' });
  let projected = (await client.call('orchestration.getThreadProjection', { threadId: 'interaction-running' })).thread;
  assert.equal(projected.runtimeMode, 'full-access');
  assert.equal(projected.interactionMode, 'default', 'the current Full turn must not become Plan');
  assert.equal(host.thread('interaction-running').interactionMode, 'plan', 'the next choice is retained');
  engine.emitEvent('interaction-running', 'plugin:external-harness/launch', { runtimeMode: 'plan', interactionMode: 'plan' });
  await client.call('orchestration.dispatchCommand', { type: 'thread.interaction-mode.set', commandId: 'choose-default-next', threadId: 'interaction-running', interactionMode: 'default' });
  projected = (await client.call('orchestration.getThreadProjection', { threadId: 'interaction-running' })).thread;
  assert.equal(projected.interactionMode, 'plan', 'the current Plan turn must remain Plan');
  assert.equal(host.thread('interaction-running').interactionMode, 'default', 'the next choice is separate');
  host.stop();
});

test('a new turn is unknown until its own launch, rather than borrowing the previous Plan', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('new-turn-mode', 'Turns', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'new-turn-mode' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent('new-turn-mode', 'plugin:external-harness/launch', { runtimeMode: 'plan', interactionMode: 'plan' });
  engine.emitEvent('new-turn-mode', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  const original = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'new-turn-mode' ? new Promise(() => {}) : original(method, params);
  engine.emitEvent('new-turn-mode', 'turn/start', { turn: 2 });
  const pending = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'unknown');
  assert.notEqual(pending.projection.thread.interactionMode, 'plan');
  engine.emitEvent('new-turn-mode', 'plugin:external-harness/launch', { runtimeMode: 'full', interactionMode: 'default' });
  const started = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
  assert.equal(started.projection.thread.interactionMode, 'default');
  host.stop();
});

function connectColdHistory(engine, threadId, options) {
  const { title, updatedAt } = engine.store.get(threadId);
  const storage = {
    getItem: key => key === mod.host.STORAGE_KEY
      ? JSON.stringify({ version: 2, sessions: [{ id: threadId, title, createdAt: updatedAt, updatedAt }] })
      : null,
    setItem() {},
  };
  // Cached rows can open while session/list is pending. Keep the background Home scan out of
  // the request count so these tests measure the cold subscription's own retry budget.
  const request = engine.request.bind(engine);
  const pendingList = new Promise(() => {});
  engine.request = (method, params) => method === 'session/list' ? pendingList : request(method, params);
  return connect(engine, { ...options, storage });
}

test('T3 history follows hasMore after a short byte-bounded page', async () => {
  const id = 'short-byte-page';
  const engine = new FakeEngine();
  engine.seed(id, 'Saved chat', [
    ['user/message', { id: 'short-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Saved question' }] }],
    ['assistant/message', { turn: 1, step: 1, message: { id: 'short-answer', content: [{ type: 'text', text: 'Saved answer' }] } }],
  ]);
  const request = engine.request.bind(engine);
  const cursors = [];
  const events = engine.store.get(id).events;
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id) {
      cursors.push(params.afterSeq);
      if (params.afterSeq === undefined) return { events: [events[0]], nextSeq: events[0].seq, hasMore: true };
      return { events: events.slice(1), nextSeq: events.at(-1).seq, hasMore: false };
    }
    return request(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, {});
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized' || stream.exit !== undefined);
    assert.equal(stream.exit, undefined, JSON.stringify(stream.exit));
    assert.deepEqual(cursors, [undefined, 0]);
    assert.deepEqual(lastSnapshot(stream).projection.messages.map(message => message.text), ['Saved question', 'Saved answer']);
  } finally {
    host.stop();
    client.close();
  }
});

test('a cold 10k-message chat paints one bounded tail request before the full replay and merges late live events', async () => {
  const id = 'cold-ten-thousand';
  const engine = new FakeEngine();
  const seed = [];
  for (let turn = 1; turn <= 10_001; turn++) {
    seed.push(
      ['turn/start', { turn }],
      ['user/message', { id: `u-${turn}`, source: { kind: 'user' }, content: [{ type: 'text', text: `Question ${turn}` }] }],
      ['assistant/message', { turn, step: 1, message: { id: `a-${turn}`, content: [{ type: 'text', text: `Answer ${turn}` }] } }],
      ['turn/end', { turn, reason: { kind: 'completed' } }],
    );
  }
  engine.seed(id, 'Very long chat', seed);
  let releaseHead;
  const headBlocked = new Promise(resolve => { releaseHead = resolve; });
  const original = engine.request.bind(engine);
  const historyRequests = [];
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id) {
      historyRequests.push({ tail: params.tail === true, afterSeq: params.afterSeq });
      if (params.tail !== true && historyRequests.filter(request => !request.tail).length === 1) await headBlocked;
    }
    return original(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, {});
  try {
    const stream = await client.stream('orchestration.subscribeThread', {
      threadId: id, requestCompletionMarker: true, acceptBoundedSnapshot: true,
    });
    const tail = await stream.until(value => value.kind === 'snapshot' && value.projection.messages.some(message => message.text === 'Answer 10001'));
    assert.equal(tail.projection.messages.length <= 80, true);
    assert.deepEqual(historyRequests.filter(request => request.tail), [{ tail: true, afterSeq: undefined }]);
    assert.equal(historyRequests.filter(request => !request.tail).length, 1, 'full ordered replay is waiting on its first page');

    engine.emitEvent(id, 'assistant/message', {
      turn: 10_001, step: 2, message: { id: 'a-live-late', content: [{ type: 'text', text: 'Late live answer' }] },
    });
    releaseHead();
    await stream.until(value => value.kind === 'synchronized');
    const final = lastSnapshot(stream);
    assert.ok(final.projection.messages.some(message => message.text === 'Late live answer'));
    assert.ok(final.projection.messages.some(message => message.text === 'Answer 10001'));
    assert.ok(historyRequests.length > 2, 'the full transcript still pages after the tail paints');
    assert.equal(historyRequests.filter(request => request.tail).length, 1, 'one tail request serves the first paint');
  } finally {
    releaseHead();
    host.stop();
    client.close();
  }
});

test('cold history follows the same chat across an engine restart', async () => {
  const id = 'history-restart';
  const engine = new FakeEngine();
  engine.seed(id, 'Saved chat', [[
    'user/message', {
      id: 'saved-message', source: { kind: 'user' }, content: [{ type: 'text', text: 'Saved history' }],
    },
  ]]);
  const request = engine.request.bind(engine);
  let resumes = 0;
  engine.request = async (method, params) => {
    if (method === 'session/resume' && params.sessionId === id && ++resumes === 1) {
      engine.setStatus('restarting');
      throw { code: 'connecting' };
    }
    return request(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, { loadRetryMs: 5 });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized' || stream.exit !== undefined);
    assert.equal(stream.exit, undefined, JSON.stringify(stream.exit));
    assert.deepEqual(lastSnapshot(stream).projection.messages.map(message => message.text), ['Saved history']);
    assert.equal(resumes, 2, 'the chat is resumed once in the replacement process');
  } finally {
    host.stop();
    client.close();
  }
});

test('a chat history read invalidated by a generation change retries as an existing chat', async () => {
  const id = 'history-generation-change';
  const engine = new FakeEngine();
  engine.seed(id, 'Saved chat', [[
    'user/message', { id: 'saved-generation-message', source: { kind: 'user' }, content: [{ type: 'text', text: 'Saved across restart' }] },
  ]]);
  const request = engine.request.bind(engine);
  let release;
  const blocked = new Promise(resolve => { release = resolve; });
  let firstRead = true;
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/events' && params.sessionId === id && firstRead) {
      firstRead = false;
      await blocked;
    }
    return result;
  };
  const { host, client } = connectColdHistory(engine, id, { loadRetryMs: 1 });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    for (let attempt = 0; attempt < 30 && firstRead; attempt++) await tick(2);
    assert.equal(firstRead, false, 'the first generation history read started');
    engine.setStatus('restarting');
    engine.setStatus('ready');
    release();
    await stream.until(value => value.kind === 'synchronized' || stream.exit !== undefined);
    assert.equal(stream.exit, undefined, 'generation replacement must not fail the subscription');
    assert.deepEqual(lastSnapshot(stream).projection.messages.map(message => message.text), ['Saved across restart']);
    assert.equal(engine.requests.filter(item => item.method === 'session/events' && item.params.sessionId === id).length, 2);
  } finally {
    release();
    host.stop();
    client.close();
  }
});

test('cold history uses one retry budget when the engine repeatedly restarts', async () => {
  const id = 'history-restarts';
  const engine = new FakeEngine();
  engine.seed(id, 'Saved chat', []);
  const request = engine.request.bind(engine);
  let resumes = 0;
  engine.request = async (method, params) => {
    if (method === 'session/resume' && params.sessionId === id) {
      resumes++;
      engine.setStatus('restarting');
      throw { code: 'connecting' };
    }
    return request(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, { loadRetries: 2, loadRetryMs: 5 });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized' || stream.exit !== undefined);
    assert.equal(stream.exit?._tag, 'Failure');
    assert.equal(resumes, 3, 'the first attempt and two retries share the same budget');
  } finally {
    host.stop();
    client.close();
  }
});

test('cold history retries temporary bridge failures and deduplicates replayed events and approvals', async () => {
  const id = 'history-overload';
  const engine = new FakeEngine();
  const user = { id: 'first-message', source: { kind: 'user' }, content: [{ type: 'text', text: 'Existing question' }] };
  const session = engine.seed(id, 'Existing chat', [['user/message', user], ['turn/start', { turn: 1 }]]);
  for (let i = session.events.length; i < 999; i++) engine.persist(id, 'padding', {});
  session.chatTitle = { kind: 'automatic', title: 'Saved journal title' };
  session.chatTitleSeq = engine.persist(id, 'plugin:hoh-window/chat-title', { ...session.chatTitle, sessionId: id }).seq;
  engine.persist(id, 'assistant/message', { turn: 1, step: 1, message: { id: 'answer', content: [{ type: 'text', text: 'Recovered answer' }] } });

  const originalRequest = engine.request.bind(engine);
  const errors = [
    { code: 'session-temporary', message: 'The session store is temporarily unavailable.' },
    { code: 'session-temporary', message: 'The session store is temporarily unavailable.' },
  ];
  let firstPages = 0;
  let followingPages = 0;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/title/generate') return { title: 'Generated chat title' };
    if (method !== 'session/events' || params.sessionId !== id) return originalRequest(method, params);
    if (params.afterSeq === undefined) {
      firstPages++;
    } else if (followingPages++ < errors.length) {
      engine.notify('session.event', { sessionId: id, event: session.events[0] });
      engine.askApproval(id, 'approval-during-retry', 'Allow once?');
      throw errors[followingPages - 1];
    }
    return originalRequest(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, { loadRetries: 2, loadRetryMs: 5 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', { requestCompletionMarker: true });
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === id));
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized' || stream.exit !== undefined);
    assert.equal(stream.exit, undefined, JSON.stringify(stream.exit));
    const { projection } = lastSnapshot(stream);
    assert.equal(projection.thread.title, 'Saved journal title');
    assert.equal(projection.messages.filter(message => message.role === 'user' && message.text === 'Existing question').length, 1);
    assert.equal(projection.messages.filter(message => message.role === 'assistant' && message.text === 'Recovered answer').length, 1);
    assert.equal(projection.runtimeRequests.filter(request => request.id === 'approval-during-retry').length, 1);
    assert.equal(projection.turnItems.filter(item => item.requestId === 'approval-during-retry').length, 1);
    assert(followingPages >= 3, 'both failed reads are retried');
    assert.equal(firstPages, 1, 'a failed suffix read keeps the applied prefix');
    assert.equal(await host.chatTitles.rename(id), 'Generated chat title');
    assert.equal(engine.requests.find(request => request.method === 'session/chat-title/set').params.expectedSeq, 999);
  } finally {
    host.stop();
    client.close();
  }
});

test('an older replay page cannot replace the saved title from session list', { timeout: 5000 }, async () => {
  const id = 'listed-title-before-replay';
  const engine = new FakeEngine();
  const session = engine.seed(id, 'Original prompt', []);
  engine.persist(id, 'plugin:hoh-window/chat-title', { sessionId: id, kind: 'pending', title: 'New chat' });
  for (let i = session.events.length; i < 1000; i++) engine.persist(id, 'padding', {});
  session.chatTitle = { kind: 'automatic', title: 'Saved journal title' };
  session.chatTitleSeq = engine.persist(id, 'plugin:hoh-window/chat-title', { ...session.chatTitle, sessionId: id }).seq;

  const request = engine.request.bind(engine);
  let startSuffix, resumeSuffix;
  const suffixStarted = new Promise(resolve => { startSuffix = resolve; });
  const suffixBlocked = new Promise(resolve => { resumeSuffix = resolve; });
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id && params.afterSeq !== undefined) {
      startSuffix();
      await suffixBlocked;
    }
    return request(method, params);
  };
  const { client, host } = connect(engine);
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === id));
    await suffixStarted;
    const titles = await client.call('orchestration.getThreadTitles', { threadIds: [id] });
    assert.equal(titles[id], 'Saved journal title');
  } finally {
    resumeSuffix();
    host.stop();
    client.close();
  }
});

test('Home and the opened chat share journal pages and apply a live reply to its historical run', async () => {
  const id = 'replay-overlap';
  const engine = new FakeEngine();
  const user = (id, text) => ({ id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
  const answer = (turn, id, text) => ({ turn, step: 1, message: { id, content: [{ type: 'text', text }] } });
  const end = { reason: { kind: 'completed' } };
  const session = engine.seed(id, 'Replay overlap', [
    ['user/message', user('first', 'First turn')],
    ['assistant/message', answer(1, 'first-answer', 'Old answer')],
    ['turn/end', end],
  ]);
  while (session.events.length < 1000) engine.persist(id, 'padding', {});
  engine.persist(id, 'turn/start', { turn: 2 });
  engine.persist(id, 'user/message', user('second', 'Second turn'));
  const original = engine.request.bind(engine);
  const cursors = [];
  let release, started;
  const blocked = new Promise(resolve => { release = resolve; });
  const reading = new Promise(resolve => { started = resolve; });
  engine.request = async (method, params) => {
    if (method !== 'session/events' || params.sessionId !== id) return original(method, params);
    cursors.push(params.afterSeq);
    if (params.afterSeq === undefined) { started(); await blocked; }
    return original(method, params);
  };
  const { host, client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', { requestCompletionMarker: true });
  await shell.until(value => value.kind === 'synchronized');
  try {
    await reading;
    const interrupted = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    const opened = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    client.interrupt(interrupted);
    engine.emitFrame(id, { type: 'start', attemptId: 'late', turn: 2, step: 1 });
    engine.emitFrame(id, { type: 'chunk', attemptId: 'late', index: 0, chunk: { type: 'text-delta', text: 'New ' } });
    engine.emitEvent(id, 'assistant/message', answer(2, 'new-answer', 'New answer'));
    engine.emitEvent(id, 'turn/end', end);
    release();
    const synced = await opened.until(value => value.kind === 'snapshot' && value.snapshotSequence > 0);
    await opened.until(value => value.kind === 'synchronized');
    const second = synced.projection.runs.find(run => run.userMessageId === 'msg-second');
    const replies = synced.projection.turnItems.filter(item => item.type === 'assistant_message');
    assert.deepEqual(replies.map(item => [item.text, item.runId, item.streaming]), [
      ['Old answer', 'run-msg-first', false], ['New answer', second.id, false],
    ]);
    assert.deepEqual(cursors.slice(0, 2), [undefined, 999]);
    assert.equal(cursors.filter(cursor => cursor === undefined).length, 1);

    const revisited = await client.stream('orchestration.subscribeThread', {
      threadId: id, requestCompletionMarker: true, afterSequence: lastSnapshot(opened).snapshotSequence,
    });
    await revisited.until(value => value.kind === 'synchronized');
    assert.deepEqual(revisited.values, [{ kind: 'synchronized' }]);
    engine.emitEvent(id, 'user/message', user('third', 'Third turn'));
    const changed = await client.stream('orchestration.subscribeThread', {
      threadId: id, requestCompletionMarker: true, afterSequence: synced.snapshotSequence,
    });
    const updated = await changed.until(value => value.kind === 'snapshot');
    assert(updated.projection.turnItems.some(item => item.type === 'user_message' && item.text === 'Third turn'));
  } finally {
    release();
    host.stop();
    client.close();
  }
});

test('opening a chat reads the resumed journal once when Home finishes during resume', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'home-finished-before-resume';
  const message = (id, text) => ({ id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
  engine.seed(id, 'Saved chat', [['user/message', message('first', 'On disk')]]);
  const homeRead = Promise.withResolvers();
  const homeReply = Promise.withResolvers();
  const resumeRead = Promise.withResolvers();
  const resumeReply = Promise.withResolvers();
  const request = engine.request.bind(engine);
  const cursors = [];
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id) {
      cursors.push(params.afterSeq);
      if (cursors.length === 1) {
        homeRead.resolve();
        await homeReply.promise;
      }
    } else if (method === 'session/resume' && params.sessionId === id) {
      resumeRead.resolve();
      await resumeReply.promise;
      engine.persist(id, 'user/message', message('second', 'Added during resume'));
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    await host.start();
    await tick(); // Run the scheduled Home inspection.
    await homeRead.promise;
    const opened = client.call('orchestration.getThreadProjection', { threadId: id });
    await resumeRead.promise;
    homeReply.resolve();
    await new Promise(resolve => setImmediate(resolve));
    resumeReply.resolve();
    assert.deepEqual((await opened).messages.map(item => item.text), ['On disk', 'Added during resume']);
    assert.deepEqual(cursors, [undefined, 0]);
  } finally { homeReply.resolve(); resumeReply.resolve(); host.stop(); client.close(); }
});

test('a reply from an obsolete engine cannot advance the history cursor or replace the current timeline', async () => {
  const id = 'stale-history';
  const engine = new FakeEngine();
  engine.seed(id, 'Restored conversation', [
    ['user/message', { id: 'current', source: { kind: 'user' }, content: [{ type: 'text', text: 'Current history' }] }],
  ]);
  const request = engine.request.bind(engine);
  let release, started;
  const blocked = new Promise(resolve => { release = resolve; });
  const reading = new Promise(resolve => { started = resolve; });
  const cursors = [];
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id) {
      cursors.push(params.afterSeq);
      if (cursors.length === 1) {
        started();
        await blocked;
        return { events: [{ seq: 0, time: 1, type: 'user/message', data: {
          id: 'stale', source: { kind: 'user' }, content: [{ type: 'text', text: 'Obsolete history' }],
        } }], nextSeq: 0 };
      }
    }
    return request(method, params);
  };
  const { host, client } = connectColdHistory(engine, id);
  try {
    const original = await client.stream('orchestration.subscribeThread', { threadId: id });
    await reading;
    engine.setStatus('restarting');
    const replacement = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await replacement.until(value => value.kind === 'synchronized');
    release();
    await original.until(frame => frame.kind === 'snapshot' && frame.projection.messages.some(message => message.text === 'Current history'));
    assert.equal(original.exit, undefined);
    assert.deepEqual(lastSnapshot(original).projection.messages.map(message => message.text), ['Current history']);
    const messages = lastSnapshot(replacement).projection.messages;
    assert.deepEqual(messages.map(message => message.text), ['Current history']);
    assert.deepEqual(cursors, [undefined, undefined]);
  } finally {
    release();
    host.stop();
    client.close();
  }
});

test('cold journal merges a frozen page with later events and duplicate notifications exactly once', { timeout: 5000 }, async () => {
  const id = 'frozen-cold-journal';
  const engine = new FakeEngine();
  const user = (id, text) => ({ id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
  const session = engine.seed(id, 'Frozen page', [
    ['turn/start', { turn: 1 }],
    ['user/message', user('saved', 'Saved prompt')],
  ]);
  const original = engine.request.bind(engine);
  const { promise: captured, resolve: capturedPage } = Promise.withResolvers();
  const { promise: blocked, resolve: release } = Promise.withResolvers();
  let reads = 0;
  engine.request = async (method, params) => {
    if (method !== 'session/events' || params.sessionId !== id || reads++ !== 0) return original(method, params);
    const page = structuredClone(await original(method, params));
    capturedPage();
    await blocked;
    return page;
  };

  const { host, client } = connectColdHistory(engine, id);
  try {
    const first = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await captured;
    const second = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    engine.notify('session.event', { sessionId: id, event: session.events[1] });
    engine.emitEvent(id, 'assistant/message', { turn: 1, step: 1, message: {
      id: 'later-answer', content: [{ type: 'text', text: 'Later answer' }],
    } });
    engine.notify('session.event', { sessionId: id, event: session.events.at(-1) });
    engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    release();

    for (const stream of [first, second]) {
      await stream.until(value => value.kind === 'synchronized');
      const { projection } = lastSnapshot(stream);
      assert.deepEqual(projection.messages.map(message => [message.id, message.text]), [
        ['msg-saved', 'Saved prompt'], ['msg-a-later-answer', 'Later answer'],
      ]);
      assert.deepEqual(projection.runs.map(run => [run.id, run.status]), [['run-msg-saved', 'completed']]);
    }
    assert.equal(reads, 1);
  } finally {
    release();
    host.stop();
    client.close();
  }
});

test('obsolete journal rejection leaves the replacement timeline and its later live changes intact', { timeout: 5000 }, async () => {
  const id = 'obsolete-journal-rejection';
  const engine = new FakeEngine();
  const user = (id, text) => ({ id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
  engine.seed(id, 'Restored conversation', [['user/message', user('restored', 'Restored prompt')]]);
  const original = engine.request.bind(engine);
  const { promise: entered, resolve: started } = Promise.withResolvers();
  const { promise: blocked, resolve: release } = Promise.withResolvers();
  let reads = 0;
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id && reads++ === 0) {
      started();
      await blocked;
      throw new Error('obsolete connection closed');
    }
    return original(method, params);
  };

  const { host, client } = connectColdHistory(engine, id);
  try {
    const prior = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await entered;
    engine.setStatus('restarting');
    const current = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await current.until(value => value.kind === 'synchronized');
    const restored = lastSnapshot(current);
    release();
    await blocked;
    engine.emitEvent(id, 'user/message', user('fresh', 'Fresh prompt'));
    const updated = await current.until(value => value.kind === 'snapshot' && value.snapshotSequence > restored.snapshotSequence);

    // A cold subscriber retries after an engine replacement. Its own completion marker
    // confirms the obsolete request has rejected and the subscriber caught up.
    await prior.until(value => value.kind === 'synchronized');
    const retried = await prior.until(value => value.kind === 'snapshot' && value.snapshotSequence > restored.snapshotSequence);
    assert.equal(prior.exit, undefined);
    assert.equal(current.exit, undefined);
    const messages = ['Restored prompt', 'Fresh prompt'];
    assert.deepEqual(updated.projection.messages.map(message => message.text), messages);
    assert.deepEqual(retried.projection.messages.map(message => message.text), messages);
    assert.equal(reads, 2);
  } finally {
    release();
    host.stop();
    client.close();
  }
});

test('a long T3 timeline loads earlier turns over local HTTP and retains them through live changes', async () => {
  const id = 'bounded-history';
  const engine = new FakeEngine();
  const events = [];
  for (let turn = 1; turn <= 150; turn++) {
    events.push(
      ['user/message', { id: 'u' + turn, source: { kind: 'user' }, content: [{ type: 'text', text: 'Prompt ' + turn }] }],
      ['assistant/message', { turn, step: 1, message: { id: 'a' + turn, content: [{ type: 'text', text: 'Answer ' + turn }] } }],
      ['turn/end', { reason: { kind: 'completed' } }],
    );
  }
  engine.seed(id, 'Long timeline', events);
  const { host, client } = connect(engine);
  const target = { fetch: async () => new Response('external') };
  const restore = mod.http.installHohFetch(mod.socket.socketMatcher('hoh.local'), target, (thread, cursor, throughEntryId, view) => host.readTimeline(thread, cursor, throughEntryId, view));
  const origin = 'http://hoh.local/api/orchestration/threads/' + id;
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, acceptBoundedSnapshot: true, requestCompletionMarker: true });
    const recent = await stream.until(value => value.kind === 'snapshot' && value.hasMoreHistory);
    const full = await client.call('orchestration.getThreadProjection', { threadId: id });
    assert.deepEqual(recent.projection.visibleTurnItems, full.visibleTurnItems.slice(-80));
    assert.deepEqual(recent.projection.turnItems, full.turnItems.slice(-80));
    assert.deepEqual(recent.projection.messages, full.messages.slice(-80));
    assert.deepEqual(recent.projection.runs, full.runs);
    assert.equal(recent.projection.visibleTurnItems.at(-1).item.text, 'Answer 150');
    const parallel = await client.stream('orchestration.subscribeThread', { threadId: id, acceptBoundedSnapshot: true, requestCompletionMarker: true });
    const parallelSnapshot = await parallel.until(value => value.kind === 'snapshot' && value.hasMoreHistory);
    assert.equal(parallelSnapshot.historyCursor, recent.historyCursor, 'a concurrent subscription shares the same live boundary');
    const addressedUrl = origin + '/history?cursor=' + recent.historyCursor + '&throughEntryId=msg-a-a120&view=conversation';
    const [addressedReply, secondAddressReply] = await Promise.all([
      target.fetch(addressedUrl),
      target.fetch(origin + '/history?cursor=' + recent.historyCursor + '&throughEntryId=msg-a-a130&view=conversation'),
    ]);
    assert.equal(addressedReply.status, 200);
    const addressedPage = await addressedReply.json();
    assert.equal(addressedPage.addressedFound, true);
    assert(addressedPage.items.some(item => item.item.text === 'Answer 120'));
    assert(addressedPage.items.every(item => ['user_message', 'assistant_message', 'proposed_plan'].includes(item.item.type)));
    assert.equal(addressedPage.hasMoreHistory, true);
    const addressedOlder = await target.fetch(origin + '/history?cursor=' + addressedPage.nextCursor + '&throughEntryId=msg-a-a120&view=conversation');
    const addressedOlderPage = await addressedOlder.json();
    assert.equal(addressedOlderPage.addressedFound, true);
    assert(addressedOlderPage.items.some(item => item.item.text === 'Answer 40'), 'the target window pages toward older turns');
    assert(addressedOlderPage.items.every(item => item.item.ordinal < addressedPage.items[0].item.ordinal));
    assert((await secondAddressReply.json()).items.some(item => item.item.text === 'Answer 130'));
    const afterAddress = await (await target.fetch(origin + '/bounded')).json();
    assert.equal(afterAddress.historyCursor, recent.historyCursor, 'addressing an old match leaves the live cursor in place');
    assert(afterAddress.projection.visibleTurnItems.length <= 80, 'the next snapshot stays bounded instead of spanning the gap');
    const missing = await target.fetch(origin + '/history?cursor=' + recent.historyCursor + '&throughEntryId=removed-message');
    assert.equal((await missing.json()).addressedFound, false, 'a missing match is distinct from a failed history read');

    engine.emitEvent(id, 'user/message', { id: 'u151', source: { kind: 'user' }, content: [{ type: 'text', text: 'Prompt 151' }] });
    const updated = await stream.until(value => value.kind === 'snapshot' && value.snapshotSequence > recent.snapshotSequence);
    assert(updated.projection.visibleTurnItems.length <= recent.projection.visibleTurnItems.length + 1, 'the next snapshot adds only the new live row instead of spanning the addressed gap');
    assert.equal(updated.projection.visibleTurnItems.at(-1).item.text, 'Prompt 151');
    assert.equal(updated.historyCursor, recent.historyCursor, 'the live cursor does not skip the unrequested middle');

    const reply = await target.fetch(origin + '/history?cursor=' + recent.historyCursor);
    assert.equal(reply.status, 200);
    const page = await reply.json();
    assert(page.snapshotSequence >= updated.snapshotSequence);
    assert.deepEqual(page.items, full.visibleTurnItems.slice(-240, -80));
    assert.equal((await target.fetch(origin + '/history?cursor=bad')).status, 400);

    assert.equal((await (await target.fetch(origin + '/bounded')).json()).historyCursor, page.nextCursor);
    const oldest = await (await target.fetch(origin + '/history?cursor=' + page.nextCursor)).json();
    assert.deepEqual(oldest.items, full.visibleTurnItems.slice(0, -240));
    assert.equal(oldest.hasMoreHistory, false);
    assert.equal(oldest.nextCursor, null);
    assert.deepEqual((await (await target.fetch(origin + '/history?cursor=0')).json()).items, []);
  } finally {
    restore();
    host.stop();
    client.close();
  }
});

test('a failed addressed history read can retry the same match without changing its address or view', async () => {
  const calls = [];
  let attempts = 0;
  const target = { fetch: async () => new Response('external') };
  const restore = mod.http.installHohFetch(
    mod.socket.socketMatcher('hoh.local'),
    target,
    async (threadId, cursor, throughEntryId, view) => {
      calls.push({ threadId, cursor, throughEntryId, view });
      attempts += 1;
      if (attempts === 1) throw new Error('synthetic read failure');
      return {
        addressedFound: true,
        items: [{ item: { id: throughEntryId, text: 'matched quote', type: 'assistant_message' } }],
        nextCursor: '20',
        hasMoreHistory: true,
      };
    },
  );
  const address = 'http://hoh.local/api/orchestration/threads/synthetic/history?cursor=80&throughEntryId=old-message&view=conversation';
  try {
    assert.equal((await target.fetch(address)).status, 503);
    const retried = await target.fetch(address);
    assert.equal(retried.status, 200);
    assert.equal((await retried.json()).items[0].item.text, 'matched quote');
    assert.deepEqual(calls, [
      { threadId: 'synthetic', cursor: 80, throughEntryId: 'old-message', view: 'conversation' },
      { threadId: 'synthetic', cursor: 80, throughEntryId: 'old-message', view: 'conversation' },
    ]);
  } finally {
    restore();
  }
});

test('cold history stops retrying when the read budget is exhausted', async () => {
  const id = 'history-still-unavailable';
  const engine = new FakeEngine();
  Object.assign(engine.seed(id, 'Existing chat', []), { executor: undefined });
  const originalRequest = engine.request.bind(engine);
  let failures = 0;
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id) {
      if (engine.open.has(id)) failures++;
      throw { code: 'failed', message: 'Помощник недоступен' };
    }
    return originalRequest(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, { loadRetries: 2, loadRetryMs: 10 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === id));
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(() => stream.exit !== undefined);
    assert.equal(stream.exit._tag, 'Failure');
    assert.equal(failures, 3, 'one attempt and two retries');
    assert(!stream.values.some(value => value.kind === 'synchronized'));
  } finally {
    host.stop();
    client.close();
  }
});

test('a later subscription retries a typed permanent history failure and publishes the normal feed', async () => {
  const id = 'history-retry-after-corruption';
  const engine = new FakeEngine();
  engine.seed(id, 'Existing chat', [
    ['user/message', { id: 'saved-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Saved message' }] }],
  ]);
  const originalRequest = engine.request.bind(engine);
  let reads = 0;
  engine.request = async (method, params) => {
    if (method === 'session/events' && params.sessionId === id && reads++ === 0) {
      throw { code: 'session-data-corrupt', message: 'Atelier found damaged chat data.' };
    }
    return originalRequest(method, params);
  };
  const { client, host } = connectColdHistory(engine, id, { loadRetryMs: 5 });
  try {
    const failed = await client.stream('orchestration.subscribeThread', { threadId: id });
    await failed.until(() => failed.exit !== undefined);
    assert.equal(failed.exit._tag, 'Failure');
    assert.equal(reads, 1, 'a typed permanent error is reported without the temporary retry loop');
    assert.match(JSON.stringify(failed.exit), /Atelier found damaged chat data/);

    const retried = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await retried.until(value => value.kind === 'synchronized');
    assert.deepEqual(lastSnapshot(retried).projection.messages.map(message => message.text), ['Saved message']);
    assert.equal(reads, 2);
  } finally {
    host.stop();
    client.close();
  }
});

for (const timing of ['before', 'after']) {
  test(`reloaded chat restores live approvals ${timing} journal replay without reviving withdrawn requests`, async t => {
    const engine = new FakeEngine();
    const id = 'pending-on-reload';
    engine.seed(id, 'Waiting', [
      ['turn/start', { turn: 1 }],
      ['user/message', { id: 'target', source: { kind: 'user' }, content: [{ type: 'text', text: 'Work' }] }],
      ['approval/asked', { id: 'waiting', toolName: 'bash', callId: 'call-1' }],
    ]);
    const snapshot = Promise.withResolvers();
    const requested = Promise.withResolvers();
    engine.pendingApprovals = () => { requested.resolve(); return snapshot.promise; };
    const { client, host } = connect(engine, { loadRetries: 0 });
    t.after(() => { host.stop(); client.close(); });
    const read = () => client.call('orchestration.getThreadProjection', { threadId: id });
    if (timing === 'after') await read();
    else await client.call('server.getConfig', {});
    await requested.promise;
    engine.notify('approval.resolved', { approvalId: 'withdrawn', outcome: 'cancelled' });
    snapshot.resolve(['withdrawn', 'waiting'].map(approvalId => ({
      sessionId: id, approvalId, humanText: 'Allow?', expiresAt: 1,
    })));
    await snapshot.promise;
    const shown = await read();
    assert.deepEqual(shown.runtimeRequests.map(request => [request.id, request.status]), [['waiting', 'pending']]);
    assert.equal(shown.runs.at(-1).status, 'waiting');
    engine.askApproval(id, 'waiting', 'Duplicate');
    assert.equal((await read()).runtimeRequests.length, 1);
    if (timing === 'before') {
      await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'restored', threadId: id, requestId: 'waiting', decision: 'decline' });
      assert.deepEqual(engine.decisions, [{ approvalId: 'waiting', outcome: 'rejected' }]);
    } else {
      engine.setStatus('restarting');
      assert(!(await read()).runtimeRequests.some(request => request.status === 'pending'));
    }
  });
}

test('a cold conversation publishes an approval even while its access read never returns', async () => {
  const engine = new FakeEngine();
  engine.seed('cold-pending', 'Cold pending', []);
  const original = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'cold-pending' ? new Promise(() => {}) : original(method, params);
  const { client, host } = connect(engine, { loadRetries: 0 });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === 'cold-pending'));
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'cold-pending' });
  await stream.until(value => value.kind === 'snapshot');
  engine.askApproval('cold-pending', 'cold-pending-approval', 'Allow?');
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(item => item.id === 'cold-pending-approval'));
  assert(snapshot.projection.turnItems.some(item => item.type === 'approval_request' && item.requestId === 'cold-pending-approval'));
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'answer-cold-pending', threadId: 'cold-pending', requestId: 'cold-pending-approval', decision: 'accept' });
  assert.deepEqual(engine.decisions, [{ approvalId: 'cold-pending-approval', outcome: 'allowed-once' }]);
  host.stop();
});

test('launch before a delayed access answer keeps the newer mode and recovers the executor', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine, { loadRetries: 0 });
  await client.call('server.getConfig', {});
  Object.assign(engine.seed('notification-launch', 'Scheduled', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const original = engine.request.bind(engine);
  let release;
  let bindingReads = 0;
  const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'notification-launch') {
      if (++bindingReads > 2) throw new Error('retry unavailable');
      const stale = await original(method, params);
      await gate;
      return stale;
    }
    return original(method, params);
  };
  engine.emitStatus('notification-launch', 'running');
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'notification-launch' });
  await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'unknown');
  engine.store.get('notification-launch').runningRuntimeMode = 'confirm';
  engine.emitEvent('notification-launch', 'plugin:external-harness/launch', { runtimeMode: 'confirm', interactionMode: 'default' });
  await tick(10);
  assert.equal(host.thread('notification-launch').bindingKnown, false);
  release();
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.providerInstanceId === 'claudeAgent');
  assert.equal(snapshot.projection.thread.runtimeMode, 'approval-required');
  host.stop();
});

test('a launch retries a failed first binding read', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine, { loadRetries: 0 });
  await client.call('server.getConfig', {});
  Object.assign(engine.seed('retry-binding', 'Scheduled', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const original = engine.request.bind(engine);
  let reads = 0;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'retry-binding' && ++reads === 1) throw new Error('temporary error');
    return original(method, params);
  };
  engine.emitEvent('retry-binding', 'user/message', { id: 'retry-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'hello' }] });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'retry-binding' });
  await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'unknown');
  assert.equal(reads, 1);
  engine.store.get('retry-binding').runningRuntimeMode = 'confirm';
  engine.emitEvent('retry-binding', 'plugin:external-harness/launch', { runtimeMode: 'confirm', interactionMode: 'default' });
  const known = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.providerInstanceId === 'claudeAgent');
  assert.equal(known.projection.thread.runtimeMode, 'approval-required');
  assert(reads >= 2);
  host.stop();
});

test('a running Claude Plan from access/get remains visible as Plan with Full selected', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('running-plan', 'Plan', [
    ['user/message', { id: 'running-plan-message', source: { kind: 'user' }, content: [{ type: 'text', text: 'Plan this' }] }],
    ['turn/start', { turn: 1 }],
  ]), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full', runningRuntimeMode: 'plan' });
  const { client, host } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'running-plan' });
  await stream.until(value => value.kind === 'snapshot');
  engine.notify('session.status', { sessionId: 'running-plan', status: 'running' });
  await tick(30);
  host.flush();
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.interactionMode === 'plan');
  assert.equal(snapshot.projection.thread.runtimeMode, 'approval-required');
  assert.equal(snapshot.projection.thread.interactionMode, 'plan');
  host.stop();
});

test('an approval arriving before any access response is visible and answerable with unknown binding', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' ? Promise.reject(new Error('unavailable')) : request(method, params);
  const { client, host } = connect(engine, { loadRetries: 0 });
  await client.call('server.getConfig', {});
  engine.askApproval('unknown-approval', 'approval-unknown', 'Allow the command?');
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'unknown-approval' });
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(item => item.id === 'approval-unknown'));
  assert.equal(snapshot.projection.thread.providerInstanceId, 'unknown');
  assert.equal(snapshot.projection.thread.runtimeMode, 'unknown');
  assert(snapshot.projection.turnItems.some(item => item.type === 'approval_request' && item.requestId === 'approval-unknown'));
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'unknown-answer', threadId: 'unknown-approval', requestId: 'approval-unknown', decision: 'accept' });
  assert.deepEqual(engine.decisions, [{ approvalId: 'approval-unknown', outcome: 'allowed-once' }]);
  host.stop();
});

test('a stalled session access read does not hide its row or other conversations', async () => {
  const engine = new FakeEngine();
  engine.seed('stalled-access', 'Stalled', []);
  engine.seed('other-access', 'Other', []);
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'stalled-access' ? new Promise(() => {}) : request(method, params);
  const { client, host } = connect(engine, { loadRetries: 0 });
  const lifecycle = await client.stream('subscribeServerLifecycle', {});
  await lifecycle.until(value => value.type === 'welcome' && value.payload.bootstrapStatus === 'complete');
  const shell = await client.stream('orchestration.subscribeShell', {});
  const rows = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
  assert.equal(rows.snapshot.threads.find(row => row.id === 'stalled-access').runtimeMode, 'unknown');
  engine.askApproval('stalled-access', 'stalled-approval', 'Allow?');
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'stalled-access' });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(item => item.id === 'stalled-approval'));
  host.stop();
});

test('opening a chat and rechecking mounted and reopened chats bypass four stalled inventory reads', async () => {
  const engine = new FakeEngine();
  const blockers = ['slow-1', 'slow-2', 'slow-3', 'slow-4'];
  for (const id of blockers) engine.seed(id, id, []);
  const selected = Object.assign(engine.seed('selected', 'Selected', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'selected-prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Hello' }] }],
    ['plugin:hoh/context-usage', { usage: { inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 3 } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'old', runtimeMode: 'full' });
  const reopened = Object.assign(engine.seed('reopened', 'Reopened', [
    ['user/message', { id: 'later-run', source: { kind: 'user' }, content: [{ type: 'text', text: 'Started in another window' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'old', runtimeMode: 'full' });
  const cached = JSON.stringify({ version: 2, sessions: [{
    id: 'reopened', title: 'Reopened', createdAt: reopened.updatedAt, updatedAt: reopened.updatedAt, model: 'cached-before-other-window', executor: 'claude',
  }] });
  const storage = { getItem: key => key === mod.host.STORAGE_KEY ? cached : null, setItem() {} };
  const request = engine.request.bind(engine);
  const stalled = new Set();
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.executor === 'codex' && blockers.includes(params.sessionId)) {
      stalled.add(params.sessionId);
      await gate;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0, storage });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 6);
    assert.deepEqual([...stalled], blockers);
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'selected', requestCompletionMarker: true });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.modelSelection.model === 'old');
    await stream.until(value => value.kind === 'synchronized');
    const history = await client.call('orchestration.getThreadProjection', { threadId: 'selected' });
    assert.equal(history.runs[0].modelSelection.model, 'old');
    assert.equal(history.providerTurns[0].model, 'old');
    assert.equal([...host.thread('selected').usageTurns()][0].model, 'old');
    const open = () => client.call('orchestration.getThreadProjection', { threadId: 'reopened' });
    const fromCache = await open();
    assert.equal(fromCache.thread.modelSelection.model, 'old');
    assert.equal(fromCache.runs[0].modelSelection.model, 'old', 'a restored sidebar model cannot label new journal turns');

    engine.setStatus('restarting');
    assert.equal(host.thread('selected').shell().runtimeMode, 'unknown');
    Object.assign(selected, { executor: 'codex', model: 'mounted-model', runtimeMode: 'confirm' });
    Object.assign(reopened, { executor: 'codex', model: 'reopened-model', runtimeMode: 'confirm' });
    stalled.clear();
    engine.setStatus('ready');
    const updated = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.modelSelection.model === 'mounted-model');
    assert.equal(updated.projection.thread.runtimeMode, 'approval-required');
    assert.equal(updated.projection.runs[0].modelSelection.model, 'old', 'changing the selected model does not relabel past runs');
    assert.deepEqual([...stalled], blockers);
    const clicked = (await open()).thread;
    assert.deepEqual(clicked.modelSelection, { instanceId: 'codex', model: 'reopened-model' });
    assert.equal(clicked.runtimeMode, 'approval-required');
  } finally { host.stop(); client.close(); release(); }
});

test('a late inventory read cannot restore older permissions after opening a cold chat', async () => {
  const engine = new FakeEngine();
  const id = 'changed-while-opening';
  const session = Object.assign(engine.seed(id, 'Chat', []), { executor: 'claude', model: 'before', runtimeMode: 'full' });
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const reply = await request(method, params);
    if (method === 'hoh/executor/access/get' && params.executor === 'codex' && params.sessionId === id) await gate;
    return reply;
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    const lifecycle = await client.stream('subscribeServerLifecycle', {});
    await lifecycle.until(value => value.type === 'welcome' && value.payload.bootstrapStatus === 'complete');
    Object.assign(session, { model: 'after', runtimeMode: 'confirm' });
    const clicked = await client.call('orchestration.getThreadProjection', { threadId: id });
    assert.equal(clicked.thread.modelSelection.model, 'after');
    assert.equal(clicked.thread.runtimeMode, 'approval-required');
    release();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(host.thread(id).shell().runtimeMode, 'approval-required');
    assert.equal(host.thread(id).shell().modelSelection.model, 'after');
  } finally { host.stop(); client.close(); release(); }
});

test('a provider binding without a verified model leaves journal runs open to later model discovery', () => {
  for (const cachedModel of ['unknown', 'cached-A']) {
    const thread = new mod.threads.ThreadModel({ id: 'scheduled', createdAt: 1, model: cachedModel, mode: 'confirm', bindingKnown: false });
    thread.bindingKnown = true;
    thread.sendLocal('scheduled-prompt', 'A turn from another window', 2);
    thread.model = 'verified-B';
    assert.equal(thread.projection().runs[0].modelSelection.model, 'verified-B');
    thread.model = 'next-choice';
    assert.equal(thread.projection().runs[0].modelSelection.model, 'verified-B');
  }
});

test('a live status confirms the matching cached model before journal replay and usage attribution', async () => {
  const engine = new FakeEngine();
  const id = 'cached-status-before-journal';
  const session = Object.assign(engine.seed(id, 'Chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'm', source: { kind: 'user' }, content: [{ type: 'text', text: 'Hello' }] }],
    ['turn/usage', { turn: 1, usage: { inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 1 } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'model-A', runtimeMode: 'confirm' });
  const cached = JSON.stringify({ version: 2, sessions: [{
    id, title: 'Chat', createdAt: session.updatedAt, updatedAt: session.updatedAt, executor: 'claude', model: 'model-A', mode: 'confirm',
  }] });
  const storage = { getItem: key => key === mod.host.STORAGE_KEY ? cached : null, setItem() {} };
  const inventory = Promise.withResolvers();
  const statusRead = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/list') await inventory.promise;
    const reply = await request(method, params);
    if (method === 'hoh/executor/access/get' && params.sessionId === id) statusRead.resolve();
    return reply;
  };
  const { host, client } = connect(engine, { storage, loadRetries: 0 });
  try {
    await client.call('server.getConfig', {});
    assert.equal(host.thread(id).model, 'model-A');
    assert.equal(host.thread(id).bindingKnown, false);
    engine.emitStatus(id, 'idle');
    await statusRead.promise;
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(host.thread(id).bindingKnown, true);
    const snapshot = await client.call('orchestration.getThreadProjection', { threadId: id });
    assert.equal(snapshot.runs[0].modelSelection.model, 'model-A');
    assert.equal(snapshot.providerTurns[0].model, 'model-A');
    host.thread(id).model = 'model-B';
    assert.equal([...host.thread(id).usageTurns()][0].model, 'model-A');
  } finally { inventory.resolve(); host.stop(); client.close(); }
});

test('a failed background access refresh on a loaded unmounted chat requires fresh proof before sending', async t => {
  for (const builtin of [true, false]) await t.test(builtin ? 'built-in' : 'external', async () => {
    const engine = new FakeEngine();
    const id = 'unmounted-access';
    engine.seed(id, 'Chat', []);
    const request = engine.request.bind(engine);
    let unavailable = false;
    let rechecks = 0;
    engine.request = async (method, params) => {
      if (method !== 'hoh/executor/access/get' || params.sessionId !== id) return request(method, params);
      if (unavailable) {
        rechecks++;
        if (!builtin) throw new Error('temporarily unavailable');
        return { session: null };
      }
      return builtin ? { session: { builtin: true } } : request(method, params);
    };
    const { host, client } = connect(engine, { loadRetries: 0 });
    try {
      await client.call('orchestration.getThreadProjection', { threadId: id });
      assert.equal(host.thread(id).builtin, builtin);
      assert.equal(host.thread(id).bindingKnown, !builtin);
      unavailable = true;
      await host.home.refreshImportedSessions([id]);
      await new Promise(resolve => setImmediate(resolve));
      const before = rechecks;
      assert(before > 0);
      const send = await client.request('orchestration.dispatchCommand', {
        type: 'message.dispatch', commandId: 'denied', threadId: id, messageId: 'denied', text: 'continue',
      });
      assert.notEqual(send._tag, 'Success');
      assert(rechecks > before);
      assert.equal(host.thread(id).builtin || host.thread(id).bindingKnown, false);
      assert(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === id));
    } finally { host.stop(); client.close(); }
  });
});

test('a loaded chat with unknown access sends its history once and resumes at the same sequence', async () => {
  const engine = new FakeEngine();
  const id = 'no-binding';
  engine.seed(id, 'Saved chat', [['user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'Saved message' }] }]]);
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === id
    ? Promise.resolve({ session: null }) : request(method, params);
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    await client.call('orchestration.getThreadProjection', { threadId: id });
    const options = { threadId: id, acceptBoundedSnapshot: true, requestCompletionMarker: true };
    const opened = await client.stream('orchestration.subscribeThread', options);
    await opened.until(value => value.kind === 'synchronized');
    assert.deepEqual(opened.values.map(value => value.kind), ['snapshot', 'synchronized']);
    const { snapshotSequence, projection } = opened.values[0];
    assert(snapshotSequence > 0);
    assert.equal(projection.thread.runtimeMode, 'unknown');
    const resumed = await client.stream('orchestration.subscribeThread', { ...options, afterSequence: snapshotSequence });
    await resumed.until(value => value.kind === 'synchronized');
    assert.deepEqual(resumed.values, [{ kind: 'synchronized' }]);
  } finally { host.stop(); client.close(); }
});

test('opening a loaded chat retries failed access without blocking its history', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'retry-selected-access';
  Object.assign(engine.seed(id, 'Saved chat', []), { executor: 'codex', model: 'recovered', runtimeMode: 'confirm' });
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  let recovering = false;
  let reads = 0;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === id) {
      if (!recovering) throw new Error('temporarily unavailable');
      reads++;
      await gate;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  const open = () => client.call('orchestration.getThreadProjection', { threadId: id });
  try {
    assert.equal((await open()).thread.runtimeMode, 'unknown');
    recovering = true;
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized');
    assert.equal(stream.values[0].projection.thread.runtimeMode, 'unknown');
    assert.equal(reads, 1);
    const pending = open();
    const snapshot = await host.readTimeline(id);
    assert.equal(snapshot.projection.thread.runtimeMode, 'unknown');
    const page = await host.readTimeline(id, 1);
    assert.deepEqual(page.items, []);
    release();
    const updated = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'approval-required');
    assert(updated.snapshotSequence > stream.values[0].snapshotSequence);
    assert.deepEqual((await pending).thread.modelSelection, { instanceId: 'codex', model: 'recovered' });
    assert.equal((await open()).thread.runtimeMode, 'approval-required');
    assert.equal(reads, 1);
  } finally { release(); host.stop(); client.close(); }
});

test('reopening a built-in chat resumes its binding in the replacement engine before sending', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'reopen-builtin';
  Object.assign(engine.seed(id, 'Built-in chat', []), { executor: undefined });
  const request = engine.request.bind(engine);
  const listedAfterRestart = Promise.withResolvers();
  let replacement = false;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === id) {
      if (replacement && params.executor === 'codex') listedAfterRestart.resolve();
      return { session: engine.open.has(id) ? { builtin: true, executor: null, runtimeMode: null } : null };
    }
    if (method === 'session/prompt' && params.sessionId === id) assert(engine.open.has(id));
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  const open = () => client.call('orchestration.getThreadProjection', { threadId: id });
  try {
    await open();
    assert.equal(host.thread(id).builtin, true);
    engine.setStatus('restarting');
    engine.open.clear();
    replacement = true;
    const before = engine.requests.length;
    engine.setStatus('ready');
    await listedAfterRestart.promise;
    await open();
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'post-restart', threadId: id, messageId: 'reopened-message',
      text: 'continue', attachments: [], runtimeMode: 'approval-required',
    });
    const methods = engine.requests.slice(before).filter(entry => entry.params.sessionId === id).map(entry => entry.method);
    assert(methods.includes('session/resume') && methods.indexOf('session/resume') < methods.indexOf('session/prompt'));
    assert(!methods.includes('hoh/executor/access/set'));
    assert.equal(host.thread(id).builtin, true);
  } finally { host.stop(); client.close(); }
});

test('a cold foreground binding survives a concurrent mode change in a different chat', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const a = Object.assign(engine.seed('cold-a', 'Cold A', []), { executor: 'claude', model: 'before', runtimeMode: 'confirm' });
  engine.seed('warm-b', 'Warm B', []);
  const entered = Promise.withResolvers();
  const reply = Promise.withResolvers();
  let holding = false;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (holding && method === 'hoh/executor/access/get' && params.sessionId === 'cold-a' && engine.open.has('cold-a')) {
      entered.resolve();
      await reply.promise;
    }
    return result;
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    await client.call('orchestration.getThreadProjection', { threadId: 'warm-b' });
    assert.equal(host.thread('cold-a').loaded, false);
    Object.assign(a, { model: 'verified-model', runtimeMode: 'full' });
    holding = true;
    const opening = client.call('orchestration.getThreadProjection', { threadId: 'cold-a' });
    await entered.promise;
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId: 'mode-on-b', threadId: 'warm-b', runtimeMode: 'auto-accept-edits',
    });
    assert.equal(engine.sessionAccess.get('warm-b'), 'auto-accept-edits');
    reply.resolve();
    const { thread } = await opening;
    assert.equal(thread.modelSelection.model, 'verified-model');
    assert.equal(thread.runtimeMode, 'full-access');
  } finally { reply.resolve(); host.stop(); client.close(); }
});

test('the final list retries a late failed binding once for a previously opened, unselected chat', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const ids = Array.from({ length: 10 }, (_, index) => 'background-' + index);
  const stalled = new Set(ids.slice(0, 4));
  for (const id of ids) Object.assign(engine.seed(id, id, []), { executor: 'claude', model: 'old', runtimeMode: 'confirm' });
  const first = Promise.withResolvers();
  const reply = Promise.withResolvers();
  const attempts = new Map();
  const request = engine.request.bind(engine);
  let replacement = false;
  let lists = 0;
  let active = 0;
  let peak = 0;
  engine.request = async (method, params) => {
    if (replacement && method === 'session/list' && ++lists === 2) engine.seed('last-list-row', 'Last list', []);
    if (!replacement || method !== 'hoh/executor/access/get' || params.executor !== 'codex' || !params.sessionId) return request(method, params);
    const id = params.sessionId;
    const n = (attempts.get(id) ?? 0) + 1;
    attempts.set(id, n);
    peak = Math.max(peak, ++active);
    try {
      if (stalled.has(id) && n === 1) {
        if (id === ids[0]) first.resolve();
        await reply.promise;
        throw new Error('Temporary error after the last list');
      }
      await new Promise(resolve => setImmediate(resolve));
      return await request(method, params);
    } finally { active--; }
  };
  const { host, client } = connect(engine, { loadRetries: 1, loadRetryMs: 5 });
  const target = ids[0];
  try {
    await client.call('orchestration.getThreadProjection', { threadId: target });
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot');
    engine.setStatus('restarting');
    engine.open.clear();
    Object.assign(engine.store.get(target), { model: 'recovered', runtimeMode: 'full' });
    replacement = true;
    engine.setStatus('ready');
    await first.promise;
    await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'last-list-row');
    assert.equal(attempts.get(target), 1);
    reply.resolve();
    const restored = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === target && value.thread.modelSelection.model === 'recovered');
    assert.equal(restored.thread.runtimeMode, 'full-access');
    assert.equal(attempts.get(target), 2);
    assert.equal(lists, 2);
    assert(peak <= 4, 'background retries share the four inventory readers');
    assert.equal(engine.open.has(target), false);
  } finally { reply.resolve(); host.stop(); client.close(); }
});

test('reopening a known chat reads history while its access recheck is pending, and sending waits', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'known-recheck';
  Object.assign(engine.seed(id, 'Known chat', [
    ['user/message', { id: 'saved', source: { kind: 'user' }, content: [{ type: 'text', text: 'saved history' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'known', runtimeMode: 'confirm' });
  const entered = Promise.withResolvers();
  const reply = Promise.withResolvers();
  let holding = false;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (holding && method === 'hoh/executor/access/get' && params.sessionId === id) {
      entered.resolve();
      await reply.promise;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    const original = await client.call('orchestration.getThreadProjection', { threadId: id });
    assert.equal(original.thread.runtimeMode, 'approval-required');
    holding = true;
    engine.setStatus('ready');
    await entered.promise;
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized');
    const snapshot = stream.values.find(value => value.kind === 'snapshot');
    assert(snapshot?.projection.messages.some(message => message.text === 'saved history'));
    assert((await host.readTimeline(id)).projection.messages.some(message => message.text === 'saved history'));
    const send = client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'wait-for-rights', threadId: id, messageId: 'after-check', text: 'continue', attachments: [],
    });
    await client.call('server.getConfig', {});
    assert(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === id));
    reply.resolve();
    assert.equal((await send)._tag, 'Success');
    assert(engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === id));
  } finally { reply.resolve(); host.stop(); client.close(); }
});

test('a stale inventory response cannot authorize a send after the open chat fails revalidation', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'unconfirmed-send';
  Object.assign(engine.seed(id, 'Chat', []), { executor: 'claude', runtimeMode: 'full' });
  const listed = Promise.withResolvers();
  const listedReply = Promise.withResolvers();
  const selected = Promise.withResolvers();
  const selectedReply = Promise.withResolvers();
  const request = engine.request.bind(engine);
  let hold = false;
  engine.request = async (method, params) => {
    if (!hold || method !== 'hoh/executor/access/get' || params.sessionId !== id) return request(method, params);
    if (params.executor === 'codex') {
      const old = await request(method, params);
      listed.resolve();
      await listedReply.promise;
      return old;
    }
    selected.resolve();
    await selectedReply.promise;
    throw new Error('Current access is unavailable');
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.runtimeMode, 'full-access');
    hold = true;
    await host.home.refreshImportedSessions([id]);
    await listed.promise;
    const send = client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'stale-access', threadId: id, messageId: 'stale-msg', text: 'continue',
    });
    await selected.promise;
    listedReply.resolve();
    await new Promise(resolve => setImmediate(resolve));
    selectedReply.resolve();
    assert.notEqual((await send)._tag, 'Success');
    assert.equal(host.thread(id).shell().runtimeMode, 'unknown');
    assert(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === id));
  } finally { listedReply.resolve(); selectedReply.resolve(); host.stop(); client.close(); }
});

test('a send follows the latest access check when session inventory supersedes its pending read', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'superseded-send';
  const session = Object.assign(engine.seed(id, 'Chat', []), { executor: 'claude', runtimeMode: 'full' });
  const first = Promise.withResolvers();
  const firstReply = Promise.withResolvers();
  const second = Promise.withResolvers();
  const secondReply = Promise.withResolvers();
  const listedReply = Promise.withResolvers();
  const request = engine.request.bind(engine);
  let hold = false;
  let foregroundReads = 0;
  engine.request = async (method, params) => {
    if (!hold || method !== 'hoh/executor/access/get' || params.sessionId !== id) return request(method, params);
    if (params.executor === 'codex') return listedReply.promise;
    if (++foregroundReads === 1) {
      const old = await request(method, params);
      first.resolve();
      await firstReply.promise;
      return old;
    }
    second.resolve();
    await secondReply.promise;
    return { session: null };
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.runtimeMode, 'full-access');
    hold = true;
    await host.home.refreshImportedSessions([id]);
    const send = client.request('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'changed-access', threadId: id, messageId: 'changed-msg', text: 'continue',
    });
    await first.promise;
    session.updatedAt = engine.tick();
    await host.home.refreshImportedSessions([id]);
    firstReply.resolve();
    assert.equal(await Promise.race([second.promise.then(() => 'recheck'), send.then(() => 'sent')]), 'recheck');
    assert(!engine.requests.some(entry => entry.method === 'session/prompt' && entry.params.sessionId === id));
    secondReply.resolve();
    assert.notEqual((await send)._tag, 'Success');
    assert.equal(host.thread(id).shell().runtimeMode, 'unknown');
  } finally { listedReply.resolve({ session: null }); firstReply.resolve(); secondReply.resolve(); host.stop(); client.close(); }
});

test('a late Home access read cannot override the selected chat while its folder is loading', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'home-access-after-open';
  const session = Object.assign(engine.seed(id, 'Saved chat', []), { executor: 'claude', model: 'same-model', runtimeMode: 'full' });
  const homeRead = Promise.withResolvers();
  const homeReply = Promise.withResolvers();
  const folderRead = Promise.withResolvers();
  const folderReply = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'hoh/executor/access/get' && params.sessionId === id && params.executor === 'claude' && session.runtimeMode === 'full') {
      homeRead.resolve();
      await homeReply.promise;
    }
    if (method === 'session/working-directory/get' && params.sessionId === id) {
      folderRead.resolve();
      await folderReply.promise;
    }
    return result;
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    await host.start();
    await tick(); // Run the scheduled Home inspection.
    await homeRead.promise;
    session.runtimeMode = 'confirm';
    const opened = client.call('orchestration.getThreadProjection', { threadId: id });
    await folderRead.promise;
    homeReply.resolve();
    await new Promise(resolve => setImmediate(resolve));
    folderReply.resolve();
    assert.equal((await opened).thread.runtimeMode, 'approval-required');
  } finally { homeReply.resolve(); folderReply.resolve(); host.stop(); client.close(); }
});

test('a stalled access read cannot prevent other saved Home cards from recovering', async () => {
  const engine = new FakeEngine();
  const completed = id => [
    ['turn/start', { turn: 1 }],
    ['user/message', { id, source: { kind: 'user' }, content: [{ type: 'text', text: id }] }],
    ['assistant/message', { turn: 1, message: { id: `${id}-answer`, content: [{ type: 'text', text: 'done' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ];
  engine.seed('slow-card', 'Slow', completed('slow'));
  engine.seed('ready-card', 'Ready', completed('ready'));
  const request = engine.request.bind(engine);
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'slow-card') await gate;
    return request(method, params);
  };
  const { host } = connect(engine, { loadRetries: 0, now: () => engine.clock });
  await host.start();
  for (let i = 0; i < 100 && !host.home.entries().some(entry => entry.id === 'ready-card'); i++) await tick(5);
  assert.equal(host.home.entries().find(entry => entry.id === 'ready-card')?.state, 'waiting');
  release();
  for (let i = 0; i < 100 && !host.home.entries().some(entry => entry.id === 'slow-card'); i++) await tick(5);
  assert.equal(host.home.entries().find(entry => entry.id === 'slow-card')?.state, 'waiting');
  host.stop();
});

test('a provisional project conversation does not invent a duplicate scratch project', async () => {
  const engine = new FakeEngine();
  engine.seed('project-pending', 'Project chat', []);
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'project-pending' ? new Promise(() => {}) : request(method, params);
  const saved = JSON.stringify({ version: 1, defaultFolder: '/work/project', projects: [{ id: 'p', title: 'Project', workspaceRoot: '/work/project', createdAt: 10, updatedAt: 10 }], threads: { 'project-pending': 'p' } });
  const storage = { getItem: key => key === mod.host.STORAGE_KEY ? saved : null, setItem() {} };
  const { client, host } = connect(engine, { storage, loadRetries: 0 });
  const shell = await client.stream('orchestration.subscribeShell', {});
  const rows = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === 'project-pending'));
  assert.deepEqual(rows.snapshot.projects.map(project => project.id), ['p']);
  assert.equal(rows.snapshot.threads.find(row => row.id === 'project-pending').projectId, 'p');
  host.stop();
});

test('stop and approval commands do not wait for history or access reads', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('cold-control', 'Cold', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const request = engine.request.bind(engine);
  const never = new Promise(() => {});
  let blocked = false;
  engine.request = (method, params) => blocked && (method === 'session/events' || (method === 'hoh/executor/access/get' && params.sessionId === 'cold-control')) ? never : request(method, params);
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  blocked = true;
  engine.askApproval('cold-control', 'cold-approval', 'Allow?');
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'answer-cold', threadId: 'cold-control', requestId: 'cold-approval', decision: 'accept' });
  await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop-cold', threadId: 'cold-control' });
  await assert.rejects(client.call('orchestration.forceStopThread', { threadId: 'cold-control', runId: 'run-cold' }), /superseded/);
  assert.deepEqual(engine.decisions, [{ approvalId: 'cold-approval', outcome: 'allowed-once' }]);
  assert.equal(engine.cancelled, 1, 'Force stop leaves the accepted ordinary Stop count unchanged');
  host.stop();
});

test('a slow prompt in chat A does not block chat B and each keeps its own permissions', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('send-race-a', 'Race A', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  Object.assign(engine.seed('send-race-b', 'Race B', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const original = engine.request.bind(engine);
  let release, entered;
  const gate = new Promise(resolve => { release = resolve; });
  const started = new Promise(resolve => { entered = resolve; });
  const observed = [];
  engine.request = async (method, params) => {
    if (method === 'session/prompt' && params.sessionId === 'send-race-a') {
      observed.push({ sessionId: params.sessionId, mode: engine.sessionAccess.get(params.sessionId), interaction: params.interactionMode, model: params.executorModel });
      entered();
      await gate;
    } else if (method === 'session/prompt' && params.sessionId === 'send-race-b') {
      observed.push({ sessionId: params.sessionId, mode: engine.sessionAccess.get(params.sessionId), interaction: params.interactionMode, model: params.executorModel });
    }
    return original(method, params);
  };
  const { client, host } = connect(engine);
  await Promise.all(['send-race-a', 'send-race-b'].map(threadId => client.call('orchestration.getThreadProjection', { threadId })));
  const send = (threadId, id, model, runtimeMode, interactionMode) => client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: id, threadId, messageId: id,
    modelSelection: { instanceId: 'claude', model },
    text: id, attachments: [], runtimeMode, interactionMode,
  });
  const a = send('send-race-a', 'a', 'claude-opus', 'approval-required', 'plan');
  await started;
  const b = send('send-race-b', 'b', 'claude-sonnet', 'full-access', 'default');
  await b;
  assert.deepEqual(observed, [
    { sessionId: 'send-race-a', mode: 'confirm', interaction: 'plan', model: 'claude-opus' },
    { sessionId: 'send-race-b', mode: 'full', interaction: 'default', model: 'claude-sonnet' },
  ], 'B must reach prompt before A is released, with B’s own session mode');
  release();
  await Promise.all([a, b]);
  host.stop();
});

test('Kimi cancels one queued native message without stopping the active turn', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-addressed-cancel';
  const model = 'kimi-code/pro';
  const seed = engine.seed(threadId, 'Kimi', [['plugin:external-harness/session', { harness: 'kimi', model }]]);
  Object.assign(seed, { executor: 'kimi', model, runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  const cancellations = [];
  engine.request = async (method, params) => {
    if (method === 'session/prompt') return { messageId: params.messageId };
    if (method === 'hoh/queued-message/cancel') {
      cancellations.push(params);
      engine.emitEvent(params.sessionId, 'plugin:external-harness/kimi-inbox-cancelled', { messageIds: [params.messageId] });
      return { cancelled: true };
    }
    return request(method, params);
  };
  const { client, host } = connect(engine);
  await client.call('orchestration.getThreadProjection', { threadId });
  const dispatch = (id) => client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: `dispatch-${id}`, threadId, messageId: id,
    text: id, attachments: [],
  });
  await dispatch('active');
  engine.emitEvent(threadId, 'turn/start', { turn: 1 });
  engine.emitEvent(threadId, 'user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'active' }] });
  await dispatch('queued');
  await dispatch('queued-neighbor');
  await client.call('orchestration.dispatchCommand', {
    type: 'queued-run.cancel', commandId: 'cancel-queued', threadId, runId: 'run-queued',
  });
  const projection = await client.call('orchestration.getThreadProjection', { threadId });
  assert.deepEqual(cancellations, [{ sessionId: threadId, messageId: 'queued' }]);
  assert.deepEqual(projection.runs.map(run => [run.id, run.status]), [
    ['run-active', 'running'],
    ['run-queued-neighbor', 'queued'],
  ]);
  assert.equal(engine.requests.some(item => item.method === 'session/cancel'), false, 'addressed cancellation must never call Stop');
  host.stop();
});

test('a closed Codex chat uses the Codex default model before resume', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-codex-closed', 'Codex saved chat', []);
  engine.store.get('chat-codex-closed').executor = 'codex';
  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  const chat = snapshot.snapshot.threads.find(thread => thread.id === 'chat-codex-closed');
  assert.equal(chat.providerInstanceId, 'codex');
  assert.deepEqual(chat.modelSelection, { instanceId: 'codex', model: 'gpt-6-sol' });
  assert.equal(
    engine.requests.some(request => request.method === 'session/resume'),
    false,
    'the shell model must be correct before opening the saved chat',
  );
});

test('a notification-first conversation reads its exact engine mode before it is used', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine, { loadRetryMs: 10 });
  await client.call('server.getConfig', {});
  const session = engine.seed('notification-first', 'Scheduled', []);
  Object.assign(session, { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  let release;
  const pending = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'notification-first') await pending;
    return request(method, params);
  };
  engine.emitStatus('notification-first', 'running');
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'notification-first' });
  const shell = await client.stream('orchestration.subscribeShell', {});
  const rows = await shell.until(value => value.kind === 'snapshot');
  assert(rows.snapshot.threads.some(row => row.id === 'notification-first'), 'the running conversation remains reachable while access is pending');
  await assert.rejects(client.call('orchestration.forceStopThread', { threadId: 'notification-first', runId: 'run-live' }), /superseded/);
  await tick(20);
  release();
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
  assert.equal(snapshot.projection.thread.runtimeMode, 'full-access');
  session.runtimeMode = 'auto';
  engine.emitStatus('notification-first', 'idle');
  engine.setStatus('ready');
  const refreshed = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'auto');
  assert.equal(refreshed.projection.thread.runtimeMode, 'auto', 'later inventory reconciles a notification-created row');
  host.stop();
});

test('a notification-first row takes its running mode from the engine', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  await client.call('server.getConfig', {});
  Object.assign(engine.seed('first-running-mode', 'Running', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', runningRuntimeMode: 'full' });
  engine.emitFrame('first-running-mode', {});
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'first-running-mode' });
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
  assert.equal(snapshot.projection.thread.runtimeMode, 'full-access');
  host.stop();
});

test('a late inventory response cannot replace a newer notification mode', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  await client.call('server.getConfig', {});
  Object.assign(engine.seed('racing-list', 'Race', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const original = engine.request.bind(engine);
  let release, started;
  const gate = new Promise(resolve => { release = resolve; });
  const entered = new Promise(resolve => { started = resolve; });
  let first = true;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'racing-list' && first) {
      first = false; started(); await gate;
      return { session: { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' } };
    }
    return original(method, params);
  };
  engine.setStatus('ready');
  await entered;
  engine.emitStatus('racing-list', 'running');
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'racing-list' });
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
  release(); await tick(50);
  assert.equal(lastSnapshot(stream).projection.thread.runtimeMode, snapshot.projection.thread.runtimeMode);
  host.stop();
});

test('a later live or Home access response owns the session mode when older inventory finishes', async t => {
  for (const source of ['live status', 'Home']) await t.test(source, async () => {
    const engine = new FakeEngine();
    const id = 'access-read-order';
    const session = Object.assign(engine.seed(id, 'Chat', []), { executor: 'claude', runtimeMode: 'full', model: 'same-model' });
    const listed = Promise.withResolvers();
    const listReply = Promise.withResolvers();
    const foreground = Promise.withResolvers();
    const request = engine.request.bind(engine);
    let active = source === 'Home';
    engine.request = async (method, params) => {
      const response = await request(method, params);
      if (active && method === 'hoh/executor/access/get' && params.sessionId === id) {
        if (params.executor === 'codex') {
          session.runtimeMode = 'confirm';
          listed.resolve();
          await listReply.promise;
        } else foreground.resolve();
      }
      return response;
    };
    const { host, client } = connect(engine, { now: () => engine.clock, loadRetries: 0 });
    try {
      const shell = await client.stream('orchestration.subscribeShell', {});
      await shell.until(value => value.kind === 'snapshot');
      if (source === 'live status') {
        await client.call('orchestration.getThreadProjection', { threadId: id });
        active = true;
        await host.home.refreshImportedSessions([id]);
      }
      await listed.promise;
      if (source === 'live status') engine.emitStatus(id, 'idle');
      await foreground.promise;
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(host.thread(id).shell().runtimeMode, 'approval-required');
      listReply.resolve();
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(host.thread(id).shell().runtimeMode, 'approval-required');
    } finally { listReply.resolve(); host.stop(); client.close(); }
  });
});

test('a failed newer inventory read does not discard a pending exact notification mode', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  await client.call('server.getConfig', {});
  Object.assign(engine.seed('failed-list', 'Race', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const original = engine.request.bind(engine);
  let release, calls = 0;
  const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'failed-list') {
      calls++;
      if (calls === 1) await gate;
      else throw new Error('inventory unavailable');
    }
    return original(method, params);
  };
  engine.emitFrame('failed-list', {});
  engine.setStatus('ready');
  await tick(30);
  assert(calls >= 2);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'failed-list' });
  release();
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
  assert.equal(snapshot.projection.thread.runtimeMode, 'full-access');
  host.stop();
});

test('a failed cold access read does not treat cached executor or mode as current', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  Object.assign(engine.seed('known-claude', 'Known', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const entries = new Map([[mod.host.STORAGE_KEY, JSON.stringify({ version: 2, sessions: [
    { id: 'known-claude', title: 'Known', createdAt: 100, updatedAt: 200, executor: 'claude', model: 'claude-sonnet', mode: 'confirm', projectId: 'hoh-project' },
  ] })]]);
  const storage = { getItem: key => entries.get(key) ?? null, setItem: (key, value) => entries.set(key, value) };
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'known-claude') throw new Error('unavailable');
    return request(method, params);
  };
  const { client, host } = connect(engine, { storage });
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  const row = snapshot.snapshot.threads.find(thread => thread.id === 'known-claude');
  assert.equal(row.providerInstanceId, 'unknown');
  assert.equal(row.runtimeMode, 'unknown');
  const sent = await client.request('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'known-message', threadId: 'known-claude', messageId: 'known-message', text: 'hello', attachments: [], runtimeMode: 'approval-required' });
  assert.equal(sent._tag, 'Failure');
  assert.equal(engine.requests.some(entry => entry.method === 'session/prompt'), false);
  host.stop();
});

test('delayed discovery resolves closed Codex models before shell materialization', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-codex-default', 'Catalog default', []);
  engine.store.get('chat-codex-default').executor = 'codex';
  engine.seed('chat-codex-explicit', 'Persisted model', []);
  Object.assign(engine.store.get('chat-codex-explicit'), { executor: 'codex', model: 'gpt-persisted' });
  const request = engine.request.bind(engine);
  let releaseDiscovery;
  const discoveryMayFinish = new Promise(resolve => { releaseDiscovery = resolve; });
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/discover' && params.executor === 'codex') await discoveryMayFinish;
    return request(method, params);
  };

  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await tick(0);
  assert.equal(
    shell.values.some(value => value.kind === 'snapshot'),
    false,
    'a Codex row without a persisted model must wait for the provider catalog before publication',
  );
  releaseDiscovery();
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  const row = id => snapshot.snapshot.threads.find(thread => thread.id === id);
  assert.deepEqual(row('chat-codex-default').modelSelection, { instanceId: 'codex', model: 'gpt-6-sol' });
  assert.deepEqual(row('chat-codex-explicit').modelSelection, { instanceId: 'codex', model: 'gpt-persisted' });
  assert.equal(engine.requests.some(entry => entry.method === 'session/resume'), false);
});

test('a partial Codex catalog preserves a saved model outside the returned pages', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'still-selected' } } });
  engine.codexDiscovery.modelsComplete = false;
  engine.codexDiscovery.warning = 'Codex model list is incomplete. Retry discovery.';
  const { host, client } = connect(engine);
  t.after(() => host.stop());
  const config = await client.call('server.getConfig', {});
  assert.equal(config.settings.defaultModelSelection.model, 'still-selected');
  assert.equal(engine.requests.some(r => r.method === 'hoh/executor/select'), false);
});

test('a stale saved Codex model is replaced with and persists an available model', async () => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-removed' } } });
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  await tick(20);
  assert.deepEqual(engine.access.selected, { executor: 'codex', model: 'gpt-6-sol' });
  assert(engine.requests.some(request => request.method === 'hoh/executor/select'
    && request.params.executor === 'codex' && request.params.model === 'gpt-6-sol'));
  host.stop();
});

test('new chat with a first message, streamed answer, tool step, end of turn', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  const launched = await client.call('orchestration.launchThread', {
    commandId: 'cmd-1', threadId: 'thread-1', projectId: 'hoh-project', title: 'Hello', modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-t3-1', text: 'Посчитай файлы', attachments: [] },
  });
  assert.equal(launched.threadId, 'thread-1');
  assert.equal(launched.resumed, false);
  assert.deepEqual(engine.requests.filter(r => r.method === 'hoh/executor/select').map(r => r.params), [{ executor: 'claude', model: 'claude-opus' }]);
  const prompt = engine.requests.find(r => r.method === 'session/prompt').params;
  assert.deepEqual({ ...prompt, hohStopGeneration: undefined }, { sessionId: 'thread-1', messageId: 'm-t3-1', contentBlocks: [{ type: 'text', text: 'Посчитай файлы' }], memoryScope: {}, executorModel: 'claude-opus', interactionMode: 'default', hohStopGeneration: undefined });
  assert.equal(prompt.hohStopGeneration.generation, 0);
  assert.equal(prompt.hohStopGeneration.runId, 'run-m-t3-1');
  assert.equal(typeof prompt.hohStopGeneration.source, 'string');
  const user = launched.projection.turnItems.find(item => item.type === 'user_message');
  assert.equal(user.messageId, 'm-t3-1'); assert.equal(user.text, 'Посчитай файлы');
  assert.equal(launched.projection.runs[0].status, 'running');
  assert.equal(launched.projection.thread.modelSelection.model, 'claude-opus');

  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'thread-1', requestCompletionMarker: true });
  await thread.until(value => value.kind === 'synchronized');
  await tick(5); // the engine's echo of the message and turn/start
  assert.equal(itemsOf(lastSnapshot(thread)).filter(item => item.type === 'user_message').length, 1, 'the echo is not shown twice');

  engine.emitFrame('thread-1', { type: 'start', attemptId: 'reason-1', revision: 1, turn: 1, step: 1 });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'reason-1', revision: 1, index: 0, time: 1, chunk: { type: 'reasoning-delta', text: '' } });
  const thinkingStarted = await thread.until(value => value.kind === 'snapshot' && itemsOf(value).some(item => item.type === 'reasoning' && item.text === ''));
  const emptyReasoning = itemsOf(thinkingStarted).find(item => item.type === 'reasoning');
  assert.equal(emptyReasoning.streaming, true); assert.equal(emptyReasoning.status, 'running');
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'reason-1', revision: 1, index: 1, time: 2, chunk: { type: 'reasoning-delta', text: 'Обдумываю ' } });
  const thinking = await thread.until(value => value.kind === 'event' && value.event.type === 'turn-item.updated' && value.event.payload.text === 'Обдумываю ');
  const liveReasoning = thinking.event.payload;
  assert.equal(liveReasoning.streaming, true); assert.equal(liveReasoning.status, 'running');
  assert.equal(liveReasoning.id, emptyReasoning.id);
  assert.equal(lastSnapshot(thread), thinkingStarted, 'continuations do not send the full history again');

  // A text attempt may overlap the reasoning attempt; neither start retires the other.
  engine.emitFrame('thread-1', { type: 'start', attemptId: 'att-1', revision: 1, turn: 1, step: 1 });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'att-1', revision: 1, index: 0, time: 1, chunk: { type: 'text-delta', text: 'Сейчас ' } });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'att-1', revision: 1, index: 1, time: 2, chunk: { type: 'text-delta', text: 'посмотрю.' } });
  const streaming = await thread.until(value => value.kind === 'snapshot' && itemsOf(value).some(item => item.type === 'assistant_message' && item.text === 'Сейчас посмотрю.'));
  const live = itemsOf(streaming).find(item => item.type === 'assistant_message');
  assert.equal(live.streaming, true); assert.equal(live.status, 'running');
  assert.equal(itemsOf(streaming).find(item => item.type === 'reasoning').text, 'Обдумываю ');
  engine.emitFrame('thread-1', { type: 'end', attemptId: 'reason-1', revision: 1, index: 2, outcome: 'committed' });
  engine.emitFrame('thread-1', { type: 'end', attemptId: 'att-1', revision: 1, index: 2, outcome: 'completed' });
  engine.emitEvent('thread-1', 'assistant/message', { turn: 1, step: 1, message: { id: 'a1', content: [{ type: 'reasoning', text: 'Проверил.' }, { type: 'text', text: 'Сейчас посмотрю.' }] } });

  engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c1', name: 'Bash', arguments: JSON.stringify({ command: 'ls | wc -l' }) });
  const running = await thread.until(value => value.kind === 'snapshot' && itemsOf(value).some(item => item.type === 'command_execution'));
  const step = itemsOf(running).find(item => item.type === 'command_execution');
  assert.equal(step.input, 'ls | wc -l'); assert.equal(step.status, 'running');
  engine.emitEvent('thread-1', 'tool/result', { turn: 1, message: { toolCallId: 'c1', content: [{ type: 'text', text: '7\n' }] } });
  const done = await thread.until(value => value.kind === 'snapshot' && itemsOf(value).some(item => item.type === 'command_execution' && item.status === 'completed'));
  assert.equal(itemsOf(done).find(item => item.type === 'command_execution').output, '7\n');

  // The reverse start order is also independent: a later reasoning start cannot reset text.
  engine.emitFrame('thread-1', { type: 'start', attemptId: 'att-2', revision: 1, turn: 1, step: 2 });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'att-2', revision: 1, index: 0, time: 3, chunk: { type: 'text-delta', text: 'Файлов: ' } });
  engine.emitFrame('thread-1', { type: 'start', attemptId: 'reason-2', revision: 1, turn: 1, step: 2 });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'reason-2', revision: 1, index: 0, time: 4, chunk: { type: 'reasoning-delta', text: 'Сверяю.' } });
  engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'att-2', revision: 1, index: 1, time: 5, chunk: { type: 'text-delta', text: '7.' } });
  const reverse = await thread.until(value => value.kind === 'snapshot'
    && itemsOf(value).some(item => item.type === 'reasoning' && item.text === 'Сверяю.')
    && itemsOf(value).some(item => item.type === 'assistant_message' && item.text === 'Файлов: 7.'));
  assert.equal(itemsOf(reverse).find(item => item.type === 'assistant_message' && item.text === 'Файлов: 7.').streaming, true);
  engine.emitEvent('thread-1', 'assistant/message', { turn: 1, step: 2, message: { id: 'a2', content: [{ type: 'reasoning', text: 'Сверено.' }, { type: 'text', text: 'Файлов: 7.' }] } });
  engine.emitEvent('thread-1', 'turn/end', { reason: { kind: 'completed' } });
  const ended = await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'completed');
  const answers = itemsOf(ended).filter(item => item.type === 'assistant_message');
  assert.deepEqual(answers.map(item => [item.text, item.streaming, item.status]), [['Сейчас посмотрю.', false, 'completed'], ['Файлов: 7.', false, 'completed']]);
  const reasoning = itemsOf(ended).filter(item => item.type === 'reasoning');
  assert.deepEqual(reasoning.map(item => [item.text, item.streaming, item.status]), [['Проверил.', false, 'completed'], ['Сверено.', false, 'completed']]);
  assert.deepEqual(ended.projection.visibleTurnItems.map(row => row.item.type), ['user_message', 'reasoning', 'assistant_message', 'command_execution', 'assistant_message', 'reasoning']);
  assert(ended.snapshotSequence > 0);

  const row = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'thread-1' && value.thread.status === 'completed');
  assert.equal(row.thread.latestVisibleMessage.text, 'Файлов: 7.');
  assert.equal(row.thread.title, 'Hello');
});

test('only a published visual from this conversation mints a sandbox URL for the T3 timeline', async () => {
  const { htmlRenderFromToolItem } = await built.load('visual-output');
  const engine = new FakeEngine();
  const threadId = 'visual-chat';
  const attachmentId = 'html-' + '1'.repeat(32);
  const htmlRender = { attachmentId, title: 'Посещения сайта', height: 360 };
  const resource = { _tag: 'attachment', attachmentId, fileName: 'visits.html', mimeType: 'text/html', disposition: 'inline' };
  const url = 'hoh-preview://localhost/' + 'a'.repeat(48);
  const opened = [];
  engine.previewVisual = async input => { opened.push(input); return url; };
  const { client } = connect(engine);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'v0', threadId, projectId: 'hoh-project', title: 'Chart',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
  });
  const thread = await client.stream('orchestration.subscribeThread', { threadId });
  await thread.until(value => value.kind === 'snapshot');
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'v1', threadId, messageId: 'chart', text: 'Нарисуй график прямо в чате', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  const open = () => client.call('assets.createUrl', { resource });
  for (const [callId, failed] of [['first', true], ['second', false]]) {
    engine.emitEvent(threadId, 'tool/call', { turn: 1, callId, name: 'mcp__atelier_visuals__html_render',
      arguments: { html: '<canvas></canvas>', title: htmlRender.title, height: 360 } });
    engine.emitEvent(threadId, 'tool/result', { turn: 1, message: { toolCallId: callId, isError: failed,
      content: [{ type: 'text', text: JSON.stringify({ htmlRender }) }] } });
    const status = failed ? 'failed' : 'completed';
    const snap = await thread.until(v => v.kind === 'snapshot' && itemsOf(v).some(i => i.type === 'dynamic_tool' && i.status === status));
    const item = itemsOf(snap).find(i => i.type === 'dynamic_tool' && i.status === status);
    if (failed) {
      await assert.rejects(open());
      assert.equal(opened.length, 0);
    } else {
      assert.deepEqual(htmlRenderFromToolItem(item), htmlRender);
      assert.equal(item.input.html, undefined);
      assert.equal((await open()).relativeUrl, url);
      assert.deepEqual(opened, [{ sessionId: threadId, attachmentId }]);
    }
  }
});

test('Plan mode follows the T3 composer command and ExitPlanMode becomes its proposed-plan artifact', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'p0', threadId: 'thread-plan', projectId: 'hoh-project', title: 'Plan',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'plan',
  });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'thread-plan' });
  await thread.until(value => value.kind === 'snapshot');
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'p1', threadId: 'thread-plan', messageId: 'm-plan', text: 'Составь план', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(engine.requests.find(r => r.method === 'session/prompt').params.interactionMode, 'plan');
  engine.emitEvent('thread-plan', 'tool/call', { turn: 1, callId: 'exit-plan', name: 'ExitPlanMode', arguments: { plan: '# План\n\n1. Проверить код\n2. Внести правку' } });
  const planned = await thread.until(value => value.kind === 'snapshot' && value.projection.plans.length === 1 && value.projection.thread.interactionMode === 'plan');
  assert.equal(planned.projection.thread.interactionMode, 'plan');
  assert.equal(planned.projection.plans[0].status, 'active');
  assert.equal(planned.projection.turnItems.find(item => item.type === 'proposed_plan').markdown, '# План\n\n1. Проверить код\n2. Внести правку');
  engine.emitEvent('thread-plan', 'tool/call', { turn: 1, callId: 'exit-plan-2', name: 'ExitPlanMode', arguments: { plan: '# Новый план' } });
  const replanned = await thread.until(value => value.kind === 'snapshot' && value.projection.plans.length === 2);
  assert.deepEqual(replanned.projection.plans.map(plan => plan.status), ['superseded', 'active']);
  await client.call('orchestration.dispatchCommand', { type: 'thread.interaction-mode.set', commandId: 'p2', threadId: 'thread-plan', interactionMode: 'default' });
  const stillPlan = await client.call('orchestration.getThreadProjection', { threadId: 'thread-plan' });
  assert.equal(stillPlan.thread.interactionMode, 'plan');
  engine.emitEvent('thread-plan', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  const ordinary = await thread.until(value => value.kind === 'snapshot' && value.projection.thread.interactionMode === 'default');
  assert.equal(ordinary.projection.thread.interactionMode, 'default');
});

test('unknown interaction modes are rejected instead of becoming an ordinary prompt', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  await assert.rejects(() => client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'bad-create', threadId: 'thread-bad-mode', projectId: 'hoh-project', title: 'Bad',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'future-mode',
  }), /Unknown interaction mode/);
  assert.equal(engine.requests.some(request => request.method === 'session/prompt'), false);

  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'good-create', threadId: 'thread-known-mode', projectId: 'hoh-project', title: 'Known',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'plan',
  });
  await assert.rejects(() => client.call('orchestration.dispatchCommand', {
    type: 'thread.interaction-mode.set', commandId: 'bad-set', threadId: 'thread-known-mode', interactionMode: 'future-mode',
  }), /Unknown interaction mode/);
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'thread-known-mode' });
  assert.equal(projection.thread.interactionMode, 'plan');

  const accessSets = engine.requests.filter(request => request.method === 'hoh/executor/access/set').length;
  const prompts = engine.requests.filter(request => request.method === 'session/prompt').length;
  await assert.rejects(() => client.call('orchestration.launchThread', {
    commandId: 'bad-resume', threadId: 'thread-known-mode', projectId: 'hoh-project',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'full-access', interactionMode: 'future-mode',
    initialMessage: { messageId: 'bad-message', text: 'must not run', attachments: [] },
  }), /Unknown interaction mode/);
  assert.equal(engine.requests.filter(request => request.method === 'hoh/executor/access/set').length, accessSets);
  assert.equal(engine.requests.filter(request => request.method === 'session/prompt').length, prompts);
  const unchanged = await client.call('orchestration.getThreadProjection', { threadId: 'thread-known-mode' });
  assert.equal(unchanged.thread.interactionMode, 'plan');
  assert.equal(unchanged.thread.runtimeMode, 'approval-required');
});

test('Claude stream usage reaches T3 providerTurns with its exact context fill', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  await client.call('orchestration.launchThread', {
    commandId: 'u0', threadId: 'thread-usage', projectId: 'hoh-project', title: 'Usage',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    initialMessage: { messageId: 'm-usage', text: 'Покажи контекст', attachments: [] },
  });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'thread-usage' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent('thread-usage', 'plugin:hoh/context-usage', {
    usage: { inputTokens: 200, cacheCreationInputTokens: 40, cacheReadInputTokens: 60, outputTokens: 9 },
  });
  const live = await stream.until(value => value.kind === 'snapshot' && value.projection.providerTurns.length === 1);
  assert.equal(live.projection.providerTurns[0].status, 'running');
  assert.equal(live.projection.providerTurns[0].tokenUsage.usedTokens, 309);
  assert.equal(live.projection.providerTurns[0].tokenUsage.maxTokens, undefined);
  engine.emitEvent('thread-usage', 'turn/usage', {
    usage: { inputTokens: 200, cacheCreationInputTokens: 40, cacheReadInputTokens: 60, outputTokens: 9, maxTokens: 200_000 },
  });
  engine.emitEvent('thread-usage', 'turn/end', {
    reason: { kind: 'completed' },
    usage: { inputTokens: 200, cacheCreationInputTokens: 40, cacheReadInputTokens: 60, outputTokens: 9, maxTokens: 200_000 },
  });
  const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.providerTurns[0]?.status === 'completed' && value.projection.providerTurns[0]?.tokenUsage.maxTokens === 200_000);
  const usage = snapshot.projection.providerTurns[0].tokenUsage;
  assert.deepEqual(usage, { usedTokens: 309, maxTokens: 200_000, inputTokens: 300, cachedInputTokens: 60, outputTokens: 9, reasoningOutputTokens: 0, updatedAt: usage.updatedAt });
  assert.equal((usage.usedTokens / usage.maxTokens) * 100, 0.1545);
  const day = usage.updatedAt.slice(0, 10);
  const summary = await client.call('server.getUsageSummary', {
    sinceDay: day, untilDay: day, timeZone: 'UTC',
  });
  assert.equal(summary.buckets.length, 1);
  assert.deepEqual(summary.buckets[0].totals, {
    uncachedInputTokens: 200, cachedInputTokens: 60, cacheCreationTokens: 40,
    outputTokens: 9, reasoningTokens: 0,
  });
  assert.equal(summary.sources.find(source => source.fingerprint.provider === 'claude').distinctSessions, 1);
});

test('cold history restores usage from both plugin and legacy events', async () => {
  for (const eventType of ['plugin:hoh/context-usage', 'turn/usage']) {
    const id = 'cold-' + eventType;
    const engine = new FakeEngine();
    Object.assign(engine.seed(id, 'Usage', [
      ['turn/start', { turn: 1 }],
      ['user/message', { id: 'user', source: { kind: 'user' }, content: [{ type: 'text', text: 'hello' }] }],
      [eventType, { turn: 1, usage: { inputTokens: 200, cacheCreationInputTokens: 40, cacheReadInputTokens: 60, outputTokens: 9, maxTokens: 200_000 } }],
      ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ]), { executor: 'claude', runtimeMode: 'confirm' });
    const { client, host } = connectColdHistory(engine, id, {});
    try {
      const shell = await client.stream('orchestration.subscribeShell', {});
      await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === id));
      const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
      const snapshot = await stream.until(value => value.kind === 'snapshot' && value.projection.providerTurns.length === 1);
      assert.equal(snapshot.projection.providerTurns[0].tokenUsage.usedTokens, 309);
      assert.equal(snapshot.projection.providerTurns[0].tokenUsage.maxTokens, 200_000);
    } finally {
      host.stop();
      client.close();
    }
  }
});

test('the first send publishes a title before the prompt receipt and Claude refines it after the turn', { timeout: 5000 }, async () => {
  const launch = (client, id, text) => client.call('orchestration.launchThread', {
    commandId: 'title-' + id, threadId: id, projectId: 'hoh-project',
    title: text, generateTitle: true,
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    initialMessage: { messageId: 'm-' + id, text, attachments: [] },
  });

  const success = new FakeEngine(); const successRequest = success.request.bind(success);
  let releasePrompt;
  let promptStarted;
  const started = new Promise(resolve => { promptStarted = resolve; });
  success.request = (method, params) => {
    if (method === 'session/prompt') {
      return new Promise(resolve => {
        releasePrompt = () => resolve(successRequest(method, params));
        promptStarted();
      });
    }
    if (method === 'hoh/executor/title/generate') { success.requests.push({ method, params }); return Promise.resolve({ title: 'Context Window Indicator' }); }
    return successRequest(method, params);
  };
  const titleData = new Map();
  const titleStorage = { getItem: key => titleData.get(key) ?? null, setItem: (key, value) => titleData.set(key, value) };
  const successful = connect(success, { storage: titleStorage });
  const opening = 'Покажи заполнение контекста';
  const shell = await successful.client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  const sending = launch(successful.client, 'title-ok', opening);
  await Promise.race([started, sending]);
  await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'title-ok' && value.thread.title === opening);
  assert.equal(successful.host.home.entries().find(entry => entry.id === 'title-ok')?.title, opening);
  releasePrompt();
  assert.equal((await sending).projection.thread.title, opening);
  assert(!success.requests.some(request => request.method === 'hoh/executor/title/generate'));
  await finishTitleTurn(success, 'title-ok', 'Добавил индикатор заполнения контекста в чате.');
  assert.equal((await successful.client.call('orchestration.getThreadProjection', { threadId: 'title-ok' })).thread.title, 'Context Window Indicator');
  const titleCall = success.requests.find(request => request.method === 'hoh/executor/title/generate');
  assert.equal(titleCall.params.executor, 'claude');
  assert.equal(titleCall.params.sessionId, 'title-ok');
  assert.match(titleCall.params.prompt, /Include the known cause, trigger, or condition/);
  assert.deepEqual(titleExcerpts(titleCall.params.prompt), [
    { role: 'user', text: 'Покажи заполнение контекста' },
    { role: 'assistant', text: 'Добавил индикатор заполнения контекста в чате.' },
  ]);
  successful.host.stop();
  const reopenedTitle = connect(new FakeEngine({ store: success.store }));
  await reopenedTitle.host.start(); await tick(10);
  assert.equal((await reopenedTitle.client.call('orchestration.getThreadProjection', { threadId: 'title-ok' })).thread.title, 'Context Window Indicator');
  reopenedTitle.host.stop();

  const failed = new FakeEngine(); const failedRequest = failed.request.bind(failed);
  failed.request = (method, params) => method === 'hoh/executor/title/generate' ? Promise.reject(new Error('offline')) : failedRequest(method, params);
  const failure = connect(failed); await launch(failure.client, 'title-fail', 'Сохрани начало сообщения при ошибке');
  await finishTitleTurn(failed, 'title-fail');
  assert.equal((await failure.client.call('orchestration.getThreadProjection', { threadId: 'title-fail' })).thread.title, 'Сохрани начало сообщения при ошибке');

  const invalid = new FakeEngine(); const invalidRequest = invalid.request.bind(invalid);
  invalid.request = (method, params) => method === 'hoh/executor/title/generate'
    ? Promise.resolve({ title: 'Устранение повторяющейся проблемы' }) : invalidRequest(method, params);
  const rejected = connect(invalid);
  await launch(rejected.client, 'title-invalid', 'Please fix the login redirect after sign-in.');
  await finishTitleTurn(invalid, 'title-invalid');
  assert.equal((await rejected.client.call('orchestration.getThreadProjection', { threadId: 'title-invalid' })).thread.title, 'Please fix the login redirect after sign-in.');

  let finishTitle; const pending = new Promise(resolve => { finishTitle = resolve; });
  const stale = new FakeEngine(); const staleRequest = stale.request.bind(stale);
  stale.request = (method, params) => method === 'hoh/executor/title/generate' ? pending : staleRequest(method, params);
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const guarded = connect(stale, { storage });
  const awaitingTitle = await launch(guarded.client, 'title-stale', 'Первое имя');
  assert.equal(awaitingTitle.projection.thread.title, 'Первое имя');
  await finishTitleTurn(stale, 'title-stale');
  await guarded.client.call('orchestration.dispatchCommand', { type: 'thread.metadata.update', commandId: 'rename', threadId: 'title-stale', title: 'Моё название' });
  finishTitle({ title: 'Late Generated Title' }); await tick(5);
  assert.equal((await guarded.client.call('orchestration.getThreadProjection', { threadId: 'title-stale' })).thread.title, 'Моё название');

  const namedEngine = new FakeEngine();
  const named = connect(namedEngine, { storage });
  await named.client.call('orchestration.dispatchCommand', { type: 'thread.create', commandId: 'create-named', threadId: 'named-first', projectId: 'hoh-project', title: 'Draft', createdBy: 'user', creationSource: 'web', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null });
  await named.client.call('orchestration.dispatchCommand', { type: 'thread.metadata.update', commandId: 'name-first', threadId: 'named-first', title: 'Моё имя' });
  await named.client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'send-named', threadId: 'named-first', messageId: 'named-message', text: 'hello', attachments: [], runtimeMode: 'approval-required' });
  await tick(5);
  assert.equal((await named.client.call('orchestration.getThreadProjection', { threadId: 'named-first' })).thread.title, 'Моё имя');
  assert(!namedEngine.requests.some(request => request.method === 'hoh/executor/title/generate'));
  await named.client.call('orchestration.dispatchCommand', { type: 'thread.create', commandId: 'create-draft', threadId: 'unnamed-first', projectId: 'hoh-project', title: 'New chat' });
  await named.client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'send-draft', threadId: 'unnamed-first', messageId: 'draft-message', text: 'Проверь\nпредпросмотр изображений' });
  assert.equal((await named.client.call('orchestration.getThreadProjection', { threadId: 'unnamed-first' })).thread.title, 'Проверь предпросмотр изображений');
  named.host.stop();
});

test('sparkle reports an unavailable Codex route and keeps the original title until AI succeeds', async t => {
  const opening = 'Возьми себе в контекст';
  for (const journalTitle of [{ kind: 'pending', title: opening }, { kind: 'manual', title: 'Saved chat' }]) {
    await t.test(journalTitle.kind, async t => {
      const engine = new FakeEngine();
      const threadId = 'cold-codex-title';
      const reply = 'The project panel loses its selected workspace when the app restarts.';
      const session = engine.seed(threadId, journalTitle.title, [
        ['turn/start', { turn: 1 }],
        ['user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: opening }] }],
        ['assistant/message', { turn: 1, message: { id: 'reply', content: [{ type: 'text', text: reply }] } }],
        ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
      ]);
      Object.assign(session, { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
      const request = engine.request.bind(engine);
      engine.open.add(threadId);
      await request('session/chat-title/set', { sessionId: threadId, chatTitle: journalTitle });
      engine.open.delete(threadId);
      let generatedTitle;
      const prompts = [];
      engine.request = async (method, params) => {
        if (method !== 'hoh/executor/title/generate') return request(method, params);
        prompts.push(titleExcerpts(params.prompt));
        if (!generatedTitle) throw { code: 'chat-title-route-unavailable' };
        return { title: generatedTitle };
      };
      const { host, client } = connect(engine);
      t.after(() => { host.stop(); client.close(); });

      await assert.rejects(host.chatTitles.rename(threadId), { code: 'chat-title-route-unavailable' });
      assert.deepEqual(session.chatTitle, journalTitle);
      assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, journalTitle.title);

      generatedTitle = 'Потеря рабочего проекта';
      assert.equal(await host.chatTitles.rename(threadId), generatedTitle);
      assert.deepEqual(session.chatTitle, { kind: 'manual', title: generatedTitle });
      assert.equal(prompts.length, 2);
      assert(prompts.every(excerpts => excerpts.some(message => message.role === 'assistant' && message.text === reply)));
      assert(!engine.requests.some(request => request.method === 'session/prompt'));
    });
  }
});

async function codexTitleTurn(t, { automatic = true, completed = true } = {}) {
  const engine = new FakeEngine();
  const threadId = 'codex-title-readiness';
  const model = 'gpt-6-sol';
  const request = engine.request.bind(engine);
  const attempts = [];
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    assert.equal(params.sessionId, threadId);
    assert.equal(params.executor, 'codex');
    const attempt = Promise.withResolvers();
    attempts.push(attempt);
    return attempt.promise;
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const opening = 'Fix the chat title after Codex starts';
  await client.call('orchestration.launchThread', {
    commandId: 'launch', threadId, projectId: 'hoh-project', title: opening, generateTitle: automatic,
    modelSelection: { instanceId: 'codex', model }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'first', text: opening, attachments: [] },
  });
  if (completed) await finishTitleTurn(engine, threadId);
  else await tick(5); // Deliver the accepted user message while its first turn is still running.
  const recordRoute = (sessionId = threadId) => engine.emitEvent(threadId, 'plugin:external-harness/title-route', {
    sessionId, executor: 'codex', model, fingerprint: Array(32).fill(7),
  });
  return { engine, host, client, threadId, attempts, recordRoute };
}

test('a late verified Codex route retries the pending automatic chat title', async t => {
  for (const timing of ['after the refusal', 'during the request']) {
    await t.test(timing, async t => {
      const { engine, threadId, attempts, recordRoute } = await codexTitleTurn(t);
      assert.equal(attempts.length, 1);
      if (timing === 'during the request') recordRoute();
      attempts[0].reject({ code: 'chat-title-route-unavailable' });
      await tick(0);
      if (timing === 'after the refusal') {
        assert.equal(attempts.length, 1);
        assert.equal(engine.store.get(threadId).chatTitle.kind, 'pending');
        recordRoute();
        await tick(0);
      }
      assert.equal(attempts.length, 2);
      attempts[1].resolve({ title: 'Codex Chat Titles' });
      await tick(0);
      assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'automatic', title: 'Codex Chat Titles' });
    });
  }
});

test('replaying the same Codex route cannot retry a refused title again or replace a manual name', async t => {
  const { engine, client, threadId, attempts, recordRoute } = await codexTitleTurn(t);
  attempts[0].reject({ code: 'chat-title-route-unavailable' });
  await tick(0);
  const route = recordRoute();
  await tick(0);
  assert.equal(attempts.length, 2);
  attempts[1].reject({ code: 'chat-title-route-unavailable' });
  await tick(0);
  engine.notify('session.event', { sessionId: threadId, event: route });
  await tick(0);
  assert.equal(attempts.length, 2);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.metadata.update', commandId: 'manual-title', threadId, title: 'My title',
  });
  recordRoute();
  await tick(0);
  assert.equal(attempts.length, 2);
  assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'manual', title: 'My title' });
});

test('explicit Codex title generation retries within the same request when the route becomes ready', async t => {
  const { engine, host, threadId, attempts, recordRoute } = await codexTitleTurn(t, { automatic: false });
  const rename = host.chatTitles.rename(threadId);
  void rename.catch(() => {});
  await tick(0);
  assert.equal(attempts.length, 1);
  recordRoute();
  attempts[0].reject({ code: 'chat-title-route-unavailable' });
  await tick(0);
  assert.equal(attempts.length, 2);
  attempts[1].resolve({ title: 'Codex Chat Titles' });
  assert.equal(await rename, 'Codex Chat Titles');
  assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'manual', title: 'Codex Chat Titles' });
});

test('regeneration just after turn completion waits for the first Codex route after a refusal', async t => {
  const { host, threadId, attempts, recordRoute } = await codexTitleTurn(t, { automatic: false });
  const result = host.chatTitles.rename(threadId);
  void result.catch(() => {});
  await tick(0);
  attempts[0].reject({ code: 'chat-title-route-unavailable' });
  await tick(0);
  recordRoute();
  await tick(0);
  assert.equal(attempts.length, 2);
  attempts[1].resolve({ title: 'Codex Chat Titles' });
  assert.equal(await result, 'Codex Chat Titles');
});

test('a Codex title requested during the first turn waits for its own route until the user renames the chat', async t => {
  for (const action of ['route confirmed', 'turn completes first', 'user enters a title']) {
    await t.test(action, async t => {
      const { engine, host, client, threadId, attempts, recordRoute } = await codexTitleTurn(t, {
        automatic: false, completed: false,
      });
      let settled = false;
      const rename = host.chatTitles.rename(threadId);
      void rename.then(() => { settled = true; }, () => { settled = true; });
      await tick(0);
      assert.equal(attempts.length, 1);
      attempts[0].reject({ code: 'chat-title-route-unavailable' });
      await tick(0);
      recordRoute('parent-session');
      await tick(0);
      assert.equal(attempts.length, 1, 'a route inherited from the parent does not belong to this chat');
      assert.equal(settled, false);
      if (action === 'user enters a title') {
        await client.call('orchestration.dispatchCommand', {
          type: 'thread.metadata.update', commandId: 'type-a-name', threadId, title: 'My chosen title',
        });
        await tick(0);
        assert.equal(settled, true);
      }
      if (action === 'turn completes first') {
        engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
        await tick(0);
        assert.equal(settled, false);
      }
      recordRoute();
      await tick(0);
      if (action !== 'user enters a title') {
        assert.equal(attempts.length, 2);
        attempts[1].resolve({ title: 'Codex Chat Titles' });
        assert.equal(await rename, 'Codex Chat Titles');
        assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'manual', title: 'Codex Chat Titles' });
      } else {
        await rename;
        assert.equal(attempts.length, 1);
        assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'manual', title: 'My chosen title' });
      }
    });
  }
});

test('a photo without a caption gets a title from its completed reply', async t => {
  const scenarios = [
    { name: 'automatic', automatic: true },
    { name: 'automatic with an unavailable title route', automatic: true, routeUnavailable: true },
    { name: 'manual after an empty model response', automatic: false },
  ];
  for (const { name, automatic, routeUnavailable } of scenarios) {
    await t.test(name, async t => {
      const engine = new FakeEngine();
      const threadId = 'photo-only-title';
      const title = 'Login Redirect Loop';
      const reply = `### ${title}\n\nThe screenshot shows a redirect after login that returns to the same page.`;
      const content = [{ type: 'image', attachment: { sha256: 'test' } }];
      if (!automatic) content.push({ type: 'text', text: '[User attached one or more files without additional text. Respond using the conversation context and the attached files.]' });
      const events = [
        ['turn/start', { turn: 1 }],
        ['user/message', { id: 'photo', source: { kind: 'user' }, content }],
        ['assistant/message', { turn: 1, message: { id: 'reply', content: [{ type: 'text', text: reply }] } }],
        ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
      ];
      const request = engine.request.bind(engine);
      const prompts = [];
      engine.request = async (method, params) => {
        if (method !== 'hoh/executor/title/generate') return request(method, params);
        prompts.push(titleExcerpts(params.prompt));
        if (routeUnavailable) throw { code: 'chat-title-route-unavailable' };
        return { title: automatic ? title : '' };
      };
      const { host, client } = connect(engine);
      t.after(() => { host.stop(); client.close(); });
      if (automatic) {
        await client.call('orchestration.launchThread', {
          commandId: 'new-photo-chat', threadId, projectId: 'hoh-project', generateTitle: true,
          modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
        });
        for (const [type, data] of events) engine.emitEvent(threadId, type, data);
        await tick(0);
      } else {
        Object.assign(engine.seed(threadId, 'New chat', events), { executor: 'codex', model: 'gpt-6-sol' });
        assert.equal(await host.chatTitles.rename(threadId), title);
      }
      assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: automatic ? 'automatic' : 'manual', title });
      assert.deepEqual(prompts, [[{ role: 'user', text: '', imageOnly: true }, { role: 'assistant', text: reply }]]);
      assert(!engine.requests.some(request => request.method === 'session/prompt'));
    });
  }
});

test('sparkle can name a vague prompt with a screenshot after its turn completes', async t => {
  for (const ending of ['completed', 'aborted', 'engine lost', 'manual rename']) {
    await t.test(ending, async t => {
      const engine = new FakeEngine();
      const id = 'screenshot-title';
      const opening = 'Нужно уметь обрабатывать такое';
      const answer = 'Atelier отклоняет режим доступа Codex, запрещённый политикой.';
      Object.assign(engine.seed(id, 'New chat', []), { executor: 'codex', model: 'gpt-6-sol' });
      const request = engine.request.bind(engine);
      const firstAttempt = Promise.withResolvers();
      const prompts = [];
      engine.request = (method, params) => {
        if (method !== 'hoh/executor/title/generate') return request(method, params);
        prompts.push(titleExcerpts(params.prompt));
        if (prompts.length > 1) return Promise.resolve({ title: 'Ограничения доступа Codex' });
        firstAttempt.resolve();
        return Promise.resolve({ title: '' });
      };
      const { host, client } = connect(engine);
      t.after(() => { host.stop(); client.close(); });
      await client.call('orchestration.getThreadProjection', { threadId: id });
      engine.emitEvent(id, 'turn/start', { turn: 1 });
      engine.emitEvent(id, 'user/message', { id: 'screenshot', source: { kind: 'user' }, content: [
        { type: 'image', attachment: { sha256: 'test' } }, { type: 'text', text: opening },
      ] });
      engine.emitEvent(id, 'assistant/message', { turn: 1, message: {
        id: 'diagnosis', content: [{ type: 'text', text: answer }],
      } });
      const rename = host.chatTitles.rename(id);
      void rename.catch(() => {});
      await firstAttempt.promise;
      await client.call('orchestration.getThreadProjection', { threadId: id });
      assert.deepEqual(prompts, [[{ role: 'user', text: opening }]]);
      assert.equal(engine.store.get(id).chatTitle, undefined);

      if (ending === 'manual rename') {
        await client.call('orchestration.dispatchCommand', {
          type: 'thread.metadata.update', commandId: 'manual-name', threadId: id, title: 'Моё название',
        });
        engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
        await rename;
        assert.equal(engine.store.get(id).chatTitle.title, 'Моё название');
        assert.equal(prompts.length, 1);
      } else if (ending === 'engine lost') {
        engine.setStatus('restarting');
        await assert.rejects(rename, /superseded/);
        assert.equal(prompts.length, 1);
      } else {
        engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: ending } });
        if (ending === 'completed') {
          const title = await rename;
          assert.equal(title, 'Ограничения доступа Codex');
          assert.deepEqual(engine.store.get(id).chatTitle, { kind: 'manual', title });
          assert.deepEqual(prompts[1], [
            { role: 'user', text: opening }, { role: 'assistant', text: answer },
          ]);
          assert.equal(prompts.length, 2);
        } else {
          await assert.rejects(rename, /enough context/);
          assert.equal(engine.store.get(id).chatTitle, undefined);
          assert.equal(prompts.length, 1);
        }
      }
    });
  }
});

test('title regeneration uses the saved route and revision before reconnect inventory arrives', async t => {
  const engine = new FakeEngine();
  const id = 'regenerate-after-restart';
  Object.assign(engine.seed(id, 'Saved chat', [
    ['user/message', { id: 'saved', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix login redirect' }] }],
  ]), { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
  const previous = await engine.request('session/chat-title/set', {
    sessionId: id, chatTitle: { kind: 'manual', title: 'Earlier Diagnosis' },
  });
  const request = engine.request.bind(engine);
  let replacing = false;
  let inventoryStarted, releaseInventory;
  const waitingForInventory = new Promise(resolve => { inventoryStarted = resolve; });
  const inventoryMayFinish = new Promise(resolve => { releaseInventory = resolve; });
  t.after(releaseInventory);
  engine.request = async (method, params) => {
    if (replacing && method === 'session/list' && !params.sessionId) {
      const stale = await request(method, params);
      inventoryStarted();
      await inventoryMayFinish;
      return stale;
    }
    if (replacing && method === 'session/resume' && !params.preserveModel) {
      engine.store.get(id).model = engine.access.selected.model;
    }
    if (method === 'hoh/executor/title/generate') {
      assert.equal(engine.open.has(params.sessionId), true);
      assert.equal(engine.store.get(id).model, 'gpt-6-sol');
      assert.match(params.prompt, /Earlier Diagnosis/);
      return { title: 'Login Redirect' };
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
  await stream.until(value => value.kind === 'synchronized');
  assert.equal(engine.open.has(id), true);
  engine.open.clear();
  engine.access.selected = { executor: 'codex', model: 'another-model' };
  replacing = true;
  engine.setStatus('restarting');
  engine.setStatus('ready');
  await waitingForInventory;
  assert.equal(await host.chatTitles.rename(id), 'Login Redirect');
  assert.deepEqual(engine.requests.findLast(({ method }) => method === 'session/resume').params,
    { sessionId: id, preserveModel: true });
  assert(engine.requests.some(({ method, params }) => method === 'session/list' && params.sessionId === id));
  assert.equal(engine.requests.findLast(({ method }) => method === 'session/chat-title/set').params.expectedSeq, previous.seq);
  assert.deepEqual(engine.store.get(id).chatTitle, { kind: 'manual', title: 'Login Redirect' });
  releaseInventory();
  await tick(0);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, 'Login Redirect');
});

test('a Codex draft names the affected feature and trigger from a completed turn', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let finishTitle;
  engine.request = (method, params) => {
    if (method === 'session/prompt' && params.contentBlocks[0]?.text === 'Failed draft prompt') {
      return Promise.reject(new Error('transport down'));
    }
    if (method === 'hoh/executor/title/generate') {
      engine.requests.push({ method, params });
      return new Promise(resolve => { finishTitle = resolve; });
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const threadId = 'short-codex-title';
  try {
    const draft = await client.call('orchestration.launchThread', {
      commandId: 'create-short-title', threadId, projectId: 'hoh-project', title: 'Привет!', generateTitle: true,
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
      initialMessage: { messageId: 'greeting', text: 'Привет!', attachments: [] },
    });
    assert.equal(draft.projection.thread.title, 'Привет!');
    const send = (messageId, text) => client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: messageId, threadId, messageId, text, attachments: [],
    });
    await finishTitleTurn(engine, threadId);
    for (const [id, text] of [
      ['acknowledgement', 'Ну так делай'], ['continuation', 'Keep going'],
      ['sounds-good', 'Sounds good!'], ['all-right', 'All right'],
      ['of-course', 'Of course!'], ['da-konechno', 'Да, конечно'],
    ]) {
      await send(id, text);
      await finishTitleTurn(engine, threadId);
    }
    assert(!engine.requests.some(request => request.method === 'hoh/executor/title/generate'));
    await assert.rejects(send('failed', 'Failed draft prompt'), /transport down/);
    const opening = 'ОПЯТЬ СЛОМАЛОСЬ, МОЖЕШЬ РАЗ И НАВСЕГДА ИСКОРЕНИТЬ ЭТУ ПРОБЛЕМУ';
    const answer = 'Картинки в старых сообщениях пропадали при удалении временной папки /tmp. HoH теперь сохраняет копии.';
    await send('accepted', opening);
    assert(!engine.requests.some(request => request.method === 'hoh/executor/title/generate'));
    await finishTitleTurn(engine, threadId, answer);
    await send('next', 'Обнови зависимости проекта');
    await finishTitleTurn(engine, threadId);
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Привет!');
    const requests = engine.requests.filter(request => request.method === 'hoh/executor/title/generate');
    assert.deepEqual(requests.map(request => [request.params.executor, request.params.sessionId]), [['codex', threadId]]);
    assert.deepEqual(titleExcerpts(requests[0].params.prompt), [
      { role: 'user', text: 'Привет!' },
      { role: 'user', text: opening },
      { role: 'assistant', text: answer },
    ]);
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    const title = 'Пропажа картинок после очистки';
    finishTitle({ title });
    await stream.until(value => value.projection?.thread.title === title);
    assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'automatic', title });
  } finally {
    host.stop();
    client.close();
  }
});

test('regenerating a vague title retains the early diagnosis across later workflow updates', async t => {
  const engine = new FakeEngine();
  const id = 'vague-old-title';
  const opening = 'Ну так делай';
  const diagnosis = 'Старые сообщения ссылались на картинки в удалённой временной папке /tmp.';
  const user = (id, text) => ['user/message', { id, source: { kind: 'user' }, content: [{ type: 'text', text }] }];
  const assistant = (id, text) => ['assistant/message', { message: { id, content: [{ type: 'text', text }] } }];
  engine.seed(id, 'Устранение повторяющейся проблемы', [
    ['assistant/message', { interrupted: true, message: {
      id: 'discarded', content: [{ type: 'text', text: 'DIAGNOSIS_FROM_INTERRUPTED_TURN' }],
    } }],
    ['turn/start', { turn: 1 }],
    user('first', opening),
    assistant('diagnosis', 'Подробности проверки. '.repeat(350) + '\n```\nTOOL_OUTPUT\n```\n' + diagnosis),
    assistant('change', 'HoH сохраняет копии картинок в данных приложения.'),
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ['turn/start', { turn: 2 }],
    user('follow-up', 'Слей исправление в основную ветку'),
    assistant('checks', 'Локальные проверки прошли.'),
    assistant('merge', 'Исправление слито.'),
    ['turn/end', { turn: 2, reason: { kind: 'completed' } }],
  ]);
  const request = engine.request.bind(engine);
  const title = 'Пропажа картинок после очистки';
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    const excerpts = titleExcerpts(params.prompt);
    assert.deepEqual(excerpts[0], { role: 'user', text: opening });
    assert.equal(excerpts[1].role, 'assistant');
    assert(excerpts[1].text.endsWith(diagnosis));
    assert(!params.prompt.includes('TOOL_OUTPUT'));
    assert(!params.prompt.includes('DIAGNOSIS_FROM_INTERRUPTED_TURN'));
    assert(excerpts.some(excerpt => excerpt.role === 'user' && excerpt.text === 'Слей исправление в основную ветку'));
    assert.equal(excerpts.at(-1).text, 'Исправление слито.');
    return Promise.resolve({ title });
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  assert.equal(await host.chatTitles.rename(id), title);
  assert.deepEqual(engine.store.get(id).chatTitle, { kind: 'manual', title });
});

test('title excerpts use the journal outcome across split runs', () => {
  for (const kind of ['aborted', 'error']) {
    const thread = new mod.threads.ThreadModel({ id: 'split-title-turn', createdAt: 1000, model: 'default', mode: 'full' });
    thread.builtin = true;
    let seq = 0;
    const emit = (type, data) => thread.applyEvent({ seq: ++seq, type, time: 1000 + seq, data });
    const user = (id, text) => emit('user/message', { id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
    const assistant = (turn, id, text) => emit('assistant/message', { turn, message: { id, content: [{ type: 'text', text }] } });
    emit('turn/start', { turn: 1 });
    user('opening', 'Investigate the upload failure');
    assistant(1, 'early', 'Incorrect early diagnosis');
    user('steer', 'Check the directory permissions');
    assert.equal(thread.projection().runs[0].status, 'completed');
    emit('turn/end', { turn: 1, reason: { kind } });
    emit('turn/start', { turn: 2 });
    emit('agent/inbox/spliced', { inserted: [{
      id: 'follow-up', source: { kind: 'user' }, content: [{ type: 'text', text: 'Inspect the uploader logs' }],
    }] });
    user('follow-up', 'Inspect the uploader logs');
    assistant(1, 'late', 'Incorrect late diagnosis');
    emit('agent/inbox/spliced', { inserted: [{
      id: 'queued', source: { kind: 'user' }, content: [{ type: 'text', text: 'Review the deployment schedule' }],
    }] });
    assistant(2, 'confirmed', 'Cleanup removed the upload directory');
    emit('turn/end', { turn: 2, reason: { kind: 'completed' } });
    emit('turn/start', { turn: 3 });
    user('active', 'Trace the cleanup schedule');
    assistant(3, 'unfinished', 'The cleanup schedule changed last week');

    for (const excerpts of [thread.titleContext(), thread.titleContext(thread.latestTitleCompletionSeq)]) {
      assert(excerpts.some(message => message.role === 'user' && message.text === 'Inspect the uploader logs'));
      assert(!excerpts.some(message => message.text === 'Review the deployment schedule'));
      assert.deepEqual(excerpts.filter(message => message.role === 'assistant'), [
        { role: 'assistant', text: 'Cleanup removed the upload directory' },
      ]);
    }
    assert(thread.titleContext().some(message => message.text === 'Trace the cleanup schedule'));
    assert(!thread.titleContext(thread.latestTitleCompletionSeq).some(message => message.text === 'Trace the cleanup schedule'));
    user('queued', 'Review the deployment schedule');
    assert.deepEqual(
      thread.titleContext().map(message => message.text).filter(text =>
        text === 'Cleanup removed the upload directory' || text === 'Review the deployment schedule'),
      ['Cleanup removed the upload directory', 'Review the deployment schedule'],
    );
  }
});

test('automatic title context keeps the latest substantive task behind a short reply', async () => {
  const { selectTitleMessages } = await built.load('chat-title');
  const messages = [
    { role: 'user', text: 'Review the gallery' },
    { role: 'user', text: 'Fix uploader failures on expired login tokens' },
    { role: 'user', text: 'Go ahead' },
  ];
  assert.deepEqual(selectTitleMessages(messages, true), messages);
});

test('the shared title filter rejects acknowledgements and connector-only titles', async () => {
  const { shortGeneratedTitle, hasTitleSubject } = await built.load('chat-title');
  for (const reply of ['Sounds good', 'All right', 'Alright', 'Of course', 'Sure thing', 'Да, конечно', 'Да конечно']) {
    assert.equal(hasTitleSubject(reply), false);
    assert.equal(shortGeneratedTitle(reply), '');
  }
  assert.equal(hasTitleSubject('Sounds good. Fix the login redirect.'), true);
  assert.equal(hasTitleSubject('Sure thing, fix the login redirect.'), true);
  assert.equal(hasTitleSubject('Да, конечно. Исправь редирект.'), true);
  for (const fragment of ['and the', 'to the', 'и для', 'и с по', 'de la', 'à des']) {
    assert.equal(shortGeneratedTitle(fragment), '');
  }
  assert.equal(shortGeneratedTitle('Access to billing'), 'Access to billing');
  assert.equal(shortGeneratedTitle('Access to the dashboard'), 'Access to the dashboard');
  assert.equal(shortGeneratedTitle('Contrôle du trafic'), 'Contrôle du trafic');
  assert.equal(shortGeneratedTitle('Accès à la facturation'), 'Accès à la facturation');
  assert.equal(shortGeneratedTitle('Fix recurring issue'), '');
  assert.equal(shortGeneratedTitle('Login redirect loop in ui/src/host.ts'), 'Login redirect loop in ui/src/host.ts');
});

test('reopening a pending chat names a completed turn missed by the window', async t => {
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const engine = new FakeEngine();
  const threadId = 'pending-after-title-failure';
  const opening = 'Ну так делай, исправь предпросмотр изображений';
  const first = connect(engine, { storage });
  t.after(() => { first.host.stop(); first.client.close(); });
  await first.client.call('orchestration.launchThread', {
    commandId: 'launch-task', threadId, projectId: 'hoh-project', generateTitle: true,
    initialMessage: { messageId: 'task', text: opening, attachments: [] },
  });
  await tick(5);
  engine.store.get(threadId).title = opening;
  first.host.stop();
  const reply = 'Предпросмотр изображений не открывался после удаления временной папки.';
  engine.persist(threadId, 'assistant/message', { message: { id: 'closed-window', content: [{ type: 'text', text: reply }] } });
  engine.persist(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  for (const [turn, kind] of [[2, 'aborted'], [3, 'error']]) {
    engine.persist(threadId, 'turn/start', { turn });
    engine.persist(threadId, 'user/message', {
      id: 'follow-up-' + turn, source: { kind: 'user' }, content: [{ type: 'text', text: 'Keep going' }],
    });
    engine.persist(threadId, 'assistant/message', {
      turn, message: { id: kind, content: [{ type: 'text', text: 'Incorrect diagnosis from ' + kind + ' turn' }] },
    });
    engine.persist(threadId, 'turn/end', { turn, reason: { kind } });
  }

  const reopenedEngine = new FakeEngine({ store: engine.store });
  reopenedEngine.counter = engine.counter;
  const request = reopenedEngine.request.bind(reopenedEngine);
  reopenedEngine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    assert.deepEqual(titleExcerpts(params.prompt), [
      { role: 'user', text: opening },
      { role: 'assistant', text: reply },
    ]);
    return Promise.resolve({ title: 'Предпросмотр изображений' });
  };
  const { host, client } = connect(reopenedEngine);
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.projection?.thread.title === 'Предпросмотр изображений');
  const named = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { named.host.stop(); named.client.close(); });
  assert.equal((await named.client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Предпросмотр изображений');
});

test('a failed automatic title retries once using a newer successful turn', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const attempts = [];
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    return new Promise((resolve, reject) => attempts.push({ prompt: params.prompt, reject }));
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const threadId = 'retry-title-after-completion';
  await client.call('orchestration.launchThread', {
    commandId: 'launch', threadId, projectId: 'hoh-project', generateTitle: true,
    initialMessage: { messageId: 'first', text: 'Investigate the broken uploader', attachments: [] },
  });
  await finishTitleTurn(engine, threadId);
  assert.equal(attempts.length, 1);
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'follow-up', threadId, messageId: 'follow-up', text: 'Check the upload directory',
  });
  const diagnosis = 'The uploader loses its temporary directory after cleanup.';
  await finishTitleTurn(engine, threadId, diagnosis);
  const unfinishedPrompt = 'Investigate an unrelated database timeout';
  const unfinishedReply = 'The database connection pool was exhausted.';
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'unfinished', threadId, messageId: 'unfinished', text: unfinishedPrompt,
  });
  await tick(5);
  engine.emitEvent(threadId, 'assistant/message', {
    turn: 1, step: 1, message: { id: 'unfinished-answer', content: [{ type: 'text', text: unfinishedReply }] },
  });
  await tick(0);
  assert.equal(attempts.length, 1);
  assert(!attempts[0].prompt.includes(diagnosis));
  attempts[0].reject(new Error('Title request timed out'));
  await tick(0);
  assert.equal(attempts.length, 2);
  assert(titleExcerpts(attempts[1].prompt).some(message => message.role === 'assistant' && message.text === diagnosis));
  assert(!attempts[1].prompt.includes(unfinishedPrompt));
  assert(!attempts[1].prompt.includes(unfinishedReply));
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'aborted' } });
  attempts[1].reject(new Error('Title retry failed'));
  await tick(0);
  assert.equal(attempts.length, 2);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Investigate the broken uploader');
});

test('turning off automatic titles persists and explicit naming uses the bound chat even while off', async t => {
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const titleRequests = [];
  const cancellations = [];
  let acknowledgeCancellation;
  let refuseOpeningPrompt = true;
  engine.request = (method, params) => {
    if (method === 'session/prompt' && params.sessionId === 'no-title-seed' && refuseOpeningPrompt) {
      refuseOpeningPrompt = false;
      return Promise.reject(new Error('Prompt refused'));
    }
    if (method === 'hoh/executor/title/cancel') {
      cancellations.push(params.cancellationId);
      if (cancellations.length === 1) return new Promise(resolve => { acknowledgeCancellation = resolve; });
      if (cancellations.length === 2) return Promise.reject(new Error('Cancellation queue is full'));
      return Promise.resolve({ cancelled: true });
    }
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    return new Promise((resolve, reject) => titleRequests.push({ params, resolve, reject }));
  };
  const { host, client } = connect(engine, { storage });
  t.after(() => { host.stop(); client.close(); });
  const text = 'У CEO не открывается кабинет';
  const launch = (threadId, message = text, seed = message) => client.call('orchestration.launchThread', {
    commandId: 'title-' + threadId, threadId, projectId: 'hoh-project', title: seed, generateTitle: true,
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'm-' + threadId, text: message, attachments: [] },
  });

  const settings = host.chatTitles;
  assert.equal(settings.getEnabled(), true);
  const observed = [];
  const unsubscribe = settings.subscribe(() => observed.push([settings.getEnabled(), settings.getCancellationPending()]));
  await launch('pending-name');
  await finishTitleTurn(engine, 'pending-name');
  await launch('queued-name');
  await finishTitleTurn(engine, 'queued-name');
  assert.equal(titleRequests.length, 2);
  const firstAutomaticId = titleRequests[0].params.cancellationId;
  const secondAutomaticId = titleRequests[1].params.cancellationId;
  const batchId = firstAutomaticId.split('/')[0];
  assert.notEqual(firstAutomaticId, secondAutomaticId);
  assert.equal(secondAutomaticId.split('/')[0], batchId);
  let confirmed = false;
  const disabling = settings.setEnabled(false).then(() => { confirmed = true; });
  assert.deepEqual(cancellations, [batchId]);
  await tick(5);
  assert.equal(confirmed, false);
  acknowledgeCancellation({ cancelled: true });
  await disabling;
  const sendAgain = (messageId, message) => client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: messageId, threadId: 'pending-name', messageId, text: message,
  });
  await sendAgain('while-off', 'Добавь диагностику входа');
  await finishTitleTurn(engine, 'pending-name');
  assert.equal(titleRequests.length, 2);
  assert.deepEqual(engine.store.get('pending-name').chatTitle, { kind: 'pending', title: text });
  await settings.setEnabled(true);
  for (const request of titleRequests) request.resolve({ title: 'Недоступность кабинета CEO' });
  await tick(5);
  const projection = threadId => client.call('orchestration.getThreadProjection', { threadId });
  assert.notEqual((await projection('pending-name')).thread.title, 'Недоступность кабинета CEO');
  assert.notEqual((await projection('queued-name')).thread.title, 'Недоступность кабинета CEO');

  await launch('cancel-retry');
  await finishTitleTurn(engine, 'cancel-retry');
  await assert.rejects(settings.setEnabled(false), /Cancellation queue is full/);
  assert.equal(settings.getCancellationPending(), true);
  await settings.setEnabled(false);
  assert.equal(settings.getCancellationPending(), false);
  assert.equal(cancellations[1], cancellations[2]);
  titleRequests.at(-1).resolve({ title: 'Недоступность кабинета CEO' });
  assert.deepEqual(observed, [[false, true], [false, false], [true, false], [false, true], [false, false]]);
  unsubscribe();
  assert.equal((await launch('explicit-name')).projection.thread.title, text);
  await assert.rejects(launch('no-title-seed', text, ''), /Prompt refused/);
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'retry-opening', threadId: 'no-title-seed', messageId: 'retry-opening', text,
  });
  assert.deepEqual(engine.store.get('no-title-seed').chatTitle, { kind: 'automatic', title: text });
  assert.equal(titleRequests.length, 3);
  const reopened = connect(new FakeEngine({ store: engine.store }), { storage });
  t.after(() => { reopened.host.stop(); reopened.client.close(); });
  assert.equal(reopened.host.chatTitles.getEnabled(), false);

  const renaming = settings.rename('explicit-name');
  const duplicate = settings.rename('explicit-name');
  await tick(5);
  assert.equal(titleRequests.length, 4);
  assert.equal(titleRequests[3].params.executor, 'codex');
  assert.equal(titleRequests[3].params.sessionId, 'explicit-name');
  assert.notEqual(titleRequests[3].params.cancellationId, cancellations[0]);
  titleRequests[3].resolve({ title: 'Недоступность кабинета CEO' });
  assert.deepEqual(await Promise.all([renaming, duplicate]), ['Недоступность кабинета CEO', 'Недоступность кабинета CEO']);
  assert.equal((await projection('explicit-name')).thread.title, 'Недоступность кабинета CEO');

  const retry = settings.rename('explicit-name');
  const rejected = assert.rejects(retry, /valid chat title/);
  await tick(5);
  titleRequests[4].resolve({ title: 'Исправление ошибки' });
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'Исправление ошибки' });
  await rejected;
  assert.equal((await projection('explicit-name')).thread.title, 'Недоступность кабинета CEO');

  for (const [id, message, modelTitle, expected] of [
    ['formatted-title', 'Настрой лицо в MetaHuman', '«Лицо в MetaHuman».', 'Лицо в MetaHuman'],
    ['named-object', 'Делаю плагин «OpenSearch»', 'Плагин OpenSearch', 'Плагин OpenSearch'],
    ['named-dotnet', 'Update project ".NET"', 'Update .NET', 'Update .NET'],
    ['named-cpp', 'Fix module "C++"', 'C++ Module', 'C++ Module'],
    ['macos-release', 'Сборка приложения для macOS и релиз на GitHub', 'Релиз macOS на GitHub', 'Релиз macOS на GitHub'],
    ['named-article', 'Update project "The Who"', 'The Who', 'The Who'],
    ['several-named-objects', 'Compare module "Alpha" and module "Beta"', 'Module Comparison', 'Module Comparison'],
    ['title-connectors', 'Добавь уведомления о платежах Stripe', 'Уведомления о платежах', 'Уведомления о платежах'],
    ['title-french', 'Le tableau du PDG ne s’ouvre plus', 'Accès au tableau', 'Accès au tableau'],
    ['title-french-ascii', 'Configurer le serveur de production', 'Configuration du serveur', 'Configuration du serveur'],
    ['title-greek', 'Δεν ανοίγει ο πίνακας του διευθυντή', 'Πρόσβαση στον πίνακα', 'Πρόσβαση στον πίνακα'],
    ['title-spanish', 'Arregla el acceso a la oficina del director', 'Acceso al despacho', 'Acceso al despacho'],
    ['title-thai', 'ช่วยทดสอบระบบให้หน่อย', 'ทดสอบระบบ', 'ทดสอบระบบ'],
  ]) {
    await launch(id, message);
    const rename = settings.rename(id);
    await tick(5);
    titleRequests.at(-1).resolve({ title: modelTitle });
    assert.equal(await rename, expected);
    assert.equal((await projection(id)).thread.title, expected);
  }

  await launch('english-noun-phrase', 'Review login redirect behavior');
  const longEnglishTitle = settings.rename('english-noun-phrase');
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'Login Redirect After Password Reset' });
  await tick(5);
  assert.match(titleRequests.at(-1).params.prompt, /previous title was unusable/);
  titleRequests.at(-1).resolve({ title: 'Login redirect loop' });
  assert.equal(await longEnglishTitle, 'Login redirect loop');

  await launch('current-subject', 'Делаю плагин «OldSubject»');
  await tick(5);
  for (let index = 0; index < 6; index++) {
    engine.emitEvent('current-subject', 'user/message', {
      id: 'context-' + index, source: { kind: 'user' }, content: [{ type: 'text', text: 'Проверь модуль ' + index }],
    });
  }
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'subject-change', threadId: 'current-subject',
    messageId: 'subject-change', text: 'Проверь загрузку картинок', attachments: [],
  });
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'latest-ack', threadId: 'current-subject',
    messageId: 'latest-ack', text: 'Ну так делай', attachments: [],
  });
  await tick(5);
  const renamed = settings.rename('current-subject');
  await tick(5);
  assert.deepEqual(titleExcerpts(titleRequests.at(-1).params.prompt).map(excerpt => excerpt.text), [
    'Делаю плагин «OldSubject»', 'Проверь модуль 3', 'Проверь модуль 4', 'Проверь модуль 5',
    'Проверь загрузку картинок', 'Ну так делай',
  ]);
  titleRequests.at(-1).resolve({ title: 'Загрузка картинок' });
  assert.equal(await renamed, 'Загрузка картинок');

  const contextual = assert.rejects(settings.rename('current-subject'), /valid chat title/);
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'OldSubject' });
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'OldSubject' });
  await contextual;

  const unrelated = settings.rename('current-subject');
  const invalidName = assert.rejects(unrelated, /valid chat title/);
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'Unrelated' });
  await tick(5);
  titleRequests.at(-1).resolve({ title: 'Unrelated' });
  await invalidName;

  const previousRequests = titleRequests.length;
  await settings.setEnabled(true);
  await sendAgain('while-on', 'Проверь обработку ошибок');
  await finishTitleTurn(engine, 'pending-name');
  assert.equal(titleRequests.length, previousRequests + 1);
  assert.deepEqual(titleExcerpts(titleRequests.at(-1).params.prompt).map(excerpt => excerpt.text),
    [text, 'Проверь обработку ошибок']);
  titleRequests.at(-1).resolve({ title: 'Недоступность кабинета CEO' });
  await tick(5);
  assert.equal((await projection('pending-name')).thread.title, 'Недоступность кабинета CEO');
});

test('an unconfirmed automatic title cancellation can be retried after restart', async t => {
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let automaticId;
  engine.request = (method, params) => {
    if (method === 'hoh/executor/title/generate') {
      automaticId = params.cancellationId;
      return Promise.reject(new Error('Offline'));
    }
    if (method === 'hoh/executor/title/cancel') return Promise.reject(new Error('Offline'));
    return request(method, params);
  };
  const original = connect(engine, { storage });
  t.after(() => { original.host.stop(); original.client.close(); });
  await original.client.call('orchestration.launchThread', {
    commandId: 'cancel', threadId: 'cancel', projectId: 'hoh-project', generateTitle: true,
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'cancel-message', text: 'Fix login redirect', attachments: [] },
  });
  await finishTitleTurn(engine, 'cancel');
  assert.equal(typeof automaticId, 'string');
  await assert.rejects(original.host.chatTitles.setEnabled(false), /Offline/);
  original.host.stop();

  const restartedEngine = new FakeEngine({ store: engine.store });
  const restartedRequest = restartedEngine.request.bind(restartedEngine);
  let cancellationId;
  restartedEngine.request = (method, params) => {
    if (method !== 'hoh/executor/title/cancel') return restartedRequest(method, params);
    cancellationId = params.cancellationId;
    return Promise.resolve({ cancelled: true });
  };
  const restarted = connect(restartedEngine, { storage });
  t.after(() => { restarted.host.stop(); restarted.client.close(); });
  assert.equal(restarted.host.chatTitles.getEnabled(), false);
  assert.equal(restarted.host.chatTitles.getCancellationPending(), true);
  await restarted.host.chatTitles.setEnabled(false);
  assert.equal(cancellationId, automaticId.split('/')[0]);
  assert.equal(restarted.host.chatTitles.getCancellationPending(), false);
  const confirmed = connect(new FakeEngine({ store: engine.store }), { storage });
  t.after(() => { confirmed.host.stop(); confirmed.client.close(); });
  assert.equal(confirmed.host.chatTitles.getEnabled(), false);
  assert.equal(confirmed.host.chatTitles.getCancellationPending(), false);
});

test('executor naming accepts code and URLs without synthetic image references', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const titleCalls = [];
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    titleCalls.push(params);
    if (titleCalls.length % 2 === 1) return Promise.reject(new Error('Offline'));
    return Promise.resolve({ title: 'Input Review' });
  };
  const { host, client } = connect(engine, { storage });
  t.after(() => { host.stop(); client.close(); });
  for (const [threadId, content, seed] of [
    ['title-code', '```js\nconsole.log(1);\n```', 'Code sample'],
    ['title-url', 'https://example.com/reference', 'Reference URL'],
  ]) {
    const launched = await client.call('orchestration.launchThread', {
      commandId: threadId, threadId, projectId: 'hoh-project', generateTitle: true,
      title: seed + ' ![picture](t3-context://v1/image/image_1)',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
      initialMessage: { messageId: 'm-' + threadId, text: content + ' ![picture](t3-context://v1/image/image_1)', attachments: [] },
    });
    assert.equal(launched.projection.thread.title, seed);
    await finishTitleTurn(engine, threadId);
    const reopened = connect(new FakeEngine({ store: engine.store }), { storage });
    t.after(() => { reopened.host.stop(); reopened.client.close(); });
    assert.equal((await reopened.client.call('orchestration.getThreadProjection', { threadId })).thread.title, seed);
    assert.equal(titleCalls.at(-1).sessionId, threadId);
    assert(titleCalls.at(-1).prompt.includes(JSON.stringify([{ role: 'user', text: content }])));
    assert.equal(await host.chatTitles.rename(threadId), 'Input Review');
    assert(titleCalls.at(-1).prompt.includes(JSON.stringify([{ role: 'user', text: content }])));
    assert(!titleCalls.at(-1).prompt.includes('t3-context://'));
  }
  assert.equal(titleCalls.length, 4);
});

test('the first prompt names a side chat reopened with an empty journal after its seed', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/title/generate'
    ? Promise.resolve({ title: 'Side Topic' }) : request(method, params);
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const modelSelection = { instanceId: 'claudeAgent', model: 'claude-sonnet' };
  await client.call('orchestration.launchThread', {
    commandId: 'parent-chat', threadId: 'parent-chat', projectId: 'hoh-project', title: 'Parent chat',
    modelSelection, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'parent-prompt', text: 'Main conversation', attachments: [] },
  });
  engine.emitEvent('parent-chat', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'create-side-chat', sourceThreadId: 'parent-chat', targetThreadId: 'new-side-chat',
    sourcePoint: { type: 'latest_stable' }, title: 'Side chat', sideChat: true,
  });
  assert.deepEqual(engine.store.get('new-side-chat').chatTitle, { kind: 'pending', title: 'Side chat' });
  host.stop();
  client.close();
  engine.open.clear();
  const reopened = connect(engine);
  t.after(() => { reopened.host.stop(); reopened.client.close(); });
  await reopened.client.call('orchestration.launchThread', {
    commandId: 'side-prompt', threadId: 'new-side-chat', projectId: 'hoh-project', generateTitle: true,
    modelSelection, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'side-message', text: 'Discuss the side topic', attachments: [] },
  });
  await finishTitleTurn(engine, 'new-side-chat');
  const projection = await reopened.client.call('orchestration.getThreadProjection', { threadId: 'new-side-chat' });
  assert.equal(projection.thread.title, 'Side Topic');
});

test('a side chat can open and send while the parent is still answering its first prompt', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'session/wait'
    ? Promise.reject(new Error('The active parent must not be made to wait.'))
    : request(method, params);
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  await client.call('orchestration.launchThread', {
    commandId: 'first-turn-parent', threadId: 'first-turn-parent', projectId: 'hoh-project', title: 'First turn',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'first-task', text: 'Keep the original task in this branch.', attachments: [] },
  });
  await new Promise(resolve => setTimeout(resolve, 0));
  engine.emitStatus('first-turn-parent', 'running');
  engine.emitEvent('first-turn-parent', 'tool/call', { turn: 1, step: 1, callId: 'main-tool', name: 'bash', arguments: '{"command":"echo running in the parent"}' });
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'first-turn-side', sourceThreadId: 'first-turn-parent', targetThreadId: 'first-turn-side-chat',
    sourcePoint: { type: 'latest_stable' }, title: 'Side chat', sideChat: true,
  });
  const inherited = engine.store.get('first-turn-side-chat').events;
  assert(inherited.some(event =>
    event.type === 'user/message' && event.data.content?.some(block => block.text === 'Keep the original task in this branch.')),
  'the selected branch must include the first task');
  assert.equal(inherited.some(event => event.type === 'tool/call'), false);
  const child = await client.call('orchestration.getThreadProjection', { threadId: 'first-turn-side-chat' });
  assert.equal(child.thread.lineage.sideChat, true);
  assert.equal(child.messages.length, 0, 'the copied prompt is for provider context');
  await client.call('orchestration.launchThread', {
    commandId: 'independent-side-prompt', threadId: 'first-turn-side-chat', projectId: 'hoh-project',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'only-in-side', text: 'Discuss the side topic', attachments: [] },
  });
  const sideSend = engine.requests.findLast(item => item.method === 'session/prompt');
  assert.equal(sideSend.params.sessionId, 'first-turn-side-chat');
  const parent = await client.call('orchestration.getThreadProjection', { threadId: 'first-turn-parent' });
  assert.equal(parent.runs[0].status, 'running');
  assert.equal(engine.requests.some(item => item.method === 'session/cancel'), false);
});

test('an unacknowledged opening title write does not block the prompt and can retry', { timeout: 3000 }, async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let failWrite;
  let writes = 0;
  engine.request = (method, params) => {
    if (method === 'session/chat-title/set' && ++writes === 1) {
      return new Promise((_, reject) => { failWrite = reject; });
    }
    return request(method, params);
  };
  const { client, host } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const threadId = 'title-write-failure';
  await client.call('orchestration.launchThread', {
    commandId: 'launch', threadId, projectId: 'hoh-project', generateTitle: true,
    initialMessage: { messageId: 'message', text: 'Investigate the broken uploader', attachments: [] },
  });
  assert.equal(typeof failWrite, 'function');
  assert(engine.requests.some(call => call.method === 'session/prompt'));
  failWrite(new Error('Title write timed out'));
  await tick(5);
  assert.deepEqual(engine.store.get(threadId).chatTitle, { kind: 'pending', title: 'Investigate the broken uploader' });
});

test('automatic title cancellation is reconciled on either side of the journal commit', { timeout: 3000 }, async t => {
  for (const [action, commitBeforeCancel] of [['disable', false], ['disable', true], ['archive', false]]) {
    const engine = new FakeEngine();
    const request = engine.request.bind(engine);
    let release;
    let saving;
    const startedSaving = new Promise(resolve => { saving = resolve; });
    engine.request = async (method, params) => {
      if (method === 'hoh/executor/title/generate') return { title: 'Uploader Repair' };
      if (method !== 'session/chat-title/set' || params.chatTitle.kind !== 'automatic') return request(method, params);
      const saved = commitBeforeCancel ? await request(method, params) : undefined;
      await new Promise(resolve => { release = resolve; saving(); });
      return saved ?? request(method, params);
    };
    const values = new Map();
    const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
    const { client, host } = connect(engine, { storage });
    t.after(() => { host.stop(); client.close(); });
    const threadId = 'title-cancel';
    await client.call('orchestration.launchThread', {
      commandId: 'launch', threadId, projectId: 'hoh-project', generateTitle: true,
      initialMessage: { messageId: 'message', text: 'Investigate the broken uploader', attachments: [] },
    });
    await finishTitleTurn(engine, threadId);
    await startedSaving;
    if (action === 'archive') {
      await client.call('orchestration.dispatchCommand', { type: 'thread.archive', commandId: 'archive', threadId });
    } else {
      await host.chatTitles.setEnabled(false);
    }
    release();
    await tick(5);
    const expected = commitBeforeCancel ? 'Uploader Repair' : 'Investigate the broken uploader';
    assert.equal(engine.store.get(threadId).chatTitle.title, expected);
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, expected);
  }
});

test('a rejected title save recovers the authoritative title after a lost acknowledgement', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let attempts = 0;
  let dropped = false;
  const notify = engine.notify.bind(engine);
  engine.notify = (method, params) => {
    if (!dropped && params.event?.type === 'plugin:hoh-window/chat-title' && params.event?.data?.kind === 'automatic') {
      dropped = true;
      return;
    }
    notify(method, params);
  };
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/title/generate') return { title: ++attempts === 1 ? 'Uploader Repair' : 'Upload Diagnostics' };
    const result = await request(method, params);
    if (method === 'session/chat-title/set' && params.chatTitle.kind === 'automatic' && attempts === 1) throw new Error('Lost title receipt');
    return result;
  };
  const { client, host } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const threadId = 'lost-title-receipt';
  await client.call('orchestration.launchThread', {
    commandId: 'launch', threadId, projectId: 'hoh-project', generateTitle: true,
    initialMessage: { messageId: 'message', text: 'Investigate the broken uploader', attachments: [] },
  });
  await finishTitleTurn(engine, threadId);
  assert.equal(engine.store.get(threadId).chatTitle.title, 'Uploader Repair');
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Investigate the broken uploader');
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'follow-up', threadId, messageId: 'follow-up', text: 'Repair the uploader',
  });
  await finishTitleTurn(engine, threadId);
  assert.equal(attempts, 2);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Uploader Repair');
});

test('a loaded chat reconciles its durable title after reconnect and ignores stale inventory', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const id = 'reconnect-title';
  const session = engine.seed(id, 'Original prompt', [
    ['user/message', { id: 'original', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix the uploader' }] }],
  ]);
  const { client, host } = connect(engine, { loadRetries: 0 });
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
  await stream.until(value => value.kind === 'synchronized');
  assert.equal(lastSnapshot(stream).projection.thread.title, 'Original prompt');

  engine.setStatus('restarting');
  session.chatTitle = { kind: 'automatic', title: 'Uploader Repair' };
  session.chatTitleSeq = engine.persist(id, 'plugin:hoh-window/chat-title', { ...session.chatTitle, sessionId: id }).seq;
  engine.setStatus('ready');
  await stream.until(value => value.projection?.thread.title === 'Uploader Repair');

  const request = engine.request.bind(engine);
  const stale = await request('session/list', {});
  await request('session/chat-title/set', { sessionId: id, chatTitle: { kind: 'manual', title: 'Manual uploader notes' } });
  await stream.until(value => value.projection?.thread.title === 'Manual uploader notes');

  let inventoryProcessed;
  const processed = new Promise(resolve => { inventoryProcessed = resolve; });
  engine.request = (method, params) => {
    if (method === 'session/list') return Promise.resolve(stale);
    if (method === 'hoh/executor/access/get' && params.sessionId === id) inventoryProcessed();
    return request(method, params);
  };
  engine.setStatus('ready');
  await processed;
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, 'Manual uploader notes');
});

test('a replacement engine rolls back lost title events and can reuse their sequence', { timeout: 5000 }, async t => {
  for (const durable of [{ kind: 'pending', title: 'New chat' }, { kind: 'manual', title: 'Durable uploader notes' }, undefined]) {
    const engine = new FakeEngine();
    const id = 'title-crash';
    const session = engine.seed(id, 'Original prompt', [
      ['user/message', { id: 'original', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix the uploader' }] }],
    ]);
    if (durable) {
      session.chatTitle = durable;
      session.chatTitleSeq = engine.persist(id, 'plugin:hoh-window/chat-title', { ...durable, sessionId: id }).seq;
    }
    const saved = new Map();
    const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
    const { client, host } = connect(engine, { storage });
    t.after(() => { host.stop(); client.close(); });
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
    await stream.until(value => value.kind === 'synchronized');
    const seq = session.events.length;
    engine.notify('session.event', { sessionId: id, event: {
      seq, type: 'plugin:hoh-window/chat-title', data: { sessionId: id, kind: 'manual', title: 'Unflushed uploader notes' },
    } });
    await stream.until(value => value.projection?.thread.title === 'Unflushed uploader notes');

    const afterCrash = stream.values.length;
    engine.setStatus('restarting');
    engine.open.clear();
    engine.setStatus('ready');
    await stream.until(value => value.projection?.thread.title === (durable?.title ?? 'Original prompt'), afterCrash);
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.metadata.update', commandId: 'rename-after-crash', threadId: id, title: 'New uploader notes',
    });
    assert.equal(session.chatTitleSeq, seq);
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, 'New uploader notes');
  }
});

test('an unread journal preserves a loaded title until inventory can confirm its absence', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const id = 'unread-title';
  const session = engine.seed(id, 'Original prompt', []);
  const request = engine.request.bind(engine);
  const { client, host } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
  await stream.until(value => value.kind === 'synchronized');
  engine.notify('session.event', { sessionId: id, event: {
    seq: session.events.length, type: 'plugin:hoh-window/chat-title',
    data: { sessionId: id, kind: 'manual', title: 'Last known title' },
  } });
  await stream.until(value => value.projection?.thread.title === 'Last known title');

  let inventoryProcessed;
  const processed = new Promise(resolve => { inventoryProcessed = resolve; });
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/list') return { sessions: [{ ...result.sessions[0], title: '', chatTitleRead: undefined }] };
    if (method === 'hoh/executor/access/get' && params.sessionId === id) inventoryProcessed();
    return result;
  };
  engine.setStatus('restarting');
  engine.setStatus('ready');
  await processed;
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, 'Last known title');

  engine.request = request;
  const afterReadFailure = stream.values.length;
  engine.setStatus('ready');
  await stream.until(value => value.projection?.thread.title === 'Original prompt', afterReadFailure);
});

test('a window restart rolls back an unflushed first title and can retry generation', async t => {
  const engine = new FakeEngine();
  const id = 'cached-unflushed-title';
  const session = engine.seed(id, 'New chat', [
    ['user/message', { id: 'original', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix the uploader' }] }],
  ]);
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const { client, host } = connect(engine, { storage });
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id, requestCompletionMarker: true });
  await stream.until(value => value.kind === 'synchronized');
  assert.equal(lastSnapshot(stream).projection.thread.title, 'New chat');
  engine.notify('session.event', { sessionId: id, event: {
    seq: session.events.length, type: 'plugin:hoh-window/chat-title',
    data: { sessionId: id, kind: 'automatic', title: 'Unflushed Uploader' },
  } });
  await stream.until(value => value.projection?.thread.title === 'Unflushed Uploader');
  host.stop();
  client.close();

  session.title = 'Fix the uploader';
  const replacement = new FakeEngine({ store: engine.store });
  const request = replacement.request.bind(replacement);
  replacement.request = (method, params) => method === 'hoh/executor/title/generate'
    ? Promise.resolve({ title: 'Uploader Repair' }) : request(method, params);
  const reopened = connect(replacement, { storage });
  t.after(() => { reopened.host.stop(); reopened.client.close(); });
  const projection = () => reopened.client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal((await projection()).thread.title, 'New chat');
  const recovered = await reopened.client.stream('orchestration.subscribeThread', { threadId: id });
  await reopened.client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'retry-title', threadId: id, messageId: 'retry-message',
    text: 'Investigate the upload failure', runtimeMode: 'approval-required',
  });
  await finishTitleTurn(replacement, id);
  await recovered.until(value => value.projection?.thread.title === 'Uploader Repair');
  assert.deepEqual(session.chatTitle, { kind: 'automatic', title: 'Uploader Repair' });
});

test('a replacement engine title observed during inventory wins over that inventory', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const id = 'title-during-reconnect';
  engine.seed(id, 'Original prompt', []);
  engine.open.add(id);
  const request = engine.request.bind(engine);
  const first = { kind: 'manual', title: 'Original uploader notes' };
  await request('session/chat-title/set', { sessionId: id, chatTitle: first });
  const { client, host } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  await client.call('orchestration.getThreadProjection', { threadId: id });

  const stale = await request('session/list', {});
  let finishInventory;
  let inventoryProcessed;
  const started = new Promise(resolve => {
    engine.request = (method, params) => {
      if (method === 'session/list') return new Promise(finish => { finishInventory = finish; resolve(); });
      if (method === 'hoh/executor/access/get' && params.sessionId === id) inventoryProcessed?.();
      return request(method, params);
    };
  });
  engine.setStatus('restarting');
  engine.setStatus('ready');
  await started;
  await request('session/chat-title/set', { sessionId: id, chatTitle: { kind: 'manual', title: 'Current uploader notes' } });
  const processed = new Promise(resolve => { inventoryProcessed = resolve; });
  finishInventory(stale);
  await processed;
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, 'Current uploader notes');
});

test('a cold manual rename preserves the chat model when the global model differs', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'claude', model: 'claude-opus' } } });
  const id = 'cold-title';
  const session = engine.seed(id, 'Original prompt', []);
  session.model = 'claude-sonnet';
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.metadata.update', commandId: 'cold-rename', threadId: id, title: 'Uploader notes',
  });
  assert.equal(session.chatTitle.title, 'Uploader notes');
  assert.equal(session.model, 'claude-sonnet');
  assert.equal(engine.open.has(id), false);
  assert.equal(engine.requests.some(({ method }) => method === 'session/resume'), false);
});

test('manual rename uses the durable revision while reconnect inventory is delayed', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const id = 'read-only-title';
  engine.seed(id, 'Original prompt', [
    ['user/message', { id: 'original', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix the uploader' }] }],
  ]);
  const request = engine.request.bind(engine);
  engine.open.add(id);
  await request('session/chat-title/set', { sessionId: id, chatTitle: { kind: 'manual', title: 'Saved uploader notes' } });
  engine.open.clear();
  let refusal = { code: 'refused', message: 'Rename refused' };
  let delayInventory;
  let inventoryProcessed;
  engine.request = (method, params) => {
    if (method === 'session/chat-title/set' && refusal) return Promise.reject(refusal);
    if (method === 'session/list' && !params.sessionId && delayInventory) {
      const delay = delayInventory;
      delayInventory = undefined;
      return request(method, params).then(snapshot => delay(snapshot));
    }
    if (method === 'hoh/executor/access/get' && params.sessionId === id) inventoryProcessed?.();
    return request(method, params);
  };
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const original = connect(engine, { storage });
  t.after(() => { original.host.stop(); original.client.close(); });
  const rename = (client, title) => client.call('orchestration.dispatchCommand', {
    type: 'thread.metadata.update', commandId: title, threadId: id, title,
  });
  const title = async client => (await client.call('orchestration.getThreadProjection', { threadId: id })).thread.title;
  assert.equal(await title(original.client), 'Saved uploader notes');
  await assert.rejects(rename(original.client, 'Unrelated refusal'));
  refusal = { code: 'session-write-lease-unavailable', message: 'Write lease held' };
  let releaseInventory;
  const inventoryStarted = new Promise(resolve => {
    delayInventory = snapshot => new Promise(finish => {
      releaseInventory = () => finish(snapshot);
      resolve();
    });
  });
  engine.open.clear();
  engine.setStatus('restarting');
  engine.setStatus('ready');
  await inventoryStarted;
  const requestStart = engine.requests.length;
  await rename(original.client, 'Local uploader notes');
  assert.deepEqual(engine.requests.slice(requestStart).filter(({ method }) => method === 'session/list'),
    [{ method: 'session/list', params: { sessionId: id } }]);
  assert.equal(await title(original.client), 'Local uploader notes');
  const processed = new Promise(resolve => { inventoryProcessed = resolve; });
  releaseInventory();
  await processed;
  assert.equal(await title(original.client), 'Local uploader notes');
  assert.equal(engine.store.get(id).chatTitle.title, 'Saved uploader notes');
  original.host.stop(); original.client.close();

  const reopened = connect(engine, { storage });
  t.after(() => { reopened.host.stop(); reopened.client.close(); });
  assert.equal(await title(reopened.client), 'Local uploader notes');
  refusal = undefined;
  await rename(reopened.client, 'Saved uploader notes');
  assert.equal(await title(reopened.client), 'Saved uploader notes');
  engine.store.delete(id);
  engine.open.clear();
  engine.setStatus('restarting');
  refusal = { code: 'session-write-lease-unavailable', message: 'Write lease held' };
  await assert.rejects(rename(reopened.client, 'Deleted chat'));
});

test('a follow-up message goes to the same chat; Stop is the engine\'s cancel and the run ends interrupted', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'c0', threadId: 'thread-2', projectId: 'hoh-project', title: 'Second', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null,
  });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'thread-2' });
  await thread.until(value => value.kind === 'snapshot');
  const result = await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'c1', threadId: 'thread-2', messageId: 'm-2', text: 'Долгая задача', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert(Number.isInteger(result.sequence));
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');
  await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'c2', threadId: 'thread-2' });
  assert.equal(engine.cancelled, 1);
  engine.emitEvent('thread-2', 'turn/end', { reason: { kind: 'aborted', reason: { kind: 'user' } } });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
  const stopped = host.home.entries().find(entry => entry.id === 'thread-2');
  assert.deepEqual(
    [stopped.state, stopped.interrupted, stopped.stopped, stopped.canComplete],
    ['waiting', undefined, true, true],
    'the person\'s explicit Stop stays visible without becoming a crash card',
  );
  assert.deepEqual(await client.call('orchestration.forceStopThread', { threadId: 'thread-2', runId: 'run-m-2' }), { outcome: 'released', sharedWithThreadIds: [] });
  assert.equal(engine.cancelled, 1, 'Force stop does not claim that ordinary cancel killed the process');
});

test('a durable user Stop survives restart and later turns for Claude and Codex', async () => {
  for (const executor of ['claude', 'codex']) {
    const store = new Map();
    const first = new FakeEngine({ store });
    const id = `stopped-${executor}`;
    first.seed(id, `Stopped ${executor}`, [
      ['turn/start', { turn: 1 }],
      ['user/message', { id: `${id}-u1`, source: { kind: 'user' }, content: [{ type: 'text', text: 'first' }] }],
      ['tool/call', { turn: 1, callId: `${id}-tool`, name: 'Read', arguments: { file_path: 'note.txt' } }],
      ['turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } }],
      ['turn/start', { turn: 2 }],
      ['user/message', { id: `${id}-u2`, source: { kind: 'user' }, content: [{ type: 'text', text: 'second' }] }],
      ['assistant/message', { turn: 2, step: 1, message: { id: `${id}-a2`, content: [{ type: 'text', text: 'done' }] } }],
      ['turn/end', { turn: 2, reason: { kind: 'completed' } }],
    ]);
    Object.assign(store.get(id), {
      executor, model: executor === 'codex' ? 'gpt-6-sol' : 'claude-sonnet', runtimeMode: 'confirm',
    });

    for (let restart = 0; restart < 2; restart++) {
      const engine = restart === 0 ? first : new FakeEngine({ store });
      const { client, host } = connect(engine);
      const projection = await client.call('orchestration.getThreadProjection', { threadId: id });
      assert.deepEqual(projection.runs.map(run => run.status), ['interrupted', 'completed'], `${executor} restart ${restart}`);
      const stops = projection.turnItems.filter(item => item.type === 'run_interrupt_result');
      assert.deepEqual(stops.map(item => [item.runId, item.message]), [[`run-msg-${id}-u1`, 'Stopped by user']], `${executor} restart ${restart}`);
      host.stop();
    }
  }
});

test('Fork from a response copies its completed turn and reopens with the same parent', async t => {
  const engine = new FakeEngine();
  const source = 'fork-chronology';
  const target = 'fork-from-first';
  const events = [];
  for (const [turn, label] of [[1, 'earlier'], [2, 'later']]) {
    events.push(['turn/start', { turn }]);
    events.push(['user/message', { id: 'human-' + label, source: { kind: 'user' }, content: [{ type: 'text', text: 'Question ' + label }] }]);
    events.push(['assistant/message', { turn, step: 1, message: { id: 'assistant-' + label, content: [{ type: 'text', text: 'Answer ' + label }] } }]);
    events.push(['plugin:hoh-external-harness/telemetry', { harness: 'claude', record: {
      provenance: { launchId: 'original-claude', nativeSessionId: 'native-source', sourceId: label },
      payload: { kind: 'result-usage', totalCostUsd: turn },
    } }]);
    events.push(['turn/end', { turn, reason: { kind: 'completed' }, usage: {
      inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 5,
    } }]);
  }
  engine.seed(source, 'Original', events);
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const state = await client.call('orchestration.getThreadProjection', { threadId: source });
  const runId = state.runs[0].id;
  assert.equal(host.home.canForkFromRun(source, runId), true);
  assert.equal(host.home.canForkFromRun(source, 'foreign-run'), false);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'fork-earlier', sourceThreadId: source, targetThreadId: target,
    sourcePoint: { type: 'run', runId }, title: 'Earlier fork', createdBy: 'user', creationSource: 'web',
  });
  assert.deepEqual(engine.requests.find(request => request.method === 'session/fork-at-turn').params, {
    sessionId: source, targetSessionId: target, turnEndSeq: 4, title: 'Earlier fork',
  });
  assert.equal(engine.requests.some(request => request.method === 'session/prompt'), false);
  const projection = await client.call('orchestration.getThreadProjection', { threadId: target });
  assert.deepEqual(projection.messages.map(message => message.text), ['Question earlier', 'Answer earlier']);
  assert.deepEqual(projection.thread.lineage, { parentThreadId: source, relationshipToParent: 'fork', rootThreadId: source });
  assert.equal(projection.thread.title, 'Earlier fork');
  const projectStats = id => host.home.projectEntries().find(entry => entry.id === id)?.projectStats;
  assert.equal(projectStats(source)?.prompts, 2);
  assert.equal(projectStats(source)?.reportedCostUsd, 2);
  assert.equal(projectStats(target)?.prompts, 0);
  assert.equal(projectStats(target)?.reportedCostUsd, undefined);

  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/fork-at-turn') throw new Error('Lost fork receipt');
    return result;
  };
  const recoveredTarget = 'fork-with-lost-receipt';
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'fork-with-loss', sourceThreadId: source, targetThreadId: recoveredTarget,
    sourcePoint: { type: 'run', runId }, title: 'Recovered fork', createdBy: 'user', creationSource: 'web',
  });
  assert.equal(engine.requests.some(item => item.method === 'session/list' && item.params.sessionId === recoveredTarget), true);
  assert.equal(engine.requests.some(item => item.method === 'session/delete'), false);
  const recoveredProjection = await client.call('orchestration.getThreadProjection', { threadId: recoveredTarget });
  assert.deepEqual(recoveredProjection.messages.map(message => message.text), projection.messages.map(message => message.text));
  assert.equal(recoveredProjection.thread.title, 'Recovered fork');

  const reopened = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const saved = await reopened.client.call('orchestration.getThreadProjection', { threadId: target });
  assert.deepEqual(saved.messages.map(message => message.text), projection.messages.map(message => message.text));
  assert.deepEqual(saved.thread.lineage, projection.thread.lineage);
  assert.equal(saved.thread.title, 'Earlier fork');
});

test('T3 delegated_task.request launches the chosen provider in a writable, journal-backed child', async t => {
  const engine = new FakeEngine();
  const parentId = 'delegation-parent';
  const childId = 'hoh-task-delegate-request';
  const cwd = DEFAULT_FOLDER;
  const parent = engine.seed(parentId, 'Delegation parent', [
    ['working-directory/change', { cwd }],
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'parent-prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Private parent instructions' }] }],
    ['assistant/message', { message: { id: 'parent-answer', content: [{ type: 'text', text: 'Private parent answer' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  Object.assign(parent, { cwd, model: 'claude-sonnet' });
  const local = connect(engine);
  t.after(() => { local.client.close(); local.host.stop(); });
  await local.client.call('orchestration.getThreadProjection', { threadId: parentId });
  const point = local.host.home.delegationParentPoint(parentId);
  assert.deepEqual(point, { runId: 'run-msg-parent-prompt', nodeId: 'root-run-msg-parent-prompt', cwd });
  const command = {
    type: 'delegated_task.request', commandId: 'delegate-request', parentThreadId: parentId, parentRunId: point.runId, parentNodeId: point.nodeId,
    task: 'Inspect this independent task', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required', interactionMode: 'default',
  };
  const dispatch = value => local.client.call('orchestration.dispatchCommand', value);
  await assert.rejects(dispatch({ ...command, parentNodeId: 'wrong-node' }), /started turn/);
  await assert.rejects(dispatch({ ...command, createdBy: 'agent', creationSource: 'mcp' }), /local chat/);
  await Promise.all([dispatch(command), dispatch(command)]);
  const admission = engine.requests.find(request => request.method === 'session/delegate-task');
  assert.deepEqual(admission.params, {
    sessionId: parentId, targetSessionId: childId, parentMessageSeq: 2, commandId: 'delegate-request',
    executor: 'codex', model: 'gpt-6-sol', title: command.task, cwd,
  });
  const requests = () => engine.requests.filter(request => request.method === 'session/prompt');
  assert.equal(requests().length, 1);
  assert.equal(requests()[0].params.sessionId, childId);
  assert.equal(requests()[0].params.executorModel, 'gpt-6-sol');
  assert.deepEqual(requests()[0].params.contentBlocks, [{ type: 'text', text: command.task }]);
  assert.equal(engine.requests.some(request => request.method === 'hoh/executor/select'), false);
  await new Promise(resolve => setTimeout(resolve, 10));
  engine.emitEvent(childId, 'assistant/message', { message: { id: 'child-answer', content: [{ type: 'text', text: 'Independent result' }] } });
  engine.emitEvent(childId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitStatus(childId, 'idle');

  const reopenedEngine = new FakeEngine({ store: engine.store });
  const reopened = connect(reopenedEngine);
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const projection = await reopened.client.call('orchestration.getThreadProjection', { threadId: childId });
  assert.equal(projection.thread.creationSource, 'web');
  assert.equal(projection.thread.modelSelection.instanceId, 'codex');
  assert.deepEqual(projection.thread.lineage, { parentThreadId: parentId, relationshipToParent: 'subagent', rootThreadId: parentId });
  assert.deepEqual(projection.messages.map(message => message.text), [command.task, 'Independent result']);
  await reopened.client.call('orchestration.dispatchCommand', command);
  assert.equal(reopenedEngine.requests.filter(request => request.method === 'session/prompt').length, 0);
  await reopened.client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'follow-up-task', threadId: childId,
    messageId: 'child-follow-up', text: 'Continue the delegated chat', attachments: [] });
  assert.equal(reopenedEngine.requests.filter(request => request.method === 'session/prompt').at(-1)?.params.sessionId, childId);
});

test('a saved parent notification attributes the report to its delegated chat', async t => {
  const engine = new FakeEngine();
  const parentId = 'delegated-report-parent';
  const childId = 'hoh-task-codex-' + 'a'.repeat(43);
  const message = { id: 'human-request', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start independent work' }] };
  const completion = {
    sessionId: parentId, childSessionId: childId, parentMessageSeq: 1, childTurnEndSeq: 6, title: 'Review the task',
    report: { status: 'completed', childThreadId: childId, result: 'Independent test report.' },
  };
  engine.seed(parentId, 'Parent', [
    ['turn/start', { turn: 1 }], ['user/message', message], ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ['plugin:hoh-window/delegated-completion', completion],
    ['plugin:hoh-window/delegated-completion', { ...completion, sessionId: 'unrelated' }],
    ['plugin:hoh-window/delegated-completion', completion],
  ]);
  const { host, client } = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { client.close(); host.stop(); });
  const projection = await client.call('orchestration.getThreadProjection', { threadId: parentId });
  assert.deepEqual(projection.messages.map(message => message.text), ['Start independent work']);
  const notices = projection.turnItems.filter(item => item.type === 'notification');
  assert.equal(notices.length, 1);
  assert.deepEqual(notices[0].source, { kind: 'delegated_task', childThreadId: childId, taskIds: [childId] });
  assert.equal(notices[0].detail, 'Independent test report.');
  const task = projection.subagents.find(agent => notices[0].source.taskIds.includes(agent.id));
  assert.equal(task.origin, 'app_owned');
  assert.equal(task.childThreadId, childId);
  assert.equal(task.result, notices[0].detail);
});

test('a late delegated report remains readable when its parent was archived before delivery', async t => {
  const engine = new FakeEngine();
  const threadId = 'archived-wait-parent';
  const childThreadId = 'hoh-task-codex-' + 'c'.repeat(43);
  Object.assign(engine.seed(threadId, 'Archived wait', [
    ['working-directory/change', { cwd: DEFAULT_FOLDER }], ['turn/start', { turn: 1 }],
    ['user/message', { id: 'delegation-request', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start a task and wait' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'codex', model: 'gpt-6-sol', cwd: DEFAULT_FOLDER });
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value), removeItem: key => saved.delete(key) };
  const { host, client } = connect(engine, { storage, throttleMs: 600_000 });
  t.after(() => { host.stop(); client.close(); });
  const project = () => client.call('orchestration.getThreadProjection', { threadId });
  await project();
  await client.call('orchestration.dispatchCommand', { type: 'thread.archive', commandId: 'archive-before-report', threadId });
  engine.emitEvent(threadId, 'plugin:hoh-window/delegated-completion', {
    sessionId: threadId, childSessionId: childThreadId, parentMessageSeq: 2, childTurnEndSeq: 9, title: 'Held task',
    report: { status: 'completed', childThreadId, result: 'The result after the wait timed out' },
  });
  engine.emitStatus(threadId, 'idle');
  host.flush();
  await tick();
  const projection = await project();
  assert(projection.thread.archivedAt !== null);
  assert.equal(projection.turnItems.find(item => item.type === 'notification')?.detail, 'The result after the wait timed out');
  await client.call('orchestration.dispatchCommand', { type: 'thread.unarchive', commandId: 'open-after-report', threadId });
  host.flush();
  await tick();
  assert.equal(engine.requests.some(request => ['session/delegated-completion/wake', 'session/prompt'].includes(request.method)), false);
  assert.equal((await project()).subagents.find(agent => agent.childThreadId === childThreadId)?.result, 'The result after the wait timed out');
});

test('a live delegated report waits for idle and retains its exact held admission after reload', async t => {
  const engine = new FakeEngine();
  const threadId = 'delegated-wake-parent';
  const childSessionId = 'hoh-task-codex-' + 'b'.repeat(43);
  const childTurnEndSeq = 9;
  const messageId = 'delegated-result-' + childSessionId;
  const wake = { sessionId: threadId, childSessionId, childTurnEndSeq };
  const original = { id: 'human-request', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start independent work' }] };
  const session = engine.seed(threadId, 'Parent', [
    ['working-directory/change', { cwd: DEFAULT_FOLDER }], ['turn/start', { turn: 1 }], ['user/message', original],
  ]);
  Object.assign(session, { executor: 'codex', model: 'gpt-6-sol', cwd: DEFAULT_FOLDER });
  const wakeCalls = [];
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method !== 'session/delegated-completion/wake') return request(method, params);
    wakeCalls.push(params);
    if (wakeCalls.length === 1) return { status: 'deferred' };
    engine.emitEvent(threadId, 'plugin:external-harness/queued-user', { sessionId: threadId, message: {
      id: messageId, source: { kind: 'delegated-completion', childSessionId, childTurnEndSeq, atelierQueuedUser: true },
      content: [{ type: 'text', text: 'Attributed result for the model' }],
    } });
    return { status: 'queued' };
  };
  const local = connect(engine, { throttleMs: 600_000 });
  t.after(() => { local.host.stop(); local.client.close(); });
  await local.client.call('orchestration.getThreadProjection', { threadId });
  engine.emitStatus(threadId, 'running');
  engine.emitEvent(threadId, 'plugin:hoh-window/delegated-completion', {
    ...wake, title: 'Review the task', report: { status: 'completed', childThreadId: childSessionId, result: 'Independent test report' },
  });
  local.host.flush();
  await tick();
  assert.deepEqual(wakeCalls, []);
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitStatus(threadId, 'idle');
  await tick();
  assert.deepEqual(wakeCalls, [wake]);
  engine.emitStatus(threadId, 'idle');
  await tick();
  assert.deepEqual(wakeCalls, [wake, wake]);
  engine.emitEvent(threadId, 'plugin:external-harness/queue-hold', { sessionId: threadId, held: true, revision: 1 });
  const restartedEngine = new FakeEngine({ store: engine.store });
  const cold = connect(restartedEngine);
  t.after(() => { cold.host.stop(); cold.client.close(); });
  const projection = await cold.client.call('orchestration.getThreadProjection', { threadId });
  assert.deepEqual(projection.messages.map(message => [message.role, message.createdBy, message.creationSource]), [
    ['user', 'user', 'web'], ['system', 'agent', 'server'],
  ]);
  assert.equal(projection.runs.find(run => run.userMessageId === messageId)?.queueHeld, true);
  assert.equal(projection.turnItems.filter(item => item.type === 'notification').length, 1);
  assert.equal(projection.turnItems.some(item => item.type === 'user_message' && item.messageId === messageId), false);
  assert.equal(restartedEngine.requests.some(request => ['session/queue/resume', 'session/delegated-completion/wake'].includes(request.method)), false);
});

test('Codex suggestions select the latest own terminal, skip delegates and discard a delayed result', async t => {
  const engine = new FakeEngine();
  const parentId = 'suggestion-parent';
  const sideId = 'suggestion-side';
  const delegateId = 'hoh-task-suggestion-child';
  const initial = [
    ['working-directory/change', { cwd: DEFAULT_FOLDER }],
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'initial-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start and finish a request' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ];
  for (const id of [parentId, sideId, delegateId]) {
    const session = engine.seed(id, id, initial);
    Object.assign(session, { executor: 'codex', model: 'gpt-6-sol', cwd: DEFAULT_FOLDER });
    if (id === sideId) {
      session.sideChat = { parentSessionId: parentId, seedEndSeq: 4 };
      engine.persist(id, 'session/end-seed', { inherited: true });
    }
    if (id === delegateId) session.delegation = { parentSessionId: parentId, rootSessionId: parentId };
  }
  const first = Promise.withResolvers();
  const samples = [];
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method !== 'hoh/executor/prompt-suggestion') return request(method, params);
    samples.push(params);
    return params.sessionId === parentId && params.turnEndSeq === 3 ? first.promise : { text: `Question for ${params.sessionId}` };
  };
  const { host, client } = connect(engine, { throttleMs: 600_000 });
  t.after(() => { first.resolve({ text: null }); host.stop(); client.close(); });
  for (const id of [parentId, sideId, delegateId]) await client.call('orchestration.getThreadProjection', { threadId: id });
  const open = threadId => client.stream('orchestration.subscribePromptSuggestion', { threadId });
  const parent = await open(parentId);
  const side = await open(sideId);
  const delegated = await open(delegateId);
  await tick();
  assert.deepEqual(samples, []);
  await client.call('server.updateSettings', { patch: { promptSuggestionsEnabled: true } });
  await tick();
  assert.deepEqual(samples, [{ sessionId: parentId, turnEndSeq: 3 }]);

  const followup = id => {
    engine.emitStatus(id, 'running');
    engine.emitEvent(id, 'turn/start', { turn: 2 });
    engine.emitEvent(id, 'user/message', { id: 'followup', source: { kind: 'user' }, content: [{ type: 'text', text: 'Follow up' }] });
  };
  const finish = id => {
    const terminal = engine.emitEvent(id, 'turn/end', { turn: 2, reason: { kind: 'completed' } });
    engine.emitStatus(id, 'idle');
    host.flush();
    return terminal.seq;
  };
  followup(parentId);
  first.resolve({ text: 'An outdated prediction' });
  await tick();
  assert.deepEqual(parent.values, [null]);
  const parentEnd = finish(parentId);
  const parentResult = await parent.until(value => value?.text === `Question for ${parentId}`);
  assert.deepEqual(parentResult, { runId: 'run-msg-followup', text: `Question for ${parentId}` });
  const secondComposer = await open(parentId);
  await secondComposer.until(value => value?.runId === parentResult.runId);
  followup(sideId);
  const sideEnd = finish(sideId);
  await side.until(value => value?.text === `Question for ${sideId}`);
  assert.deepEqual(delegated.values, [null]);
  assert.deepEqual(samples, [
    { sessionId: parentId, turnEndSeq: 3 },
    { sessionId: parentId, turnEndSeq: parentEnd },
    { sessionId: sideId, turnEndSeq: sideEnd },
  ]);
  await client.call('server.updateSettings', { patch: { promptSuggestionsEnabled: false } });
  await tick();
  assert.equal(parent.values.at(-1), null);
  assert.equal(side.values.at(-1), null);
});

for (const outcome of ['steered', 'idle-only', 'unconfirmed']) {
  test(`active delegated report ${outcome} keeps the claimed native address`, async t => {
    const engine = new FakeEngine();
    const threadId = 'running-delegated-report';
    const childSessionId = 'hoh-task-codex-' + 'd'.repeat(43);
    const childTurnEndSeq = 9;
    const messageId = 'delegated-result-' + childSessionId;
    const parentPrompt = { id: 'shell-a', turn: 1, source: { kind: 'user' }, content: [{ type: 'text', text: 'Start independent work' }] };
    Object.assign(engine.seed(threadId, 'Parent', [
      ['working-directory/change', { cwd: DEFAULT_FOLDER }], ['turn/start', { turn: 1 }], ['user/message', parentPrompt],
    ]), { executor: 'codex', model: 'gpt-6-sol', cwd: DEFAULT_FOLDER });
    const release = Promise.withResolvers();
    const wake = { sessionId: threadId, childSessionId, childTurnEndSeq };
    const receipt = { ...wake, messageId, targetMessageId: 'shell-a', turn: 1 };
    const recorded = (type, data) => engine.emitEvent(threadId, 'plugin:external-harness/' + type, data);
    const calls = [];
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      if (method !== 'session/delegated-completion/wake') return request(method, params);
      calls.push(params);
      if (!params.targetMessageId) return { status: 'queued' };
      recorded('delegated-completion-steer', { ...receipt, status: 'sending' });
      if (outcome === 'idle-only') {
        await release.promise;
        recorded('delegated-completion-steer', { ...receipt, status: 'rejected' });
      } else if (outcome === 'steered') {
        recorded('delegated-completion-steer', { ...receipt, status: 'applied' });
      } else {
        throw new Error('The active delivery acknowledgement was lost');
      }
      return { status: outcome };
    };
    const { host, client } = connect(engine, { throttleMs: 600_000 });
    t.after(() => { release.resolve(); host.stop(); client.close(); });
    await client.call('orchestration.getThreadProjection', { threadId });
    engine.emitStatus(threadId, 'running');
    recorded('steering-ready', { sessionId: threadId, messageId: 'shell-a', turn: 1 });
    recorded('queued-user', { sessionId: threadId, message: {
      id: 'shell-b', source: { kind: 'user', atelierQueuedUser: true }, content: [{ type: 'text', text: 'Follow-up in the queue' }],
    } });
    engine.emitEvent(threadId, 'plugin:hoh-window/delegated-completion', {
      ...wake, parentMessageSeq: 2, title: 'Review the task', report: { status: 'completed', childThreadId: childSessionId, result: 'The exact report' },
    });
    host.flush();
    await tick();
    assert.deepEqual(calls, [{ ...wake, targetMessageId: 'shell-a' }]);

    recorded('inbox-cancelled', { messageIds: ['shell-b'] });
    engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    engine.emitStatus(threadId, 'idle');
    release.resolve();
    await tick();
    host.flush();
    await tick();
    assert.deepEqual(calls, [{ ...wake, targetMessageId: 'shell-a' }, ...(outcome === 'idle-only' ? [wake] : [])]);

    const replayEngine = new FakeEngine({ store: engine.store });
    const cold = connect(replayEngine);
    t.after(() => { cold.host.stop(); cold.client.close(); });
    const restored = await cold.client.call('orchestration.getThreadProjection', { threadId });
    assert.deepEqual(restored.messages.map(message => message.role), ['user']);
    assert.equal(restored.subagents.find(agent => agent.childThreadId === childSessionId)?.result, 'The exact report');
    assert.equal(restored.turnItems.some(item => item.type === 'system_notice' && /Codex did not confirm delivery/.test(item.message)), outcome === 'unconfirmed');
    assert.equal(replayEngine.requests.some(request => request.method === 'session/delegated-completion/wake'), false);
  });
}

test('Lineage Stop uses the saved direct parent and the child run shown in its row', async t => {
  const engine = new FakeEngine();
  const parentId = 'running-parent';
  const childId = 'hoh-task-running-child';
  const siblingId = 'hoh-task-running-sibling';
  const grandchildId = 'hoh-task-running-grandchild';
  const addChat = (id, parentSessionId, executor) => {
    const delegation = { parentSessionId, rootSessionId: parentId };
    const message = (turn, name) => ['user/message', { id: name, turn, source: { kind: 'user' }, content: [{ type: 'text', text: name }] }];
    const session = engine.seed(id, id, [
      ['working-directory/change', { cwd: DEFAULT_FOLDER }],
      ...(parentSessionId ? [['plugin:hoh-window/delegated-task', {
        sessionId: id, rootSessionId: parentId, request: { sessionId: parentSessionId },
      }]] : []),
      ['turn/start', { turn: 1 }], message(1, `${id}-active`),
    ]);
    Object.assign(session, { cwd: DEFAULT_FOLDER, executor, model: executor === 'codex' ? 'gpt-6-sol' : 'claude-sonnet',
      ...(parentSessionId ? { delegation } : {}) });
  };
  addChat(parentId, undefined, 'claude');
  addChat(childId, parentId, 'codex');
  addChat(siblingId, parentId, 'claude');
  addChat(grandchildId, siblingId, 'codex');

  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const projection = id => client.call('orchestration.getThreadProjection', { threadId: id });
  const activeRun = async id => (await projection(id)).runs.find(run => run.status === 'running')?.id;
  const ids = [parentId, childId, siblingId, grandchildId];
  await Promise.all(ids.map(projection));
  for (const id of ids) engine.emitStatus(id, 'running');
  const [parentRun, childRun, siblingRun, grandchildRun] = await Promise.all(ids.map(activeRun));
  assert.ok(parentRun && childRun && siblingRun && grandchildRun);
  assert.ok(host.home.canStopManagedChild(parentId, childId, childRun));
  const stops = () => engine.requests.filter(request => request.method === 'session/cancel');
  for (const [source, target, run] of [
    [parentId, parentId, parentRun], [siblingId, childId, childRun], [parentId, childId, siblingRun],
    [parentId, grandchildId, grandchildRun], [parentId, childId, undefined],
  ]) {
    assert.equal(host.home.canStopManagedChild(source, target, run), false);
    await assert.rejects(host.home.stopManagedChild(source, target, run), /no longer available to stop/);
  }
  assert.equal(stops().length, 0);
  await host.home.stopManagedChild(parentId, childId, childRun);
  assert.equal(stops().length, 1);
  assert.equal(stops()[0].params.sessionId, childId);
  assert.equal(stops()[0].params.hohStopGeneration.runId, `run-${childId}-active`);
  assert.deepEqual(await Promise.all([parentId, siblingId, grandchildId].map(activeRun)), [parentRun, siblingRun, grandchildRun]);

  engine.emitEvent(childId, 'turn/end', { turn: 1, reason: { kind: 'aborted' } });
  engine.emitEvent(childId, 'turn/start', { turn: 2 });
  engine.emitEvent(childId, 'user/message', { id: 'later-run', turn: 2, source: { kind: 'user' }, content: [{ type: 'text', text: 'Follow up' }] });
  engine.emitStatus(childId, 'running');
  const nextRun = await activeRun(childId);
  assert.equal(nextRun, 'run-msg-later-run');
  assert.ok(host.home.canStopManagedChild(parentId, childId, nextRun));
  await assert.rejects(host.home.stopManagedChild(parentId, childId, childRun), /no longer available to stop/);
  assert.equal(stops().length, 1);
});

test('Bring back uses an own completed turn and reopens as a separate notice up to and after consumption', async t => {
  const engine = new FakeEngine();
  const events = (turn, name) => [
    ['turn/start', { turn }],
    ['user/message', { id: 'human-' + name, source: { kind: 'user' }, content: [{ type: 'text', text: name }] }],
    ['assistant/message', { turn, step: 1, message: { id: 'assistant-' + name, content: [{ type: 'text', text: name + ' answer' }] } }],
    ['turn/end', { turn, reason: { kind: 'completed' } }],
  ];
  const inherited = events(1, 'parent');
  engine.seed('merge-parent', 'Parent', inherited);
  const origin = { parentSessionId: 'merge-parent', rootSessionId: 'merge-parent', sourceTurnEndSeq: 3 };
  const child = engine.seed('merge-child', 'Fork answer', [...inherited,
    ['session/end-seed', { inherited: true }],
    ['plugin:hoh-window/fork-origin', { sessionId: 'merge-child', origin }],
    ...events(2, 'branch'),
  ]);
  child.forkOrigin = origin;
  const first = connect(engine);
  t.after(() => { first.client.close(); first.host.stop(); });
  const branch = await first.client.call('orchestration.getThreadProjection', { threadId: 'merge-child' });
  await first.client.call('orchestration.getThreadProjection', { threadId: 'merge-parent' });
  const command = runId => ({
    type: 'thread.merge_back', commandId: 'merge-command', sourceThreadId: 'merge-child',
    targetThreadId: 'merge-parent', sourcePoint: { type: 'run', runId },
  });
  assert.equal(first.host.home.canMergeBack('merge-child', 'merge-parent', branch.runs[0].id), false);
  assert.equal(first.host.home.canMergeBack('merge-child', 'merge-parent', branch.runs[1].id), true);
  await assert.rejects(first.client.call('orchestration.dispatchCommand', command(branch.runs[0].id)), /completed response/);
  await first.client.call('orchestration.dispatchCommand', command(branch.runs[1].id));
  assert.deepEqual(engine.requests.find(request => request.method === 'session/merge-back').params, {
    sessionId: 'merge-parent', sourceSessionId: 'merge-child', sourceTurnEndSeq: 9, commandId: 'merge-command',
  });
  assert.equal(engine.requests.some(request => request.method === 'session/prompt'), false);

  const reopened = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const parent = () => reopened.client.call('orchestration.getThreadProjection', { threadId: 'merge-parent' });
  assert.ok((await parent()).turnItems.some(item => item.message?.includes('Fork answer') && item.message.includes('next message')));
  const stream = await reopened.client.stream('orchestration.subscribeThread', { threadId: 'merge-parent' });
  await reopened.client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'continue-merge', threadId: 'merge-parent',
    messageId: 'use-merge', text: 'My next request', attachments: [],
  });
  const ready = await stream.until(update => update.kind === 'snapshot'
    && update.projection.turnItems.some(item => item.message === 'Context brought back from “Fork answer”.'));
  assert.equal(ready.projection.messages.find(message => message.id === 'use-merge').text, 'My next request');
  assert.equal(ready.projection.turnItems.filter(item => item.id === 'item-merge-back-merge-command').length, 1);
});

test('Stop in a reopened chat uses the engine message ID of the running turn', async t => {
  const engine = new FakeEngine();
  const threadId = 'running-before-window-open';
  const nativeMessageId = 'already-admitted';
  engine.seed(threadId, 'Existing chat', [
    ['turn/start', { turn: 4 }],
    ['user/message', { id: nativeMessageId, source: { kind: 'user' }, content: [{ type: 'text', text: 'Still working' }] }],
  ]);
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus(threadId, 'running');
  const current = await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');
  const runId = current.projection.runs[0].id;
  assert.equal(runId, `run-msg-${nativeMessageId}`);
  await client.call('orchestration.dispatchCommand', { type: 'run.interrupt', commandId: 'targeted-stop', threadId, runId });
  const cancel = engine.requests.findLast(request => request.method === 'session/cancel');
  assert.equal(cancel.params.hohStopGeneration.runId, `run-${nativeMessageId}`);
});

test('Force stop uses the last admitted prompt and rejects superseded targets at both boundaries', async t => {
  const engine = new FakeEngine();
  const threadId = 'force-stop-selected';
  engine.seed(threadId, 'Test Force stop', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'old', source: { kind: 'user' }, content: [{ type: 'text', text: 'Old request' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ['turn/start', { turn: 2 }],
    ['user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'Current request' }] }],
  ]);
  let outcome = 'released';
  const forceRequests = [];
  const request = engine.request.bind(engine);
  engine.request = (method, params) => {
    if (method !== 'session/force-stop') return request(method, params);
    forceRequests.push(params);
    return Promise.resolve({ outcome });
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const projection = await client.call('orchestration.getThreadProjection', { threadId });
  const [old, current] = projection.runs;
  assert.equal(host.home.canForceStopFromRun(threadId, old.id), false);
  assert.equal(host.home.canForceStopFromRun(threadId, current.id), true);
  const stop = runId => client.call('orchestration.forceStopThread', { threadId, runId });
  await assert.rejects(stop(old.id));
  assert.deepEqual(forceRequests, []);
  assert.deepEqual(await stop(current.id), { outcome: 'released', sharedWithThreadIds: [] });
  assert.deepEqual(forceRequests, [{ sessionId: threadId, messageId: 'active' }]);
  outcome = 'superseded';
  await assert.rejects(stop(current.id));
  assert.equal(forceRequests.length, 2);
});

test('permission request of Claude: shown in the chat as T3 shows Claude\'s (kind and text from the tool call), the answer goes to the engine', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-p', 'P', [
    ['turn/start', { turn: 1 }], ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'удали tmp' }] }],
  ]);
  const { client } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-p' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitStatus('chat-p', 'running');
  engine.emitEvent('chat-p', 'tool/call', { turn: 1, step: 1, callId: 'call-1', name: 'bash', arguments: JSON.stringify({ command: 'rm -rf tmp', workdir: '/home/person' }) });
  engine.emitEvent('chat-p', 'approval/asked', { id: 'appr-1', toolName: 'bash', callId: 'call-1' });
  engine.emitEvent('chat-p', 'tool/call', { turn: 1, step: 2, callId: 'decoy', name: 'write', arguments: JSON.stringify({ file_path: '/home/person/wrong.txt' }) });
  engine.askApproval('chat-p', 'appr-1', 'Разрешить точную команду rm -rf tmp?');
  const asked = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.length === 1);
  const request = asked.projection.runtimeRequests[0];
  assert.deepEqual([request.id, request.kind, request.status, request.responseCapability.type], ['appr-1', 'command', 'pending', 'live']);
  const item = itemsOf(asked).find(entry => entry.type === 'approval_request');
  assert.deepEqual([item.requestId, item.requestKind, item.prompt], ['appr-1', 'command', 'Разрешить точную команду rm -rf tmp?']);
  assert.deepEqual(item.options.map(option => option.label), ['Decline', 'Approve']);
  assert.doesNotMatch(item.prompt, /wrong\.txt/, 'a later running call cannot replace the signed request');
  assert.equal(asked.projection.runs[0].status, 'waiting');
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'c1', threadId: 'chat-p', requestId: 'appr-1', decision: 'accept' });
  assert.deepEqual(engine.decisions, [{ approvalId: 'appr-1', outcome: 'allowed-once' }]);
  const answered = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests[0]?.status === 'resolved');
  assert.equal(answered.projection.runtimeRequests[0].decision, 'accept');
  // The engine's own resolution afterwards changes nothing.
  engine.notify('approval.resolved', { approvalId: 'appr-1', outcome: 'allowed-once' });
  // No call id still keeps the engine's id/text; toolName supplies only the T3 request kind.
  engine.emitEvent('chat-p', 'tool/call', { turn: 1, step: 2, callId: 'call-2', name: 'write', arguments: JSON.stringify({ file_path: '/home/person/notes.txt', content: 'x' }) });
  engine.emitEvent('chat-p', 'approval/asked', { id: 'appr-2', toolName: 'write' });
  engine.askApproval('chat-p', 'appr-2', 'Изменить notes.txt?');
  const write = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.length === 2);
  assert.equal(write.projection.runtimeRequests[1].kind, 'file-change');
  assert.equal(itemsOf(write).find(entry => entry.requestId === 'appr-2').prompt, 'Изменить notes.txt?');
  // A refusal maps to rejected.
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'c2', threadId: 'chat-p', requestId: 'appr-2', decision: 'decline' });
  assert.deepEqual(engine.decisions.at(-1), { approvalId: 'appr-2', outcome: 'rejected' });
});

test('question attachments stay in the exact active answer draft and a withdrawn question never responds', async () => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const threadId = 'codex-question-file-test';
  Object.assign(engine.seed(threadId, 'Codex question', []), { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
  const original = engine.request.bind(engine);
  const receipt = 'f4bca7e1-a6d2-48f5-9fbe-2fd670e71da3';
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  engine.request = async (method, params) => {
    if (method === 'session/question/attachments/status') {
      return { supported: params.sessionId === threadId && ['with-files', 'withdrawn-files'].includes(params.requestId) };
    }
    if (method !== 'session/question/attachments/prepare') return original(method, params);
    engine.requests.push({ method, params });
    if (params.requestId === 'withdrawn-files') {
      entered.resolve();
      await release.promise;
    }
    return { receipt };
  };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot');
    const ask = async requestId => {
      engine.askQuestion({ requestId, sessionId: threadId, generation: 4, questions: [{ id: 'file', question: 'Which file should I read?' }, { id: 'other', question: 'Other detail?' }] });
      await stream.until(value => value.kind === 'snapshot'
        && value.projection.runtimeRequests.some(request => request.id === requestId && request.status === 'pending')
        && host.home.canAttachToQuestion(threadId, requestId));
    };
    const mint = async (requestId, questionId = 'file') => {
      const questionDraftKey = `${encodeURIComponent(JSON.stringify('hoh-local'))}:question-${encodeURIComponent(JSON.stringify(threadId))}-${encodeURIComponent(JSON.stringify([requestId, questionId]))}`;
      const bytes = 'local evidence';
      const scoped = await client.call('attachments.createUploadUrl', { type: 'file', name: 'evidence.txt', mimeType: 'text/plain', sizeBytes: bytes.length, questionDraftKey });
      assert.equal((await host.receiveUpload(scoped.relativeUrl, 'text/plain', new Blob([bytes]))).status, 204);
      return { type: 'file', id: scoped.attachmentId, name: 'evidence.txt', mimeType: 'text/plain', sizeBytes: bytes.length };
    };
    const respond = (requestId, attachmentsByQuestionId, commandId) => client.call('orchestration.dispatchCommand', {
      type: 'runtime-request.respond', commandId, threadId, requestId, answers: { file: 'Read this', other: 'Other answer' }, attachmentsByQuestionId,
    });

    await ask('with-files');
    const file = await mint('with-files');
    await assert.rejects(respond('with-files', { other: [file] }, 'wrong-question'), /no longer here/);
    assert.equal(engine.answers.length, 0);
    await respond('with-files', { file: [file] }, 'answer-question');
    const prepared = engine.requests.find(entry => entry.method === 'session/question/attachments/prepare').params;
    assert.deepEqual(prepared, { sessionId: threadId, requestId: 'with-files', attachmentsByQuestionId: { file: [{ type: 'file', name: 'evidence.txt', data: 'bG9jYWwgZXZpZGVuY2U=' }] } });
    assert.deepEqual(engine.answers, [{ requestId: 'with-files', answer: {
      answers: [{ id: 'file', selected: [], custom: 'Read this' }, { id: 'other', selected: [], custom: 'Other answer' }], attachmentReceipt: receipt,
    } }]);

    await ask('withdrawn-files');
    const withdrawn = await mint('withdrawn-files');
    const sending = respond('withdrawn-files', { file: [withdrawn] }, 'respond-while-withdrawn');
    const rejected = assert.rejects(sending, /no longer waiting for an answer/);
    await entered.promise;
    engine.notify('user-question.cancelled', { requestId: 'withdrawn-files', sessionId: threadId });
    release.resolve();
    await rejected;
    assert.equal(host.home.canAttachToQuestion(threadId, 'withdrawn-files'), false);
    assert.equal(engine.answers.length, 1);
    assert.ok(!engine.requests.some(entry => entry.method === 'session/prompt'));
  } finally { release.resolve(); host.stop(); client.close(); }
});

test('session-scoped approval requires a provider offer on the exact pending chat', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const threadId = 'approval-scope-chat';
  Object.assign(engine.seed(threadId, 'Scoped Codex approval', []), { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
  engine.seed('another-chat', 'Other chat', []);
  const sent = [];
  engine.decideApproval = async (id, outcome, session) => { sent.push({ id, outcome, session }); };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const thread = await client.stream('orchestration.subscribeThread', { threadId });
  await thread.until(value => value.kind === 'snapshot');
  engine.notify('approval.pending', { sessionId: threadId, approvalId: 'native-scope', risk: 'unassessed',
    humanText: 'Approve the exact command?', canAllowForSession: true });
  const active = await thread.until(value => value.kind === 'snapshot'
    && value.projection.runtimeRequests.some(request => request.id === 'native-scope'));
  const card = itemsOf(active).find(item => item.requestId === 'native-scope');
  assert.equal(card.options, undefined, 'use the localized T3 approval menu');
  const decide = (chat, requestId, decision, commandId) => client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', threadId: chat, requestId, commandId, decision,
  });
  await assert.rejects(decide('another-chat', 'native-scope', 'acceptForSession', 'wrong-chat'), /scope is unavailable/);
  await assert.rejects(decide(threadId, 'native-scope', 'acceptAlways', 'permanent'), /scope is unavailable/);
  assert.equal(sent.length, 0);
  await decide(threadId, 'native-scope', 'acceptForSession', 'scoped-allow');
  assert.deepEqual(sent, [{ id: 'native-scope', outcome: 'allowed-for-session', session: threadId }]);
  const answered = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests[0]?.status === 'resolved');
  assert.equal(answered.projection.runtimeRequests[0].decision, 'acceptForSession');
  await assert.rejects(decide(threadId, 'native-scope', 'acceptForSession', 'stale'), /scope is unavailable/);
  engine.askApproval(threadId, 'single-approval', 'Allow once?');
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(request => request.id === 'single-approval'));
  await assert.rejects(decide(threadId, 'single-approval', 'acceptForSession', 'unsupported'), /scope is unavailable/);
  await assert.rejects(decide(threadId, 'single-approval', 'cancel', 'unsupported-cancel'), /scope is unavailable/);
  assert.equal(sent.length, 1);
  engine.notify('approval.pending', { sessionId: threadId, approvalId: 'native-cancel', risk: 'unassessed',
    humanText: 'Run this command?', canAllowForSession: true });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(request => request.id === 'native-cancel'));
  await decide(threadId, 'native-cancel', 'cancel', 'cancel-command');
  assert.deepEqual(sent.at(-1), { id: 'native-cancel', outcome: 'cancelled', session: threadId });
});

test('a standing file approval shows the complete scope as soon as the engine asks', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const threadId = 'file-approval-scope-chat';
  Object.assign(engine.seed(threadId, 'Codex file approval', []), { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const thread = await client.stream('orchestration.subscribeThread', { threadId });
  await thread.until(value => value.kind === 'snapshot');
  const approvalId = 'native-file-scope';
  const humanText = 'Allow these file changes?';
  const details = 'Changes:\nedit: /work/a.txt\nmove: /work/b.txt → /work/c.txt';
  engine.notify('approval.pending', { sessionId: threadId, approvalId, risk: 'unassessed',
    humanText, details, canAllowForSession: true });
  const pending = await thread.until(value => value.kind === 'snapshot'
    && itemsOf(value).some(item => item.requestId === approvalId));
  const initialCard = itemsOf(pending).find(item => item.requestId === approvalId);
  assert.equal(initialCard.prompt, `${humanText}\n${details}`);
  assert.equal(initialCard.options, undefined, 'use the localized T3 approval menu');
  engine.emitEvent(threadId, 'approval/asked', { id: approvalId, toolName: 'edit_file' });
  const attributed = await thread.until(value => value.kind === 'snapshot'
    && value.projection.runtimeRequests.some(request => request.id === approvalId && request.kind === 'file-change'));
  assert.equal(itemsOf(attributed).find(item => item.requestId === approvalId).prompt, `${humanText}\n${details}`);
});

test('Claude decline feedback stays on the exact pending request', async t => {
  const engine = new FakeEngine();
  const threadId = 'claude-approval-feedback';
  engine.seed(threadId, 'Claude permission', []);
  engine.seed('other-feedback-chat', 'Other chat', []);
  const replies = [];
  engine.decideApproval = async (id, outcome, sessionId, feedback) => { replies.push({ id, outcome, sessionId, feedback }); };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  engine.notify('approval.pending', { sessionId: threadId, approvalId: 'native-decline', risk: 'unassessed',
    humanText: 'May I change the file?', supportsRejectionFeedback: true });
  const pending = await stream.until(value => value.kind === 'snapshot'
    && value.projection.runtimeRequests.some(request => request.id === 'native-decline'));
  assert.equal(pending.projection.runtimeRequests[0].responseCapability.supportsFeedback, true);
  const comment = 'Read the file.\nKeep its contents.';
  const respond = (chat, requestId, decision, commandId, feedback) => client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', threadId: chat, requestId, decision, commandId, feedback,
  });
  await assert.rejects(respond('other-feedback-chat', 'native-decline', 'decline', 'wrong-chat', comment), /feedback is unavailable/);
  await assert.rejects(respond(threadId, 'native-decline', 'accept', 'accept-with-comment', comment), /feedback is unavailable/);
  assert.equal(replies.length, 0);
  await respond(threadId, 'native-decline', 'decline', 'return-comment', ` ${comment} `);
  assert.deepEqual(replies, [{ id: 'native-decline', outcome: 'rejected', sessionId: threadId, feedback: comment }]);
  await assert.rejects(respond(threadId, 'native-decline', 'decline', 'stale-comment', comment), /feedback is unavailable/);
  engine.askApproval(threadId, 'plain-decline', 'Allow another command?');
  await stream.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(request => request.id === 'plain-decline'));
  await assert.rejects(respond(threadId, 'plain-decline', 'decline', 'unsupported-comment', comment), /feedback is unavailable/);
  await respond(threadId, 'plain-decline', 'decline', 'plain-response', undefined);
  assert.deepEqual(replies.at(-1), { id: 'plain-decline', outcome: 'rejected', sessionId: undefined, feedback: undefined });
  assert.ok(!engine.requests.some(entry => entry.method === 'session/prompt'));
});

test('Codex async questions stay open after completion and send one follow-up or dismiss without replying', async t => {
  const threadId = 'async-codex';
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const question = { turn: 1, sessionId: threadId, itemId: 'ask', questions: [
    { id: '0', question: 'Next YAML?', options: [{ label: 'Project and permissions' }, { label: 'Project only' }] },
    { id: '1', question: 'Why?', options: [] },
  ] };
  engine.seed(threadId, 'Codex question', [
    ['plugin:external-harness/session', { harness: 'codex', model: 'gpt-6-sol' }],
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'Ask me' }] }],
    ['plugin:external-harness/message-questions', question],
    ['plugin:external-harness/message-questions', { ...question, itemId: 'dismiss' }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  const open = async () => {
    const { host, client } = connect(engine, { storage });
    t.after(() => { client.close(); host.stop(); });
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    const { projection } = await stream.until(value => value.kind === 'snapshot');
    return { client, projection, host };
  };
  const { client, projection, host } = await open();
  assert.equal(projection.runs[0].status, 'completed');
  const cards = projection.turnItems.filter(item => item.type === 'user_input_request');
  assert.equal(cards.length, 2);
  assert.equal(cards[0].responseMode, 'message');
  assert.equal(cards[0].questions[1].allowCustomAnswer, true);
  assert.deepEqual(cards[0].questions[0].options.map(option => option.label), ['Project and permissions', 'Project only']);
  assert.deepEqual(projection.runtimeRequests.map(r => [r.status, r.responseCapability.type]), [['pending', 'message'], ['pending', 'message']]);
  const respond = answers => client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', threadId, commandId: 'answer', requestId: cards[0].requestId, answers,
  });
  await assert.rejects(respond({ 0: 'Project only' }), /Answer each question/);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.user-input.dismiss', threadId, commandId: 'dismiss', requestId: cards[1].requestId,
  });
  const recorded = new Promise(resolve => {
    void engine.subscribe(({ method, params }) => {
      if (method === 'session.event' && params.sessionId === threadId && params.event.type === 'user/message') resolve();
    });
  });
  await respond({ 0: 'Project only', 1: 'Choose each time' });
  await assert.rejects(respond({ 0: 'Project only', 1: 'Twice' }), /no longer waiting/);
  assert.deepEqual(engine.answers, []);
  const sent = engine.requests.filter(r => r.method === 'session/prompt');
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].params.contentBlocks, [{ type: 'text', text: 'Next YAML?\nProject only\n\nWhy?\nChoose each time' }]);
  await recorded;
  client.close(); host.stop();
  assert.deepEqual((await open()).projection.runtimeRequests.map(r => r.status), ['resolved', 'cancelled']);
});

test('a live Codex question replaces its own preview and steers only the current turn', async t => {
  const threadId = 'codex-live-question';
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  engine.seed(threadId, 'Codex question', [
    ['plugin:external-harness/session', { harness: 'codex', model: 'gpt-6-sol' }],
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start' }] }],
    ['plugin:external-harness/steering-ready', { sessionId: threadId, messageId: 'active', turn: 1 }],
  ]);
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus(threadId, 'running');
  engine.emitFrame(threadId, { type: 'start', turn: 1, step: 1, attemptId: 'preview' });
  engine.emitFrame(threadId, { type: 'chunk', attemptId: 'preview', index: 0, chunk: { type: 'text-delta', text: 'Which?' } });
  engine.emitEvent(threadId, 'plugin:external-harness/message-questions', {
    turn: 1, sessionId: threadId, itemId: 'ask', attemptId: 'preview', questions: [{ id: '0', question: 'Which?', options: [] }],
  });
  const { projection } = await stream.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.length);
  assert.equal(projection.runs[0].status, 'running');
  assert.equal(projection.turnItems.some(item => item.type === 'assistant_message'), false);
  const original = engine.request.bind(engine);
  const calls = [];
  let refuse = true;
  engine.request = async (method, params) => {
    if (method === 'session/prompt') {
      if (refuse) throw new Error('Offline');
      calls.push(params);
      return { messageId: params.messageId };
    }
    if (method === 'session/queue/steer') {
      calls.push(params);
      return { steered: false }; // The native turn ended after admission. The queued reply remains.
    }
    return original(method, params);
  };
  const answer = () => client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', threadId, commandId: 'answer', requestId: projection.runtimeRequests[0].id, answers: { 0: 'Other' },
  });
  await assert.rejects(answer(), /Offline/);
  refuse = false;
  await answer();
  const after = await client.call('orchestration.getThreadProjection', { threadId });
  assert.equal(after.messages.filter(message => message.text === 'Which?\nOther').length, 1);
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[0].contentBlocks, [{ type: 'text', text: 'Which?\nOther' }]);
  assert.deepEqual(calls[1], { sessionId: threadId, commandId: 'answer', messageId: calls[0].messageId, targetMessageId: 'active' });
});

test('question of Claude: T3 question card, answers in the engine\'s form', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-q', 'Q', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'спроси меня' }] }]]);
  const { client } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-q' });
  await thread.until(value => value.kind === 'snapshot');
  engine.askQuestion({ requestId: 'q-1', sessionId: 'chat-q', questions: [{ id: 'color', question: 'Какой цвет?', options: [{ label: 'Синий' }, { label: 'Красный', description: 'тёплый' }] }] });
  const asked = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(r => r.kind === 'user_input'));
  const card = itemsOf(asked).find(item => item.type === 'user_input_request');
  assert.deepEqual(card.questions[0].options, [{ label: 'Синий', description: 'Синий', value: 'Синий' }, { label: 'Красный', description: 'тёплый', value: 'Красный' }]);
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'c1', threadId: 'chat-q', requestId: 'q-1', answers: { color: 'Красный' } });
  assert.deepEqual(engine.answers, [{ requestId: 'q-1', answer: { answers: [{ id: 'color', selected: ['Красный'] }] } }]);
  engine.askQuestion({ requestId: 'q-2', sessionId: 'chat-q', questions: [{ id: 'name', question: 'Имя?' }] });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.length === 2);
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'c2', threadId: 'chat-q', requestId: 'q-2', answers: { name: 'Вася' } });
  assert.deepEqual(engine.answers.at(-1).answer, { answers: [{ id: 'name', selected: [], custom: 'Вася' }] });

  engine.askQuestion({ requestId: 'q-3', sessionId: 'chat-q', questions: [{ id: 'detail', question: 'Подробности?' }] });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(r => r.id === 'q-3'));
  await assert.rejects(client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', commandId: 'c3-image', threadId: 'chat-q', requestId: 'q-3',
    answers: { detail: 'оставить черновик' }, attachmentsByQuestionId: { detail: [{ type: 'image', id: 'img-1' }] },
  }), /Remove the attachments to submit this answer/);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-q' })).runtimeRequests.find(r => r.id === 'q-3').status, 'pending');

  const answerQuestion = engine.answerQuestion.bind(engine);
  engine.answerQuestion = async () => { throw new Error('bridge send failed'); };
  const failedAnswer = await client.request('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', commandId: 'c3-failed', threadId: 'chat-q', requestId: 'q-3', answers: { detail: 'Повторить' },
  });
  assert.deepEqual(failedAnswer.cause[0], { _tag: 'Fail', error: {
    _tag: 'OrchestrationV2DispatchCommandError', commandId: 'c3-failed',
    commandType: 'runtime-request.respond', message: 'bridge send failed',
  } });
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-q' })).runtimeRequests.find(r => r.id === 'q-3').status, 'pending');
  engine.answerQuestion = answerQuestion;
  await client.call('orchestration.dispatchCommand', {
    type: 'runtime-request.respond', commandId: 'c3-retry', threadId: 'chat-q', requestId: 'q-3', answers: { detail: 'Повторить' },
  });
  assert.deepEqual(engine.answers.at(-1), { requestId: 'q-3', answer: { answers: [{ id: 'detail', selected: [], custom: 'Повторить' }] } });

  engine.askQuestion({ requestId: 'q-approval', sessionId: 'chat-q', questions: [{
    id: 'access', question: 'Generic question', detail: 'Generic detail', header: 'Access',
    options: [{ label: 'allow' }, { label: 'deny' }],
    intent: {
      kind: 'approval', approve: 'allow', reject: 'deny', subject: { name: 'Workspace connector' },
      display: {
        question: { en: 'Connect to this workspace?', fr: 'Se connecter à cet espace ?' },
        detail: { en: 'The connector will read project files.', fr: 'Le connecteur lira les fichiers.' },
        approve: { en: 'Connect once', fr: 'Connecter une fois' },
      },
    },
  }] });
  const approval = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(r => r.id === 'q-approval'));
  const approvalCard = itemsOf(approval).find(item => item.requestId === 'q-approval');
  assert.equal(approvalCard.questions[0].header, 'Workspace connector · Access');
  assert.equal(approvalCard.questions[0].question, 'Connect to this workspace?\n\nThe connector will read project files.\n\nGeneric detail');
  assert.equal(approvalCard.questions[0].options[0].label, 'Connect once');
  assert.equal(approvalCard.questions[0].options[0].value, 'allow');
  await client.call('orchestration.dispatchCommand', { type: 'runtime-request.respond', commandId: 'c4', threadId: 'chat-q', requestId: 'q-approval', answers: { access: 'allow' } });
  assert.deepEqual(engine.answers.at(-1), { requestId: 'q-approval', answer: { answers: [{ id: 'access', selected: ['allow'] }] } });
});

test('engine loss closes ordinary questions as unanswered history', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-lost-q', 'Q', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'ask' }] }]]);
  const { host, client } = connect(engine);
  try {
    const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-lost-q' });
    await thread.until(value => value.kind === 'snapshot');
    engine.askQuestion({ requestId: 'q-lost', sessionId: 'chat-lost-q', questions: [{ id: 'q', question: 'Ответ?' }] });
    await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(r => r.id === 'q-lost'));
    engine.setStatus('unavailable');
    const closed = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.find(r => r.id === 'q-lost')?.status === 'cancelled');
    assert.equal(itemsOf(closed).find(item => item.requestId === 'q-lost').status, 'cancelled');
    await assert.rejects(client.call('orchestration.dispatchCommand', {
      type: 'runtime-request.respond', commandId: 'late-answer', threadId: 'chat-lost-q', requestId: 'q-lost', answers: { q: 'too late' },
    }));
    assert.equal(engine.answers.some(answer => answer.requestId === 'q-lost'), false);
  } finally { host.stop(); client.close(); }
});

test('a failed private credential delivery can close its stale form without recording the secret', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-secret-q', 'Q', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'credential' }] }]]);
  const { host, client } = connect(engine);
  try {
    const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-secret-q' });
    await thread.until(value => value.kind === 'snapshot');
    engine.askQuestion({ requestId: 'q-secret', sessionId: 'chat-secret-q', questions: [{ id: 'credential', question: '   ', intent: { kind: 'secret-file' } }] });
    const asked = await thread.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item => item.requestId === 'q-secret'));
    const request = itemsOf(asked).find(item => item.requestId === 'q-secret');
    assert.equal(request.reason, 'This request requires a credential to continue. The requester did not provide a reason.');
    assert.doesNotMatch(request.reason, /\?/);
    const secretAttempts = [];
    engine.answerSecret = async (_sessionId, requestId, secret) => {
      secretAttempts.push({ requestId, secret });
      throw new Error('private storage failed');
    };
    const privateValue = 'never-store-this-secret';
    await assert.rejects(client.call('secrets.answerRequest', {
      threadId: 'chat-secret-q', turnItemId: 'item-question-q-secret', answer: { type: 'save', secret: privateValue },
    }));
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-secret-q' })).turnItems.find(item => item.requestId === 'q-secret').status, 'waiting');
    assert.deepEqual(secretAttempts, [{ requestId: 'q-secret', secret: privateValue }]);
    engine.notify('user-question.cancelled', { requestId: 'q-secret' });
    const closed = await thread.until(value => value.kind === 'snapshot' && value.projection.turnItems.find(item => item.requestId === 'q-secret')?.status === 'cancelled');
    assert.equal(itemsOf(closed).find(item => item.requestId === 'q-secret').type, 'secret_request');
    assert.equal(JSON.stringify(closed.projection).includes('never-store-this-secret'), false);
  } finally { host.stop(); client.close(); }
});

test('access mode: T3\'s exact switch is scoped to the thread; the default setting stays where new threads start', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-m', 'M', []);
  const { client } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  await config.until(value => value.type === 'snapshot');
  await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'c1', threadId: 'chat-m', runtimeMode: 'approval-required' });
  assert.deepEqual(engine.requests.filter(r => r.method === 'hoh/executor/access/set').map(r => r.params), [{ executor: 'claude', sessionId: 'chat-m', mode: 'confirm', runtimeMode: 'confirm' }]);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-m' })).thread.runtimeMode, 'approval-required');
  // T3 shows the mode chip under the composer of a started thread while its mode differs from this setting.
  assert.equal((await client.call('server.getSettings', {})).defaultRuntimeMode, 'full-access');
  // T3's in-between modes keep their exact Codex meaning (the legacy field stays confirm).
  await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'c2', threadId: 'chat-m', runtimeMode: 'auto-accept-edits' });
  assert.equal(engine.sessionAccess.get('chat-m'), 'auto-accept-edits');
});

test('Full is only the fresh-chat default; a version-1 browser cache cannot widen a recordless legacy conversation', async () => {
  const items = new Map([[mod.host.STORAGE_KEY, JSON.stringify({ version: 1, defaultMode: 'confirm' })]]);
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('legacy-chat', 'Legacy', []);
  Object.assign(engine.store.get('legacy-chat'), { executor: 'claude', model: 'claude-sonnet' });
  const { client } = connect(engine, { storage });
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert.equal(snapshot.snapshot.threads.find(thread => thread.id === 'legacy-chat').runtimeMode, 'approval-required');
  assert.equal((await client.call('server.getSettings', {})).defaultRuntimeMode, 'full-access');

  await client.call('orchestration.launchThread', {
    commandId: 'fresh', threadId: 'fresh-chat', projectId: 'hoh-project', title: 'Fresh',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  assert.equal(engine.sessionAccess.get('fresh-chat'), 'full');
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).version, 2);
});

test('the thread always shows the engine running mode while a different choice is pending', async () => {
  const engine = new FakeEngine();
  engine.seed('running-mode', 'Running mode', []);
  Object.assign(engine.store.get('running-mode'), {
    executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', runningRuntimeMode: 'full',
  });
  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert.equal(snapshot.snapshot.threads.find(thread => thread.id === 'running-mode').runtimeMode, 'full-access');

  await client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'pending-confirm', threadId: 'running-mode', runtimeMode: 'approval-required',
  });
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'running-mode' })).thread.runtimeMode, 'full-access');

  await client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'return-full', threadId: 'running-mode', runtimeMode: 'full-access',
  });
  assert.equal(engine.sessionAccess.get('running-mode'), 'full', 'returning to the running mode replaces the pending choice');
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'pending-confirm-again', threadId: 'running-mode', runtimeMode: 'approval-required',
  });
  delete engine.store.get('running-mode').runningRuntimeMode;
  engine.emitStatus('running-mode', 'idle');
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'running-mode' })).thread.runtimeMode, 'approval-required');
});

test('each queued message captures its own access choice even when it matches the running turn', async () => {
  const engine = new FakeEngine();
  engine.seed('queue-modes', 'Queued', []);
  Object.assign(engine.store.get('queue-modes'), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', runningRuntimeMode: 'confirm' });
  const observed = [];
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/prompt') observed.push(engine.sessionAccess.get(params.sessionId));
    const result = await request(method, params);
    if (method === 'session/prompt') engine.store.get('queue-modes').runningRuntimeMode = 'confirm';
    return result;
  };
  const { client } = connect(engine);
  await (await client.stream('orchestration.subscribeShell', {})).until(value => value.kind === 'snapshot');
  for (const [id, runtimeMode] of [['B', 'full-access'], ['C', 'approval-required']]) {
    await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: id, threadId: 'queue-modes', messageId: id, text: id, attachments: [], runtimeMode, dispatchMode: { type: 'queue_after_active' } });
  }
  assert.deepEqual(observed, ['full', 'confirm']);
});

test('the launch event publishes B full while C supervised is queued and defeats stale access replies', async () => {
  const engine = new FakeEngine();
  engine.seed('queue-current', 'Queued', []);
  Object.assign(engine.store.get('queue-current'), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', runningRuntimeMode: 'confirm' });
  const { client } = connect(engine);
  await (await client.stream('orchestration.subscribeShell', {})).until(value => value.kind === 'snapshot');
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    const result = await original(method, params);
    if (method === 'session/prompt') engine.store.get('queue-current').runningRuntimeMode = 'confirm';
    return result;
  };
  for (const [id, runtimeMode] of [['B', 'full-access'], ['C', 'approval-required']]) {
    await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: id, threadId: 'queue-current', messageId: id, text: id, attachments: [], runtimeMode, dispatchMode: { type: 'queue_after_active' } });
  }
  assert.equal(engine.sessionAccess.get('queue-current'), 'confirm');
  let release;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'queue-current' && !release) {
      const stale = await original(method, params);
      return await new Promise(resolve => { release = () => resolve(stale); });
    }
    return original(method, params);
  };
  engine.emitEvent('queue-current', 'turn/start', { turn: 2 });
  await tick(5);
  engine.store.get('queue-current').runningRuntimeMode = 'full';
  engine.emitEvent('queue-current', 'plugin:external-harness/launch', { runtimeMode: 'full' });
  release();
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'queue-current' })).thread.runtimeMode, 'full-access');
  assert.equal(engine.store.get('queue-current').runtimeMode, 'confirm', 'C remains Supervised');
});

test('Codex: app-server models and effort are offered; executor and exact mode apply before the first message', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  const config = await client.call('server.getConfig', {});
  const codex = config.providers.find(provider => provider.instanceId === 'codex');
  assert.equal(codex.driver, 'codex');
  assert.equal(codex.showInteractionModeToggle, false);
  assert.deepEqual(codex.models.map(model => model.slug), ['gpt-6-sol']);
  assert.deepEqual(codex.models[0].capabilities.optionDescriptors[0].options.map(option => [option.id, !!option.isDefault]), [
    ['low', false], ['medium', true], ['high', false],
  ]);

  const launched = await client.call('orchestration.launchThread', {
    commandId: 'cx-launch', threadId: 'cx-chat', projectId: 'hoh-project', title: 'Codex task',
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol', options: [{ id: 'reasoningEffort', value: 'high' }] },
    runtimeMode: 'auto', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'cx-message', text: 'work', attachments: [] },
  });
  assert.equal(launched.projection.thread.providerInstanceId, 'codex');
  assert.equal(launched.projection.thread.runtimeMode, 'unknown');
  await tick(20);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'cx-chat' })).thread.runtimeMode, 'auto');
  const selected = engine.requests.find(request => request.method === 'hoh/executor/select' && request.params.executor === 'codex');
  const access = engine.requests.find(request => request.method === 'hoh/executor/access/set' && request.params.sessionId === 'cx-chat');
  const prompt = engine.requests.find(request => request.method === 'session/prompt' && request.params.sessionId === 'cx-chat');
  assert.deepEqual(selected.params, { executor: 'codex', model: 'gpt-6-sol' });
  assert.deepEqual(access.params, { executor: 'codex', sessionId: 'cx-chat', mode: 'confirm', runtimeMode: 'auto' });
  assert.equal(prompt.params.effort, 'high');
  assert(engine.requests.indexOf(access) < engine.requests.indexOf(prompt));
  assert.equal(engine.requests.some(request => request.method === 'hoh/executor/title/generate' && request.params.executor === 'claude'), false);
  await assert.rejects(client.call('orchestration.dispatchCommand', {
    type: 'thread.interaction-mode.set', commandId: 'codex-plan', threadId: 'cx-chat', interactionMode: 'plan',
  }), /did not offer Plan mode/i);
  assert.equal(host.home.entries()[0].providerInstanceId, 'codex');

  const incompatible = new FakeEngine({ codexDiscovery: {
    executor: 'codex', installed: true, version: null, versionStatus: 'unknown',
    auth: 'unknown', detail: 'Codex app-server initialize returned an invalid response.', models: [],
  } });
  const failedConfig = await connect(incompatible).client.call('server.getConfig', {});
  const failedCodex = failedConfig.providers.find(provider => provider.instanceId === 'codex');
  assert.equal(failedCodex.status, 'error');
  assert.match(failedCodex.message, /initialize returned an invalid response/);
});

test('Codex publishes Plan mode separately from access and displays a durable proposed plan', async t => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportsPlanMode = true;
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const configuration = await client.call('server.getConfig', {});
  assert.equal(configuration.providers.find(provider => provider.instanceId === 'codex').showInteractionModeToggle, true);
  assert.equal(configuration.providers.find(provider => provider.instanceId === 'pi').showInteractionModeToggle, false);
  await client.call('orchestration.launchThread', {
    commandId: 'native-plan-launch', threadId: 'native-plan-chat', projectId: 'hoh-project', title: 'Plan fixture',
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' },
    runtimeMode: 'auto', interactionMode: 'plan', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'plan-request', text: 'Outline the change.', attachments: [] },
  });
  assert.equal(engine.requests.find(request => request.method === 'session/prompt').params.interactionMode, 'plan');
  await tick(8);
  engine.emitEvent('native-plan-chat', 'plugin:external-harness/launch', { interactionMode: 'plan', runtimeMode: 'auto' });
  engine.emitEvent('native-plan-chat', 'plugin:external-harness/proposed-plan', { turn: 1, itemId: 'native-1', markdown: '# Outline' });
  await tick(4);
  const projected = await client.call('orchestration.getThreadProjection', { threadId: 'native-plan-chat' });
  assert.equal(projected.thread.interactionMode, 'plan');
  assert.equal(projected.thread.runtimeMode, 'auto');
  assert.ok(JSON.stringify(projected).includes('# Outline'));
});

test('a saved Full access choice follows managed Codex permissions for new and existing chats', async () => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportedRuntimeModes = ['confirm', 'auto-accept-edits', 'auto'];
  const { client, host } = connect(engine);
  try {
    const config = await client.call('server.getConfig', {});
    assert.deepEqual(config.providers.find(provider => provider.instanceId === 'codex').supportedRuntimeModes,
      ['approval-required', 'auto-accept-edits', 'auto']);
    const input = {
      commandId: 'managed-launch', threadId: 'managed-chat', projectId: 'hoh-project',
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'full-access',
      initialMessage: { messageId: 'managed-first', text: 'first prompt', attachments: [] },
    };
    await client.call('orchestration.launchThread', input);
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'managed-followup', threadId: input.threadId,
      runtimeMode: 'full-access', messageId: 'managed-second', text: 'second prompt',
    });
    const access = engine.requests.filter(request => request.method === 'hoh/executor/access/set'
      && request.params.sessionId === input.threadId);
    assert.deepEqual(access.map(request => request.params.runtimeMode), ['confirm', 'confirm']);
    const prompts = engine.requests.filter(request => request.method === 'session/prompt');
    assert.deepEqual(prompts.map(request => request.params.contentBlocks[0].text), ['first prompt', 'second prompt']);
  } finally {
    host.stop();
  }
});

test('a managed Codex policy cannot upgrade Supervised to an automatic mode', async () => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportedRuntimeModes = ['auto-accept-edits', 'auto'];
  const { client, host } = connect(engine);
  try {
    await client.call('server.getConfig', {});
    const input = {
      commandId: 'managed-approval-launch', threadId: 'managed-approval-chat', projectId: 'hoh-project',
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
      initialMessage: { messageId: 'managed-approval-draft', text: 'keep my message', attachments: [] },
    };
    await assert.rejects(client.call('orchestration.launchThread', input), /managed policy blocks/);
    assert.equal(engine.requests.some(request => request.method === 'session/prompt'), false);
    await client.call('orchestration.launchThread', { ...input, commandId: 'managed-approval-retry', runtimeMode: 'auto-accept-edits' });
    assert.equal(engine.requests.filter(request => request.method === 'session/prompt').length, 1);
  } finally {
    host.stop();
  }
});

test('a conflicting cached Codex policy is refreshed before refusal or fallback', async () => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportedRuntimeModes = ['auto'];
  const { client, host } = connect(engine);
  const probes = () => engine.requests.filter(request => request.method === 'hoh/executor/discover')
    .map(request => request.params.executor);
  const codexModes = async () => (await client.call('server.getConfig', {})).providers
    .find(provider => provider.instanceId === 'codex').supportedRuntimeModes;
  try {
    assert.deepEqual(await codexModes(), ['auto']);
    const start = probes().length;
    engine.codexDiscovery = { ...engine.codexDiscovery, supportedRuntimeModes: ['confirm', 'auto'] };
    const threadId = 'stale-managed-chat';
    await client.call('orchestration.launchThread', {
      commandId: 'stale-managed-launch', threadId, projectId: 'hoh-project',
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
    });
    assert.deepEqual(await codexModes(), ['approval-required', 'auto']);
    assert.deepEqual(probes().slice(start), ['codex']);

    engine.codexDiscovery = { ...engine.codexDiscovery, versionStatus: 'unknown', supportedRuntimeModes: undefined };
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId: 'stale-managed-full', threadId, runtimeMode: 'full-access',
    });
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId: 'stale-managed-auto', threadId, runtimeMode: 'auto',
    });
    assert.deepEqual(probes().slice(start), ['codex', 'codex']);
    assert.deepEqual(engine.requests.filter(request => request.method === 'hoh/executor/access/set'
      && request.params.sessionId === threadId).map(request => request.params.runtimeMode), ['confirm', 'full', 'auto']);
  } finally {
    host.stop();
  }
});

test('a failed Codex policy refresh keeps the last known restrictions', async () => {
  const engine = new FakeEngine();
  engine.codexDiscovery.supportedRuntimeModes = ['auto'];
  const request = engine.request.bind(engine);
  let failures = 0;
  let fail = false;
  engine.request = async (method, params) => {
    if (!fail || method !== 'hoh/executor/discover' || params.executor !== 'codex') return request(method, params);
    if (++failures === 1) throw new Error('Discovery timed out');
    return {
      ...engine.codexDiscovery, supportedRuntimeModes: undefined,
      version: null, versionStatus: 'unknown', models: [], detail: 'Codex probe failed',
    };
  };
  const { client, host } = connect(engine);
  try {
    await client.call('server.getConfig', {});
    fail = true;
    const threadId = 'failed-managed-probe-chat';
    const launch = {
      commandId: 'failed-managed-probe-launch', threadId, projectId: 'hoh-project',
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
    };
    await assert.rejects(client.call('orchestration.launchThread', launch), /managed policy blocks/);
    assert.equal(failures, 1);
    await client.call('orchestration.launchThread', {
      ...launch, commandId: 'allowed-managed-probe-launch', runtimeMode: 'auto',
    });
    await assert.rejects(client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId: 'failed-managed-probe-change', threadId, runtimeMode: 'full-access',
    }), /managed policy blocks/);
    assert.equal(failures, 2);
    assert.deepEqual(engine.requests.filter(entry => entry.method === 'hoh/executor/access/set'
      && entry.params.sessionId === threadId).map(entry => entry.params.runtimeMode), ['auto']);
    const config = await client.call('server.getConfig', {});
    assert.deepEqual(config.providers.find(provider => provider.instanceId === 'codex').supportedRuntimeModes, ['auto']);
  } finally {
    host.stop();
  }
});

test('Claude permissions follow the reported CLI capabilities', async () => {
  const engine = new FakeEngine();
  engine.discovery.supportedRuntimeModes = ['confirm', 'auto-accept-edits', 'full'];
  const { client, host } = connect(engine);
  try {
    const config = await client.call('server.getConfig', {});
    assert.deepEqual(config.providers.find(provider => provider.instanceId === 'claudeAgent').supportedRuntimeModes,
      ['approval-required', 'auto-accept-edits', 'full-access']);
  } finally {
    host.stop();
  }
});

test('a restored global Codex selection remains the default provider and model', async () => {
  const engine = new FakeEngine({
    access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } },
  });
  const { client } = connect(engine);
  const config = await client.call('server.getConfig', {});
  assert.deepEqual(config.settings.defaultModelSelection, { instanceId: 'codex', model: 'gpt-6-sol' });
});

test('Kimi Code exposes its native default after a session-free login check', async () => {
  const engine = new FakeEngine({ kimiDiscovery: {
    executor: 'kimi', installed: true, version: '2.5.3', versionStatus: 'supported',
    auth: 'authenticated', models: [],
  } });
  const threadId = 'kimi-native-default';
  const session = engine.seed(threadId, 'Kimi chat', []);
  Object.assign(session, { executor: 'kimi', model: 'default', runtimeMode: 'full' });
  const { host, client } = connect(engine);
  try {
    const { providers: [kimi] } = await client.call('server.refreshProviders', { instanceId: 'kimi' });
    assert.equal(kimi.status, 'ready');
    assert.equal(kimi.models[0].slug, 'default');
    assert.equal(kimi.models[0].name, 'Kimi Code');
    engine.kimiDiscovery.models = [{ id: 'kimi-code/pro', isDefault: true }];
    await client.call('server.refreshProviders', { instanceId: 'kimi' });
    const history = await client.call('orchestration.getThreadProjection', { threadId });
    assert.equal(history.thread.modelSelection.model, 'default');
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'kimi-native-send', threadId,
      messageId: 'kimi-next', text: 'Continue', attachments: [],
    });
    assert.equal(engine.requests.findLast(entry => entry.method === 'session/prompt').params.executorModel, 'default');
    await client.call('server.updateSettings', {
      patch: { defaultModelSelection: { instanceId: 'kimi', model: 'kimi-code/pro' } },
    });
    engine.kimiDiscovery.models = [
      { id: 'default', isDefault: true },
      { id: 'kimi-code/pro', displayName: 'Kimi Pro' },
    ];
    await client.call('server.refreshProviders', { instanceId: 'kimi' });
    assert.deepEqual((await client.call('server.getConfig', {})).settings.defaultModelSelection,
      { instanceId: 'kimi', model: 'default' });
  } finally {
    host.stop();
    client.close();
  }
});

test('a confirmed Kimi model and effort survive older queued bindings and reopening', async () => {
  const engine = new FakeEngine();
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const threadId = 'kimi-pending-pick';
  const source = engine.seed(threadId, 'Kimi chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'prior', source: { kind: 'user' }, content: [{ type: 'text', text: 'First prompt' }] }],
    ['plugin:external-harness/session', { harness: 'kimi', model: 'kimi-code/pro' }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  Object.assign(source, { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const selection = { instanceId: 'kimi', model: 'kimi-code/compact', options: [{ id: 'reasoningEffort', value: 'high' }] };
  const first = connect(engine, { storage });
  try {
    await first.client.call('orchestration.dispatchCommand', {
      type: 'thread.model-selection.set', commandId: 'kimi-pick-before-restart', threadId, modelSelection: selection,
    });
    assert.equal(source.model, 'kimi-code/pro');
    for (const [turn, model] of [[2, selection.model], [3, 'local/third']]) {
      engine.emitEvent(threadId, 'turn/start', { turn });
      engine.emitEvent(threadId, 'user/message', { id: `queued-${turn}`, source: { kind: 'user' }, content: [{ type: 'text', text: 'Queued prompt' }] });
      source.model = model;
      engine.emitEvent(threadId, 'plugin:external-harness/session', { harness: 'kimi', model });
      engine.emitEvent(threadId, 'turn/end', { turn, reason: { kind: 'completed' } });
    }
  } finally {
    first.host.stop();
    first.client.close();
  }
  const restarted = new FakeEngine({ store: engine.store });
  const { host, client } = connect(restarted, { storage });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const history = await client.call('orchestration.getThreadProjection', { threadId });
    assert.deepEqual(history.thread.modelSelection, selection);
    assert.deepEqual(history.runs.map(run => run.modelSelection.model), ['kimi-code/pro', selection.model, 'local/third']);
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'kimi-send-after-restart', threadId,
      messageId: 'kimi-next', text: 'Continue', attachments: [],
    });
    const request = restarted.requests.findLast(entry => entry.method === 'session/prompt');
    assert.equal(request.params.executorModel, selection.model);
    assert.equal(request.params.effort, 'high');
    await stream.until(value => value.kind === 'snapshot' && source.model === selection.model
      && value.projection.runs.at(-1)?.modelSelection.model === selection.model);
    assert.equal(JSON.parse(saved.get(mod.host.STORAGE_KEY)).kimiModelPreferences[threadId], selection.model);
    await client.call('orchestration.dispatchCommand', { type: 'thread.delete', commandId: 'delete-kimi-chat', threadId });
    const state = JSON.parse(saved.get(mod.host.STORAGE_KEY));
    assert.equal(state.kimiModelPreferences[threadId], undefined);
    assert.equal(state.options[threadId], undefined);
  } finally {
    host.stop();
    client.close();
  }
});

test('cold Kimi replay falls back to the latest binding when access has no model', async t => {
  for (const scenario of ['access request fails', 'access response omits the model', 'inventory resolves after replay']) {
    await t.test(scenario, async () => {
      const engine = new FakeEngine();
      const threadId = 'kimi-cold-binding';
      const journalModel = 'custom/model';
      const session = engine.seed(threadId, 'Kimi chat', [
        ['plugin:external-harness/session', { harness: 'kimi', model: 'kimi-code/pro' }],
        ['plugin:external-harness/session', { harness: 'kimi', model: journalModel }],
        ['turn/start', { turn: 2 }],
        ['user/message', { id: 'failed-switch', source: { kind: 'user' }, content: [{ type: 'text', text: 'Switch models' }] }],
        ['plugin:external-harness/kimi-turn-model', { turn: 2, model: 'custom/unavailable' }],
        ['turn/end', { turn: 2, reason: { kind: 'error', error: { code: 'harness', message: 'Model unavailable' } } }],
      ]);
      Object.assign(session, { executor: 'kimi', runtimeMode: 'full' });
      const request = engine.request.bind(engine);
      const releaseInventory = Promise.withResolvers();
      engine.request = async (method, params) => {
        if (method === 'hoh/executor/access/get' && params.sessionId === threadId) {
          if (scenario !== 'access response omits the model' && engine.open.has(threadId)) {
            throw new Error('Access unavailable after resume');
          }
          if (scenario === 'inventory resolves after replay') await releaseInventory.promise;
        }
        return request(method, params);
      };
      const { host, client } = connect(engine, { loadRetries: 0 });
      try {
        if (scenario === 'inventory resolves after replay') {
          const provisional = await client.call('orchestration.getThreadProjection', { threadId });
          assert.equal(provisional.thread.modelSelection.instanceId, 'unknown');
          assert.equal(provisional.runs[0].modelSelection.model, 'custom/unavailable');
          releaseInventory.resolve();
          await tick();
        }
        const history = await client.call('orchestration.getThreadProjection', { threadId });
        assert.equal(history.thread.modelSelection.model, journalModel);
        await client.call('orchestration.dispatchCommand', {
          type: 'message.dispatch', commandId: 'kimi-cold-send', threadId,
          messageId: 'kimi-next', text: 'Continue', attachments: [],
        });
        assert.equal(engine.requests.findLast(entry => entry.method === 'session/prompt').params.executorModel, journalModel);
      } finally {
        releaseInventory.resolve();
        host.stop();
        client.close();
      }
    });
  }
});

test('retrying a first Kimi send applies the newly selected model and effort', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let rejectPrompt = true;
  engine.request = async (method, params) => {
    if (method === 'session/prompt' && rejectPrompt) throw new Error('Prompt was rejected');
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const threadId = 'kimi-first-send-retry';
  const launch = (model, effort) => client.call('orchestration.launchThread', {
    threadId, commandId: `launch-${effort}`, projectId: 'hoh-project',
    runtimeMode: 'full-access', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    modelSelection: { instanceId: 'kimi', model, options: [{ id: 'reasoningEffort', value: effort }] },
    initialMessage: { messageId: 'kimi-first', text: 'First prompt', attachments: [] },
  });
  try {
    await assert.rejects(launch('kimi-code/pro', 'high'));
    assert.equal(engine.store.get(threadId).model, 'kimi-code/pro');
    rejectPrompt = false;
    const retried = await launch('local/other', 'low');
    assert.equal(retried.resumed, true);
    assert.equal(retried.projection.thread.modelSelection.model, 'local/other');
    const { params } = engine.requests.findLast(entry => entry.method === 'session/prompt');
    assert.equal(params.executorModel, 'local/other');
    assert.equal(params.effort, 'low');
  } finally {
    host.stop();
    client.close();
  }
});

test('Kimi history keeps each run’s binding when an edit uses the newly selected model', async () => {
  const engine = new FakeEngine();
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const binding = model => ['plugin:external-harness/session', { harness: 'kimi', model }];
  const turn = (number, model) => [
    ['turn/start', { turn: number }],
    ['user/message', { id: `kimi-${number}`, source: { kind: 'user' }, content: [{ type: 'text', text: `Prompt ${number}` }] }],
    ...(model ? [binding(model)] : []),
    ['turn/end', { turn: number, reason: { kind: 'completed' } }],
  ];
  const threadId = 'kimi-edit';
  const source = engine.seed(threadId, 'Kimi chat', [
    binding(), ...turn(1), ...turn(2, 'kimi-code/pro'), ...turn(3),
  ]);
  Object.assign(source, { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method !== 'session/prompt') return request(method, params);
    engine.requests.push({ method, params });
    const { sessionId, executorModel } = params;
    engine.emitEvent(sessionId, 'turn/start', { turn: 2 });
    engine.emitEvent(sessionId, 'user/message', { id: 'edited', source: { kind: 'user' }, content: params.contentBlocks });
    engine.emitEvent(sessionId, 'plugin:external-harness/kimi-turn-model', { turn: 2, model: executorModel });
    engine.emitEvent(sessionId, 'turn/end', { turn: 2, reason: { kind: 'error', error: { message: 'Setup failed' } } });
    return { messageId: 'edited' };
  };
  const selection = { instanceId: 'kimi', model: 'kimi-code/compact', options: [{ id: 'reasoningEffort', value: 'high' }] };
  const { host, client } = connect(engine, { loadRetryMs: 5, storage });
  let branchId;
  try {
    const history = await client.call('orchestration.getThreadProjection', { threadId });
    assert.deepEqual(history.runs.map(run => run.modelSelection.model), ['default', 'kimi-code/pro', 'kimi-code/pro']);
    assert.equal(history.thread.modelSelection.model, 'kimi-code/pro');
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.model-selection.set', commandId: 'kimi-pick', threadId,
      modelSelection: selection,
    });
    await tick(20);
    branchId = await host.editUserMessage(threadId, 'msg-kimi-2', 'Edited prompt');
    assert.equal(source.model, 'kimi-code/pro');
    assert.equal(engine.store.get(branchId).model, 'kimi-code/pro');
    const { params } = engine.requests.findLast(entry => entry.method === 'session/prompt');
    assert.equal(params.sessionId, branchId);
    assert.equal(params.executorModel, selection.model);
    assert.equal(params.effort, 'high');
    const branch = await client.call('orchestration.getThreadProjection', { threadId: branchId });
    assert.deepEqual(branch.runs.map(run => [run.modelSelection.model, run.status]), [['default', 'completed'], [selection.model, 'failed']]);
    const failedHomeEntry = host.home.entries().find(entry => entry.id === branchId);
    assert.deepEqual([failedHomeEntry?.state, failedHomeEntry?.failed], ['ended', true]);
  } finally {
    host.stop();
    client.close();
  }
  const reopened = connect(new FakeEngine({ store: engine.store }), { storage });
  try {
    const branch = await reopened.client.call('orchestration.getThreadProjection', { threadId: branchId });
    assert.deepEqual(branch.thread.modelSelection, selection);
  } finally {
    reopened.host.stop();
    reopened.client.close();
  }
});

test('a Kimi side chat inherits effort only for the model it inherits', async t => {
  const engine = new FakeEngine();
  const threadId = 'kimi-side-parent';
  const first = 'kimi-code/pro';
  const second = 'custom/model';
  const source = engine.seed(threadId, 'Kimi chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'kimi-side-first', source: { kind: 'user' }, content: [{ type: 'text', text: 'Parent prompt' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  Object.assign(source, { executor: 'kimi', model: first, runtimeMode: 'full' });
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  await client.call('orchestration.getThreadProjection', { threadId });

  for (const [model, effort, inheritedEffort] of [[first, 'low', 'low'], [second, 'high', undefined]]) {
    const childId = 'kimi-side-' + effort;
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.model-selection.set', commandId: 'select-' + effort, threadId,
      modelSelection: { instanceId: 'kimi', model, options: [{ id: 'reasoningEffort', value: effort }] },
    });
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.fork', commandId: 'create-' + effort, sourceThreadId: threadId, targetThreadId: childId,
      sourcePoint: { type: 'latest_stable' }, sideChat: true,
    });
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'send-' + effort, threadId: childId,
      messageId: 'prompt-' + effort, text: 'Child prompt', attachments: [],
    });
    const { params } = engine.requests.findLast(entry => entry.method === 'session/prompt');
    assert.equal(params.executorModel, first);
    assert.equal(params.effort, inheritedEffort);
  }
});

test('Kimi output and failures keep their engine run during live updates and replay', () => {
  const first = 'kimi-code/pro';
  const second = 'custom/model';
  const seed = { id: 'kimi-queued-failures', createdAt: 1000, model: first, mode: 'full', executor: 'kimi' };
  const live = new mod.threads.ThreadModel(seed);
  const journal = [];
  const emit = (type, data) => {
    const seq = journal.length;
    const event = { seq, type, time: 1100 + seq, data };
    journal.push(event);
    live.applyEvent(event);
  };
  const start = (turn, engineId, text, model) => {
    emit('turn/start', { turn });
    emit('user/message', { id: engineId, source: { kind: 'user' }, content: [{ type: 'text', text }] });
    emit('plugin:external-harness/kimi-turn-model', { turn, model });
  };
  const fail = (turn, code, message) => emit('turn/end', { turn, reason: { kind: 'error', error: { code, message } } });

  emit('plugin:external-harness/session', { harness: 'kimi', model: first });
  live.sendLocal('first', 'First prompt', 1100);
  live.receipt('engine-first', 'first');
  live.applyStreamFrame({ type: 'start', attemptId: 'first-reasoning', turn: 11, step: 1 }, 1101);
  live.applyStreamFrame({
    type: 'chunk', attemptId: 'first-reasoning', index: 0, chunk: { type: 'reasoning-delta', text: 'Thinking' },
  }, 1102);
  start(11, 'engine-first', 'First prompt', first);

  live.model = second;
  live.sendLocal('queued', 'Queued prompt', 1104);
  assert.deepEqual(live.projection().runs.map(run => run.status), ['running', 'queued']);
  live.applyStreamFrame({ type: 'start', attemptId: 'first-text', turn: 11, step: 1 }, 1105);
  live.applyStreamFrame({
    type: 'chunk', attemptId: 'first-text', index: 0, chunk: { type: 'text-delta', text: 'Answer' },
  }, 1106);
  assert.deepEqual(
    live.projection().turnItems.filter(item => ['reasoning', 'assistant_message'].includes(item.type)).map(item => item.runId),
    ['run-first', 'run-first'],
  );
  emit('plugin:hoh/context-usage', {
    turn: 11, usage: { inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 1 },
  });
  emit('tool/call', { turn: 11, callId: 'read', name: 'Read', arguments: { file_path: 'note.txt' } });
  emit('tool/result', { turn: 11, message: { toolCallId: 'read', content: [{ type: 'text', text: 'Note' }] } });
  emit('assistant/message', {
    turn: 11, step: 1, message: { id: 'answer', content: [
      { type: 'reasoning', text: 'Thinking finished' }, { type: 'text', text: 'Answer finished' },
    ] },
  });
  emit('assistant/message', {
    turn: 11, step: 2, message: { id: 'summary', content: [{ type: 'text', text: 'Summary' }] },
  });
  const resetsAt = 1_800_000_000;
  emit('turn/end', { turn: 11, reason: { kind: 'error', error: { code: 'kimi-usage-limit', message: 'Usage limit reached', resetsAt } } });
  const failed = live.projection();
  assert.deepEqual(failed.runs.map(run => run.status), ['failed', 'queued']);
  assert.equal(failed.runs[1].startedAt, null);
  const queuedItem = failed.turnItems.find(item => item.messageId === 'queued');
  assert.deepEqual([queuedItem.inputIntent, queuedItem.status], ['queued_turn', 'pending']);
  const blocked = mod.threadErrors.usageLimitBlockedRun(failed.runs, failed.turnItems, null);
  assert.equal(blocked?.id, failed.runs[0].id);
  assert.equal(mod.threadErrors.latestRootProviderFailure(blocked, failed.turnItems)?.resetAt, new Date(resetsAt * 1000).toISOString());

  live.receipt('engine-queued', 'queued');
  live.sendLocal('discarded', 'Another queued prompt', 1120);
  live.receipt('engine-discarded', 'discarded');
  emit('plugin:external-harness/kimi-inbox-cancelled', { messageIds: ['engine-discarded'] });
  assert.deepEqual(live.projection().runs.map(run => run.id), ['run-first', 'run-queued']);
  assert.equal(live.projection().runs[1].status, 'queued');
  emit('turn/start', { turn: 12 });
  assert.equal(live.projection().runs[1].status, 'queued');
  emit('user/message', { id: 'engine-queued', source: { kind: 'user' }, content: [{ type: 'text', text: 'Queued prompt' }] });
  emit('plugin:external-harness/kimi-turn-model', { turn: 12, model: second });
  assert.equal(live.projection().runs[1].status, 'running');
  assert.equal(live.projection().turnItems.find(item => item.messageId === 'queued').status, 'completed');
  fail(12, 'harness', 'Model rejected during setup');
  const replay = new mod.threads.ThreadModel({ ...seed, model: second });
  for (const event of journal) replay.applyEvent(event);
  for (const thread of [live, replay]) {
    const { runs, turnItems, messages, providerTurns } = thread.projection();
    assert.deepEqual(runs.map(run => [run.modelSelection.model, run.status]), [[first, 'failed'], [second, 'failed']]);
    assert.deepEqual(turnItems.filter(item => item.type === 'error').map(item => item.runId), runs.map(run => run.id));
    const output = turnItems.filter(item => ['reasoning', 'assistant_message', 'dynamic_tool'].includes(item.type));
    assert.deepEqual(output.map(item => item.runId), Array(4).fill(runs[0].id));
    assert.deepEqual(messages.filter(message => message.role === 'assistant').map(message => message.runId), Array(2).fill(runs[0].id));
    assert.deepEqual(providerTurns.map(turn => [turn.model, turn.ordinal, turn.tokenUsage.usedTokens]), [[first, 1, 11]]);
  }
});

test('a queued external message keeps the current turn active and can be removed by its ID', async t => {
  const engine = new FakeEngine();
  const threadId = 'claude-queue-active-owner';
  engine.seed(threadId, 'Queue', [['plugin:external-harness/session', { harness: 'claude', model: 'claude-sonnet' }]]);
  const request = engine.request.bind(engine);
  const removed = [];
  const resumed = [];
  const edited = [];
  let releaseReceipt;
  let requestQueued;
  const queueSubmitted = new Promise(resolve => { requestQueued = resolve; });
  engine.request = async (method, params) => {
    if (method === 'session/prompt' && params.messageId === 'queued') {
      await new Promise(resolve => { releaseReceipt = resolve; requestQueued(); });
    }
    if (method === 'session/prompt') return { messageId: params.messageId };
    if (method === 'session/queue/edit') {
      edited.push(params);
      return { updated: true };
    }
    if (method === 'session/queue/resume') {
      resumed.push(params);
      engine.emitEvent(threadId, 'plugin:external-harness/queue-hold', { sessionId: threadId, revision: 2, held: false });
      return { resumed: true };
    }
    if (method !== 'hoh/queued-message/cancel') return request(method, params);
    removed.push(params);
    engine.emitEvent(threadId, 'plugin:external-harness/inbox-cancelled', { messageIds: [params.messageId] });
    return { cancelled: true };
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const dispatch = (type, commandId, fields = {}) =>
    client.call('orchestration.dispatchCommand', { type, commandId, threadId, ...fields });
  const send = (id, attachments = []) => dispatch('message.dispatch', `send-${id}`, { messageId: id, text: id, attachments });
  const projection = () => client.call('orchestration.getThreadProjection', { threadId });

  await send('first');
  engine.emitEvent(threadId, 'turn/start', { turn: 1 });
  engine.emitEvent(threadId, 'user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'first' }] });
  const png = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==';
  const { attachments } = await client.call('assets.persistChatAttachments', {
    threadId, messageId: 'queued', attachments: [{
      type: 'image', id: 'queued-image', name: 'red.png', mimeType: 'image/png',
      sizeBytes: Buffer.from(png, 'base64').length, dataUrl: `data:image/png;base64,${png}`,
    }],
  });
  const queued = send('queued', attachments);
  await queueSubmitted;
  assert.equal(host.home.canCancelQueuedMessage(threadId, 'run-queued'), false);
  assert.equal(host.home.canEditQueuedMessage(threadId, 'run-queued'), false);
  releaseReceipt();
  await queued;
  assert.equal(host.home.canCancelQueuedMessage(threadId, 'run-queued'), true);
  assert.equal(host.home.canEditQueuedMessage(threadId, 'run-queued'), true);
  await dispatch('queued-run.edit', 'edit-queued', { runId: 'run-queued', text: 'Updated queued input' });
  assert.deepEqual(edited, [{
    sessionId: threadId, messageId: 'queued', commandId: 'edit-queued', displayedText: 'Updated queued input',
    contentBlocks: [
      { type: 'image', name: 'red.png', mimeType: 'image/png', data: png },
      { type: 'text', text: 'Updated queued input' },
    ],
  }]);
  engine.emitEvent(threadId, 'assistant/message', { turn: 1, step: 1, message: { id: 'progress', content: [{ type: 'text', text: 'First progress' }] } });
  const snapshot = await projection();
  assert.deepEqual(snapshot.runs.map(run => [run.id, run.status]), [['run-first', 'running'], ['run-queued', 'queued']]);
  assert.equal(snapshot.messages.find(message => message.id === 'queued').text, 'Updated queued input');
  assert.equal(snapshot.messages.find(message => message.id === 'queued').attachments[0].id, attachments[0].id);
  assert.equal(snapshot.messages.find(message => message.role === 'assistant').runId, 'run-first');
  await dispatch('queued-run.cancel', 'remove-queued', { runId: 'run-queued' });
  assert.deepEqual(removed, [{ sessionId: threadId, messageId: 'queued' }]);
  assert.deepEqual((await projection()).runs.map(run => run.id), ['run-first']);

  await send('next');
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitEvent(threadId, 'turn/start', { turn: 2 });
  engine.emitEvent(threadId, 'user/message', { id: 'next', source: { kind: 'user' }, content: [{ type: 'text', text: 'next' }] });
  engine.emitEvent(threadId, 'assistant/message', { turn: 2, step: 1, message: { id: 'next-progress', content: [{ type: 'text', text: 'Next progress' }] } });
  assert.deepEqual((await projection()).runs.map(run => [run.id, run.status]), [['run-first', 'completed'], ['run-next', 'running']]);

  await send('awaiting-stop');
  await assert.rejects(dispatch('queued-run.start', 'start-while-busy', { runId: 'run-awaiting-stop' }), /while the chat is stopped/);
  await dispatch('run.interrupt', 'stop-active', { runId: 'run-next', holdQueue: true });
  const stamp = engine.requests.findLast(request => request.method === 'session/cancel').params.hohStopGeneration;
  assert.equal(stamp.runId, 'run-next');
  assert.equal(stamp.holdQueue, true);
  engine.emitEvent(threadId, 'plugin:external-harness/queue-hold', { sessionId: 'some-parent', revision: 99, held: true });
  engine.emitEvent(threadId, 'plugin:external-harness/queue-hold', { sessionId: threadId, revision: 1, held: true });
  engine.emitEvent(threadId, 'turn/end', { turn: 2, reason: { kind: 'aborted', cause: { kind: 'user' } } });
  const pending = (await projection()).runs.find(run => run.id === 'run-awaiting-stop');
  assert.equal(pending.status, 'queued');
  assert.equal(pending.queueHeld, true);
  assert.equal(host.home.canStartQueuedMessage(threadId, pending.id), true);
  await dispatch('queued-run.start', 'start-selected', { runId: pending.id });
  assert.deepEqual(resumed, [{ sessionId: threadId, messageId: 'awaiting-stop' }]);
  engine.emitEvent(threadId, 'plugin:external-harness/queue-hold', { sessionId: threadId, revision: 1, held: true });
  assert.equal((await projection()).runs.find(run => run.id === pending.id).queueHeld, undefined);
});

test('native user events match equal prompts by ID before either acknowledgement', () => {
  const thread = new mod.threads.ThreadModel({ id: 'out-of-order', projectId: 'hoh-project', title: 'Queue', executor: 'claude', model: 'claude-sonnet', createdAt: 1000 });
  thread.sendLocal('first', 'Same text', 1010, [], 'Same text', true);
  thread.sendLocal('second', 'Same text', 1020, [], 'Same text', true);
  thread.applyEvent({ type: 'turn/start', seq: 1, time: 1030, data: { turn: 1 } });
  thread.applyEvent({ type: 'user/message', seq: 2, time: 1040, data: { id: 'second', source: { kind: 'user' }, content: [{ type: 'text', text: 'Same text' }] } });
  assert.deepEqual(thread.projection().runs.map(run => [run.id, run.status]), [['run-first', 'queued'], ['run-second', 'running']]);
  assert.equal(thread.engineStopRunId(thread.stopRunOrdinal()), 'run-second');
  thread.receipt('second', 'second');
  assert.equal(thread.hasJournalMessage('second'), true);
  assert.equal(thread.hasJournalMessage('first'), false);

  thread.applyEvent({ type: 'turn/end', seq: 3, time: 1050, data: { turn: 1, reason: { kind: 'completed' } } });
  thread.sendFailed('first', 1060, new Error('RPC receipt lost'));
  thread.applyEvent({ type: 'turn/start', seq: 4, time: 1070, data: { turn: 2 } });
  thread.applyEvent({ type: 'user/message', seq: 5, time: 1080, data: { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'Same text' }] } });
  thread.applyEvent({ type: 'assistant/message', seq: 6, time: 1090, data: { turn: 2, message: { id: 'done-first', content: [{ type: 'text', text: 'Done' }] } } });
  thread.applyEvent({ type: 'turn/end', seq: 7, time: 1100, data: { turn: 2, reason: { kind: 'completed' } } });
  assert.deepEqual(thread.projection().runs.map(run => [run.id, run.status]), [['run-first', 'completed'], ['run-second', 'completed']]);
});

test('opening a chat with a recovered queue preserves its exact draft and attachments', async t => {
  const engine = new FakeEngine();
  const threadId = 'recovered-queue';
  const image = { type: 'image', attachment: { attachmentId: `sha256:${'a'.repeat(64)}`, name: 'queue.png', mediaType: 'image/png', bytes: 42, width: 2, height: 2 } };
  const file = { type: 'file', attachment: { attachmentId: `sha256:${'b'.repeat(64)}`, name: 'trace.log', bytes: 7 }, display: { id: 'trace-file', mimeType: 'text/plain' } };
  const queued = (id, value, owner = threadId, extra = {}) => ({
    sessionId: owner,
    message: { role: 'user', id, content: [image, file, { type: 'text', text: value }], source: { kind: 'user', atelierQueuedUser: true, ...extra } },
  });
  engine.seed(threadId, 'Queue', [
    ['plugin:external-harness/session', { harness: 'claude', model: 'claude-sonnet' }],
    ['plugin:external-harness/queued-user', queued('inherited', 'Inherited prompt', 'parent-chat')],
    ['plugin:external-harness/queued-user', queued('retained', 'Before edit', threadId, { freshContext: true })],
    ['plugin:external-harness/queued-user', queued('removed', 'Cancelled prompt')],
    ['plugin:external-harness/queued-user-edit', queued('retained', 'Expanded prompt', threadId, { queuedEditText: 'After edit', freshContext: true })],
    ['plugin:external-harness/inbox-cancelled', { messageIds: ['removed'] }],
    ['plugin:external-harness/queue-hold', { sessionId: threadId, revision: 1, held: true }],
  ]);
  const received = [];
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/queue/edit') { received.push(params); return { updated: true }; }
    if (method === 'session/queue/resume') { received.push(params); return { resumed: true }; }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const dispatch = (type, commandId, fields) =>
    client.call('orchestration.dispatchCommand', { type, commandId, threadId, ...fields });
  const projection = await client.call('orchestration.getThreadProjection', { threadId });
  assert.deepEqual(projection.runs.map(run => [run.id, run.status, run.queueHeld]), [['run-retained', 'queued', true]]);
  assert.deepEqual(projection.messages.map(message => message.text), ['After edit']);
  assert.deepEqual(projection.messages[0].attachments.map(attachment => attachment.name), ['queue.png', 'trace.log']);
  assert.equal(projection.turnItems.find(item => item.messageId === 'retained').freshContext, true);
  assert.equal(host.home.canStartQueuedMessage(threadId, 'run-retained'), true);
  assert.equal(engine.requests.some(item => item.method === 'session/prompt'), false);

  await dispatch('queued-run.edit', 'edit-recovered', { runId: 'run-retained', text: 'Edited after restart' });
  assert.deepEqual(received[0].contentBlocks, [image, file, { type: 'text', text: 'Edited after restart' }]);
  await dispatch('queued-run.start', 'start-recovered', { runId: 'run-retained' });
  assert.deepEqual(received[1], { sessionId: threadId, messageId: 'retained' });
});

test('a queued draft unconfirmed by a replacement engine can be explicitly retried', async t => {
  const engine = new FakeEngine();
  const threadId = 'queued-across-engine-loss';
  engine.seed(threadId, 'Queue', [['plugin:external-harness/session', { harness: 'claude', model: 'claude-sonnet' }]]);
  const request = engine.request.bind(engine);
  const submitted = [];
  engine.request = async (method, params) => {
    if (method !== 'session/prompt') return request(method, params);
    submitted.push(params.messageId);
    return { messageId: params.messageId };
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const send = id => client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: `send-${id}`, threadId, messageId: id, text: id, attachments: [] });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  await send('first');
  engine.emitEvent(threadId, 'turn/start', { turn: 1 });
  engine.emitEvent(threadId, 'user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'first' }] });
  await send('queued-draft');
  assert.deepEqual(host.home.pendingSendAttempts(threadId), []);
  engine.open.clear();
  engine.setStatus('restarting');
  engine.setStatus('ready');
  await stream.until(value => value.kind === 'snapshot' && value.projection.runs.some(run => run.id === 'run-queued-draft' && run.status === 'failed'));
  assert.deepEqual(submitted, ['first', 'queued-draft']);
  assert.equal(host.home.pendingSendAttempts(threadId)[0]?.canRetry, true);
  await host.home.retrySend(threadId, 'queued-draft');
  assert.equal(host.home.canCancelQueuedMessage(threadId, 'run-queued-draft'), true);
  assert.deepEqual(host.home.pendingSendAttempts(threadId), []);
  assert.deepEqual(submitted, ['first', 'queued-draft', 'queued-draft']);
});

test('engine restart only confirms queue admissions present in the recovered journal', async t => {
  const engine = new FakeEngine();
  const threadId = 'queue-confirm-after-restart';
  const session = engine.seed(threadId, 'Queue', [
    ['plugin:external-harness/session', { harness: 'claude', model: 'claude-sonnet' }],
  ]);
  const queued = id => ({ sessionId: threadId, message: {
    id, source: { kind: 'user', atelierQueuedUser: true }, content: [{ type: 'text', text: id }],
  } });
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent(threadId, 'plugin:external-harness/queued-user', queued('written'));
  engine.emitEvent(threadId, 'plugin:external-harness/queued-user', queued('unsaved'));
  await stream.until(value => value.kind === 'snapshot' && value.projection.runs.filter(run => run.status === 'queued').length === 2);

  session.events.pop();
  engine.open.clear();
  engine.setStatus('restarting');
  engine.persist(threadId, 'plugin:external-harness/queue-hold', { sessionId: threadId, revision: 1, held: true });
  engine.setStatus('ready');
  const snapshot = await stream.until(value => value.kind === 'snapshot'
    && value.projection.runs.some(run => run.id === 'run-unsaved' && run.status === 'failed'));
  assert.deepEqual(snapshot.projection.runs.map(run => [run.id, run.status, run.queueHeld]), [
    ['run-written', 'queued', true], ['run-unsaved', 'failed', undefined],
  ]);
  assert.equal(engine.requests.some(item => item.method === 'session/prompt'), false);
});

test('a queued steer targets the exact open Codex turn and reuses an acknowledged command', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const threadId = 'codex-queued-steer';
  const message = (id, value) => ({
    id, content: [{ type: 'text', text: value }], source: { kind: 'user', atelierQueuedUser: true },
  });
  engine.seed(threadId, 'Codex steer', [
    ['plugin:external-harness/session', { harness: 'codex', model: 'gpt-6-sol' }],
    ['plugin:external-harness/queued-user', { sessionId: threadId, message: message('active', 'Active') }],
    ['turn/start', { turn: 1 }],
    ['user/message', message('active', 'Active')],
    ['plugin:external-harness/steering-ready', { sessionId: threadId, messageId: 'active', turn: 1 }],
    ['plugin:external-harness/queued-user', { sessionId: threadId, message: message('queued', 'Steer this') }],
    ['plugin:external-harness/queued-user', { sessionId: threadId, message: message('later', 'Leave queued') }],
  ]);
  const delegated = [];
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method !== 'session/queue/steer') return original(method, params);
    delegated.push(params);
    engine.emitEvent(threadId, 'plugin:external-harness/queued-user-steer', { ...params, turn: 1, status: 'sending' });
    engine.emitEvent(threadId, 'plugin:external-harness/queued-user-steer', { ...params, turn: 1, status: 'applied', message: message('queued', 'Steer this') });
    return { steered: true };
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus(threadId, 'running');
  const steer = (targetRunId = 'run-active', commandId = 'steer-selected') => client.call('orchestration.dispatchCommand', {
    type: 'queued-message.promote-to-steer', threadId, queuedRunId: 'run-queued', targetRunId, commandId,
  });
  assert.equal(host.home.canSteerQueuedMessage(threadId, 'run-queued', 'run-active'), true);
  await assert.rejects(steer('run-wrong', 'wrong-steer'), /no longer steer/);
  await steer();
  await steer();
  assert.deepEqual(delegated, [{ sessionId: threadId, commandId: 'steer-selected', messageId: 'queued', targetMessageId: 'active' }]);
  const snapshot = await client.call('orchestration.getThreadProjection', { threadId });
  assert.deepEqual(snapshot.runs.map(run => [run.id, run.status]), [['run-active', 'running'], ['run-later', 'queued']]);
  assert.equal(snapshot.turnItems.find(item => item.messageId === 'queued').inputIntent, 'promoted_queued_to_steer');
  assert.equal(snapshot.messages.find(value => value.id === 'queued').runId, 'run-active');
});

test('Kimi Stop records the active turn and discards only queued prompts', async t => {
  for (const endBeforeReply of [true, false]) {
    await t.test(endBeforeReply ? 'journal ends first' : 'cancel reply arrives first', async () => {
      const engine = new FakeEngine();
      const saved = new Map();
      const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
      const threadId = 'kimi-stop-with-queue';
      const model = 'kimi-code/pro';
      const source = engine.seed(threadId, 'Kimi chat', [['plugin:external-harness/session', { harness: 'kimi', model }]]);
      Object.assign(source, { executor: 'kimi', model, runtimeMode: 'full' });
      const request = engine.request.bind(engine);
      const end = () => engine.emitEvent(threadId, 'turn/end', { turn: 11, reason: { kind: 'aborted', reason: { kind: 'user' } } });
      const discard = () => engine.emitEvent(threadId, 'plugin:external-harness/kimi-inbox-cancelled', { messageIds: ['queued-1', 'queued-2'] });
      let promptCount = 0;
      let cancelCount = 0;
      const promptStamps = [];
      const stopStamps = [];
      let refuseStop = true;
      let releaseLastReceipt;
      let lastPromptQueued;
      const lastPromptReady = new Promise(resolve => { lastPromptQueued = resolve; });
      engine.request = async (method, params) => {
        if (method === 'session/prompt') {
          promptStamps.push(params.kimiStopGeneration);
          promptCount++;
          const receipt = { messageId: params.messageId };
          if (promptCount !== 3) return receipt;
          assert.equal(params.contentBlocks[0].type, 'image');
          return new Promise(resolve => {
            releaseLastReceipt = () => resolve(receipt);
            lastPromptQueued();
          });
        }
        if (method === 'session/cancel') {
          stopStamps.push(params.kimiStopGeneration);
          cancelCount++;
          if (refuseStop) throw new Error('Cancel refused');
          if (endBeforeReply) {
            discard();
            end();
          }
          return {};
        }
        return request(method, params);
      };
      const now = () => engine.clock + 500;
      const { host, client } = connect(engine, { storage, now });
      const call = (type, commandId, extra = {}) => client.call('orchestration.dispatchCommand', { type, commandId, threadId, ...extra });
      const projection = () => client.call('orchestration.getThreadProjection', { threadId });
      const stopTimes = () => JSON.parse(saved.get('hoh-host.thread-metadata.v1'))[threadId].stopTimes;
      try {
        await call('message.dispatch', 'first', { messageId: 'first', text: 'Active prompt', attachments: [] });
        engine.emitEvent(threadId, 'turn/start', { turn: 11 });
        engine.emitEvent(threadId, 'user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'Active prompt' }] });
        await call('message.dispatch', 'second', { messageId: 'queued-1', text: 'Queued prompt', attachments: [], modelSelection: { instanceId: 'kimi', model: 'custom/model' } });
        await assert.rejects(call('thread.stop', 'refused'), /Cancel refused/);
        assert.deepEqual(stopTimes(), {});
        assert.equal((await projection()).runs.length, 2);

        refuseStop = false;
        const png = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==';
        const { attachments } = await client.call('assets.persistChatAttachments', {
          threadId, messageId: 'queued-2', attachments: [{
            type: 'image', id: 'queued-image', name: 'red.png', mimeType: 'image/png',
            sizeBytes: Buffer.from(png, 'base64').length, dataUrl: `data:image/png;base64,${png}`,
          }],
        });
        const lastSend = call('message.dispatch', 'third', { messageId: 'queued-2', text: 'Also queued', attachments });
        await lastPromptReady;
        const stoppedAt = now();
        const stop = call('thread.stop', 'accepted');
        await tick();
        try {
          assert.equal(cancelCount, 2);
          await stop;
          assert.deepEqual((await projection()).runs.map(run => run.status),
            endBeforeReply ? ['interrupted', 'queued'] : ['running', 'queued', 'queued']);
        } finally {
          engine.clock += 100;
          releaseLastReceipt();
          await Promise.all([lastSend, stop]);
        }
        if (!endBeforeReply) {
          assert.deepEqual((await projection()).runs.map(run => run.status), ['running', 'queued', 'queued']);
          discard();
          end();
        }
        const stopped = await projection();
        const { source } = promptStamps[0];
        assert.ok(source);
        assert.deepEqual(promptStamps, [0, 0, 1].map(generation => ({ source, generation })));
        assert.deepEqual(stopStamps, [1, 2].map(generation => ({ source, generation })));
        assert.deepEqual(stopTimes(), { 1: stoppedAt });
        assert.deepEqual(stopped.runs.map(run => [run.id, run.status, Date.parse(run.completedAt)]), [['run-first', 'interrupted', stoppedAt]]);
        assert.deepEqual(stopped.messages.map(message => message.text), ['Active prompt']);
        assert.deepEqual(stopped.turnItems.filter(item => item.type === 'run_interrupt_result').map(item => item.runId), ['run-first']);
        assert.equal(host.home.entries().find(entry => entry.id === threadId).stopped, true);
      } finally {
        host.stop();
        client.close();
      }
      const reopened = connect(new FakeEngine({ store: engine.store }), { storage });
      try {
        const replay = await reopened.client.call('orchestration.getThreadProjection', { threadId });
        assert.deepEqual(replay.runs.map(run => [run.ordinal, run.status, Date.parse(run.completedAt)]), [[1, 'interrupted', stopTimes()[1]]]);
        assert.equal(reopened.host.home.entries().find(entry => entry.id === threadId).stopped, true);
      } finally {
        reopened.host.stop();
        reopened.client.close();
      }
    });
  }
});

test('Kimi Stop bypasses another chat’s selection even with a send waiting behind it', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-stop-independent';
  const model = 'kimi-code/pro';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model, runtimeMode: 'full' });
  engine.seed('other-chat', 'Other chat', []);
  const request = engine.request.bind(engine);
  const selectionStarted = Promise.withResolvers();
  const releaseSelection = Promise.withResolvers();
  const operations = [];
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/select' && params.executor === 'claude') {
      selectionStarted.resolve();
      await releaseSelection.promise;
    }
    if (method === 'session/prompt') {
      operations.push(params.contentBlocks[0].text);
      return { messageId: params.messageId };
    }
    if (method === 'session/cancel') operations.push('cancel ' + params.sessionId);
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const dispatch = payload => client.call('orchestration.dispatchCommand', { threadId, ...payload });
  const send = messageId => dispatch({ type: 'message.dispatch', commandId: messageId, messageId, text: messageId });
  try {
    await send('active');
    engine.emitEvent(threadId, 'turn/start', { turn: 1 });
    engine.emitEvent(threadId, 'user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'active' }] });

    const selection = dispatch({
      threadId: 'other-chat', type: 'thread.model-selection.set', commandId: 'slow-selection',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
    });
    await selectionStarted.promise;
    const pendingSend = send('next');
    const skipped = assert.rejects(pendingSend, /cancelled before sending/);
    await tick();
    const stop = dispatch({ type: 'thread.stop', commandId: 'stop' });
    try {
      await Promise.race([stop, tick(500).then(() => assert.fail('Stop waited for the other chat’s selection'))]);
      const projection = await client.call('orchestration.getThreadProjection', { threadId });
      assert.deepEqual(operations, ['active', 'cancel ' + threadId]);
      assert.deepEqual(projection.runs.map(run => run.status), ['running']);
    } finally {
      releaseSelection.resolve();
      await Promise.all([selection, skipped, stop]);
    }
    assert.deepEqual(operations, ['active', 'cancel ' + threadId]);
  } finally {
    host.stop();
    client.close();
  }
});

test('Kimi Stop bypasses same-chat access preflight and preserves the completed turn', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-stop-preflight';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  const accessStarted = Promise.withResolvers();
  const releaseAccess = Promise.withResolvers();
  let completedAt;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/set' && params.sessionId === threadId) {
      accessStarted.resolve();
      await releaseAccess.promise;
    }
    if (method === 'session/cancel') {
      completedAt = engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } }).time;
      engine.emitEvent(threadId, 'turn/start', { turn: 2 });
      engine.emitEvent(threadId, 'user/message', { id: 'queued', source: { kind: 'user' }, content: [{ type: 'text', text: 'queued' }] });
      engine.emitEvent(threadId, 'turn/end', { turn: 2, reason: { kind: 'aborted', reason: { kind: 'user' } } });
    }
    if (method === 'session/prompt') return { messageId: params.messageId };
    return request(method, params);
  };
  const { host, client } = connect(engine, { now: () => engine.clock });
  const send = (messageId, runtimeMode) => client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: messageId, threadId, messageId, text: messageId, runtimeMode,
  });
  try {
    await send('active');
    engine.emitEvent(threadId, 'turn/start', { turn: 1 });
    engine.emitEvent(threadId, 'user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'active' }] });
    await send('queued');
    const skipped = assert.rejects(send('preflight', 'full-access'), /cancelled before sending/);
    await accessStarted.promise;
    const stop = client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop', threadId });
    try {
      await Promise.race([stop, tick(500).then(() => assert.fail('Stop waited for same-chat preflight'))]);
    } finally {
      releaseAccess.resolve();
      await Promise.all([skipped, stop]);
    }
    const projection = await client.call('orchestration.getThreadProjection', { threadId });
    assert.deepEqual(projection.runs.map(run => [run.id, run.status]), [
      ['run-active', 'completed'], ['run-queued', 'interrupted'],
    ]);
    assert.equal(Date.parse(projection.runs[0].completedAt), completedAt);
    assert.deepEqual(projection.turnItems.filter(item => item.type === 'run_interrupt_result').map(item => item.runId), ['run-queued']);
  } finally {
    releaseAccess.resolve();
    host.stop();
    client.close();
  }
});

test('engine loss removes Kimi inbox rows and settles the started turn until history corrects it', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-lost-inbox';
  const model = 'kimi-code/pro';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model, runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  const lastPromptStarted = Promise.withResolvers();
  const lastReceipt = Promise.withResolvers();
  engine.request = async (method, params) => {
    if (method === 'session/prompt') {
      const prompt = params.contentBlocks[0].text;
      if (prompt === 'unconfirmed') {
        lastPromptStarted.resolve();
        return lastReceipt.promise;
      }
      return { messageId: params.messageId };
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const send = messageId => client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: messageId, threadId, messageId, text: messageId,
  });
  const projection = () => client.call('orchestration.getThreadProjection', { threadId });
  try {
    await send('active');
    engine.emitEvent(threadId, 'turn/start', { turn: 1 });
    engine.emitEvent(threadId, 'user/message', { id: 'active', source: { kind: 'user' }, content: [{ type: 'text', text: 'active' }] });
    await send('queued');
    const unconfirmed = send('unconfirmed');
    await lastPromptStarted.promise;
    try {
      assert.deepEqual((await projection()).runs.map(run => run.status), ['running', 'queued', 'queued']);
      engine.setStatus('restarting');
      const lost = await projection();
      assert.deepEqual(lost.runs.map(run => [run.id, run.status]), [['run-active', 'interrupted']]);
      assert.deepEqual(lost.messages.map(message => message.text), ['active']);
      assert(lost.turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));
    } finally {
      lastReceipt.resolve({ messageId: 'unconfirmed' });
      await unconfirmed;
    }

    engine.persist(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    engine.persist(threadId, 'turn/start', { turn: 2 });
    engine.persist(threadId, 'user/message', { id: 'queued', source: { kind: 'user' }, content: [{ type: 'text', text: 'queued' }] });
    engine.persist(threadId, 'turn/end', { turn: 2, reason: { kind: 'completed' } });
    const priorReads = engine.requests.filter(entry => entry.method === 'session/events').length;
    engine.setStatus('ready');
    assert(engine.requests.filter(entry => entry.method === 'session/events').length > priorReads);
    const recovered = await projection();
    assert.deepEqual(recovered.runs.map(run => run.status), ['completed', 'completed']);
    assert.deepEqual(recovered.messages.map(message => message.text), ['active', 'queued']);
    assert(!recovered.turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));
  } finally {
    host.stop();
    client.close();
  }
});

test('a Kimi prompt with a timed-out receipt keeps its local row when its durable echo arrives', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-prompt-timeout';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  let journalReads = 0;
  let promptCalls = 0;
  engine.request = (method, params) => {
    if (method === 'session/prompt') { promptCalls++; return Promise.reject({ code: 'request-timeout', message: 'Request deadline exceeded' }); }
    if (method === 'session/events') journalReads++;
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const messageId = 'local-prompt';
  const text = 'Follow-up';
  const projection = () => client.call('orchestration.getThreadProjection', { threadId });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const readsBeforeSend = journalReads;
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: messageId, threadId, messageId, text, attachments: [],
    });
    assert.deepEqual((await projection()).runs.map(run => run.status), ['queued']);
    assert.equal(promptCalls, 1, 'the fixture reached exactly one engine prompt');
    assert(journalReads > readsBeforeSend, 'history reconciliation begins as soon as the receipt becomes uncertain');
    await stream.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item =>
      item.type === 'system_notice' && /could not confirm whether it received this message/i.test(item.message)));
    engine.emitEvent(threadId, 'turn/start', { turn: 1 });
    engine.emitEvent(threadId, 'user/message', {
      id: 'engine-prompt', source: { kind: 'user' }, content: [{ type: 'text', text }],
    });
    engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    const completed = await projection();
    assert.deepEqual(completed.messages.map(message => message.id), [messageId]);
    assert.deepEqual(completed.runs.map(run => run.status), ['completed']);
    assert(!completed.turnItems.some(item => item.title === 'Message not sent'));
    assert(!completed.turnItems.some(item => /could not confirm whether it received this message/i.test(item.message ?? '')));
  } finally {
    host.stop();
    client.close();
  }
});

test('Kimi reconciles a disconnected send after retrying history with live events buffered', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-lost-receipt';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  let recoveryAttempts = 0;
  let recovering = false;
  let promptRequests = 0;
  let journaled = true;
  engine.request = async (method, params) => {
    if (method === 'session/prompt') {
      promptRequests++;
      if (journaled) {
        engine.persist(threadId, 'turn/start', { turn: 1 });
        engine.persist(threadId, 'user/message', { id: 'engine-prompt', source: { kind: 'user' }, content: params.contentBlocks });
      }
      throw { code: 'connecting', message: 'Connection interrupted' };
    }
    if (method === 'session/events' && recovering && ++recoveryAttempts === 1) throw new Error('Temporary history error');
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetryMs: 5 });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const send = messageId => client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: messageId, threadId, messageId, text: messageId,
    });
    await send('local-prompt');
    engine.setStatus('restarting');
    recovering = true;
    engine.setStatus('ready');
    engine.emitEvent(threadId, 'assistant/message', {
      turn: 1, message: { id: 'reply', content: [{ type: 'text', text: 'Recovered reply' }] },
    });
    engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'completed');
    const projection = lastSnapshot(stream).projection;
    assert.equal(recoveryAttempts, 2);
    assert.deepEqual(projection.messages.map(message => [message.id, message.text]), [
      ['local-prompt', 'local-prompt'], ['msg-a-reply', 'Recovered reply'],
    ]);
    assert(!projection.turnItems.some(item => item.title === 'Message not sent'));

    journaled = false;
    await send('missing-prompt');
    assert(!lastSnapshot(stream).projection.turnItems.some(item => item.title === 'Message not sent'));
    await stream.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item =>
      item.type === 'system_notice' && /could not confirm whether it received this message/i.test(item.message)));
    const promptsBeforeReconnect = promptRequests;
    engine.setStatus('restarting');
    engine.setStatus('ready');
    await stream.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item =>
      item.type === 'system_notice' && /could not confirm whether it received this message/i.test(item.message)));
    assert.equal(lastSnapshot(stream).projection.messages.length, 3, 'the local attempt remains visible while delivery is unknown');
    assert.equal(promptRequests, promptsBeforeReconnect, 'reconciliation never replays an uncertain prompt');
  } finally {
    host.stop();
    client.close();
  }
});

test('Kimi advertises its models and binds a thread only with explicit Full access', async () => {
  const executor = 'kimi';
  const discovery = {
    executor, installed: true, version: '2.7.2', versionStatus: 'supported', auth: 'authenticated',
    models: [
      { id: 'local/demo', displayName: 'Demo', isDefault: true, defaultEffort: 'off', effortLevels: [{ id: 'off' }, { id: 'high' }] },
      { id: 'local/other', displayName: 'Other model' },
    ],
  };
  const providers = { [`${executor}Discovery`]: discovery };
  const engine = new FakeEngine(providers);
  const { host, client } = connect(engine);
  const args = {
    commandId: 'launch-external', threadId: 'external-conversation', projectId: 'hoh-project',
    title: 'Review the file uploader', generateTitle: true,
    modelSelection: { instanceId: executor, model: 'local/demo', options: [{ id: 'reasoningEffort', value: 'high' }] },
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'msg-external', text: 'Review    the file uploader and summarize the failure modes.', attachments: [] },
  };
  try {
    const config = await client.call('server.refreshProviders', { instanceId: executor });
    const provider = config.providers.find(provider => provider.instanceId === executor);
    assert.equal(provider.status, 'ready');
    assert.deepEqual(provider.supportedRuntimeModes, ['full-access']);
    assert.deepEqual(provider.models.map(model => model.slug), ['local/demo', 'local/other']);
    assert.equal(provider.showInteractionModeToggle, false);
    assert.deepEqual(provider.models[0].capabilities.optionDescriptors[0].options.map(option => option.id), ['off', 'high']);

    await assert.rejects(client.call('orchestration.launchThread', { ...args, runtimeMode: 'approval-required' }), /Choose Full access/);
    await assert.rejects(client.call('orchestration.launchThread', { ...args, interactionMode: 'plan', runtimeMode: 'full-access' }), /does not support Plan/);
    assert.equal(engine.store.has(args.threadId), false);
    const launched = await client.call('orchestration.launchThread', { ...args, runtimeMode: 'full-access' });
    assert.equal(launched.projection.thread.providerInstanceId, executor);
    assert.equal(launched.projection.thread.title, args.title);
    await assert.rejects(host.chatTitles.rename(args.threadId), /edited manually/);
    assert(!engine.requests.some(request => request.method === 'hoh/executor/title/generate'));
    assert.equal(engine.store.get(args.threadId).executor, executor);
    assert.equal(engine.store.get(args.threadId).runtimeMode, 'full');
    const live = await client.stream('orchestration.subscribeThread', { threadId: args.threadId });
    await live.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const access = engine.requests.findIndex(r => r.method === 'hoh/executor/access/set' && r.params.executor === executor);
    const prompt = engine.requests.findIndex(r => r.method === 'session/prompt' && r.params.sessionId === args.threadId);
    assert(access >= 0 && prompt > access);
    assert.equal(engine.requests[prompt].params.effort, 'high');
    assert.equal(engine.requests[prompt].params.executorModel, 'local/demo');

    await tick(5);
    const failure = {
      code: 'kimi-usage-limit',
      message: 'Kimi Code’s 5-hour usage limit has been reached.',
      resetsAt: 1_893_474_000,
    };
    engine.emitEvent(args.threadId, 'turn/end', { turn: 1, reason: { kind: 'error', error: failure } });
    engine.emitStatus(args.threadId, 'idle');
    const sideId = 'kimi-side-chat';
    const seed = 'Uploader diagnostics';
    await client.call('orchestration.dispatchCommand', {
      type: 'thread.fork', commandId: 'create-kimi-side', sourceThreadId: args.threadId, targetThreadId: sideId,
      sourcePoint: { type: 'latest_stable' }, title: 'Side chat', sideChat: true,
    });
    const request = engine.request.bind(engine);
    let refuseSeed = true;
    engine.request = (method, params) => {
      if (refuseSeed && method === 'session/chat-title/set' && params.sessionId === sideId) {
        refuseSeed = false;
        return Promise.reject(new Error('Title journal unavailable'));
      }
      return request(method, params);
    };
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'side-prompt', threadId: sideId, messageId: 'side-message',
      text: '  Investigate the uploader server failure  ', titleSeed: seed, runtimeMode: 'full-access',
    });
    await tick(5);
    assert.equal(engine.store.get(sideId).chatTitle.title, seed);
    engine.store.get(sideId).title = 'Investigate the uploader server failure';
    assert(!engine.requests.some(request => request.method === 'hoh/executor/title/generate'));
    engine.store.get(args.threadId).title = args.initialMessage.text;
    const restarted = connect(new FakeEngine({ ...providers, store: engine.store, access: engine.access }));
    try {
      const config = await restarted.client.call('server.getConfig', {});
      assert.deepEqual(config.settings.defaultModelSelection, { instanceId: executor, model: 'local/demo' });
      const snapshot = await restarted.client.call('orchestration.getThreadProjection', { threadId: args.threadId });
      assert.equal(snapshot.thread.providerInstanceId, executor);
      assert.equal(snapshot.thread.runtimeMode, 'full-access');
      assert.equal(snapshot.thread.title, args.title);
      const side = await restarted.client.call('orchestration.getThreadProjection', { threadId: sideId });
      assert.equal(side.thread.title, seed);
    } finally {
      restarted.host.stop();
    }

    await tick(20);
    const projection = await client.call('orchestration.getThreadProjection', { threadId: args.threadId });
    assert.equal(projection.runs.at(-1).status, 'failed');
    assert.deepEqual(projection.turnItems.find(item => item.type === 'error')?.failure, {
      class: 'usage_limit', message: failure.message, code: failure.code, retryable: false,
      resetAt: '2030-01-01T05:00:00.000Z',
    });

    await client.call('orchestration.dispatchCommand', {
      commandId: 'kimi-switch-model', type: 'message.dispatch', threadId: args.threadId,
      messageId: 'kimi-next', text: 'Continue', attachments: [],
      modelSelection: { instanceId: executor, model: 'local/other' }, runtimeMode: 'full-access',
    });
    const nextPrompt = engine.requests.findLast(request => request.method === 'session/prompt');
    assert.equal(nextPrompt.params.executorModel, 'local/other');
    assert.equal(nextPrompt.params.effort, undefined);
  } finally {
    host.stop();
  }
});

test('Pi advertises its models and binds a thread only with explicit Full access', async () => {
  const piDiscovery = {
    executor: 'pi', installed: true, version: '1.6.1', versionStatus: 'supported', auth: 'unknown',
    models: [{ id: 'local/demo', displayName: 'Demo', isDefault: true }],
  };
  const engine = new FakeEngine({ piDiscovery });
  const { host, client } = connect(engine);
  const args = {
    commandId: 'launch-pi', threadId: 'pi-conversation', projectId: 'hoh-project',
    title: 'Login Redirect', generateTitle: true,
    modelSelection: { instanceId: 'pi', model: 'local/demo' },
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'msg-pi', text: 'Fix the login redirect after sign-in', attachments: [] },
  };
  try {
    const config = await client.call('server.refreshProviders', { instanceId: 'pi' });
    const pi = config.providers.find(provider => provider.instanceId === 'pi');
    assert.equal(pi.status, 'ready');
    assert.deepEqual(pi.supportedRuntimeModes, ['full-access']);
    assert.equal(pi.models[0].slug, 'local/demo');

    await assert.rejects(client.call('orchestration.launchThread', { ...args, runtimeMode: 'approval-required' }), /Choose Full access/);
    assert.equal(engine.store.has(args.threadId), false);
    const launched = await client.call('orchestration.launchThread', { ...args, runtimeMode: 'full-access' });
    assert.equal(launched.projection.thread.providerInstanceId, 'pi');
    assert.equal(launched.projection.thread.title, args.title);
    await assert.rejects(host.chatTitles.rename(args.threadId), /edited manually/);
    assert(!engine.requests.some(request => request.method === 'hoh/executor/title/generate'));
    assert.equal(engine.store.get(args.threadId).executor, 'pi');
    assert.equal(engine.store.get(args.threadId).runtimeMode, 'full');
    const live = await client.stream('orchestration.subscribeThread', { threadId: args.threadId });
    await live.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    const access = engine.requests.findIndex(r => r.method === 'hoh/executor/access/set' && r.params.executor === 'pi');
    const prompt = engine.requests.findIndex(r => r.method === 'session/prompt' && r.params.sessionId === args.threadId);
    assert(access >= 0 && prompt > access);

    const restarted = connect(new FakeEngine({ piDiscovery, store: engine.store, access: engine.access }));
    try {
      const config = await restarted.client.call('server.getConfig', {});
      assert.deepEqual(config.settings.defaultModelSelection, { instanceId: 'pi', model: 'local/demo' });
      const snapshot = await restarted.client.call('orchestration.getThreadProjection', { threadId: args.threadId });
      assert.equal(snapshot.thread.providerInstanceId, 'pi');
      assert.equal(snapshot.thread.runtimeMode, 'full-access');
      assert.equal(snapshot.thread.title, args.title);
    } finally {
      restarted.host.stop();
    }
  } finally {
    host.stop();
  }
});

test('Codex: two conversations keep independent modes instead of racing through a provider global', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const create = (threadId, runtimeMode) => client.call('orchestration.launchThread', {
    commandId: 'create-' + threadId, threadId, projectId: 'hoh-project', title: threadId,
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode,
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  const [a, b] = await Promise.all([create('cx-a', 'auto-accept-edits'), create('cx-b', 'full-access')]);
  assert.deepEqual([a.projection.thread.runtimeMode, b.projection.thread.runtimeMode], ['auto-accept-edits', 'full-access']);
  assert.deepEqual([...engine.sessionAccess.entries()].sort(), [['cx-a', 'auto-accept-edits'], ['cx-b', 'full']]);
});

test('concurrent Claude and Codex launches atomically bind their requested executor, model, and mode', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const launch = (threadId, instanceId, model, runtimeMode) => client.call('orchestration.launchThread', {
    commandId: 'parallel-' + threadId, threadId, projectId: 'hoh-project', title: threadId,
    modelSelection: { instanceId, model }, runtimeMode,
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'message-' + threadId, text: 'hello', attachments: [] },
  });
  const [claude, codex] = await Promise.all([
    launch('parallel-claude', 'claudeAgent', 'claude-opus', 'approval-required'),
    launch('parallel-codex', 'codex', 'gpt-6-sol', 'auto-accept-edits'),
  ]);
  assert.deepEqual(
    [claude.projection.thread.providerInstanceId, codex.projection.thread.providerInstanceId],
    ['claudeAgent', 'codex'],
  );
  assert.deepEqual(
    ['parallel-claude', 'parallel-codex'].map(id => {
      const session = engine.store.get(id);
      return [id, session.executor, session.model, session.runtimeMode];
    }),
    [
      ['parallel-claude', 'claude', 'claude-opus', 'confirm'],
      ['parallel-codex', 'codex', 'gpt-6-sol', 'auto-accept-edits'],
    ],
  );
  for (const id of ['parallel-claude', 'parallel-codex']) {
    const access = engine.requests.find(request => request.method === 'hoh/executor/access/set' && request.params.sessionId === id);
    const prompt = engine.requests.find(request => request.method === 'session/prompt' && request.params.sessionId === id);
    assert(engine.requests.indexOf(access) < engine.requests.indexOf(prompt));
  }
});

test('new-session binding excludes every overlapping global model-selection path', async () => {
  for (const mutation of ['message.dispatch', 'thread.model-selection.set', 'server.updateSettings']) {
    const engine = new FakeEngine();
    engine.seed('existing', 'Existing', []);
    Object.assign(engine.store.get('existing'), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
    const { client } = connect(engine);
    await client.call('orchestration.getThreadProjection', { threadId: 'existing' });

    const originalRequest = engine.request.bind(engine);
    let selectedCodex; let releaseCreate;
    const codexSelected = new Promise(resolve => { selectedCodex = resolve; });
    const createMayContinue = new Promise(resolve => { releaseCreate = resolve; });
    engine.request = async (method, params) => {
      const result = await originalRequest(method, params);
      if (method === 'hoh/executor/select' && params.executor === 'codex') {
        selectedCodex();
        await createMayContinue;
      }
      return result;
    };

    const threadId = 'created-' + mutation;
    const launching = client.call('orchestration.launchThread', {
      commandId: 'launch-' + mutation, threadId, projectId: 'hoh-project', title: threadId,
      modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'auto-accept-edits',
      interactionMode: 'default', workspaceStrategy: { type: 'root' },
      initialMessage: { messageId: 'first-' + mutation, text: 'first send', attachments: [] },
    });
    await codexSelected;
    let changing;
    if (mutation === 'message.dispatch') {
      changing = client.call('orchestration.dispatchCommand', {
        type: mutation, commandId: 'mutate-message', threadId: 'existing', messageId: 'existing-message',
        text: 'existing send', attachments: [], modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
      });
    } else if (mutation === 'thread.model-selection.set') {
      changing = client.call('orchestration.dispatchCommand', {
        type: mutation, commandId: 'mutate-model', threadId: 'existing',
        modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
      });
    } else {
      changing = client.call('server.updateSettings', {
        patch: { defaultModelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' } },
      });
    }
    await tick(0);
    releaseCreate();
    const [launched] = await Promise.all([launching, changing]);
    assert.equal(launched.projection.thread.providerInstanceId, 'codex', mutation);
    assert.deepEqual(
      [engine.store.get(threadId).executor, engine.store.get(threadId).model, engine.store.get(threadId).runtimeMode],
      ['codex', 'gpt-6-sol', 'auto-accept-edits'],
      mutation,
    );
    assert(
      engine.requests.some(request => request.method === 'session/prompt' && request.params.sessionId === threadId),
      `${mutation}: the first send did not reach its bound session`,
    );
    const methods = engine.requests.map(request => [request.method, request.params.executor, request.params.sessionId]);
    const create = methods.findIndex(([method, , session]) => method === 'session/working-directory/get' && session === threadId);
    const laterClaudeSelection = methods.findIndex(([method, executor], index) => method === 'hoh/executor/select' && executor === 'claude' && index > create);
    assert(create >= 0 && laterClaudeSelection > create, `${mutation}: global selection entered the create critical section`);
  }
});

// Access-read fail-closed coverage from the Claude line applies to both executor providers.

test('access mode stays unknown until ready, sends no mode or prompt, then rereads every ready', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } } });
  engine.seed('chat-late', 'Late', []);
  let ready = false;
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' && !ready
    ? Promise.reject(new Error('engine is starting'))
    : request(method, params);
  const { client } = connect(engine, { loadRetryMs: 60_000, loadRetries: 1 });
  const config = await client.stream('subscribeServerConfig', {});
  const unknown = await config.until(value => value.type === 'snapshot');
  assert.deepEqual(unknown.config.providers[0].supportedRuntimeModes, []);
  assert.equal('defaultRuntimeMode' in unknown.config.settings, false);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const rows = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === 'chat-late'));
  assert.equal(rows.snapshot.threads.find(row => row.id === 'chat-late').runtimeMode, 'unknown');

  const failed = await client.request('orchestration.launchThread', {
    commandId: 'unknown-mode', threadId: 'unknown-mode', projectId: 'hoh-project', title: 'Blocked',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-unknown', text: 'must not run', attachments: [] },
  });
  assert.equal(failed._tag, 'Failure');
  assert.equal(engine.requests.some(entry => entry.method === 'hoh/executor/access/set' || entry.method === 'session/prompt'), false);

  ready = true;
  engine.setStatus('ready');
  const known = await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);
  assert.equal(known.config.providers[0].supportedRuntimeModes.at(-1), 'full-access');
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-late' })).thread.runtimeMode, 'full-access');

  engine.access = { ...engine.access, mode: 'auto' };
  engine.setStatus('ready');
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-late' })).thread.runtimeMode, 'auto');
});

test('engine loss immediately hides modes from config and refreshProviders until ready rereads access', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } } });
  const { client } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  const known = await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);
  assert.equal(known.config.settings.defaultRuntimeMode, 'full-access');

  const afterKnown = config.values.length;
  engine.setStatus('restarting');
  const lost = await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 0, afterKnown);
  assert.equal('defaultRuntimeMode' in lost.config.settings, false);
  assert.deepEqual((await client.call('server.refreshProviders', {})).providers[0].supportedRuntimeModes, []);
  const workspaceRefresh = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: '/home/person/Documents/HoH' });
  assert.deepEqual(workspaceRefresh.providers[0].supportedRuntimeModes, []);
  assert.equal(workspaceRefresh.providers[0].workspaceSnapshots.length, 1);

  engine.access = { ...engine.access, mode: 'auto' };
  const beforeReady = config.values.length;
  engine.setStatus('ready');
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4, beforeReady);
  assert.deepEqual((await client.call('server.refreshProviders', {})).providers[0].supportedRuntimeModes,
    ['approval-required', 'auto-accept-edits', 'auto', 'full-access']);
});

test('after a restart the chat comes back from the engine\'s history; an unfinished turn waits on Home as interrupted', async () => {
  const store = new Map();
  const before = new FakeEngine({ store });
  before.seed('chat-r', 'Restart me', [
    ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Первый вопрос' }] }],
    ['turn/start', {}],
    ['assistant/message', { turn: 1, step: 1, message: { id: 'a1', content: [{ type: 'text', text: 'Первый ответ' }] } }],
    ['turn/end', { reason: { kind: 'completed' } }],
    ['user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'Второй вопрос' }] }],
    ['turn/start', {}],
    ['tool/call', { turn: 2, callId: 'c1', name: 'Read', arguments: { file_path: 'note.txt' } }],
  ]);
  store.get('chat-r').model = 'claude-opus';
  const engine = new FakeEngine({ store });
  const { client, host } = connect(engine);
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-r' });
  assert.equal(projection.thread.modelSelection.model, 'claude-opus', 'the chat keeps the model it was bound to');
  const resumeAt = engine.requests.findIndex(r => r.method === 'session/resume');
  assert(resumeAt >= 0 && engine.requests.findIndex((r, index) => index > resumeAt && r.method === 'session/events') > resumeAt, 'opened chat is resumed before its full read');
  assert.deepEqual(projection.runs.map(run => run.status), ['completed', 'interrupted']);
  assert.deepEqual(projection.turnItems.map(item => [item.type, item.status]), [
    ['user_message', 'completed'], ['assistant_message', 'completed'], ['user_message', 'completed'], ['dynamic_tool', 'interrupted'], ['system_notice', 'completed'],
  ]);
  assert.equal(projection.turnItems.at(-1).message, 'Interrupted');
  assert.equal(projection.thread.title, 'Restart me');
  const interrupted = host.home.entries().find(entry => entry.id === 'chat-r');
  assert.deepEqual(
    [interrupted.state, interrupted.interrupted, interrupted.canComplete, interrupted.turnOrdinal],
    ['waiting', true, true, 2],
  );
  await host.home.complete('chat-r');
  assert.equal(host.home.entries().find(entry => entry.id === 'chat-r').state, 'done');
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-r' });
  const snapshot = await thread.until(value => value.kind === 'snapshot');
  assert.equal(snapshot.projection.messages.length, 3);
  // The chat continues after the restart.
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c1', threadId: 'chat-r', messageId: 'm-r', text: 'Продолжим', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs.length === 3);
});

test('Home restores a turn interrupted by window shutdown before the chat is opened', async (t) => {
  const engine = new FakeEngine();
  const id = 'chat-window-shutdown';
  engine.seed(id, 'Interrupted on exit', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Keep working' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'disposed' } } }],
  ]);
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'thread.updated'
    && value.thread.id === id && value.thread.status === 'interrupted');
  const entry = host.home.entries().find(candidate => candidate.id === id);
  assert.deepEqual([entry?.state, entry?.interrupted, entry?.canComplete], ['waiting', true, true]);
  assert.equal(engine.requests.some(request => request.method === 'session/resume'), false);

  assert.equal(await host.home.continue(id, entry.turnOrdinal + 1, 'stale-continue'), false);
  const resumed = await Promise.all([
    host.home.continue(id, entry.turnOrdinal, 'continue-1'),
    host.home.continue(id, entry.turnOrdinal, 'continue-2'),
  ]);
  assert.deepEqual(resumed, [true, false]);
  assert.deepEqual(engine.requests.filter(request => request.method === 'session/prompt').map(({ params }) => [params.sessionId, params.contentBlocks]), [
    [id, [{ type: 'text', text: 'continue' }]],
  ]);
  assert.equal(host.home.entry(id)?.state, 'working');
});

test('engine lost mid-turn: the running turn ends as stopped', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const store = new Map();
  const engine = new FakeEngine({ store });
  engine.seed('chat-l', 'L', []);
  const { client, host } = connect(engine, { storage });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-l' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-l', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'x' }] });
  engine.emitEvent('chat-l', 'turn/start', {});
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');
  engine.setStatus('restarting');
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
  host.flush();
  let interrupted = host.home.entries().find(entry => entry.id === 'chat-l');
  assert.deepEqual([interrupted.state, interrupted.interrupted, interrupted.canComplete], ['waiting', true, true]);
  assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-l'], { turnOrdinal: 1, state: 'waiting', interrupted: true });

  // A late terminal event from the dying engine cannot erase the exact turn already placed in the person's queue.
  engine.emitEvent('chat-l', 'turn/end', { turn: 1, reason: { kind: 'aborted' } });
  host.flush();
  interrupted = host.home.entries().find(entry => entry.id === 'chat-l');
  assert.deepEqual([interrupted.state, interrupted.interrupted, interrupted.canComplete], ['waiting', true, true]);
  await host.home.complete('chat-l');
  const markedAt = host.home.entries().find(entry => entry.id === 'chat-l').doneAt;
  assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-l'], { turnOrdinal: 1, state: 'done', interrupted: true, markedAt });

  // Replay now contains durable `aborted`, so only the persisted Home cause can keep the human decision visible.
  const afterRestart = connect(new FakeEngine({ store }), { storage });
  await afterRestart.host.start();
  const done = afterRestart.host.home.entries().find(entry => entry.id === 'chat-l');
  assert.deepEqual([done.state, done.interrupted, done.canComplete, done.doneAt], ['done', true, undefined, markedAt]);
});

test('a durable final response is recovered once after the engine disconnects before delivery', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-final-recovery', 'Recover final', []);
  const { client, host } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'chat-final-recovery' });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitEvent('chat-final-recovery', 'user/message', { id: 'u-final', source: { kind: 'user' }, content: [{ type: 'text', text: 'Question' }] });
    engine.emitEvent('chat-final-recovery', 'turn/start', { turn: 1 });
    await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');

    engine.setStatus('restarting');
    await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
    // The engine committed these events, but the window lost the live notifications.
    engine.persist('chat-final-recovery', 'assistant/message', { turn: 1, step: 1, message: { id: 'a-final', content: [{ type: 'text', text: 'Recovered answer' }] } });
    engine.persist('chat-final-recovery', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    engine.setStatus('ready');
    const recovered = await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'completed');
    assert.deepEqual(recovered.projection.messages.map(message => message.text), ['Question', 'Recovered answer']);
    assert.equal(recovered.projection.messages.filter(message => message.text === 'Recovered answer').length, 1);
    assert.equal(engine.requests.filter(item => item.method === 'session/prompt').length, 0);
  } finally {
    host.stop();
    client.close();
  }
});

test('a crash placeholder is reconciled when the same turn resumes and completes', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('chat-recovered', 'Recovered', []);
  const { client, host } = connect(engine, { storage, throttleMs: 600000 });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-recovered' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-recovered', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'recover' }] });
  engine.emitEvent('chat-recovered', 'turn/start', { turn: 1 });
  engine.setStatus('restarting');
  host.flush();
  assert.deepEqual(
    [host.home.entries().find(entry => entry.id === 'chat-recovered').state, JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-recovered'].interrupted],
    ['waiting', true],
  );
  assert(host.thread('chat-recovered').projection().turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));

  engine.emitStatus('chat-recovered', 'running');
  host.flush();
  assert.equal(host.home.entries().find(entry => entry.id === 'chat-recovered').state, 'working');
  assert(!host.thread('chat-recovered').projection().turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-recovered'], undefined);
  engine.emitEvent('chat-recovered', 'assistant/message', { turn: 1, message: { id: 'a1', content: [{ type: 'text', text: 'finished after recovery' }] } });
  engine.emitEvent('chat-recovered', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  host.flush();
  const completed = host.home.entries().find(entry => entry.id === 'chat-recovered');
  assert.deepEqual([completed.state, completed.interrupted, completed.canComplete], ['waiting', undefined, true]);
});

test('a late completed event directly reconciles an inferred engine loss', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const store = new Map();
  const engine = new FakeEngine({ store });
  engine.seed('chat-late-completed', 'Late completed', []);
  const { client, host } = connect(engine, { storage, throttleMs: 600000 });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-late-completed' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-late-completed', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'finish late' }] });
  engine.emitEvent('chat-late-completed', 'turn/start', { turn: 1 });
  engine.setStatus('restarting');
  host.flush();
  assert.equal(host.home.entries().find(entry => entry.id === 'chat-late-completed').interrupted, true);

  // Some engines deliver the durable terminal event without first reporting that the same turn resumed.
  engine.emitEvent('chat-late-completed', 'assistant/message', { turn: 1, message: { id: 'a1', content: [{ type: 'text', text: 'finished after all' }] } });
  engine.emitEvent('chat-late-completed', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  host.flush();
  const completed = host.home.entries().find(entry => entry.id === 'chat-late-completed');
  assert.deepEqual([completed.state, completed.interrupted, completed.canComplete], ['waiting', undefined, true]);
  assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-late-completed'], { turnOrdinal: 1, state: 'waiting' });

  const afterRestart = connect(new FakeEngine({ store }), { storage });
  await afterRestart.host.start();
  const restored = afterRestart.host.home.entries().find(entry => entry.id === 'chat-late-completed');
  assert.deepEqual([restored.state, restored.interrupted, restored.canComplete], ['waiting', undefined, true]);
});

test('a pending Stop after recovery is not saved as completed before the engine confirms it', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('chat-stop-recovered', 'Stop recovered', []);
  const { client, host } = connect(engine, { storage, throttleMs: 600000 });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-stop-recovered' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-stop-recovered', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'recover then stop' }] });
  engine.emitEvent('chat-stop-recovered', 'turn/start', { turn: 1 });
  engine.setStatus('restarting');
  host.flush();
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-stop-recovered'].interrupted, true);

  let releaseCancel;
  const cancelGate = new Promise(resolve => { releaseCancel = resolve; });
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/cancel') await cancelGate;
    return request(method, params);
  };

  // Restart before the cancel RPC answers. The persisted state must remain interrupted until turn/end confirms Stop.
  engine.emitStatus('chat-stop-recovered', 'running');
  const stopping = client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop-recovered', threadId: 'chat-stop-recovered' });
  await tick(5);
  assert.notEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-stop-recovered']?.stopped, true);

  host.stop();
  const restarted = connect(new FakeEngine({ store: engine.store }), { storage });
  await restarted.host.start();
  const restored = restarted.host.home.entries().find(entry => entry.id === 'chat-stop-recovered');
  assert.notEqual(restored?.stopped, true);
  releaseCancel();
  await stopping;
  assert.notEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-stop-recovered']?.stopped, true);
  restarted.host.stop();
});

test('a rejected Stop rolls back the durable stopped intent while the original run stays live', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('chat-stop-refused', 'Stop refused', []);
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'session/cancel'
    ? Promise.reject(new Error('cancel refused'))
    : request(method, params);
  const { client, host } = connect(engine, { storage, throttleMs: 600000 });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-stop-refused' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-stop-refused', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'keep running' }] });
  engine.emitEvent('chat-stop-refused', 'turn/start', { turn: 1 });
  host.flush();

  await assert.rejects(
    client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop-refused', threadId: 'chat-stop-refused' }),
    /cancel refused/,
  );
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-stop-refused' });
  assert.equal(projection.runs.at(-1).status, 'running');
  assert(!projection.turnItems.some(item => item.type === 'run_interrupt_request' || item.type === 'run_interrupt_result'));
  assert.equal(host.home.entries().find(entry => entry.id === 'chat-stop-refused').state, 'working');
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['chat-stop-refused'], undefined);
  host.stop();
});

test('socket: interrupt and close end the subscriptions; other addresses are refused', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-s', 'S', []);
  const { host, client } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-s' });
  await thread.until(value => value.kind === 'snapshot');
  client.interrupt(thread);
  await tick(5);
  const count = thread.values.length;
  engine.emitEvent('chat-s', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'после' }] });
  host.flush(); await tick(5);
  assert.equal(thread.values.length, count);
  const target = { WebSocket: class {} };
  const restore = mod.socket.installHohWebSocket(new mod.wire.WireServer(host.handlers()), mod.socket.socketMatcher('hoh.local'), target);
  assert.throws(() => new target.WebSocket('wss://example.com/ws'), /No network socket/);
  const local = new target.WebSocket('ws://hoh.local/ws?frameParts=1');
  await new Promise(resolve => local.addEventListener('open', resolve));
  assert.equal(local.readyState, 1);
  local.close();
  restore();
  assert.equal(typeof target.WebSocket, 'function');
});

test('installHohHost puts socket and fetch in place and starts the host', async () => {
  const engine = new FakeEngine();
  const target = { WebSocket: class {}, fetch: async () => new Response('x') };
  const { host, uninstall } = mod.index.installHohHost({ engine, target });
  const socket = new target.WebSocket('ws://hoh.local/ws');
  const client = { frames: [] };
  socket.addEventListener('message', event => client.frames.push(JSON.parse(event.data)));
  await new Promise(resolve => socket.addEventListener('open', resolve));
  socket.send(JSON.stringify({ _tag: 'Request', id: '1', tag: 'server.getConfig', payload: {}, headers: [] }));
  for (let i = 0; i < 50 && !client.frames.length; i++) await tick(5);
  assert.equal(client.frames[0].exit.value.environment.environmentId, 'hoh-local');
  assert.equal((await (await target.fetch('http://hoh.local/.well-known/t3/environment')).json()).environmentId, 'hoh-local');
  assert(host);
  uninstall();
});

test('settings: whole values are kept, partial nested patches are not; the folder of the engine becomes the project root', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const first = await shell.until(value => value.kind === 'snapshot');
  // No chats yet: no project either (T3's first run); the folder is offered as T3's scratch root.
  assert.deepEqual(first.snapshot.projects, []);
  assert.equal((await client.call('server.getConfig', {})).scratchWorkspaceRoot, '~/Documents/HoH');
  const settings = await client.call('server.updateSettings', { patch: { responseStreamingMode: 'turn', storageCleanup: { enabled: true }, defaultRuntimeMode: 'full-access' } });
  assert.equal(settings.responseStreamingMode, 'turn');
  assert.equal('storageCleanup' in settings, false);
  // The default is where new threads start: the engine's mode changes with the thread that starts in it.
  assert.equal(settings.defaultRuntimeMode, 'full-access');
  assert.equal(engine.access.mode, 'confirm');
  await client.call('orchestration.launchThread', {
    commandId: 'cmd-f', threadId: 'thread-f', projectId: 'hoh-project', title: 'F', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'full-access', interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  const project = await shell.until(value => value.kind === 'project.updated');
  assert.equal(project.project.workspaceRoot, '/home/person/Documents/HoH');
  assert.equal(engine.sessionAccess.get('thread-f'), 'full');
});

test('Stop answered only by the engine going idle still ends the turn as stopped', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-i', 'I', []);
  const { client } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-i' });
  await thread.until(value => value.kind === 'snapshot');
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c1', threadId: 'chat-i', messageId: 'm-i', text: 'долго', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'running');
  await client.call('orchestration.dispatchCommand', { type: 'run.interrupt', commandId: 'c2', threadId: 'chat-i', runId: 'run-m-i' });
  engine.emitStatus('chat-i', 'idle');
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c3', threadId: 'chat-i', messageId: 'm-next', text: 'следующий ход', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  engine.emitEvent('chat-i', 'turn/start', { turn: 2 });
  engine.emitEvent('chat-i', 'user/message', { id: 'm-next', source: { kind: 'user' }, content: [{ type: 'text', text: 'следующий ход' }] });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runs.at(-1)?.status === 'running');
  const cancelsBeforeLateStop = engine.requests.filter(request => request.method === 'session/cancel').length;
  await client.call('orchestration.dispatchCommand', { type: 'run.interrupt', commandId: 'c4-late', threadId: 'chat-i', runId: 'run-m-i' });
  assert.equal(engine.requests.filter(request => request.method === 'session/cancel').length, cancelsBeforeLateStop, 'late Stop is acknowledged without cancelling a later run');
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-i' })).runs.at(-1).status, 'running');
});

test('Stop generation fences a prompt still being prepared for Claude and Codex', async () => {
  for (const executor of ['claude', 'codex']) {
    const model = executor === 'claude' ? 'claude-sonnet' : 'gpt-5.1-codex';
    const instanceId = executor === 'claude' ? 'claudeAgent' : 'codex';
    const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor, model } } });
    engine.seed(`chat-${executor}`, executor, []);
    const request = engine.request.bind(engine);
    let releasePrompt;
    let enteredPrompt;
    const promptEntered = new Promise(resolve => { enteredPrompt = resolve; });
    const promptGate = new Promise(resolve => { releasePrompt = resolve; });
    let stoppedGeneration = 0;
    let promptStamp;
    let stopStamp;
    engine.request = async (method, params) => {
      if (method === 'session/prompt') {
        promptStamp = params.hohStopGeneration;
        enteredPrompt();
        await promptGate;
        if (promptStamp.generation < stoppedGeneration) throw new Error('The prompt was cancelled before admission');
      }
      if (method === 'session/cancel') {
        stopStamp = params.hohStopGeneration;
        stoppedGeneration = stopStamp.generation;
      }
      return request(method, params);
    };
    const { host, client } = connect(engine);
    try {
      const sending = client.call('orchestration.dispatchCommand', {
        type: 'message.dispatch', commandId: `send-${executor}`, threadId: `chat-${executor}`,
        messageId: `m-${executor}`, text: 'message with attachment', attachments: [],
        modelSelection: { instanceId, model },
      });
      await promptEntered;
      await client.call('orchestration.dispatchCommand', {
        type: 'run.interrupt', commandId: `stop-${executor}`, threadId: `chat-${executor}`, runId: `run-m-${executor}`,
      });
      releasePrompt();
      await assert.rejects(sending, /The prompt was cancelled before admission/);
      assert.equal(promptStamp.runId, `run-m-${executor}`);
      assert.equal(promptStamp.generation, 0);
      assert.equal(stopStamp.generation, 1);
      assert.equal(engine.requests.some(item => item.method === 'session/prompt'), false, `${executor} does not start the prompt after the Stop barrier`);
    } finally {
      releasePrompt();
      host.stop();
      client.close();
    }
  }
});

test('the mode chosen for a new thread is in effect for its first message: access/set before session/prompt', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  // T3 sends the composer's choice with the launch of a new thread (useComposerSend.ts `createThread.runtimeMode`).
  const launched = await client.call('orchestration.launchThread', {
    commandId: 'cmd-w', threadId: 'thread-w', projectId: 'hoh-project', title: 'W', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'full-access', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-w', text: 'hi', attachments: [] },
  });
  const order = engine.requests.map(r => r.method);
  const accessWrites = engine.requests.filter(r => r.method === 'hoh/executor/access/set').map(r => r.params);
  assert(accessWrites.length >= 1);
  assert(accessWrites.every(params => JSON.stringify(params) === JSON.stringify({ executor: 'claude', sessionId: 'thread-w', mode: 'full', runtimeMode: 'full' })));
  assert(order.indexOf('hoh/executor/access/set') < order.indexOf('session/prompt'), 'the engine has the mode before Claude starts');
  assert.equal(launched.projection.thread.runtimeMode, 'unknown');
  await tick(20);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'thread-w' })).thread.runtimeMode, 'full-access');
  // A started thread: T3 sends the switch right before the next message (ChatView `persistThreadSettingsForNextTurn`).
  engine.requests.length = 0;
  await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'c1', threadId: 'thread-w', runtimeMode: 'approval-required' });
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c2', threadId: 'thread-w', messageId: 'm-2', text: 'again', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  assert.deepEqual(engine.requests.filter(r => r.method === 'hoh/executor/access/set' || r.method === 'session/prompt').map(r => [r.method, r.params.mode ?? r.params.contentBlocks?.[0]?.text]),
    [['hoh/executor/access/set', 'confirm'], ['session/prompt', 'again']]);
  assert.equal(engine.sessionAccess.get('thread-w'), 'confirm');
  // A thread created with the default mode starts in it.
  await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'c3', threadId: 'thread-w', runtimeMode: 'full-access' });
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'c4', threadId: 'thread-n', projectId: 'hoh-project', title: 'N', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null,
  });
  assert.equal(engine.sessionAccess.get('thread-n'), 'confirm');
});

test('after a restart a finished history has no open turn, and the next answer closes its turn (the engine starts a turn before its message)', async () => {
  const store = new Map();
  const before = new FakeEngine({ store });
  const turn = (n, ask, answer) => [
    ['turn/start', { turn: n }], ['step/start', { turn: n, step: 1 }],
    ['user/message', { id: 'u' + n, source: { kind: 'user' }, content: [{ type: 'text', text: ask }] }],
    ['assistant/message', { turn: n, step: 1, message: { id: 'a' + n, content: [{ type: 'text', text: answer }] } }],
    ['step/end', { turn: n, step: 1 }], ['turn/end', { turn: n, reason: { kind: 'completed' } }],
  ];
  before.seed('chat-z', 'Z', [...turn(1, 'Запомни ZEBRA', 'Запомнил'), ...turn(2, 'Ещё', 'Готово'), ...turn(3, 'И ещё', 'Ок'), ['session/end-seed', {}]]);
  const engine = new FakeEngine({ store });
  const { client } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-z' });
  const loaded = await thread.until(value => value.kind === 'snapshot' && value.projection.runs.length === 3);
  assert.deepEqual(loaded.projection.runs.map(run => run.status), ['completed', 'completed', 'completed']);
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c1', threadId: 'chat-z', messageId: 'm-4', text: 'Какое слово?', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  await thread.until(value => value.kind === 'snapshot' && value.projection.messages.filter(m => m.role === 'user').length === 4);
  engine.emitEvent('chat-z', 'assistant/message', { turn: 4, step: 1, message: { id: 'a4', content: [{ type: 'text', text: 'ZEBRA' }] } });
  engine.emitEvent('chat-z', 'turn/end', { turn: 4, reason: { kind: 'completed' } });
  const done = await thread.until(value => value.kind === 'snapshot' && value.projection.runs.length === 4 && value.projection.runs[3].status === 'completed');
  // T3 shows the thread working while ANY run is running or waiting (client-runtime threadExecution.ts `latestMatchingRun`).
  assert.deepEqual(done.projection.runs.map(run => run.status), ['completed', 'completed', 'completed', 'completed']);
  const shell = await (await client.stream('orchestration.subscribeShell', {})).until(value => value.kind === 'snapshot');
  assert.equal(shell.snapshot.threads.find(row => row.id === 'chat-z').activeRunId, null);
  assert.equal(done.projection.messages.filter(m => m.role === 'user').length, 4, 'the message is shown once');
});

test('Claude\'s models with T3\'s names, Claude Code\'s "default" left out, T3\'s default model for new chats; no Russian in what T3 shows', async () => {
  const engine = new FakeEngine({
    access: { mode: 'confirm', selected: { executor: 'claude', model: 'default' } },
    discovery: { executor: 'claude', installed: true, version: '2.1.329', versionStatus: 'supported', auth: 'authenticated', detail: null, models: [
      { id: 'default', displayName: 'По умолчанию (модель Claude Code)', isDefault: true },
      { id: 'sonnet', displayName: 'Sonnet 5.5' }, { id: 'sonnet[1m]', displayName: 'Sonnet 5.5 (1M context)' }, { id: 'opus', displayName: 'Opus 5.5' },
      { id: 'claude-haiku-4-5-20251001', displayName: 'Haiku 4.5' }, { id: 'experimental-x', displayName: 'Experimental X' },
    ] },
  });
  const { client } = connect(engine);
  const config = await client.call('server.getConfig', {});
  assert.deepEqual(config.providers[0].models.map(model => [model.slug, model.name]), [
    ['opus', 'Claude Opus 5.5'], ['sonnet', 'Claude Sonnet 5.5'], ['claude-haiku-4-5-20251001', 'Claude Haiku 4.5'], ['experimental-x', 'Experimental X'],
  ]);
  assert.deepEqual({ ...(await client.call('server.getSettings', {})).defaultModelSelection }, { instanceId: 'claudeAgent', model: 'opus' });
  assert.doesNotMatch(JSON.stringify(config), /[Ѐ-ӿ]/);
  // An engine that cannot run Claude: T3's own words, not the engine's.
  const missing = new FakeEngine({ discovery: { executor: 'claude', installed: false, version: null, auth: 'unknown', models: [], detail: 'Claude Code не установлен.' } });
  const other = connect(missing).client;
  assert.equal((await other.call('server.getConfig', {})).providers[0].message, 'Claude Agent CLI (`claude`) was not found on PATH.');
  const signedOut = connect(new FakeEngine({ discovery: { executor: 'claude', installed: true, version: '2.1.329', auth: 'unauthenticated', models: [] } })).client;
  assert.equal((await signedOut.call('server.getConfig', {})).providers[0].message, 'Claude Code is not authenticated. Run `claude auth login` and try again.');
  const timedOut = connect(new FakeEngine({ discovery: { executor: 'claude', installed: true, version: null, auth: 'unknown', models: [], failure: { kind: 'timeout', operation: 'version', timeoutSeconds: 20 } } })).client;
  assert.equal((await timedOut.call('server.getConfig', {})).providers[0].message, 'Claude Agent CLI health check timed out after 20 seconds while running `claude --version`.');
  const initializeTimedOut = connect(new FakeEngine({ discovery: { executor: 'claude', installed: true, version: '2.1.329', auth: 'unknown', models: [], failure: { kind: 'timeout', operation: 'initialize', timeoutSeconds: 45 } } })).client;
  assert.equal((await initializeTimedOut.call('server.getConfig', {})).providers[0].message, 'Claude Agent CLI health check timed out after 45 seconds while waiting for `initialize`.');
  const exited = connect(new FakeEngine({ discovery: { executor: 'claude', installed: true, version: null, auth: 'unknown', models: [], failure: { kind: 'exit', operation: 'version', exitCode: 7 } } })).client;
  assert.equal((await exited.call('server.getConfig', {})).providers[0].message, 'Claude Agent CLI health check failed: `claude --version` exited with code 7.');
});

test('reasoning levels: T3\'s levels and default for the model, the chosen one goes to the engine as `effort` of session/prompt', async () => {
  const engine = new FakeEngine({
    access: { mode: 'confirm', selected: { executor: 'claude', model: 'opus' } },
    discovery: { executor: 'claude', installed: true, version: '2.1.329', versionStatus: 'supported', auth: 'authenticated', detail: null, models: [
      { id: 'opus', displayName: 'Opus 5.5' }, { id: 'sonnet', displayName: 'Sonnet 5.5' }, { id: 'claude-haiku-4-5', displayName: 'Haiku 4.5' }] },
  });
  const { client } = connect(engine);
  const config = await client.call('server.getConfig', {});
  const levels = slug => config.providers[0].models.find(model => model.slug === slug).capabilities?.optionDescriptors?.[0];
  assert.deepEqual(levels('opus').options.map(option => option.id), ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(levels('opus').options.find(option => option.isDefault).id, 'medium');
  assert.equal(levels('sonnet').options.find(option => option.isDefault).id, 'high');
  assert.equal(levels('claude-haiku-4-5'), undefined, 'T3 offers none for Haiku 4.5');
  const selection = options => ({ instanceId: 'claudeAgent', model: 'opus', options });
  await client.call('orchestration.launchThread', {
    commandId: 'c1', threadId: 't-e', projectId: 'hoh-project', title: 'E', modelSelection: selection([{ id: 'effort', value: 'xhigh' }]),
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'm1', text: 'one', attachments: [] },
  });
  const message = (id, text, options) => client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c-' + id, threadId: 't-e', messageId: id, text, attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' }, modelSelection: selection(options) });
  await message('m2', 'two', [{ id: 'effort', value: 'low' }]);
  await message('m3', 'three', []);
  await message('m4', 'four', [{ id: 'effort', value: 'ultrathink' }]);
  assert.deepEqual(engine.requests.filter(r => r.method === 'session/prompt').map(r => r.params.effort), ['xhigh', 'low', 'low', undefined]);
});

test('the end of a turn reaches the thread list at once, and the engine going idle closes any open run', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-w', 'W', []);
  const { client } = connect(engine, { throttleMs: 600000 });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-w', 'turn/start', { turn: 1 });
  engine.emitEvent('chat-w', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'go' }] });
  engine.emitEvent('chat-w', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  // No timer, no later change: the row says "completed".
  const row = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'chat-w' && value.thread.status === 'completed');
  assert.equal(row.thread.activeRunId, null);
  // A run left open (the turn's end never came) is closed by `idle`.
  engine.emitEvent('chat-w', 'turn/start', { turn: 2 });
  engine.emitEvent('chat-w', 'user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'again' }] });
  engine.emitStatus('chat-w', 'idle');
  await shell.until(value => value.kind === 'thread.updated' && value.thread.latestRunId === 'run-msg-u2' && value.thread.status === 'completed');
});

test('reasoning level in a started chat: the switch is kept (chip), and every session/prompt carries the chat\'s level', async () => {
  const engine = new FakeEngine({
    access: { mode: 'confirm', selected: { executor: 'claude', model: 'opus' } },
    discovery: { executor: 'claude', installed: true, version: '2.1.329', versionStatus: 'supported', auth: 'authenticated', detail: null, models: [{ id: 'opus', displayName: 'Opus 5.5' }] },
  });
  const { client } = connect(engine);
  const sel = options => ({ instanceId: 'claudeAgent', model: 'opus', ...(options ? { options } : {}) });
  await client.call('orchestration.launchThread', {
    commandId: 'c1', threadId: 't-s', projectId: 'hoh-project', title: 'S', modelSelection: sel([{ id: 'effort', value: 'high' }]),
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'm1', text: 'one', attachments: [] },
  });
  const chip = async () => (await client.call('orchestration.getThreadProjection', { threadId: 't-s' })).thread.modelSelection.options;
  assert.deepEqual(await chip(), [{ id: 'effort', value: 'high' }], 'the first message keeps its level in the chat');
  // T3 changes level of a started chat with thread.model-selection.set (ChatView applyThreadModelPick).
  await client.call('orchestration.dispatchCommand', { type: 'thread.model-selection.set', commandId: 'c2', threadId: 't-s', modelSelection: sel([{ id: 'effort', value: 'max' }]) });
  assert.deepEqual(await chip(), [{ id: 'effort', value: 'max' }]);
  // The next messages carry no options of their own (or the same): the chat's level goes along.
  const message = (id, selection) => client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c-' + id, threadId: 't-s', messageId: id, text: id, attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' }, ...(selection ? { modelSelection: selection } : {}) });
  await message('m2'); await message('m3', sel());
  assert.deepEqual(engine.requests.filter(r => r.method === 'session/prompt').map(r => r.params.effort), ['high', 'max', 'max']);
});

test('the reasoning level survives a confirmed Stop, reopening and a restart of the window', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const store = new Map();
  const discovery = { executor: 'claude', installed: true, version: '2.1.329', versionStatus: 'supported', auth: 'authenticated', detail: null, models: [{ id: 'opus', displayName: 'Opus 5.5' }] };
  const access = { mode: 'confirm', selected: { executor: 'claude', model: 'opus' } };
  const engine = new FakeEngine({ store, access, discovery });
  const { client } = connect(engine, { storage });
  const sel = options => ({ instanceId: 'claudeAgent', model: 'opus', ...(options ? { options } : {}) });
  const launch = id => client.call('orchestration.launchThread', { commandId: 'c-' + id, threadId: id, projectId: 'hoh-project', title: id, modelSelection: sel(), runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'm-' + id, text: id, attachments: [] } });
  const send = (c, threadId, id, selection) => c.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c-' + id, threadId, messageId: id, text: id, attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' }, ...(selection ? { modelSelection: selection } : {}) });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await launch('t-a'); await launch('t-b');
  await client.call('orchestration.dispatchCommand', { type: 'thread.model-selection.set', commandId: 'c1', threadId: 't-a', modelSelection: sel([{ id: 'effort', value: 'max' }]) });
  // The cancel reply acknowledges the request; only the durable end closes the run.
  await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'c2', threadId: 't-a' });
  const pendingStop = await client.call('orchestration.getThreadProjection', { threadId: 't-a' });
  assert.equal(pendingStop.runs.at(-1).status, 'running');
  engine.emitEvent('t-a', 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
  await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 't-a' && value.thread.status === 'interrupted' && value.thread.activeRunId === null);
  // Another chat and back; T3 sends an empty option list with the next message: the level stays.
  await client.call('orchestration.getThreadProjection', { threadId: 't-b' });
  await send(client, 't-a', 'm2', sel([]));
  // A restart of the window: a new host over the same history and storage.
  const second = new FakeEngine({ store, access: engine.access, discovery });
  const again = connect(second, { storage });
  const projection = await again.client.call('orchestration.getThreadProjection', { threadId: 't-a' });
  assert.deepEqual(projection.thread.modelSelection.options, [{ id: 'effort', value: 'max' }]);
  await send(again.client, 't-a', 'm3');
  const efforts = (e, text) => e.requests.filter(r => r.method === 'session/prompt' && r.params.contentBlocks[0].text === text).map(r => r.params.effort);
  assert.deepEqual([efforts(engine, 'm2'), efforts(second, 'm3')], [['max'], ['max']]);
});

test('home screen data: working chats with real steps, a chat waiting for the person, finished ones; nothing when there is nothing', async () => {
  const engine = new FakeEngine();
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const { host, client } = connect(engine, { storage });
  await host.start();
  assert.deepEqual(host.home.entries(), []);
  assert.equal(host.home.entry('missing'), null);
  const user = (id, text) => ({ id, source: { kind: 'user' }, content: [{ type: 'text', text }] });
  const turn = (session, n, text) => { engine.emitEvent(session, 'turn/start', { turn: n }); engine.emitEvent(session, 'user/message', user(session + n, text)); };
  for (const id of ['w1', 'w2', 'p1', 'd1', 'd2']) Object.assign(engine.seed(id, id, []), { executor: 'claude', model: 'claude-sonnet' });
  engine.emitStatus('w1', 'running');
  turn('w1', 1, 'Build report');
  engine.emitEvent('w1', 'tool/call', { turn: 1, callId: 'a', name: 'bash', arguments: { command: 'ls' } });
  engine.emitEvent('w1', 'tool/result', { turn: 1, message: { toolCallId: 'a', content: [{ type: 'text', text: 'x' }] } });
  engine.emitEvent('w1', 'tool/call', { turn: 1, callId: 'b', name: 'read', arguments: { file_path: '/a' } });
  turn('w2', 1, 'Second');
  turn('p1', 1, 'Delete tmp');
  engine.emitEvent('p1', 'tool/call', { turn: 1, callId: 'c', name: 'bash', arguments: { command: 'rm -rf tmp' } });
  engine.askApproval('p1', 'appr-h', 'ignored');
  for (const id of ['d1', 'd2']) { turn(id, 1, 'Done ' + id); engine.emitEvent(id, 'assistant/message', { turn: 1, step: 1, message: { id: 'a' + id, content: [{ type: 'text', text: 'ok' }] } }); engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } }); }
  host.flush();
  const by = Object.fromEntries(host.home.entries().map(entry => [entry.id, entry]));
  assert.deepEqual(host.home.entry('p1'), by.p1);
  assert.deepEqual([by.w1.state, by.w1.steps, by.w2.state, by.p1.state, by.d1.state, by.d2.state], ['working', { done: 1, total: 2 }, 'working', 'waiting', 'waiting', 'waiting']);
  assert.deepEqual([by.d1.canComplete, by.d2.canComplete], [true, true]);
  assert.deepEqual(by.p1.request, { id: 'appr-h', kind: 'approval', requestKind: 'command', text: 'ignored' });
  assert(by.d1.doneAt > 0 && by.w1.doneAt === null);
  await host.home.complete('d1');
  assert.deepEqual([host.home.entries().find(entry => entry.id === 'd1').state, host.home.entries().find(entry => entry.id === 'd2').state], ['done', 'waiting']);
  await client.call('orchestration.dispatchCommand', { type: 'thread.archive', commandId: 'archive-done', threadId: 'd1' });
  assert.equal(host.home.entry('d1'), null);
  await client.call('orchestration.dispatchCommand', { type: 'thread.unarchive', commandId: 'restore-done', threadId: 'd1' });
  assert.equal(host.home.entry('d1').state, 'done');
  // The card's buttons are the chat's own answer.
  let changes = 0; host.home.subscribe(() => { changes++; });
  await host.home.answer('p1', 'appr-h', 'accept');
  assert.deepEqual(engine.decisions, [{ approvalId: 'appr-h', outcome: 'allowed-once' }]);
  assert(changes > 0);
  assert.equal(host.home.entries().find(entry => entry.id === 'p1').request, undefined);
  // A new chat from the home screen's input.
  const id = await host.home.start('Plan the week');
  assert.equal(host.home.entries().find(entry => entry.id === id).state, 'working');
  assert.equal(host.home.projectTitle('hoh-project'), 'No project');
});

test('Home keeps a request above a terminal turn and routes a side-chat request to its parent card', async t => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const selection = { instanceId: 'claudeAgent', model: 'claude-sonnet' };
  await client.call('orchestration.launchThread', {
    commandId: 'request-parent', threadId: 'request-parent', projectId: 'hoh-project', title: 'Parent review',
    modelSelection: selection, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'request-parent-prompt', text: 'Start parent', attachments: [] },
  });
  await tick(5);
  engine.emitEvent('request-parent', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.askApproval('request-parent', 'terminal-parent-approval', 'parent command');
  host.flush();
  const parent = host.home.entries().find(entry => entry.id === 'request-parent');
  assert.equal(parent.state, 'waiting', 'an actionable request outranks a completed turn');
  assert.equal(parent.request.id, 'terminal-parent-approval');

  await client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'request-side-fork', sourceThreadId: 'request-parent', targetThreadId: 'request-side',
    sourcePoint: { type: 'latest_stable' }, title: 'Side investigation', sideChat: true,
  });
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'request-side-prompt', threadId: 'request-side', messageId: 'request-side-message',
    text: 'Inspect this separately', runtimeMode: 'approval-required',
  });
  await tick(5);
  engine.emitEvent('request-side', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.askApproval('request-side', 'terminal-side-approval', 'side-chat command');
  host.flush();
  const side = host.home.entries().find(entry => entry.id === 'request-side');
  assert.equal(side.state, 'waiting', 'a side chat stays actionable after its turn completes');
  assert.equal(side.request.id, 'terminal-side-approval');
  assert.equal(side.parentTitle, 'Parent review');
  assert.equal(host.home.projectEntries().find(entry => entry.id === 'request-side')?.parentTitle, 'Parent review');
  await host.home.answer('request-side', 'terminal-side-approval', 'decline');
  assert.equal(host.home.entries().some(entry => entry.id === 'request-side'), false, 'resolved side-chat requests leave Home');
});

test('home turn lifecycle: Claude reply waits for the person, Mark done survives replay, the next human turn waits again, and old waiting turns are restored', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const store = new Map();
  const engine = new FakeEngine({ store });
  const first = connect(engine, { storage, now: () => engine.clock });
  await first.client.call('orchestration.launchThread', {
    commandId: 'c-live', threadId: 'live-home', projectId: 'hoh-project', title: 'Live home',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'local-message-1', text: 'first', attachments: [] },
  });
  await tick(5);
  engine.emitEvent('live-home', 'assistant/message', { turn: 1, step: 1, message: { id: 'answer-1', content: [{ type: 'text', text: 'ready' }] } });
  engine.emitEvent('live-home', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  first.host.flush();
  const waiting = first.host.home.entries().find(entry => entry.id === 'live-home');
  assert.deepEqual([waiting.state, waiting.turnOrdinal, waiting.canComplete], ['waiting', 1, true]);

  // Answering directly from Waiting starts a new turn and removes the old human disposition without Mark done.
  engine.counter = 1;
  await first.client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'c-next', threadId: 'live-home', messageId: 'local-message-2', text: 'next', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(first.host.home.entries().find(entry => entry.id === 'live-home').state, 'working');
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['live-home'], undefined);
  await tick(5);
  engine.emitEvent('live-home', 'assistant/message', { turn: 2, step: 1, message: { id: 'answer-2', content: [{ type: 'text', text: 'ready again' }] } });
  engine.emitEvent('live-home', 'turn/end', { turn: 2, reason: { kind: 'completed' } });
  first.host.flush();
  assert.deepEqual(
    [first.host.home.entries().find(entry => entry.id === 'live-home').state, JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['live-home']],
    ['waiting', { turnOrdinal: 2, state: 'waiting' }],
  );

  await first.host.home.complete('live-home', 1);
  assert.equal(first.host.home.entries().find(entry => entry.id === 'live-home').state, 'waiting', 'a stale click cannot complete the next turn');
  await first.host.home.complete('live-home', 2);
  assert.equal(first.host.home.entries().find(entry => entry.id === 'live-home').state, 'done');
  const saved = JSON.parse(items.get(mod.host.STORAGE_KEY));
  assert.deepEqual(saved.homeDispositions['live-home'], { turnOrdinal: 2, state: 'done', markedAt: engine.clock });

  // A shell update between history pages must not replace the decision for turn 2 with turn 1.
  const second = new FakeEngine({ store });
  second.clock = engine.clock;
  const request = second.request.bind(second);
  const readingTail = Promise.withResolvers();
  const resume = Promise.withResolvers();
  second.request = async (method, params) => {
    const page = await request(method, params);
    if (method !== 'session/events' || params.sessionId !== 'live-home') return page;
    if (params.afterSeq === undefined) {
      const end = page.events.findIndex(event => event.type === 'turn/end');
      return { events: page.events.slice(0, end + 1), nextSeq: page.events[end].seq, hasMore: true };
    }
    readingTail.resolve();
    await resume.promise;
    return page;
  };
  const again = connect(second, { storage, now: () => second.clock });
  await again.host.start();
  const loading = again.client.call('orchestration.getThreadProjection', { threadId: 'live-home' });
  await readingTail.promise;
  try {
    await again.client.call('orchestration.dispatchCommand', {
      type: 'thread.pin', commandId: 'pin-during-replay', threadId: 'live-home',
    });
    const partial = again.host.home.entry('live-home');
    assert.deepEqual([partial.state, partial.turnOrdinal], ['done', 2]);
    assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['live-home'], saved.homeDispositions['live-home']);
  } finally {
    resume.resolve();
  }
  const projection = await loading;
  const replayed = again.host.home.entries().find(entry => entry.id === 'live-home');
  assert.notEqual(projection.runs[0].id, 'run-local-message-1');
  assert.deepEqual([replayed.state, replayed.turnOrdinal], ['done', 2]);

  second.counter = 2;
  await again.client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'c-third', threadId: 'live-home', messageId: 'local-message-3', text: 'one more', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(again.host.home.entries().find(entry => entry.id === 'live-home').state, 'working');
  await tick(5);
  second.emitEvent('live-home', 'assistant/message', { turn: 3, step: 1, message: { id: 'answer-3', content: [{ type: 'text', text: 'ready once more' }] } });
  second.emitEvent('live-home', 'turn/end', { turn: 3, reason: { kind: 'completed' } });
  again.host.flush();
  assert.deepEqual(
    [again.host.home.entries().find(entry => entry.id === 'live-home').state, JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['live-home']],
    ['waiting', { turnOrdinal: 3, state: 'waiting' }],
  );

  // The ordinary "today" peek no longer includes this chat, but a persisted human wait must still load it.
  const later = new FakeEngine({ store });
  later.clock = second.clock + 2 * 24 * 60 * 60 * 1000;
  const restored = connect(later, { storage, now: () => later.clock });
  await restored.host.start();
  await tick(5);
  restored.host.flush();
  const oldWaiting = restored.host.home.entries().find(entry => entry.id === 'live-home');
  assert.deepEqual([oldWaiting.state, oldWaiting.turnOrdinal, oldWaiting.canComplete], ['waiting', 3, true]);
  assert(oldWaiting.doneAt < later.clock);
  await restored.host.home.complete('live-home', 3);
  const oldMarked = restored.host.home.entries().find(entry => entry.id === 'live-home');
  assert.deepEqual([oldMarked.state, oldMarked.doneAt], ['done', later.clock]);
});

test('home disposition migration classifies a completed reply older than today even without prior metadata', async () => {
  const items = new Map([[mod.host.STORAGE_KEY, JSON.stringify({ version: 1 })]]);
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('before-upgrade', 'Before upgrade', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'old-u', source: { kind: 'user' }, content: [{ type: 'text', text: 'old request' }] }],
    ['assistant/message', { turn: 1, message: { id: 'old-a', content: [{ type: 'text', text: 'old answer' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  engine.clock += 2 * 24 * 60 * 60 * 1000;
  const { host } = connect(engine, { storage, now: () => engine.clock });
  await host.start();
  await tick(5); // Home history classification is intentionally outside the T3 startup barrier.
  host.flush();
  const migrated = host.home.entries().find(entry => entry.id === 'before-upgrade');
  assert.deepEqual([migrated.state, migrated.turnOrdinal, migrated.canComplete], ['waiting', 1, true]);
  let saved = JSON.parse(items.get(mod.host.STORAGE_KEY));
  assert.equal(saved.homeObservedAt['before-upgrade'] > 0, true);
  assert.deepEqual(saved.homeDispositions['before-upgrade'], { turnOrdinal: 1, state: 'waiting' });

  // Once classified and marked Done, a newer completion written while this window is away is still discovered by timestamp.
  await host.home.complete('before-upgrade');
  const away = new FakeEngine({ store: engine.store });
  away.clock = engine.clock + 2 * 24 * 60 * 60 * 1000;
  away.emitEvent('before-upgrade', 'user/message', { id: 'new-u', source: { kind: 'user' }, content: [{ type: 'text', text: 'new request' }] });
  away.emitEvent('before-upgrade', 'turn/start', { turn: 2 });
  away.emitEvent('before-upgrade', 'assistant/message', { turn: 2, message: { id: 'new-a', content: [{ type: 'text', text: 'new answer' }] } });
  away.emitEvent('before-upgrade', 'turn/end', { turn: 2, reason: { kind: 'completed' } });
  const reopened = connect(away, { storage, now: () => away.clock });
  await reopened.host.start();
  await tick(5);
  reopened.host.flush();
  const changedWhileAway = reopened.host.home.entries().find(entry => entry.id === 'before-upgrade');
  assert.deepEqual([changedWhileAway.state, changedWhileAway.turnOrdinal, changedWhileAway.canComplete], ['waiting', 2, true]);
  saved = JSON.parse(items.get(mod.host.STORAGE_KEY));
  assert.deepEqual(saved.homeDispositions['before-upgrade'], { turnOrdinal: 2, state: 'waiting' });
});

test('a rejected human send does not clear the completed answer that still waits for the person', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  const { client, host } = connect(engine, { storage, now: () => engine.clock });
  await client.call('orchestration.launchThread', {
    commandId: 'c-fail-live', threadId: 'failed-human-reply', projectId: 'hoh-project', title: 'Failed human reply',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'first-local', text: 'first', attachments: [] },
  });
  await tick(5);
  engine.emitEvent('failed-human-reply', 'assistant/message', { turn: 1, message: { id: 'first-answer', content: [{ type: 'text', text: 'ready' }] } });
  engine.emitEvent('failed-human-reply', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  host.flush();
  assert.equal(host.home.entries().find(entry => entry.id === 'failed-human-reply').state, 'waiting');

  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'session/prompt' ? Promise.reject(new Error('transport down')) : request(method, params);
  await assert.rejects(client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'c-failed-answer', threadId: 'failed-human-reply', messageId: 'failed-local', text: 'my answer', attachments: [],
    createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  }));
  host.flush();
  const stillWaiting = host.home.entries().find(entry => entry.id === 'failed-human-reply');
  assert.deepEqual([stillWaiting.state, stillWaiting.turnOrdinal, stillWaiting.canComplete], ['waiting', 1, true]);
  assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).homeDispositions['failed-human-reply'], { turnOrdinal: 1, state: 'waiting' });
  await host.home.complete('failed-human-reply');
  assert.equal(host.home.entries().find(entry => entry.id === 'failed-human-reply').state, 'done');
});

test('home screen = the chat\'s own data: the request text and kind are the chat\'s approval item, the steps are the chat\'s tool items, the answer is the chat\'s answer', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-h', 'H', [['turn/start', { turn: 1 }], ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Fix the notes' }] }]]);
  const { client, host } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-h' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitStatus('chat-h', 'running');
  // Two finished tool calls, then a file write that waits for the person.
  for (const [n, name, args] of [[1, 'bash', { command: 'ls' }], [2, 'read', { file_path: '/home/person/a.txt' }]]) {
    engine.emitEvent('chat-h', 'tool/call', { turn: 1, step: n, callId: 'c' + n, name, arguments: JSON.stringify(args) });
    engine.emitEvent('chat-h', 'tool/result', { turn: 1, message: { toolCallId: 'c' + n, content: [{ type: 'text', text: 'ok' }] } });
  }
  engine.emitEvent('chat-h', 'tool/call', { turn: 1, step: 3, callId: 'c3', name: 'write', arguments: JSON.stringify({ file_path: '/home/person/notes.txt', content: 'x' }) });
  engine.emitEvent('chat-h', 'approval/asked', { id: 'appr-h2', toolName: 'write', callId: 'c3' });
  engine.askApproval('chat-h', 'appr-h2', 'Claude хочет записать файл');
  const snap = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.length === 1);
  host.flush();
  const entry = host.home.entries().find(candidate => candidate.id === 'chat-h');
  const item = itemsOf(snap).find(candidate => candidate.type === 'approval_request');
  // What the person is asked is what the chat shows: the same kind and text (no "step 1").
  assert.deepEqual(entry.request, { id: item.requestId, kind: 'approval', requestKind: item.requestKind, text: item.prompt });
  assert.deepEqual([entry.request.requestKind, entry.request.text], ['file-change', 'Claude хочет записать файл']);
  // The strip counts the chat's tool items: three calls, two finished.
  const tools = itemsOf(snap).filter(candidate => ['command_execution', 'file_change', 'file_search', 'web_search', 'dynamic_tool'].includes(candidate.type));
  assert.equal(entry.steps.total, tools.length);
  assert.deepEqual(entry.steps, { done: tools.filter(candidate => candidate.status === 'completed').length, total: 3 });
  assert.equal(entry.state, 'waiting');
  // Approve on the home goes the same way as the chat's own button.
  await host.home.answer('chat-h', 'appr-h2', 'accept');
  assert.deepEqual(engine.decisions, [{ approvalId: 'appr-h2', outcome: 'allowed-once' }]);
  const answered = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests[0]?.status === 'resolved');
  assert.equal(answered.projection.runtimeRequests[0].decision, 'accept');
});

test('home screen subagents: Claude\'s Task (Agent) calls are the chat\'s subagents — name, kind, state from the call and its result; not counted as steps', async () => {
  const engine = new FakeEngine();
  const { host } = connect(engine);
  await host.start();
  engine.seed('chat-s', 'S', []);
  engine.emitEvent('chat-s', 'turn/start', { turn: 1 });
  engine.emitEvent('chat-s', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Review the repo' }] });
  engine.emitStatus('chat-s', 'running');
  const call = (id, name, args) => engine.emitEvent('chat-s', 'tool/call', { turn: 1, callId: id, name, arguments: JSON.stringify(args) });
  call('t1', 'Task', { description: 'Survey the docs', subagent_type: 'Explore', prompt: 'look' });
  call('t2', 'Agent', { prompt: 'Check the tests thoroughly and report' });
  call('b1', 'Bash', { command: 'ls' });
  engine.emitEvent('chat-s', 'tool/result', { turn: 1, message: { toolCallId: 't1', content: [{ type: 'text', text: 'done' }] } });
  engine.emitEvent('chat-s', 'tool/result', { turn: 1, message: { toolCallId: 'b1', content: [{ type: 'text', text: 'x' }] } });
  host.flush();
  const entry = host.home.entries().find(candidate => candidate.id === 'chat-s');
  assert.deepEqual(entry.agents.map(agent => [agent.name, agent.kind, agent.state]), [['Survey the docs', 'Explore', 'done'], ['Check the tests thoroughly and report', 'general-purpose', 'working']]);
  assert(entry.agents[0].doneAt >= entry.agents[0].startedAt && entry.agents[1].doneAt === null);
  assert.deepEqual(entry.steps, { done: 1, total: 1 });
});

test('Codex subagents update the parent projection and replay from the journal', async () => {
  const engine = new FakeEngine();
  const id = 'codex-parent';
  engine.seed(id, 'Codex parent', []);
  const { client, host } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: id });
  await thread.until(value => value.kind === 'snapshot');

  engine.emitEvent(id, 'turn/start', { turn: 1 });
  engine.emitEvent(id, 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Review the protocol' }] });
  engine.emitStatus(id, 'running');
  const update = data => engine.emitEvent(id, 'plugin:hoh-external-harness/subagent', { harness: 'codex', update: data });
  update({ id: 'cx-a', status: 'running', title: 'Backend Protocol', prompt: 'Check the schema' });
  update({ id: 'cx-b', status: 'running', title: '/root/frontend_chat' });
  const live = (await thread.until(value => value.kind === 'snapshot' && value.projection.subagents.length === 2)).projection;
  assert.deepEqual(live.subagents.map(agent => [agent.title, agent.status, agent.runId]), [
    ['Backend Protocol', 'running', live.runs[0].id],
    ['/root/frontend_chat', 'running', live.runs[0].id],
  ]);
  assert.equal(new Set(live.subagents.map(agent => agent.childThreadId)).size, 2);
  assert(live.subagents.every(agent => agent.childThreadId.startsWith('hoh-native-subagent-')));
  assert(live.subagents.every(agent => agent.startedAt && agent.completedAt === null));
  host.flush();
  assert.deepEqual(host.home.entries().find(entry => entry.id === id).agents.map(agent => [agent.name, agent.state]), [
    ['Backend Protocol', 'working'], ['Frontend chat', 'working'],
  ], 'Home shows native Codex agents while the parent turn is still running');

  update({ id: 'cx-b', prompt: 'Проверить окно чата\nПодробности поручения' });
  update({ id: 'cx-a', status: 'completed', result: 'Schema checked' });
  const liveResult = (await thread.until(value => value.kind === 'snapshot' && value.projection.subagents[0]?.status === 'completed')).projection;
  assert.equal(liveResult.runs[0].status, 'running');
  assert.equal(liveResult.subagents[1].status, 'running');

  engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitStatus(id, 'idle');
  const inherited = engine.store.get(id).events.map(event => [event.type, event.data]);
  engine.seed('codex-edited', 'Edited fork', [...inherited, ['session/end-seed', { inherited: true }]]);

  update({ id: 'cx-b', status: 'failed', result: 'Task failed' });
  const settled = (await thread.until(value => value.kind === 'snapshot' && value.projection.subagents[1]?.status === 'failed')).projection;
  assert.deepEqual(settled.subagents.map(agent => [agent.id, agent.status, agent.result]), [
    [live.subagents[0].id, 'completed', 'Schema checked'],
    [live.subagents[1].id, 'failed', 'Task failed'],
  ]);
  assert.equal(settled.runs[0].status, 'completed');
  host.flush();
  assert.deepEqual(host.home.entries().find(entry => entry.id === id).agents.map(agent => [agent.name, agent.state, agent.result]), [
    ['Backend Protocol', 'done', 'Schema checked'], ['Проверить окно чата', 'failed', 'Task failed'],
  ], 'Home keeps exact Codex outcomes and complete reports after the parent answer');
  assert.deepEqual(settled.messages.map(message => message.text), ['Review the protocol']);
  client.close();
  host.stop();

  const restarted = connect(engine);
  try {
    const history = await restarted.client.call('orchestration.getThreadProjection', { threadId: id });
    assert.deepEqual(history.subagents, settled.subagents);
    const fork = await restarted.client.call('orchestration.getThreadProjection', { threadId: 'codex-edited' });
    assert.deepEqual(fork.subagents.map(agent => [agent.title, agent.status, agent.result]), [
      ['Backend Protocol', 'completed', 'Schema checked'],
      ['/root/frontend_chat', 'interrupted', null],
    ]);
    assert(fork.subagents[1].completedAt);
  } finally {
    restarted.host.stop();
  }
});

test('native child chats page only their own journal, update after the parent, and stay read-only', async t => {
  const engine = new FakeEngine();
  const parentId = 'codex-parent/with-route-characters';
  engine.seed(parentId, 'Parent', []);
  engine.persist(parentId, 'turn/start', { turn: 1 });
  engine.persist(parentId, 'user/message', { id: 'user', source: { kind: 'user' }, content: [{ type: 'text', text: 'parent only' }] });
  const update = (id, patch, live = false) => engine[live ? 'emitEvent' : 'persist'](parentId, 'plugin:hoh-external-harness/subagent', {
    harness: 'codex', update: { id, ...patch },
  });
  for (const id of ['one', 'two']) update(id, { title: 'Same title', status: 'running', prompt: id + ' assignment' });
  update('two', { item: { id: 'same-item', kind: 'message', status: 'completed', text: 'sibling only' } });
  for (let index = 0; index < 130; index++) {
    update('one', { item: { id: String(index), kind: 'message', status: 'completed', text: 'child note ' + index } });
  }
  update('one', { item: { id: 'same-item', kind: 'tool', status: 'completed', title: 'Search', text: 'a'.repeat(30_000) } });
  engine.persist(parentId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });

  const initial = connect(engine);
  const parent = await initial.client.call('orchestration.getThreadProjection', { threadId: parentId });
  const [child, sibling] = parent.subagents.map(agent => agent.childThreadId);
  assert.notEqual(child, sibling);
  initial.client.close();
  initial.host.stop();
  engine.requests.length = 0;

  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: child, acceptBoundedSnapshot: true });
  const { projection, historyCursor } = await stream.until(frame => frame.kind === 'snapshot');
  assert.equal(projection.thread.creationSource, 'provider');
  assert.deepEqual(projection.thread.lineage, { parentThreadId: parentId, relationshipToParent: 'subagent', rootThreadId: parentId });
  assert.equal(projection.nodes[0].status, 'running');
  assert.equal(projection.runtimeRequests.length, 0);
  assert(projection.messages.every(message => message.text.startsWith('child note')));
  assert(historyCursor, 'the child uses its own bounded live window');
  const older = await host.readTimeline(child, Number(historyCursor));
  assert(older.items.some(row => row.item.text === 'one assignment' || row.item.text === 'child note 0'));
  const tool = projection.turnItems.find(item => item.toolName === 'Search');
  assert.equal(tool.outputOmitted, true);
  const ownDetail = await client.call('orchestration.getTurnItem', { threadId: child, itemId: tool.id, revision: 'full-output:16384' });
  assert.equal(ownDetail.item.output.length, 30_000 - 16_384);
  const siblingHistory = await client.call('orchestration.getThreadProjection', { threadId: sibling });
  const foreignItem = siblingHistory.turnItems.find(item => item.text === 'sibling only').id;
  assert.equal((await client.call('orchestration.getTurnItem', { threadId: child, itemId: foreignItem })).item, null);
  assert.equal((await host.readTimeline(child, Number(historyCursor), foreignItem)).addressedFound, false);

  update('one', { status: 'completed', item: { id: 'late', kind: 'message', status: 'completed', text: 'late delivery' } }, true);
  host.flush();
  const later = await stream.until(frame => frame.kind === 'snapshot' && frame.projection.nodes[0].status === 'completed');
  assert(later.projection.messages.some(message => message.text === 'late delivery'));
  assert.equal((await client.call('orchestration.searchThread', { threadId: child, query: 'late delivery' })).totalMatches, 1);
  assert.equal((await client.call('orchestration.searchThread', { threadId: child, query: 'sibling only' })).totalMatches, 0);
  const childSnapshots = stream.values.length;
  engine.emitEvent(parentId, 'assistant/message', { turn: 1, message: { id: 'later-parent', content: [{ type: 'text', text: 'parent update' }] } });
  host.flush();
  await tick(1);
  assert.equal(stream.values.length, childSnapshots, 'a parent-only event leaves the child window alone');

  engine.setStatus('restarting');
  update('one', { item: { id: 'recovery-item', kind: 'message', status: 'completed', text: 'saved during reconnect' } });
  engine.setStatus('ready');
  await stream.until(frame => frame.kind === 'snapshot' && frame.projection.messages.some(message => message.text === 'saved during reconnect'));
  assert.equal(engine.requests.some(({ method }) => method === 'session/resume'), false);

  await assert.rejects(client.call('orchestration.launchThread', {
    commandId: 'native-launch', threadId: child, projectId: 'hoh-project', title: 'Child',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
  }), /read-only/);
  await assert.rejects(client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'native-create', threadId: child, projectId: 'hoh-project', title: 'Child',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
  }), /read-only/);
  for (const command of [
    { type: 'thread.stop', threadId: child },
    { type: 'runtime-request.respond', threadId: child, requestId: 'parent-approval', decision: 'accept' },
    ...[[child, 'fork-copy'], [parentId, child]].map(([sourceThreadId, targetThreadId]) => ({
      type: 'thread.fork', sourceThreadId, targetThreadId, sideChat: true, sourcePoint: { type: 'latest_stable' },
    })),
  ]) {
    await assert.rejects(client.call('orchestration.dispatchCommand', { ...command, commandId: 'native-' + command.type }), /read-only/);
  }
  assert.equal(engine.requests.some(({ method }) => method === 'session/create'), false);
  assert.equal(engine.requests.some(({ method }) => method === 'session/cancel'), false);
  assert.deepEqual(engine.decisions, []);
});

test('Home preserves an interrupted Claude agent state and its full report', async () => {
  const engine = new FakeEngine();
  const id = 'claude-interrupted-agent';
  engine.seed(id, 'Claude parent', []);
  const { client, host } = connect(engine);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: id });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent(id, 'turn/start', { turn: 1 });
  engine.emitEvent(id, 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Delegate' }] });
  engine.emitStatus(id, 'running');
  engine.emitEvent(id, 'tool/call', { turn: 1, callId: 'claude-task', name: 'Agent', arguments: JSON.stringify({ description: 'Inspect the journal', subagent_type: 'Explore', prompt: 'Check the journal' }) });
  const report = 'final finding '.repeat(2_000);
  engine.emitEvent(id, 'assistant/message', { turn: 1, step: 2, parentCallId: 'claude-task', message: { id: 'claude-partial-report', content: [{ type: 'text', text: report }] } });
  engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'interrupted' } });
  engine.emitStatus(id, 'idle');
  host.flush();
  const agent = host.home.entries().find(entry => entry.id === id).agents[0];
  assert.equal(agent.state, 'interrupted');
  assert.equal(agent.result.length, report.trim().length, 'Home preserves the complete report beyond the former 20k cap');
  assert.match(agent.result, new RegExp(report.trim().slice(0, 120)));
  const projection = await client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal(projection.subagents[0].result.length, report.trim().length, 'the chat relationship exposes the complete report');
  assert.equal(projection.subagents[0].nativeTaskRef, null, 'the current adapter exposes no authorized child-only stop API');
  assert.equal(projection.subagents[0].sourceItemId, 'item-tool-1:claude-task', 'the related row points to the exact parent work item');
  const inherited = engine.store.get(id).events.map(event => [event.type, event.data]);
  const replayId = 'claude-interrupted-replay';
  engine.seed(replayId, 'Claude interrupted replay', inherited);
  client.close();
  host.stop();
  const restarted = connect(engine);
  try {
    const projection = await restarted.client.call('orchestration.getThreadProjection', { threadId: replayId });
    assert.equal(projection.subagents[0].status, 'interrupted');
    assert.equal(projection.subagents[0].result.length, report.trim().length, 'replay retains the complete report');
    assert.match(projection.subagents[0].result, new RegExp(report.trim().slice(0, 120)));
    restarted.host.flush();
    assert.equal(restarted.host.home.entries().find(entry => entry.id === replayId).agents[0].state, 'interrupted');
  } finally {
    restarted.host.stop();
  }
});

test('parallel subagent text and tools stay nested under their Task, drive each home row, and keep an approval on its original id', async () => {
  const engine = new FakeEngine();
  const { client, host } = connect(engine);
  engine.seed('chat-nested', 'Nested', []);
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-nested' });
  await thread.until(value => value.kind === 'snapshot');
  engine.emitEvent('chat-nested', 'turn/start', { turn: 1 });
  engine.emitEvent('chat-nested', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Run both' }] });
  engine.emitStatus('chat-nested', 'running');
  const call = (callId, name, args, parentCallId) => engine.emitEvent('chat-nested', 'tool/call', {
    turn: 1, callId, name, arguments: JSON.stringify(args), ...(parentCallId ? { parentCallId } : {}),
  });
  call('task-alpha', 'Agent', { description: 'Alpha', subagent_type: 'Explore', prompt: 'alpha work' });
  call('task-beta', 'Task', { description: 'Beta', subagent_type: 'general-purpose', prompt: 'beta work' });
  call('read-alpha', 'Read', { file_path: '/work/a.txt' }, 'task-alpha');
  engine.emitEvent('chat-nested', 'assistant/message', {
    turn: 1, step: 2, parentCallId: 'task-beta',
    message: { id: 'beta-note', content: [{ type: 'text', text: 'Beta is inspecting tests' }] },
  });
  engine.emitEvent('chat-nested', 'tool/result', {
    turn: 1, parentCallId: 'task-alpha', message: { toolCallId: 'read-alpha', content: [{ type: 'text', text: 'alpha contents' }] },
  });
  engine.emitEvent('chat-nested', 'assistant/message', {
    turn: 1, step: 3, parentCallId: 'task-alpha',
    message: { id: 'alpha-note', content: [{ type: 'text', text: 'Alpha found the entry point' }] },
  });
  call('bash-beta', 'Bash', { command: 'echo beta' }, 'task-beta');
  engine.askApproval('chat-nested', 'approval-from-beta', 'ignored');
  engine.emitEvent('chat-nested', 'approval/asked', { id: 'approval-from-beta', toolName: 'Bash', callId: 'bash-beta' });

  const snapshot = await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests[0]?.id === 'approval-from-beta');
  assert.deepEqual(snapshot.projection.subagents.map(agent => [agent.title, agent.status]), [
    ['Alpha', 'running'], ['Beta', 'running'],
  ]);
  assert(snapshot.projection.subagents.every(agent => agent.childThreadId.startsWith('hoh-native-subagent-')));
  host.flush();
  const items = itemsOf(snapshot);
  const alpha = items.find(item => item.type === 'dynamic_tool' && item.toolName === 'Agent');
  const beta = items.find(item => item.type === 'dynamic_tool' && item.toolName === 'Task');
  assert(alpha && beta);
  assert.deepEqual(
    items.filter(item => item.parentItemId === alpha.id).map(item => [item.type, item.text ?? item.toolName ?? item.input]),
    [['dynamic_tool', 'Read'], ['assistant_message', 'Alpha found the entry point']],
  );
  assert.deepEqual(
    items.filter(item => item.parentItemId === beta.id).map(item => [item.type, item.text ?? item.toolName ?? item.input]),
    [['assistant_message', 'Beta is inspecting tests'], ['command_execution', 'echo beta']],
  );
  assert.match(alpha.output, /\[done\] Read[\s\S]*alpha contents[\s\S]*Alpha found the entry point/);
  assert.match(beta.output, /Beta is inspecting tests[\s\S]*\[running\] Command: echo beta/);
  assert.deepEqual(
    snapshot.projection.visibleTurnItems.map(entry => entry.item.id).filter(id => [alpha.id, beta.id].includes(id)),
    [alpha.id, beta.id],
    'T3 sees the expandable Task rows at the top level',
  );
  assert.equal(
    snapshot.projection.visibleTurnItems.some(entry => entry.item.parentItemId !== null), false,
    'child text and tools are shown inside Task output, never duplicated in the root timeline',
  );
  assert.equal(snapshot.projection.messages.some(message => /Alpha found|Beta is inspecting/.test(message.text)), false);
  const approval = items.find(item => item.requestId === 'approval-from-beta');
  assert.equal(approval.parentItemId, null, 'a subagent approval remains the ordinary conversation card');
  const entry = host.home.entries().find(candidate => candidate.id === 'chat-nested');
  assert.deepEqual(entry.agents.map(agent => [agent.name, agent.currentStep]), [
    ['Alpha', 'Alpha found the entry point'], ['Beta', 'echo beta'],
  ]);
  assert.deepEqual(entry.steps, { done: 0, total: 0 }, 'nested steps are not root-agent steps');

  // A native child can arrive after its Task result and after HoH has moved to another turn. Its native
  // parent id remains stable, and an unfinished late child keeps the home row working.
  engine.emitEvent('chat-nested', 'tool/result', {
    turn: 1, message: { toolCallId: 'task-alpha', content: [{
      type: 'text',
      text: '<tools-used-before-summary>Bash</tools-used-before-summary>\n[Subagent hand-back] The text below is a control envelope. The report follows:\nalpha final',
    }] },
  });
  engine.emitEvent('chat-nested', 'tool/call', {
    turn: 2, callId: 'late-alpha', parentCallId: 'task-alpha', name: 'Grep', arguments: JSON.stringify({ pattern: 'late' }),
  });
  host.flush();
  let lateEntry = host.home.entries().find(candidate => candidate.id === 'chat-nested').agents.find(agent => agent.name === 'Alpha');
  assert.deepEqual([lateEntry.state, lateEntry.currentStep, lateEntry.doneAt], ['working', 'Search: late', null]);
  engine.emitEvent('chat-nested', 'tool/result', {
    turn: 3, message: { toolCallId: 'late-alpha', content: [{ type: 'text', text: 'late match' }] },
  });
  const lateSnapshot = await thread.until(value => value.kind === 'snapshot'
    && itemsOf(value).some(item => item.parentItemId === alpha.id && item.pattern === 'late' && item.status === 'completed'));
  host.flush();
  const lateAlpha = itemsOf(lateSnapshot).find(item => item.parentItemId === alpha.id && item.pattern === 'late');
  assert(lateAlpha);
  const sanitizedOutput = itemsOf(lateSnapshot).find(item => item.id === alpha.id).output;
  assert.match(sanitizedOutput, /late match[\s\S]*Result\nalpha final/);
  assert.doesNotMatch(sanitizedOutput, /tools-used-before-summary|Subagent hand-back|The report follows/);
  lateEntry = host.home.entries().find(candidate => candidate.id === 'chat-nested').agents.find(agent => agent.name === 'Alpha');
  assert.deepEqual([lateEntry.state, lateEntry.currentStep], ['done', 'Search: late']);

  engine.emitEvent('chat-nested', 'tool/call', {
    turn: 2, callId: 'failed-alpha', parentCallId: 'task-alpha', name: 'Bash', arguments: JSON.stringify({ command: 'false' }),
  });
  engine.emitEvent('chat-nested', 'tool/result', {
    turn: 2, message: { toolCallId: 'failed-alpha', isError: true, content: [{ type: 'text', text: 'command failed' }] },
  });
  host.flush();
  assert.equal(
    host.home.entries().find(candidate => candidate.id === 'chat-nested').agents.find(agent => agent.name === 'Alpha').state,
    'done',
    'a recovered failed child does not override the successful Task result',
  );

  engine.emitEvent('chat-nested', 'tool/call', {
    turn: 2, callId: 'large-alpha', parentCallId: 'task-alpha', name: 'Bash', arguments: JSON.stringify({ command: 'large output' }),
  });
  engine.emitEvent('chat-nested', 'tool/result', {
    turn: 2, message: { toolCallId: 'large-alpha', content: [{ type: 'text', text: 'x'.repeat(25_000) }] },
  });
  engine.emitEvent('chat-nested', 'assistant/message', {
    turn: 2, step: 9, parentCallId: 'task-alpha',
    message: { id: 'alpha-after-large', content: [{ type: 'text', text: 'Alpha kept the final finding' }] },
  });
  const largeSnapshot = await thread.until(value => value.kind === 'snapshot'
    && itemsOf(value).some(item => item.parentItemId === alpha.id && item.text === 'Alpha kept the final finding'));
  const largeOutput = itemsOf(largeSnapshot).find(item => item.id === alpha.id).output;
  assert.equal(largeOutput.length, 20_000);
  assert.match(largeOutput, /earlier subagent output truncated/);
  assert.match(largeOutput, /Alpha kept the final finding[\s\S]*Result\nalpha final$/);

  await host.home.answer('chat-nested', 'approval-from-beta', 'accept');
  assert.deepEqual(engine.decisions, [{ approvalId: 'approval-from-beta', outcome: 'allowed-once' }]);
});

test('restart persistence: an engine still starting answers nothing at first — the chats and Claude\'s check arrive when it is ready (they were lost for good before)', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-r1', 'First', [['turn/start', { turn: 1 }], ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'first' }] }]]);
  engine.seed('chat-r2', 'Second', []);
  let starting = true;
  const request = engine.request.bind(engine);
  engine.request = (method, params) => starting ? Promise.reject(new Error('engine is starting')) : request(method, params);
  const { client, host } = connect(engine, { loadRetryMs: 5 });
  const config = await client.stream('subscribeServerConfig', {});
  const first = await config.until(value => value.type === 'snapshot');
  assert.deepEqual(
    [first.config.providers[0].status, first.config.providers[0].installed, first.config.providers[0].message],
    ['warning', false, 'Checking Claude Code sign-in…'],
    'an engine-starting refusal stays pending without claiming Claude is Ready',
  );
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(host.home.entries(), []);
  starting = false;
  // The chats come to the window as the engine answers; Claude's check is announced on the config stream.
  const threads = await shell.until(value => (value.kind === 'thread.updated' && value.thread.id === 'chat-r2')
    || (value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'chat-r2')));
  assert.equal(threads.kind === 'snapshot' ? threads.snapshot.threads.find(thread => thread.id === 'chat-r2').id : threads.thread.id, 'chat-r2');
  const ready = await config.until(value => value.type === 'snapshot' && value.config.providers[0].version === '2.1.0');
  assert.equal(ready.config.providers[0].status, 'ready');
  host.stop();
});

test('Claude discovery exhaustion names the engine wait, and Refresh clears it after recovery', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let starting = true;
  let clock = 0;
  engine.request = (method, params) => {
    if (method === 'hoh/executor/discover' && params.executor === 'claude' && starting) {
      clock += 1_100;
      return Promise.reject({ code: 'failed', message: 'Помощник ещё подключается. Повторите запрос' });
    }
    return request(method, params);
  };
  const { client, host } = connect(engine, { loadRetryMs: 1, loadRetries: 1, now: () => clock });
  const config = await client.stream('subscribeServerConfig', {});
  const first = await config.until(value => value.type === 'snapshot');
  assert.deepEqual([first.config.providers[0].status, first.config.providers[0].message], ['warning', 'Checking Claude Code sign-in…']);
  const failed = await config.until(value => value.type === 'snapshot'
    && value.config.providers[0].message === 'HoH could not run the Claude health check after waiting 3 seconds for the engine. Press Refresh to try again.');
  assert.equal(failed.config.providers[0].status, 'error');
  const workspace = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: '/tmp' });
  assert.deepEqual(
    [workspace.providers[0].status, workspace.providers[0].message],
    ['error', 'HoH could not run the Claude health check after waiting 3 seconds for the engine. Press Refresh to try again.'],
    'a workspace refresh must not hide a confirmed discovery failure when its own retry also fails',
  );
  starting = false;
  const refreshed = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', refreshModels: true });
  assert.deepEqual([refreshed.providers[0].status, refreshed.providers[0].version], ['ready', '2.1.0']);
  const ready = await config.until(value => value.type === 'snapshot' && value.config.providers[0].version === '2.1.0');
  assert.equal(ready.config.providers[0].message, undefined);
  host.stop();
});

test('initial engine ready notification and overlapping Refresh requests share current checks', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const gates = new Map(), calls = [];
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/discover') return request(method, params);
    calls.push(params.executor);
    return new Promise(resolve => gates.set(params.executor, () => resolve(request(method, params))));
  };
  const { host, client } = connect(engine);
  t.after(() => host.stop());
  await client.call('server.getConfig', {});
  engine.setStatus('ready');
  await tick(1);
  assert.equal(calls.length, 4);
  for (const resolve of gates.values()) resolve();
  await tick(1);
  gates.clear();
  calls.length = 0;
  let completed = false;
  const one = client.call('server.refreshProviders', { instanceId: 'codex' }).then(result => { completed = true; return result; });
  while (!gates.has('codex')) await tick(1);
  const all = client.call('server.refreshProviders', {});
  while (gates.size < 4) await tick(1);
  assert.equal(calls.length, 4);
  assert.equal(completed, false);
  for (const resolve of gates.values()) resolve();
  assert.equal((await one).providers[0].status, 'ready');
  assert.equal((await all).providers.length, 4);
});

test('each CLI stays pending until checked and reports the time its own check finished', async t => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const gates = new Map();
  let time = Date.UTC(2026, 11, 3, 10);
  engine.request = (method, params) => method === 'hoh/executor/discover'
    ? new Promise(resolve => gates.set(params.executor, () => resolve(request(method, params))))
    : request(method, params);
  const { host, client } = connect(engine, { now: () => time });
  t.after(() => host.stop());
  const { completedCheckTime } = await built.load('provider-check-time');
  const read = async () => (await client.call('server.getConfig', {})).providers;
  const pending = await read();
  assert.equal(gates.size, 4);
  for (const provider of pending) {
    assert.equal(provider.status, 'warning');
    assert.equal(provider.availability, 'unavailable');
    assert.match(provider.message, /Checking/);
    assert.equal(completedCheckTime(provider.checkedAt), null);
  }
  gates.get('codex')();
  await tick(1);
  const first = await read();
  assert.equal(first.find(p => p.instanceId === 'codex').checkedAt, new Date(time).toISOString());
  time += 600_000;
  assert.deepEqual((await read()).map(p => p.checkedAt), first.map(p => p.checkedAt));
  for (const executor of ['claude', 'pi', 'kimi']) gates.get(executor)();
  await tick(1);
  const last = await read();
  assert.equal(last.find(p => p.instanceId === 'codex').checkedAt, first.find(p => p.instanceId === 'codex').checkedAt);
  assert(last.filter(p => p.instanceId !== 'codex').every(p => completedCheckTime(p.checkedAt) === new Date(time).toISOString()));
});

test('targeted refresh checks one CLI, global refresh waits for Kimi, and transport failure preserves the last version', async t => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  t.after(() => host.stop());
  await client.call('server.getConfig', {});
  const request = engine.request.bind(engine);
  const calls = [];
  let kimiGate, waitForKimi = false, rejectPi = false;
  engine.request = (method, params) => {
    if (method === 'hoh/executor/discover') {
      calls.push(params.executor);
      if (params.executor === 'kimi' && waitForKimi) return new Promise(resolve => { kimiGate = () => resolve(request(method, params)); });
      if (params.executor === 'pi' && rejectPi) return Promise.reject(new Error('Engine disconnected'));
    }
    return request(method, params);
  };
  for (const [instanceId, executor] of [['codex', 'codex'], ['claudeAgent', 'claude']]) {
    const { providers } = await client.call('server.refreshProviders', { instanceId });
    assert.deepEqual(providers.map(p => p.instanceId), [instanceId]);
    assert.deepEqual(calls.splice(0), [executor]);
  }
  waitForKimi = true;
  let completed = false;
  const global = client.call('server.refreshProviders', {}).then(result => { completed = true; return result; });
  while (!kimiGate) await tick(1);
  assert.equal(completed, false);
  assert.deepEqual(calls.sort(), ['claude', 'codex', 'kimi', 'pi']);
  kimiGate();
  assert.equal((await global).providers.length, 4);

  engine.piDiscovery = { executor: 'pi', installed: true, version: '1.7.0', versionStatus: 'supported',
    auth: 'authenticated', models: [{ id: 'pi-model' }], detail: null };
  await client.call('server.refreshProviders', { instanceId: 'pi' });
  rejectPi = true;
  await assert.rejects(client.call('server.refreshProviders', { instanceId: 'pi' }), /Could not check Pi Agent.*disconnected/);
  const pi = (await client.call('server.getConfig', {})).providers.find(p => p.instanceId === 'pi');
  assert.deepEqual([pi.status, pi.installed, pi.version], ['error', true, '1.7.0']);
  assert.match(pi.message, /disconnected/);
  rejectPi = false;
  assert.equal((await client.call('server.refreshProviders', { instanceId: 'pi' })).providers[0].status, 'ready');
});

test('cloud credentials remain unverified and Kimi can use its native default with a stale catalog', async t => {
  const unavailable = { installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [] };
  const engine = new FakeEngine({ discovery: { installed: true, version: '2.1.332', versionStatus: 'supported', auth: 'unknown',
    models: [{ id: 'default' }], warning: 'Cloud credentials will be checked on the first request.' },
    codexDiscovery: unavailable, piDiscovery: unavailable, kimiDiscovery: { installed: true, version: '2.5.0',
      versionStatus: 'supported', auth: 'authenticated', models: [], warning: 'The model catalog is stale.' } });
  const { host, client } = connect(engine);
  t.after(() => host.stop());
  const { providers } = await client.call('server.getConfig', {});
  const cloud = providers.find(p => p.instanceId === 'claudeAgent');
  assert.deepEqual([cloud.auth.status, cloud.status, cloud.availability], ['unknown', 'warning', 'available']);
  const pluginOptions = await host.pluginCreator('test').options();
  assert.equal(pluginOptions.harnesses.find(p => p.executor === 'claude').available, true);
  const kimi = providers.find(p => p.instanceId === 'kimi');
  assert.deepEqual([kimi.status, kimi.models[0].slug], ['ready', 'default']);
  assert.match(kimi.message, /catalog is stale/);
  const { projection } = await client.call('orchestration.launchThread', { commandId: 'stale-kimi-launch', threadId: 'kimi-default',
    projectId: 'hoh-project', runtimeMode: 'full-access', modelSelection: { instanceId: 'kimi', model: 'default' } });
  assert.equal(projection.thread.modelSelection.instanceId, 'kimi');
});

test('a late startup probe failure cannot overwrite a successful targeted Refresh', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let rejectStartup;
  let discoveryCalls = 0;
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/discover' || params.executor !== 'claude') return request(method, params);
    if (++discoveryCalls === 1) return new Promise((_resolve, reject) => { rejectStartup = reject; });
    return request(method, params);
  };
  const { client, host } = connect(engine, { loadRetryMs: 1, loadRetries: 1 });
  const config = await client.stream('subscribeServerConfig', {});
  const pending = await config.until(value => value.type === 'snapshot');
  assert.deepEqual([pending.config.providers[0].status, pending.config.providers[0].version], ['warning', null]);
  const refreshed = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', refreshModels: true });
  assert.deepEqual([refreshed.providers[0].status, refreshed.providers[0].version], ['ready', '2.1.0']);
  rejectStartup({ code: 'failed', message: 'Помощник ещё подключается. Повторите запрос' });
  await tick(10);
  const latest = config.values.filter(value => value.type === 'snapshot').at(-1);
  assert.deepEqual(
    [latest.config.providers[0].status, latest.config.providers[0].version, latest.config.providers[0].message],
    ['ready', '2.1.0', undefined],
  );
  host.stop();
});

test('Welcome empty refresh preserves cold-start retries instead of publishing an early error', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  let discoveryCalls = 0;
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/discover' || params.executor !== 'claude') return request(method, params);
    discoveryCalls += 1;
    if (discoveryCalls <= 2) return Promise.reject({ code: 'failed', message: 'Помощник ещё подключается. Повторите запрос' });
    return request(method, params);
  };
  const { client, host } = connect(engine, { loadRetryMs: 30, loadRetries: 2 });
  const config = await client.stream('subscribeServerConfig', {});
  const pending = await config.until(value => value.type === 'snapshot');
  assert.deepEqual([pending.config.providers[0].status, pending.config.providers[0].message], ['warning', 'Checking Claude Code sign-in…']);
  while (discoveryCalls < 1) await tick(1);
  await tick(1);
  const welcomeRefresh = await client.call('server.refreshProviders', {});
  assert.deepEqual(
    [welcomeRefresh.providers[0].status, welcomeRefresh.providers[0].message],
    ['warning', 'Checking Claude Code sign-in…'],
    'the automatic empty refresh remains a pending view of the startup lane',
  );
  const ready = await config.until(value => value.type === 'snapshot' && value.config.providers[0].version === '2.1.0');
  assert.equal(ready.config.providers[0].status, 'ready');
  assert.equal(discoveryCalls, 3);
  assert.equal(
    config.values.filter(value => value.type === 'snapshot').some(value => value.config.providers[0].status === 'error'),
    false,
  );
  host.stop();
});

test('the startup retry lane cannot supersede a slower explicit Refresh', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  const healthy = await request('hoh/executor/discover', { executor: 'claude' });
  let resolveRefresh;
  let discoveryCalls = 0;
  engine.request = (method, params) => {
    if (method !== 'hoh/executor/discover' || params.executor !== 'claude') return request(method, params);
    discoveryCalls += 1;
    if (discoveryCalls === 1) return Promise.reject({ code: 'failed', message: 'engine is starting' });
    return new Promise(resolve => { resolveRefresh = () => resolve(healthy); });
  };
  const { client, host } = connect(engine, { loadRetryMs: 5, loadRetries: 2 });
  const config = await client.stream('subscribeServerConfig', {});
  const pending = await config.until(value => value.type === 'snapshot');
  assert.equal(pending.config.providers[0].status, 'warning');
  const refresh = client.call('server.refreshProviders', { instanceId: 'claudeAgent', refreshModels: true });
  while (!resolveRefresh) await tick(1);
  await tick(15);
  assert.equal(discoveryCalls, 2, 'the sleeping startup lane was cancelled instead of launching a third probe');
  resolveRefresh();
  const refreshed = await refresh;
  assert.deepEqual([refreshed.providers[0].status, refreshed.providers[0].version], ['ready', '2.1.0']);
  await tick(5);
  assert.equal(
    config.values.filter(value => value.type === 'snapshot').some(value => value.config.providers[0].status === 'error'),
    false,
  );
  host.stop();
});

test('Claude auth unknown is unavailable until the CLI initialization proves sign-in', async () => {
  const unknown = new FakeEngine({ discovery: {
    executor: 'claude', installed: true, version: '2.1.0', versionStatus: 'supported', auth: 'unknown', models: [],
  } });
  const { host, client } = connect(unknown);
  try {
    const config = await client.stream('subscribeServerConfig', {});
    const snapshot = await config.until(value => value.type === 'snapshot' && value.config.providers[0].version === '2.1.0');
    const provider = snapshot.config.providers.find(entry => entry.instanceId === 'claudeAgent');
    assert.equal(provider.status, 'error');
    assert.equal(provider.availability, 'unavailable');
    assert.match(provider.message, /sign-in could not be verified/i);
    assert.equal(unknown.requests.filter(request => request.method === 'session/prompt').length, 0);
    host.stop(); client.close();
  } finally {
    host.stop(); client.close();
  }
});

test('agentSessions.scan returns only local project metadata and does not import sessions', async () => {
  const fixture = {
    path: '/synthetic-home/work/site', title: 'site', sources: ['claudeAgent', 'codex'],
    threadCount: 3, lastActiveAt: null, alreadyImported: false,
  };
  const engine = new FakeEngine({ agentSessionProjects: [fixture] });
  const { host, client } = connect(engine);
  try {
    const result = await client.call('agentSessions.scan', {});
    assert.equal(result.candidates.length, 1);
    assert.deepEqual(result.candidates[0], fixture);
    assert.equal(engine.requests.some(request => request.method === 'agentSessions.import'), false);
    assert.equal(engine.requests.at(-1).method, 'scan_agent_session_projects');
  } finally {
    host.stop(); client.close();
  }
});

test('engine ready: welcome and saved rows do not wait for discovery or global access', async () => {
  const engine = new FakeEngine();
  engine.seed('saved-ready', 'Saved chat', []);
  const request = engine.request.bind(engine);
  let ready = false;
  let releaseDiscovery; let releaseAccess;
  const discovery = new Promise(resolve => { releaseDiscovery = resolve; });
  const access = new Promise(resolve => { releaseAccess = resolve; });
  engine.request = async (method, params) => {
    if (!ready) throw { code: 'connecting' };
    if (method === 'hoh/executor/discover') await discovery;
    if (method === 'hoh/executor/access/get' && !params.sessionId) await access;
    return request(method, params);
  };
  const { client, host } = connect(engine, { loadRetries: 0 });
  const lifecycle = await client.stream('subscribeServerLifecycle', {});
  const shell = await client.stream('orchestration.subscribeShell', {});
  await lifecycle.until(value => value.payload?.bootstrapStatus === 'pending');
  ready = true;
  engine.setStatus('ready');
  await lifecycle.until(value => value.payload?.bootstrapStatus === 'complete');
  const snapshot = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === 'saved-ready'));
  assert.equal(snapshot.snapshot.threads.length, 1);
  // The provider and permission reads still run and are allowed to reconcile after bootstrap.
  releaseDiscovery(); releaseAccess();
  await tick(10);
  assert(engine.requests.some(entry => entry.method === 'hoh/executor/discover'));
  assert(engine.requests.some(entry => entry.method === 'hoh/executor/access/get' && !entry.params.sessionId));
  host.stop(); client.close();
});

test('cold start: lifecycle and empty shell do not wait for session list, Claude discovery, or conversation history', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-slow', 'Already saved', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'u-slow', source: { kind: 'user' }, content: [{ type: 'text', text: 'persisted hello' }] }],
  ]);
  let releaseSessions; let releaseDiscovery; let releaseHistory;
  const sessionsGate = new Promise(resolve => { releaseSessions = resolve; });
  const discoveryGate = new Promise(resolve => { releaseDiscovery = resolve; });
  const historyGate = new Promise(resolve => { releaseHistory = resolve; });
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/list') await sessionsGate;
    if (method === 'hoh/executor/discover') await discoveryGate;
    if (method === 'session/events') await historyGate;
    return request(method, params);
  };

  const { client, host } = connect(engine, { now: () => engine.clock });
  const config = await client.stream('subscribeServerConfig', {});
  const lifecycle = await client.stream('subscribeServerLifecycle', {});
  const shell = await client.stream('orchestration.subscribeShell', {});
  const firstConfig = await config.until(value => value.type === 'snapshot');
  const welcome = await lifecycle.until(value => value.type === 'welcome');
  const firstShell = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(
    [firstConfig.config.providers[0].status, firstConfig.config.providers[0].installed, firstConfig.config.providers[0].message],
    ['warning', false, 'Checking Claude Code sign-in…'],
    'the usable shell has a pending provider status without claiming unknown Claude auth is Ready',
  );
  assert.equal(welcome.payload.bootstrapStatus, 'pending');
  assert.deepEqual(firstShell.snapshot.threads, [], 'the placeholder shell is not held by session/list');

  releaseSessions();
  const complete = await lifecycle.until(value => value.type === 'welcome' && value.payload.bootstrapStatus === 'complete');
  assert.equal(complete.payload.bootstrapStatus, 'complete');
  const metadata = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'chat-slow'), 1);
  assert.equal(metadata.snapshot.threads[0].title, 'Already saved');
  assert.deepEqual(host.home.entries(), [], 'history enrichment is still pending');

  releaseDiscovery();
  const ready = await config.until(value => value.type === 'snapshot' && value.config.providers[0].status === 'ready');
  assert.equal(ready.config.providers[0].status, 'ready');
  const beforeHistory = shell.values.length;
  releaseHistory();
  const enriched = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'chat-slow', beforeHistory);
  assert.equal(enriched.thread.id, 'chat-slow');
  await tick(5);
  assert.equal(host.home.entries()[0].title, 'Already saved');
  host.stop();
});

test('a delayed ready-time access refresh cannot overwrite model and mode chosen meanwhile', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } } });
  engine.seed('chat-choice', 'Choice', []);
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'chat-choice'));

  let releaseAccess;
  const accessGate = new Promise(resolve => { releaseAccess = resolve; });
  let accessStarted;
  const started = new Promise(resolve => { accessStarted = resolve; });
  const request = engine.request.bind(engine);
  let delayed = true;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && !params.sessionId && delayed) {
      delayed = false;
      const stale = await request(method, params);
      accessStarted();
      await accessGate;
      return stale;
    }
    return request(method, params);
  };

  engine.setStatus('ready');
  await started;
  await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'mode-choice', threadId: 'chat-choice', runtimeMode: 'approval-required' });
  await client.call('orchestration.dispatchCommand', { type: 'thread.model-selection.set', commandId: 'model-choice', threadId: 'chat-choice', modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' } });
  releaseAccess();
  await tick(5);
  const settings = await client.call('server.getSettings', {});
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-choice' });
  assert.deepEqual(engine.requests.filter(entry => entry.method === 'hoh/executor/access/set').map(entry => entry.params), [
    { executor: 'claude', sessionId: 'chat-choice', mode: 'confirm', runtimeMode: 'confirm' },
  ]);
  assert.equal(settings.defaultModelSelection.model, 'claude-opus');
  assert.equal(projection.thread.runtimeMode, 'approval-required');
  assert.equal(projection.thread.modelSelection.model, 'claude-opus');
  host.stop();
});

test('a delayed ready-time access refresh still applies the field the person did not change', async () => {
  const run = async ({ access, change, expectedModel, expectedMode }) => {
    const engine = new FakeEngine({ access });
    engine.seed('chat-one-choice', 'One choice', []);
    const { client, host } = connect(engine);
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'chat-one-choice'));

    let releaseAccess;
    const accessGate = new Promise(resolve => { releaseAccess = resolve; });
    let accessStarted;
    const started = new Promise(resolve => { accessStarted = resolve; });
    const request = engine.request.bind(engine);
    let delayed = true;
    engine.request = async (method, params) => {
      if (method === 'hoh/executor/access/get' && !params.sessionId && delayed) {
        delayed = false;
        const stale = await request(method, params);
        accessStarted();
        await accessGate;
        return stale;
      }
      return request(method, params);
    };

    engine.setStatus('ready');
    await started;
    await change(client);
    releaseAccess();
    await tick(5);
    const settings = await client.call('server.getSettings', {});
    const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-one-choice' });
    assert.equal(settings.defaultModelSelection.model, expectedModel);
    assert.equal(projection.thread.runtimeMode, expectedMode);
    host.stop();
  };

  await run({
    access: { mode: 'full', selected: { executor: 'claude', model: 'claude-opus' } },
    change: client => client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId: 'mode-only', threadId: 'chat-one-choice', runtimeMode: 'approval-required',
    }),
    expectedModel: 'claude-opus', expectedMode: 'approval-required',
  });
  await run({
    access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } },
    change: client => client.call('orchestration.dispatchCommand', {
      type: 'thread.model-selection.set', commandId: 'model-only', threadId: 'chat-one-choice',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
    }),
    expectedModel: 'claude-opus', expectedMode: 'full-access',
  });
});

test('a delayed access success from the lost engine cannot restore modes or permit a prompt', async () => {
  const engine = new FakeEngine({ access: { mode: 'full', selected: { executor: 'claude', model: 'claude-sonnet' } } });
  const { client, host } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);

  let releaseAccess;
  const accessGate = new Promise(resolve => { releaseAccess = resolve; });
  let accessStarted;
  const started = new Promise(resolve => { accessStarted = resolve; });
  const request = engine.request.bind(engine);
  let delayNext = true;
  let unavailable = false;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && !params.sessionId && delayNext) {
      delayNext = false;
      const stale = await request(method, params);
      accessStarted();
      await accessGate;
      return stale;
    }
    if (method === 'hoh/executor/access/get' && !params.sessionId && unavailable) throw new Error('engine unavailable');
    return request(method, params);
  };

  engine.setStatus('ready');
  await started;
  unavailable = true;
  const beforeLost = config.values.length;
  engine.setStatus('unavailable');
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 0, beforeLost);
  releaseAccess();
  await tick(5);
  assert.deepEqual((await client.call('server.getConfig', {})).providers[0].supportedRuntimeModes, []);
  const failed = await client.request('orchestration.launchThread', {
    commandId: 'lost-stale', threadId: 'lost-stale', projectId: 'hoh-project', title: 'Blocked',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'full-access', interactionMode: 'default',
    initialMessage: { messageId: 'lost-stale-message', text: 'must stay blocked', attachments: [] },
  });
  assert.equal(failed._tag, 'Failure');
  assert.equal(engine.requests.some(entry => entry.method === 'session/prompt'), false);
  host.stop();
});

test('a delayed access error cannot erase a successful user access/set', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-access-set', 'Access set', []);
  const { client, host } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);

  let releaseAccess;
  const accessGate = new Promise(resolve => { releaseAccess = resolve; });
  let accessStarted;
  const started = new Promise(resolve => { accessStarted = resolve; });
  const request = engine.request.bind(engine);
  let delayNext = true;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && !params.sessionId && delayNext) {
      delayNext = false;
      accessStarted();
      await accessGate;
      throw new Error('stale access failure');
    }
    return request(method, params);
  };

  engine.setStatus('ready');
  await started;
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'access-set-wins', threadId: 'chat-access-set', runtimeMode: 'full-access',
  });
  releaseAccess();
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-access-set' })).thread.runtimeMode, 'full-access');
  assert.equal((await client.call('server.getConfig', {})).providers[0].supportedRuntimeModes.length, 4);
  host.stop();
});

test('a delayed access/set success from an unavailable process stays fail-closed until ready', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-delayed-set', 'Delayed set', []);
  const { client, host } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);

  let releaseSet;
  const setGate = new Promise(resolve => { releaseSet = resolve; });
  let setStarted;
  const started = new Promise(resolve => { setStarted = resolve; });
  const request = engine.request.bind(engine);
  let delaySet = true;
  let unavailable = false;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/set' && delaySet) {
      delaySet = false;
      const answer = await request(method, params);
      setStarted();
      await setGate;
      return answer;
    }
    if (method === 'hoh/executor/access/get' && !params.sessionId && unavailable) throw new Error('engine unavailable');
    return request(method, params);
  };

  const setting = client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'delayed-set', threadId: 'chat-delayed-set', runtimeMode: 'full-access',
  });
  await started;
  unavailable = true;
  const beforeLost = config.values.length;
  engine.setStatus('unavailable');
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 0, beforeLost);
  releaseSet();
  await assert.rejects(setting, /unknown while the engine is unavailable/i);
  await tick(5);
  assert.deepEqual((await client.call('server.getConfig', {})).providers[0].supportedRuntimeModes, []);
  assert.equal('defaultRuntimeMode' in (await client.call('server.getSettings', {})), false);

  const blocked = await client.request('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'blocked-after-set', threadId: 'chat-delayed-set', messageId: 'blocked-after-set-message',
    text: 'must stay blocked', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(blocked._tag, 'Failure');
  assert.equal(engine.requests.some(entry => entry.method === 'session/prompt'), false);

  unavailable = false;
  const beforeReady = config.values.length;
  engine.setStatus('ready');
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4, beforeReady);
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'allowed-after-ready', threadId: 'chat-delayed-set', messageId: 'allowed-after-ready-message',
    text: 'ready again', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(engine.requests.filter(entry => entry.method === 'session/prompt').length, 1);
  host.stop();
});

test('concurrent full then confirm access writes are serialized through engine state and the next prompt', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-serialized-access', 'Serialized access', []);
  const request = engine.request.bind(engine);
  let releaseFull;
  const fullGate = new Promise(resolve => { releaseFull = resolve; });
  let fullApplied;
  const fullStarted = new Promise(resolve => { fullApplied = resolve; });
  let modeAtPrompt;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/set' && params.mode === 'full') {
      const answer = await request(method, params);
      fullApplied();
      await fullGate;
      return answer;
    }
    if (method === 'session/prompt') modeAtPrompt = engine.access.mode;
    return request(method, params);
  };
  const { client, host } = connect(engine);
  const widen = client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'set-full-delayed',
    threadId: 'chat-serialized-access', runtimeMode: 'full-access',
  });
  await fullStarted;
  const narrow = client.call('orchestration.dispatchCommand', {
    type: 'thread.runtime-mode.set', commandId: 'set-confirm-after-full',
    threadId: 'chat-serialized-access', runtimeMode: 'approval-required',
  });
  await tick(5);
  assert.deepEqual(
    engine.requests.filter(entry => entry.method === 'hoh/executor/access/set').map(entry => entry.params.mode),
    ['full'],
    'the later confirm write cannot overtake a delayed full response',
  );
  releaseFull();
  await Promise.all([widen, narrow]);
  assert.equal(engine.access.mode, 'confirm');
  assert.equal(
    (await client.call('orchestration.getThreadProjection', { threadId: 'chat-serialized-access' })).thread.runtimeMode,
    'approval-required',
  );
  await client.call('orchestration.dispatchCommand', {
    type: 'message.dispatch', commandId: 'prompt-after-serialized-confirm',
    threadId: 'chat-serialized-access', messageId: 'message-after-serialized-confirm',
    text: 'must still ask', attachments: [], createdBy: 'user', creationSource: 'web',
    dispatchMode: { type: 'start_immediately' },
  });
  assert.equal(modeAtPrompt, 'confirm', 'the next prompt cannot run under the previously applied full mode');
  assert.deepEqual(
    engine.requests.filter(entry => entry.method === 'hoh/executor/access/set' || entry.method === 'session/prompt')
      .map(entry => entry.method === 'session/prompt' ? 'prompt' : entry.params.mode),
    ['full', 'confirm', 'prompt'],
  );
  host.stop();
});

test('a newer successful access read cannot be erased by an older read failing later', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-new-access', 'New access', []);
  const { client, host } = connect(engine);
  const config = await client.stream('subscribeServerConfig', {});
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);

  let releaseAccess;
  const accessGate = new Promise(resolve => { releaseAccess = resolve; });
  let accessStarted;
  const started = new Promise(resolve => { accessStarted = resolve; });
  const request = engine.request.bind(engine);
  let delayNext = true;
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && !params.sessionId && delayNext) {
      delayNext = false;
      accessStarted();
      await accessGate;
      throw new Error('older access failure');
    }
    return request(method, params);
  };

  engine.setStatus('ready');
  await started;
  engine.access = { ...engine.access, mode: 'auto' };
  const beforeNewRead = config.values.length;
  engine.setStatus('ready');
  await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4, beforeNewRead);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-new-access' })).thread.runtimeMode, 'auto');
  releaseAccess();
  await tick(5);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-new-access' })).thread.runtimeMode, 'auto');
  assert.equal((await client.call('server.getConfig', {})).providers[0].supportedRuntimeModes.length, 4);
  host.stop();
});

test('Add project immediately rehomes a conversation already classified in the background', async () => {
  const engine = new FakeEngine();
  engine.seed('background-folder', 'Background folder', [
    ['working-directory/change', { cwd: '/home/person/Projects/tools' }],
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'background-u', source: { kind: 'user' }, content: [{ type: 'text', text: 'plan' }] }],
  ]);
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'background-folder'));
  await tick(5);
  host.flush();
  assert.equal(host.home.entries().find(entry => entry.id === 'background-folder').projectId, 'hoh-project');

  const beforeCreate = shell.values.length;
  await client.call('projects.mutate', {
    type: 'project.create', commandId: 'background-project', projectId: 'p-background', title: 'Tools',
    workspaceRoot: '/home/person/Projects/tools', createWorkspaceRootIfMissing: true, defaultModelSelection: null,
  });
  const moved = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'background-folder' && value.thread.projectId === 'p-background', beforeCreate);
  assert.equal(moved.thread.projectId, 'p-background');
  assert.equal(host.home.entries().find(entry => entry.id === 'background-folder').projectId, 'p-background');
  assert.equal(host.home.projectKey('p-background'), '/home/person/Projects/tools');
  await client.call('projects.mutate', {
    type: 'project.update', commandId: 'rename-background-project', projectId: 'p-background', title: 'Renamed tools',
  });
  assert.equal(host.home.projectTitle('p-background'), 'Renamed tools');
  assert.equal(host.home.projectKey('p-background'), '/home/person/Projects/tools', 'renaming keeps the path-derived color key');
  host.stop();
});

test('stopping the host prevents an in-flight background history from writing stale Home state', async () => {
  const initial = JSON.stringify({ version: 1 });
  const items = new Map([[mod.host.STORAGE_KEY, initial]]);
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('stopped-background', 'Stopped background', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'stopped-u', source: { kind: 'user' }, content: [{ type: 'text', text: 'old work' }] }],
    ['assistant/message', { turn: 1, step: 1, message: { id: 'stopped-a', content: [{ type: 'text', text: 'done' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  let releaseHistory; let historyStarted;
  const historyGate = new Promise(resolve => { releaseHistory = resolve; });
  const started = new Promise(resolve => { historyStarted = resolve; });
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/events') { historyStarted(); await historyGate; }
    return request(method, params);
  };

  const { host } = connect(engine, { storage });
  let homeChanges = 0;
  host.home.subscribe(() => { homeChanges++; });
  await host.start();
  await started;
  const beforeStop = items.get(mod.host.STORAGE_KEY);
  assert.deepEqual(JSON.parse(beforeStop).sessions.map(session => session.id), ['stopped-background']);
  host.stop();
  releaseHistory();
  await tick(10);
  host.flush();
  assert.equal(items.get(mod.host.STORAGE_KEY), beforeStop);
  assert.equal(homeChanges, 0);
  assert.deepEqual(host.home.entries(), []);
});

test('restart after Stop: the first shell snapshot keeps all cached chats when the engine first returns 3, then reconciles an uncached fifth chat', async () => {
  const items = new Map();
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const store = new Map();
  const before = new FakeEngine({ store });
  for (const [id, title] of [['chat-1', 'One'], ['chat-2', 'Two'], ['chat-3', 'Three'], ['chat-stopped', 'Count from 1 to 500']]) {
    before.seed(id, title, []);
  }
  const first = connect(before, { storage, loadRetryMs: 5, loadRetries: 5 });
  const firstShell = await first.client.stream('orchestration.subscribeShell', {});
  assert.equal((await firstShell.until(value => value.kind === 'snapshot')).snapshot.threads.length, 4);
  assert.equal(JSON.parse(items.get(mod.host.STORAGE_KEY)).sessions.length, 4, 'the last-known-good inventory is durable before close');
  first.host.stop();

  const after = new FakeEngine({ store });
  after.seed('chat-late', 'Created elsewhere', []);
  let listCalls = 0;
  const request = after.request.bind(after);
  after.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/list' && ++listCalls === 1) {
      return { sessions: result.sessions.filter(session => !['chat-stopped', 'chat-late'].includes(session.id)) };
    }
    return result;
  };
  const restarted = connect(after, { storage, loadRetryMs: 5, loadRetries: 5 });
  const shell = await restarted.client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(new Set(snapshot.snapshot.threads.map(thread => thread.id)), new Set(['chat-1', 'chat-2', 'chat-3', 'chat-stopped']));
  assert(!snapshot.snapshot.threads.some(thread => thread.id === 'chat-late'), 'the first engine result really was partial');
  const late = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'chat-late');
  assert.equal(late.thread.title, 'Created elsewhere');
  assert(listCalls >= 2);
  restarted.host.stop();
});

test('inventory recovers missing and changed rows while a binding is stalled, and rechecks quiet preferences at the end', async () => {
  const engine = new FakeEngine();
  const ids = ['stalled', 'changed', 'quiet', 'retry', ...Array.from({ length: 20 }, (_, i) => 'steady-' + i)];
  for (const id of ids) Object.assign(engine.seed(id, id, []), { model: 'initial', runtimeMode: 'confirm' });
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  let scans = 0;
  let active = 0;
  let peak = 0;
  const checks = new Map();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/list' && ++scans === 2) {
      Object.assign(engine.seed('late', 'Late', []), { model: 'late' });
      Object.assign(engine.store.get('changed'), { model: 'updated', updatedAt: engine.tick() });
      engine.store.get('quiet').runtimeMode = 'full'; // A preference can change without a new journal event.
    }
    if (method !== 'hoh/executor/access/get' || params.executor !== 'codex' || !params.sessionId) return request(method, params);
    const id = params.sessionId;
    const count = (checks.get(id) ?? 0) + 1;
    checks.set(id, count);
    peak = Math.max(peak, ++active);
    try {
      if (id === 'stalled') await gate;
      if (id === 'retry' && count === 1) throw new Error('Temporary refusal');
      return await request(method, params);
    } finally { active--; }
  };
  const { host, client } = connect(engine, { loadRetries: 4, loadRetryMs: 8 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'quiet' && value.thread.runtimeMode === 'full-access');
    assert.equal(scans, 2, 'the current engine needs one follow-up list after startup');
    assert.equal(host.thread('changed').model, 'updated');
    assert.equal(host.thread('late').bindingKnown, true);
    assert.equal(host.thread('retry').bindingKnown, true);
    assert.equal(checks.get('stalled'), 1);
    assert.equal(checks.get('steady-15'), 2, 'initial check and final revalidation');
    assert(peak < ids.length, 'startup reserves bridge slots for interactive requests');
  } finally { release(); host.stop(); client.close(); }
});

test('a replacement engine revalidates a binding even when the list timestamp is unchanged, and rejects late inventory replies', async () => {
  const engine = new FakeEngine();
  const id = 'changed-binding';
  const session = Object.assign(engine.seed(id, 'Same journal', []), { executor: 'claude', model: 'old', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  let hold = false;
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  let entered;
  const delayed = new Promise(resolve => { entered = resolve; });
  engine.request = async (method, params) => {
    const reply = await request(method, params);
    if (hold && method === 'hoh/executor/access/get' && params.sessionId === id && params.executor === 'codex') {
      hold = false;
      entered();
      await gate;
    }
    return reply;
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads[0]?.modelSelection.model === 'old');
    hold = true;
    engine.setStatus('ready');
    await delayed;
    engine.setStatus('restarting');
    assert.equal(host.thread(id).shell().runtimeMode, 'unknown');
    Object.assign(session, { executor: 'codex', model: 'new', runtimeMode: 'confirm' });
    engine.setStatus('ready');
    await shell.until(value => value.kind === 'thread.updated' && value.thread.modelSelection.model === 'new');
    release();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(host.thread(id).shell().modelSelection, { instanceId: 'codex', model: 'new' });
    assert.equal(host.thread(id).shell().runtimeMode, 'approval-required');
  } finally { release(); host.stop(); client.close(); }
});

test('the durable thread inventory rejects malformed rows and never saves an unsent empty draft', async () => {
  const items = new Map([[mod.host.STORAGE_KEY, JSON.stringify({
    version: 1,
    sessions: [
      { id: 'kept', title: 'Kept', projectId: 'hoh-project', createdAt: 100, updatedAt: 200, archivedAt: null },
      { id: '', title: 'No id', createdAt: 100, updatedAt: 200 },
      { id: 'no-title', title: ' ', createdAt: 100, updatedAt: 200 },
      { id: 'bad-time', title: 'Bad time', createdAt: 0, updatedAt: 200 },
    ],
  })]]);
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const { client, host } = connect(new FakeEngine(), { storage, loadRetryMs: 5, loadRetries: 1 });
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(snapshot.snapshot.threads.map(thread => thread.id), ['kept']);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'draft', threadId: 'empty-draft', projectId: 'hoh-project', title: 'New thread',
    createdBy: 'user', creationSource: 'web', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null,
  });
  host.flush();
  assert.deepEqual(JSON.parse(items.get(mod.host.STORAGE_KEY)).sessions.map(session => session.id), ['kept']);
  host.stop();
});

test('an empty draft has no «first message» stamp (the window keeps it out of Recent chats until the first message); chats of the history do, read or not', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-old', 'Old chat', []);
  engine.seed('chat-today', 'Today', [['turn/start', { turn: 1 }], ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'hi' }] }]]);
  const { client, host } = connect(engine);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot');
  const stamp = id => snapshot.snapshot.threads.find(thread => thread.id === id).latestUserMessageAt;
  assert.notEqual(stamp('chat-old'), null, 'a chat of the history not read yet is a real chat');
  assert.notEqual(stamp('chat-today'), null);
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'c-d', threadId: 'draft-1', projectId: 'hoh-project', title: 'New thread', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null,
  });
  const created = await shell.until(value => (value.kind === 'thread.updated' || value.kind === 'thread.created') && value.thread?.id === 'draft-1');
  assert.equal(created.thread.latestUserMessageAt, null, 'no message yet');
  assert.equal(host.home.projectEntries().some(entry => entry.id === 'draft-1'), false);
  await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c-m', threadId: 'draft-1', messageId: 'm-1', text: 'first', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  const started = await shell.until(value => value.thread?.id === 'draft-1' && value.thread.latestUserMessageAt !== null);
  assert.notEqual(started.thread.latestUserMessageAt, null);
  assert.equal(host.home.projectEntries().some(entry => entry.id === 'draft-1'), true);
});

test('permission request text for the person is the exact engine humanText for that approval id — never another call or JSON', async () => {
  const engine = new FakeEngine();
  const { host } = connect(engine);
  await host.start();
  engine.seed('chat-q', 'Q', []);
  engine.emitEvent('chat-q', 'turn/start', { turn: 1 });
  engine.emitEvent('chat-q', 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'go' }] });
  engine.emitEvent('chat-q', 'session/cwd', { cwd: '/work/proj' });
  engine.emitStatus('chat-q', 'running');
  const ask = (n, name, args, humanText) => {
    engine.emitEvent('chat-q', 'tool/call', { turn: 1, callId: 'c' + n, name, arguments: JSON.stringify(args) });
    engine.emitEvent('chat-q', 'approval/asked', { id: 'a' + n, toolName: name, callId: 'c' + n });
    engine.askApproval('chat-q', 'a' + n, humanText);
    host.flush();
    const request = host.home.entries().find(entry => entry.id === 'chat-q').request;
    engine.notify('approval.resolved', { approvalId: 'a' + n, outcome: 'allowed-once' });
    host.flush();
    return request;
  };
  const agent = ask(1, 'Agent', { description: 'Count files', subagent_type: 'Explore', prompt: 'line one\n\nline two\nline three' }, 'Разрешить субагента Count files?');
  assert.equal(agent.text, 'Разрешить субагента Count files?');
  const bash = ask(2, 'Bash', { command: 'ls -la' }, 'Выполнить ls -la?');
  const edit = ask(3, 'Edit', { file_path: '/work/proj/src/a.ts', old_string: 'x', new_string: 'y' }, 'Изменить src/a.ts?');
  const unknown = ask(4, 'Frobnicate', { target: 'db', retries: 3, nested: { a: 1 }, items: [1, 2] }, 'Разрешить Frobnicate?');
  for (const request of [agent, bash, edit, unknown]) assert(!/[{}]"|":/.test(request.text), 'no raw JSON: ' + request.text);
  assert.equal(unknown.text, 'Разрешить Frobnicate?');
});

// ---- four modes (CEO 23.11 00:07): T3's Supervised, Auto-accept edits, Auto, Full access

const RUNTIME = { confirm: 'approval-required', 'auto-accept-edits': 'auto-accept-edits', auto: 'auto', full: 'full-access' };
// Every switch between two of the four modes, each once (each mode is left for each other one exactly once).
const EVERY_SWITCH = ['confirm', 'auto-accept-edits', 'confirm', 'auto', 'confirm', 'full', 'auto-accept-edits', 'auto', 'auto-accept-edits', 'full', 'auto', 'full', 'confirm'];

test('four modes: every switch between them goes to the engine as its own mode, before the next message', async () => {
  const switches = new Set(EVERY_SWITCH.slice(1).map((to, n) => EVERY_SWITCH[n] + '>' + to));
  assert.equal(switches.size, 12);
  const engine = new FakeEngine();
  engine.seed('chat-4', 'Four', []);
  const { client } = connect(engine);
  for (const [n, to] of EVERY_SWITCH.slice(1).entries()) {
    engine.requests.length = 0;
    await client.call('orchestration.dispatchCommand', { type: 'thread.runtime-mode.set', commandId: 'm' + n, threadId: 'chat-4', runtimeMode: RUNTIME[to] });
    await client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 's' + n, threadId: 'chat-4', messageId: 'm-4-' + n, text: 'next ' + n, attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
    const sent = engine.requests.filter(r => r.method === 'hoh/executor/access/set' || r.method === 'session/prompt')
      .map(r => [r.method, r.params.runtimeMode ?? r.params.contentBlocks?.[0]?.text]);
    assert.deepEqual(sent, [['hoh/executor/access/set', to], ['session/prompt', 'next ' + n]], `${EVERY_SWITCH[n]} → ${to}`);
    assert.equal(engine.sessionAccess.get('chat-4'), to);
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-4' })).thread.runtimeMode, RUNTIME[to]);
  }
});

test('four modes: the per-session mode the engine keeps is what every thread shows after the window starts again', async () => {
  for (const mode of ['auto-accept-edits', 'auto']) {
    const engine = new FakeEngine();
    engine.seed('chat-k', 'Kept', []);
    Object.assign(engine.store.get('chat-k'), { executor: 'claude', model: 'claude-sonnet', runtimeMode: mode });
    const { client } = connect(engine);
    assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'chat-k' })).thread.runtimeMode, RUNTIME[mode]);
  }
});

test('four modes: creating a thread applies its exact session mode without changing the provider default', async () => {
  const order = ['confirm', 'auto-accept-edits', 'auto', 'full'];
  for (const current of order) {
    for (const mode of order) {
      const engine = new FakeEngine();
      engine.access = { ...engine.access, mode: current };
      const { client } = connect(engine);
      const threadId = `thread-${current}-${mode}`;
      await client.call('orchestration.dispatchCommand', {
        type: 'thread.create', commandId: 'c-' + threadId, threadId, projectId: 'hoh-project', title: 'N', createdBy: 'user', creationSource: 'web',
        modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: RUNTIME[mode], interactionMode: 'default', branch: null, worktreePath: null,
      });
      const set = engine.requests.filter(r => r.method === 'hoh/executor/access/set').map(r => r.params.runtimeMode);
      assert.deepEqual(set, [mode], `${current} + new thread in ${mode}`);
      assert.equal(engine.access.mode, current, `${current} + new thread in ${mode}`);
      assert.equal(engine.sessionAccess.get(threadId), mode);
      assert.equal((await client.call('orchestration.getThreadProjection', { threadId })).thread.runtimeMode, RUNTIME[mode]);
    }
  }
});

test('prompt timestamps and stopped provenance survive replay of the engine history', async () => {
  const data = new Map();
  const storage = { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, value) };
  const engine = new FakeEngine();
  engine.seed('timed', 'Timed', []);
  let now = engine.clock - 10000;
  const first = connect(engine, { storage, now: () => now, throttleMs: 0 });
  const stream = await first.client.stream('orchestration.subscribeThread', { threadId: 'timed' });
  await stream.until(value => value.kind === 'snapshot');
  for (let i = 1; i <= 2; i++) {
    now += 4000;
    await first.client.call('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: `cmd-${i}`, threadId: 'timed', messageId: `local-${i}`, text: `message ${i}`, attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
    await tick(10);
    engine.emitEvent('timed', 'turn/end', { turn: i, reason: i === 2 ? { kind: 'aborted', reason: { kind: 'user' } } : { kind: 'completed' } });
    first.host.flush();
    await tick(5);
  }
  const before = lastSnapshot(stream).projection;
  const times = before.runs.map(run => run.startedAt);
  assert.equal(times.length, 2);
  first.host.stop();
  const second = connect(new FakeEngine({ store: engine.store }), { storage, now: () => now });
  const replay = await second.client.stream('orchestration.subscribeThread', { threadId: 'timed' });
  const after = (await replay.until(value => value.kind === 'snapshot')).projection;
  assert.deepEqual(after.runs.map(run => run.startedAt), times);
  assert.deepEqual(after.runs.map(run => run.completedAt), before.runs.map(run => run.completedAt));
  assert.deepEqual(after.turnItems.filter(item => item.type === 'user_message').map(item => item.startedAt), before.turnItems.filter(item => item.type === 'user_message').map(item => item.startedAt));
  assert(after.turnItems.some(item => item.type === 'run_interrupt_result'));
  second.host.stop();
});

test('background history replay preserves the active process mode after earlier completed turns', async () => {
  const engine = new FakeEngine();
  const session = engine.seed('quick-replay-mode', 'Quick view', [
    ['user/message', { id: 'old', source: { kind: 'user' }, content: [{ type: 'text', text: 'old turn' }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ['user/message', { id: 'current', source: { kind: 'user' }, content: [{ type: 'text', text: 'current turn' }] }],
    ['turn/start', { turn: 2 }],
  ]);
  Object.assign(session, { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full', runningRuntimeMode: 'plan' });
  const { host } = connect(engine, { throttleMs: 0 });
  await host.start();
  for (let i = 0; i < 100 && host.thread('quick-replay-mode')?.shell().interactionMode !== 'plan'; i++) await tick(5);
  const shell = host.thread('quick-replay-mode').shell();
  assert.equal(shell.runtimeMode, 'approval-required');
  assert.equal(shell.interactionMode, 'plan');
  host.stop();
});

test('background history learns a known binding after an initial access read fails', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('retry-quick-binding', 'Retry binding', [
    ['user/message', { id: 'retry-u', source: { kind: 'user' }, content: [{ type: 'text', text: 'hello' }] }],
    ['turn/end', { reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'full' });
  const request = engine.request.bind(engine); let reads = 0;
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === 'retry-quick-binding' && ++reads === 1
    ? Promise.reject(new Error('not ready')) : request(method, params);
  const { host } = connect(engine, { throttleMs: 0 });
  await host.start();
  for (let i = 0; i < 100 && !host.thread('retry-quick-binding')?.bindingKnown; i++) await tick(5);
  assert.equal(host.thread('retry-quick-binding')?.shell().runtimeMode, 'full-access');
  host.stop();
});

test('journal user message and end survive host restart for streaming, approval and subagent stops', async () => {
  for (const kind of ['stream', 'approval', 'subagent']) {
    const engine = new FakeEngine();
    const id = `stop-${kind}`;
    const session = engine.seed(id, 'Stopped', []);
    const base = 1700000000000;
    const add = (type, data, offset) => { const event = engine.persist(id, type, data); event.time = base + offset; return event; };
    add('turn/start', { turn: 1 }, 1000);
    add('user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Do work' }] }, 2000);
    add('assistant/message', { turn: 1, step: 1, message: { id: 'a', role: 'assistant', content: [{ type: 'text', text: 'I will start.' }] } }, 3000);
    if (kind !== 'stream') {
      const name = kind === 'subagent' ? 'Agent' : 'Bash';
      add('tool/call', { turn: 1, step: 1, callId: 'call', name, arguments: { command: 'sleep 120', description: 'Investigate' } }, 4000);
      if (kind === 'subagent') add('tool/call', { turn: 1, step: 1, callId: 'child', parentCallId: 'call', name: 'WebFetch', arguments: { url: 'https://example.test/' } }, 5000);
      add('approval/asked', { id: 'approval', callId: kind === 'subagent' ? 'child' : 'call' }, 6000);
      add('tool/result', { turn: 1, step: 1, message: { id: 'result', toolCallId: 'call', isError: true, content: [{ type: 'text', text: 'Stopped' }] } }, 35000);
    }
    add('turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } }, 35000);
    add('turn/start', { turn: 2 }, 40000);
    add('user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'Continue afterward' }] }, 41000);
    add('assistant/message', { turn: 2, step: 1, message: { id: 'a2', role: 'assistant', content: [{ type: 'text', text: 'Done afterward.' }] } }, 42000);
    add('turn/end', { turn: 2, reason: { kind: 'completed' } }, 43000);
    session.updatedAt = base + 43000;
    const shared = engine.store;
    for (let restart = 0; restart < 2; restart++) {
      const { host, client } = connect(new FakeEngine({ store: shared }), { storage: null });
      const projection = await client.call('orchestration.getThreadProjection', { threadId: id });
      const run = projection.runs[0];
      assert.equal(Date.parse(run.completedAt) - Date.parse(run.startedAt), 33000, `${kind}: journal duration on restart ${restart}`);
      assert.equal(run.status, 'interrupted');
      assert(projection.turnItems.some(item => item.type === 'run_interrupt_result' && item.runId === run.id));
      host.stop();
    }
  }
});

test('Stop during streaming, approval and subagent work replays the user-message timing after host restart', async () => {
  for (const kind of ['stream', 'approval', 'subagent']) {
    const engine = new FakeEngine(); const id = `live-stop-${kind}`;
    engine.seed(id, 'Live stop', []);
    const { client, host } = connect(engine, { throttleMs: 0 });
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
    await stream.until(value => value.kind === 'snapshot');
    const start = engine.emitEvent(id, 'turn/start', { turn: 1 });
    engine.emitEvent(id, 'user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Do work' }] });
    engine.emitEvent(id, 'assistant/message', { turn: 1, step: 1, message: { id: 'a', role: 'assistant', content: [{ type: 'text', text: 'I will start.' }] } });
    if (kind !== 'stream') {
      engine.emitEvent(id, 'tool/call', { turn: 1, step: 1, callId: 'call', name: kind === 'subagent' ? 'Agent' : 'Bash', arguments: { command: 'sleep 120', description: 'Investigate' } });
      if (kind === 'subagent') engine.emitEvent(id, 'tool/call', { turn: 1, step: 1, callId: 'child', parentCallId: 'call', name: 'WebFetch', arguments: { url: 'https://example.test/' } });
      const callId = kind === 'subagent' ? 'child' : 'call';
      engine.emitEvent(id, 'approval/asked', { id: 'approval', callId });
      engine.askApproval(id, 'approval', 'Allow?');
    }
    await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: `stop-${kind}`, threadId: id });
    assert.equal(engine.cancelled, 1);
    engine.clock = start.time + 33000;
    engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
    const stopped = await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.completedAt === new Date(start.time + 34000).toISOString());
    assert.equal(stopped.projection.runs[0].status, 'interrupted');
    assert.equal(Date.parse(stopped.projection.runs[0].completedAt) - Date.parse(stopped.projection.runs[0].startedAt), 33000, `${kind}: live duration`);
    host.stop();
    const reopened = connect(new FakeEngine({ store: engine.store }), { storage: null });
    const projection = await reopened.client.call('orchestration.getThreadProjection', { threadId: id });
    assert.equal(Date.parse(projection.runs[0].completedAt) - Date.parse(projection.runs[0].startedAt), 33000, kind);
    assert(projection.turnItems.some(item => item.type === 'run_interrupt_result'));
    reopened.host.stop();
  }
});

test('trusted Claude launches are recorded even when the chat is not open', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('background-trust', 'Background', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm', cwd: '/home/person/Documents/HoH' });
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const { host } = connect(engine, { storage }); await host.start();
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === 'background-trust') {
      const result = await original(method, params);
      return { ...result, session: { ...result.session, executor: 'claude', running: 'confirm' }, effective: { flags: ['--setting-sources', 'user,project,local'] } };
    }
    if (method === 'hoh/executor/trust/get') return { trusted: true, changed: false, cwd: params.cwd };
    return original(method, params);
  };
  engine.emitEvent('background-trust', 'plugin:external-harness/launch', { runtimeMode: 'confirm', interactionMode: 'default' });
  const key = 'hoh-host.thread-metadata.v1';
  for (let i = 0; i < 100 && !JSON.parse(values.get(key) ?? '{}')['background-trust']?.appliedProjectTrust; i++) await tick(5);
  const saved = JSON.parse(values.get(key))['background-trust'].appliedProjectTrust;
  assert.deepEqual(saved, { cwd: engine.store.get('background-trust').cwd, executor: 'claude' });
  host.stop();
  const restored = connect(engine, { storage }); await restored.host.start();
  assert.deepEqual(JSON.parse(values.get(key))['background-trust'].appliedProjectTrust, saved);
  engine.emitEvent('background-trust', 'plugin:external-harness/folder-trust-changed', {});
  assert.equal(JSON.parse(values.get(key))['background-trust'].appliedProjectTrust, null);
  restored.host.stop();
});

test('between-turn approvals do not become work of the completed turn, while in-turn approvals stay attached', async () => {
  const engine = new FakeEngine();
  engine.seed('between-turns', 'Timing', [
    ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'first' }] }],
    ['assistant/message', { turn: 1, step: 1, message: { id: 'a1', content: [{ type: 'text', text: 'done' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  const { host } = connect(engine);
  await host.start();
  const streamClient = new WireClient(mod.socket.HohWebSocket, new mod.wire.WireServer(host.handlers()));
  const stream = await streamClient.stream('orchestration.subscribeThread', { threadId: 'between-turns' });
  const before = (await stream.until(value => value.kind === 'snapshot' && value.projection.runs.length === 1)).projection;
  const prior = before.runs[0];
  for (const outcome of ['allowed-once', 'rejected', 'cancelled']) {
    const approvalId = `mode-${outcome}`;
    engine.askApproval('between-turns', approvalId, 'Return Claude to Supervised mode?');
    const pending = (await stream.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item => item.requestId === approvalId))).projection;
    assert.equal(pending.turnItems.find(item => item.requestId === approvalId).runId, null);
    engine.notify('approval.resolved', { approvalId, outcome });
    await tick(20);
    const resolved = host.thread('between-turns').projection();
    assert(!resolved.turnItems.some(item => item.requestId === approvalId));
    assert.deepEqual(resolved.runs[0], prior);
  }
  engine.emitEvent('between-turns', 'user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'second' }] });
  engine.askApproval('between-turns', 'tool-approval', 'Allow this command?');
  await tick(20);
  const active = host.thread('between-turns').projection();
  assert.equal(active.turnItems.find(item => item.requestId === 'tool-approval').runId, active.runs[1].id);
  host.stop(); streamClient.close();
  const restarted = connect(new FakeEngine({ store: engine.store }));
  const reopened = await restarted.client.stream('orchestration.subscribeThread', { threadId: 'between-turns' });
  const restored = (await reopened.until(value => value.kind === 'snapshot' && value.projection.runs.length === 2)).projection;
  assert.deepEqual(restored.runs[0], prior);
  assert(!restored.turnItems.some(item => item.requestId?.startsWith('mode-')));
  restarted.host.stop(); restarted.client.close();
});

test('recovered engine interruption remains distinct from a user stop', async () => {
  const engine = new FakeEngine();
  engine.seed('crashed-run', 'Crash recovery', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'before-crash', source: { kind: 'user' }, content: [{ type: 'text', text: 'Run the task' }] }],
    ['tool/call', { turn: 1, callId: 'crashed-call', name: 'Bash', arguments: '{"command":"sleep 40"}' }],
    ['turn/end', { turn: 1, reason: { kind: 'interrupted' } }],
  ]);
  const { host, client } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'crashed-run' });
  const result = (await stream.until(value => value.kind === 'snapshot' && value.projection.runs.length)).projection;
  assert.equal(result.runs[0].status, 'interrupted');
  assert(result.turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));
  assert(!result.turnItems.some(item => item.type === 'run_interrupt_result'));
  host.stop(); client.close();
});

test('a running Agent or Task call exposes its task description in the timeline', async () => {
  const engine = new FakeEngine();
  engine.seed('agent-description', 'Agent', []);
  const { host, client } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'agent-description' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent('agent-description', 'user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Delegate' }] });
  engine.emitEvent('agent-description', 'tool/call', { turn: 1, callId: 'a', name: 'Agent', arguments: JSON.stringify({ description: 'Count the words', prompt: 'Read notes.txt' }) });
  engine.emitEvent('agent-description', 'tool/call', { turn: 1, callId: 'b', name: 'Task', arguments: JSON.stringify({ prompt: '  Check the repository  ' }) });
  await tick(20);
  const items = host.thread('agent-description').projection().turnItems;
  assert.equal(items.find(item => item.toolName === 'Agent').title, 'Count the words');
  assert.equal(items.find(item => item.toolName === 'Task').title, 'Check the repository');
  host.stop(); client.close();
});

test('one stream attempt can deliver reasoning followed by text without losing the live answer', async () => {
  const engine = new FakeEngine(); engine.seed('mixed-stream', 'Mixed', []);
  const { host, client } = connect(engine);
  const stream = await client.stream('orchestration.subscribeThread', { threadId: 'mixed-stream' });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent('mixed-stream', 'user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Say hello' }] });
  engine.emitFrame('mixed-stream', { type: 'start', attemptId: 'mixed', revision: 1, turn: 1, step: 1 });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 0, chunk: { type: 'reasoning-delta', text: '' } });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 1, chunk: { type: 'reasoning-delta', text: 'Consider' } });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 2, chunk: { type: 'text-delta', text: 'Hello ' } });
  await tick(30);
  let items = host.thread('mixed-stream').projection().turnItems;
  assert(items.some(item => item.type === 'reasoning' && item.streaming));
  assert(items.some(item => item.type === 'assistant_message' && item.streaming && item.text === 'Hello '));
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 2, chunk: { type: 'text-delta', text: 'duplicate' } });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 3, chunk: { type: 'text-delta', text: 'world' } });
  await tick(20);
  assert.equal(host.thread('mixed-stream').projection().turnItems.find(item => item.type === 'assistant_message').text, 'Hello world');
  engine.emitFrame('mixed-stream', { type: 'end', attemptId: 'mixed', revision: 1, index: 4, outcome: 'committed' });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed', revision: 1, index: 4, chunk: { type: 'text-delta', text: 'late' } });
  await tick(20);
  items = host.thread('mixed-stream').projection().turnItems;
  assert(items.filter(item => item.type === 'reasoning' || item.type === 'assistant_message').every(item => !item.streaming));
  assert.equal(items.find(item => item.type === 'assistant_message').text, 'Hello world');
  engine.emitEvent('mixed-stream', 'assistant/message', { turn: 1, step: 1, message: { id: 'a', content: [{ type: 'reasoning', text: 'Consider' }, { type: 'text', text: 'Hello world' }] } });
  await tick(30);
  items = host.thread('mixed-stream').projection().turnItems;
  assert.equal(items.filter(item => item.type === 'assistant_message').length, 1);
  assert.equal(items.find(item => item.type === 'assistant_message').text, 'Hello world');
  assert.equal(items.filter(item => item.type === 'reasoning').length, 1);
  assert.equal(items.find(item => item.type === 'reasoning').text, 'Consider');
  engine.emitFrame('mixed-stream', { type: 'start', attemptId: 'mixed-gap', revision: 2, turn: 1, step: 2 });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed-gap', revision: 2, index: 0, chunk: { type: 'reasoning-delta', text: 'Thinking' } });
  engine.emitFrame('mixed-stream', { type: 'gap', attemptId: 'mixed-gap', revision: 2, index: 1 });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed-gap', revision: 2, index: 2, chunk: { type: 'text-delta', text: 'must not appear' } });
  await tick(20);
  assert(!host.thread('mixed-stream').projection().turnItems.some(item => item.text === 'must not appear'));
  engine.emitEvent('mixed-stream', 'user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'Again' }] });
  engine.emitFrame('mixed-stream', { type: 'start', attemptId: 'mixed-empty', revision: 3, turn: 2, step: 1 });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed-empty', revision: 3, index: 0, chunk: { type: 'reasoning-delta', text: '' } });
  engine.emitFrame('mixed-stream', { type: 'chunk', attemptId: 'mixed-empty', revision: 3, index: 1, chunk: { type: 'text-delta', text: 'Prefix' } });
  engine.emitEvent('mixed-stream', 'assistant/message', { turn: 2, step: 1, message: { id: 'a2', content: [{ type: 'text', text: 'Prefix final' }] } });
  await tick(20);
  items = host.thread('mixed-stream').projection().turnItems;
  assert.equal(items.filter(item => item.type === 'assistant_message' && item.text === 'Prefix final').length, 1);
  assert(!items.some(item => item.id === 'item-live-mixed-empty-reasoning'));
  host.stop(); client.close();
});

test('Stop is visible immediately, coalesces fast repeats, and waits for the same run to end', async () => {
  const engine = new FakeEngine();
  engine.seed('stop-pending', 'Stop pending', []);
  const request = engine.request.bind(engine);
  const cancelGate = Promise.withResolvers();
  let cancelCalls = 0;
  engine.request = async (method, params) => {
    if (method === 'session/cancel') { cancelCalls++; await cancelGate.promise; return {}; }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'stop-pending' });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitEvent('stop-pending', 'turn/start', { turn: 1 });
    engine.emitEvent('stop-pending', 'user/message', { id: 'u-stop', source: { kind: 'user' }, content: [{ type: 'text', text: 'keep working' }] });
    engine.emitStatus('stop-pending', 'running');
    const stop = commandId => client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId, threadId: 'stop-pending' });
    const first = stop('stop-pending-1');
    const second = stop('stop-pending-2');
    const stopping = await stream.until(value => value.kind === 'snapshot'
      && value.projection.turnItems.some(item => item.type === 'run_interrupt_request'));
    const requestItem = stopping.projection.turnItems.find(item => item.type === 'run_interrupt_request');
    assert.equal(requestItem.runId, 'run-msg-u-stop');
    assert.equal(stopping.projection.runs[0].status, 'running');
    await tick(5);
    assert.equal(cancelCalls, 1);
    cancelGate.resolve();
    await Promise.all([first, second]);
    const acknowledged = await client.call('orchestration.getThreadProjection', { threadId: 'stop-pending' });
    assert.equal(acknowledged.runs[0].status, 'running');
    assert(acknowledged.turnItems.some(item => item.type === 'run_interrupt_request' && item.runId === 'run-msg-u-stop'));
    await stop('stop-pending-3');
    assert.equal(cancelCalls, 1, 'a pending request remains deduplicated after the RPC acknowledgement');
    engine.emitEvent('stop-pending', 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
    const ended = await stream.until(value => value.kind === 'snapshot'
      && value.projection.turnItems.some(item => item.type === 'run_interrupt_result'));
    assert.equal(ended.projection.runs[0].status, 'interrupted');
    assert.equal(ended.projection.turnItems.filter(item => item.type === 'run_interrupt_result').length, 1);
    assert(!ended.projection.turnItems.some(item => item.type === 'run_interrupt_request'));
  } finally { host.stop(); client.close(); }
});

test('a refused Stop returns the dispatch error and releases only its visible request', async () => {
  const engine = new FakeEngine();
  engine.seed('stop-refused-typed', 'Stop refused typed', []);
  const request = engine.request.bind(engine);
  let cancelCalls = 0;
  engine.request = async (method, params) => {
    if (method === 'session/cancel') {
      cancelCalls++;
      throw new Error('provider refused cancellation');
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'stop-refused-typed' });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitEvent('stop-refused-typed', 'turn/start', { turn: 1 });
    engine.emitEvent('stop-refused-typed', 'user/message', { id: 'u-refused', source: { kind: 'user' }, content: [{ type: 'text', text: 'still running' }] });
    engine.emitStatus('stop-refused-typed', 'running');
    const failed = await client.request('orchestration.dispatchCommand', {
      type: 'thread.stop', commandId: 'stop-refused-exact', threadId: 'stop-refused-typed', runId: 'run-msg-u-refused',
    });
    assert.deepEqual(failed.cause[0], { _tag: 'Fail', error: {
      _tag: 'OrchestrationV2DispatchCommandError', commandId: 'stop-refused-exact',
      commandType: 'thread.stop', message: 'provider refused cancellation',
    } });
    const projection = await client.call('orchestration.getThreadProjection', { threadId: 'stop-refused-typed' });
    assert.equal(projection.runs[0].status, 'running');
    assert.equal(projection.turnItems.some(item => item.type === 'run_interrupt_request'), false);
    assert.equal(projection.turnItems.some(item => item.type === 'run_interrupt_result'), false);
    const retry = await client.request('orchestration.dispatchCommand', {
      type: 'thread.stop', commandId: 'stop-refused-retry', threadId: 'stop-refused-typed', runId: 'run-msg-u-refused',
    });
    assert.equal(retry.cause[0].error.commandId, 'stop-refused-retry');
    assert.equal(cancelCalls, 2, 'a failed request does not leave Stop latched or redirect it');
  } finally { host.stop(); client.close(); }
});

test('a stream gap keeps its partial answer visible until one durable final replaces it', async () => {
  const engine = new FakeEngine();
  engine.seed('gap-recovery', 'Gap recovery', []);
  engine.emitEvent('gap-recovery', 'user/message', { id: 'u-gap', source: { kind: 'user' }, content: [{ type: 'text', text: 'answer' }] });
  engine.emitEvent('gap-recovery', 'turn/start', { turn: 1 });
  const { host, client } = connect(engine, { loadRetryMs: 5 });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'gap-recovery' });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitFrame('gap-recovery', { type: 'start', attemptId: 'gap-attempt', revision: 1, turn: 1, step: 1 });
    engine.emitFrame('gap-recovery', { type: 'chunk', attemptId: 'gap-attempt', revision: 1, index: 0, chunk: { type: 'text-delta', text: 'Partial answer' } });
    engine.emitFrame('gap-recovery', { type: 'gap', attemptId: 'gap-attempt', revision: 1, index: 1 });
    const recovering = await stream.until(value => value.kind === 'snapshot'
      && value.projection.turnItems.some(item => item.type === 'system_notice' && /Recovering the complete response/.test(item.message)));
    assert(recovering.projection.turnItems.some(item => item.type === 'assistant_message' && item.text === 'Partial answer'));
    await tick(30);
    engine.emitEvent('gap-recovery', 'assistant/message', { turn: 1, step: 1, message: { id: 'a-gap', content: [{ type: 'text', text: 'Complete answer' }] } });
    const restored = await stream.until(value => value.kind === 'snapshot'
      && value.projection.turnItems.some(item => item.type === 'assistant_message' && item.text === 'Complete answer'));
    assert.equal(restored.projection.turnItems.filter(item => item.type === 'assistant_message').length, 1);
    assert(!restored.projection.turnItems.some(item => item.type === 'system_notice' && /Recovering the complete response/.test(item.message)));
  } finally { host.stop(); client.close(); }
});

test('a process restart reconciles a loaded non-Kimi chat from its saved journal tail', async () => {
  const engine = new FakeEngine();
  Object.assign(engine.seed('restart-tail', 'Restart tail', []), { executor: 'codex', model: 'gpt-5-codex' });
  const { host, client } = connect(engine);
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: 'restart-tail' });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitEvent('restart-tail', 'user/message', { id: 'u-tail', source: { kind: 'user' }, content: [{ type: 'text', text: 'finish after restart' }] });
    engine.emitEvent('restart-tail', 'turn/start', { turn: 1 });
    await stream.until(value => value.kind === 'snapshot' && value.projection.runs.some(run => run.status === 'running'));
    const session = engine.store.get('restart-tail');
    session.events.push(
      { seq: session.events.at(-1).seq + 1, time: engine.clock++, type: 'assistant/message', data: { turn: 1, step: 1, message: { id: 'a-tail', content: [{ type: 'text', text: 'Saved final answer' }] } } },
      { seq: session.events.at(-1).seq + 2, time: engine.clock++, type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } },
    );
    engine.setStatus('restarting');
    engine.setStatus('ready');
    const reconciled = await stream.until(value => value.kind === 'snapshot'
      && value.projection.turnItems.some(item => item.type === 'assistant_message' && item.text === 'Saved final answer'));
    assert.equal(reconciled.projection.turnItems.filter(item => item.type === 'assistant_message' && item.text === 'Saved final answer').length, 1);
    assert.equal(engine.requests.filter(item => item.method === 'session/prompt').length, 0);
  } finally { host.stop(); client.close(); }
});

test('grouped Home includes cold chats without completed turns, as Recent chats does', async () => {
  const engine = new FakeEngine();
  for (const id of ['first', 'second', 'third']) engine.seed(id, id, []);
  const { host } = connect(engine);
  await host.start();
  assert.equal(host.home.entries().length, 0);
  assert.deepEqual(host.home.projectEntries().map(entry => entry.id).sort(), ['first', 'second', 'third']);
  assert.ok(host.home.projectEntries().every(entry => entry.state === 'ended' && !entry.request));
});

test('project stats backfill old chats and preserve measured peaks and cumulative provider costs', async () => {
  const engine = new FakeEngine();
  const id = 'project-stats';
  const user = (messageId) => ['user/message', { id: messageId, source: { kind: 'user' }, content: [{ type: 'text', text: messageId }] }];
  const context = (inputTokens) => ['plugin:hoh/context-usage', {
    usage: { inputTokens, cacheCreationInputTokens: 10, cacheReadInputTokens: 30, outputTokens: 10 },
  }];
  const cost = (launchId, sourceId, totalCostUsd) => ['plugin:hoh-external-harness/telemetry', {
    harness: 'claude',
    record: {
      provenance: { launchId, nativeSessionId: 'native-chat', sourceId },
      payload: { kind: 'result-usage', totalCostUsd },
    },
  }];
  engine.seed(id, 'Usage history', [
    user('first'), context(680), context(200), cost('launch-1', 'r1', 1.25),
    user('second'), context(320), cost('launch-1', 'r2', 2.5), cost('launch-1', 'r1', 1.25),
    cost('launch-2', 'r3', 0.5), ['turn/end', { reason: { kind: 'completed' } }],
  ]);
  const session = engine.store.get(id);
  engine.clock += 2 * 24 * 60 * 60 * 1000;
  const items = new Map([[mod.host.STORAGE_KEY, JSON.stringify({
    version: 2, homeObservedAt: { [id]: session.updatedAt },
  })]]);
  const storage = { getItem: key => items.get(key) ?? null, setItem: (key, value) => items.set(key, value) };
  const statsOf = (host) => host.home.projectEntries().find(entry => entry.id === id)?.projectStats;
  const first = connect(engine, { storage, now: () => engine.clock });
  try {
    await first.host.start();
    for (let attempt = 0; !statsOf(first.host) && attempt < 20; attempt++) await tick(5);
    assert.deepEqual(statsOf(first.host), { prompts: 2, peakContextTokens: 730, reportedCostUsd: 3 });
    for (const [type, data] of [user('third'), context(800), cost('launch-2', 'r4', 0.75)]) engine.emitEvent(id, type, data);
    first.host.flush();
    assert.deepEqual(statsOf(first.host), { prompts: 3, peakContextTokens: 850, reportedCostUsd: 3.25 });
  } finally {
    first.host.stop(); first.client.close();
  }
  const second = connect(new FakeEngine({ store: engine.store }), { storage, now: () => engine.clock });
  try {
    assert.deepEqual(statsOf(second.host), { prompts: 3, peakContextTokens: 850, reportedCostUsd: 3.25 });
  } finally {
    second.host.stop(); second.client.close();
  }
});

test('project counts include every unarchived chat, including one with no turns after host restart', async () => {
  const store = new Map();
  const engine = new FakeEngine({ store });
  for (const id of ['one', 'two', 'three', 'empty']) engine.seed(id, id, []);
  const first = connect(engine); await first.host.start();
  assert.equal(first.host.home.projectCounts()['hoh-project'], 4);
  const restarted = connect(new FakeEngine({ store })); await restarted.host.start();
  assert.equal(restarted.host.home.projectCounts()['hoh-project'], 4);
  assert.equal(restarted.host.home.entries().length, 0, 'no invented turn or status for an empty chat');
});


test('early reasoning is assigned to the matching run as soon as its user message arrives', () => {
  const t = new mod.threads.ThreadModel({ id: 'early', createdAt: 1000, model: 'opus', mode: 'confirm' });
  t.applyStreamFrame({ type: 'start', attemptId: 'r', turn: 1, step: 1 }, 1100);
  t.applyStreamFrame({ type: 'chunk', attemptId: 'r', index: 0, chunk: { type: 'reasoning-delta', text: '' } }, 1101);
  t.applyEvent({ seq: 1, type: 'turn/start', time: 1102, data: { turn: 1 } });
  t.applyEvent({ seq: 2, type: 'user/message', time: 1103, data: { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'hello' }] } });
  const projection = t.projection();
  assert.equal(projection.turnItems.find(item => item.type === 'reasoning').runId, projection.runs[0].id);
  t.applyEvent({ seq: 3, type: 'turn/end', time: 1200, data: { reason: { kind: 'completed' } } });
  t.applyStreamFrame({ type: 'start', attemptId: 'r2', turn: 2, step: 1 }, 1300);
  t.applyStreamFrame({ type: 'chunk', attemptId: 'r2', index: 0, chunk: { type: 'reasoning-delta', text: '' } }, 1301);
  t.applyEvent({ seq: 4, type: 'turn/start', time: 1302, data: { turn: 2 } });
  t.applyEvent({ seq: 5, type: 'user/message', time: 1303, data: { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'next' }] } });
  const next = t.projection();
  assert.equal(next.turnItems.find(item => item.id === 'item-live-r2-reasoning').runId, next.runs[1].id, 'early frame must not remain on the previous run');
});

test('a final interrupted answer replaces the live answer even when turn/end arrives first', () => {
  const t = new mod.threads.ThreadModel({ id: 'stopped', createdAt: 1000, model: 'opus', mode: 'confirm' });
  t.sendLocal('u1', 'go', 1001);
  t.applyStreamFrame({ type: 'start', attemptId: 'text', turn: 1, step: 1 }, 1002);
  t.applyStreamFrame({ type: 'chunk', attemptId: 'text', index: 0, chunk: { type: 'text-delta', text: '1...136' } }, 1003);
  t.applyEvent({ seq: 1, type: 'turn/end', time: 1004, data: { reason: { kind: 'aborted', reason: { kind: 'user' } } } });
  t.applyEvent({ seq: 2, type: 'assistant/message', time: 1005, data: { turn: 1, step: 1, message: { id: 'final', content: [{ type: 'text', text: '1...137' }] } } });
  assert.deepEqual(t.projection().turnItems.filter(item => item.type === 'assistant_message').map(item => item.text), ['1...137']);
});

test('folder trust session requests wait for resume before accessing a cached session', async () => {
  const engine = new FakeEngine(); engine.seed('saved', 'saved', []);
  const original = engine.request.bind(engine); let release; const gate = new Promise(resolve => { release = resolve; });
  engine.request = async (method, params) => { if (method === 'session/resume') await gate; return original(method, params); };
  const { host } = connect(engine); await host.start();
  const request = host.trustRequest('session/working-directory/get', { sessionId: 'saved' });
  const access = host.trustRequest('hoh/executor/access/get', { sessionId: 'saved', executor: 'claude', trace: 'trust-request' });
  await tick(5);
  assert.equal(engine.requests.some(r => r.method === 'session/working-directory/get' && r.params.sessionId === 'saved'), false);
  assert.equal(engine.requests.some(r => r.method === 'hoh/executor/access/get' && r.params.trace === 'trust-request'), false);
  release(); await Promise.all([request, access]);
  const methods = engine.requests.filter(r => r.params?.sessionId === 'saved').map(r => r.method);
  assert(methods.indexOf('session/resume') < methods.indexOf('session/working-directory/get'));
  assert(engine.requests.findIndex(r => r.method === 'session/resume' && r.params.sessionId === 'saved') < engine.requests.findIndex(r => r.params?.trace === 'trust-request'));
});

test('a live session joins its project as soon as the engine reports its folder', async () => {
  const engine = new FakeEngine(); const { host, client } = connect(engine); await host.start();
  await client.call('projects.mutate', { type: 'project.create', commandId: 'p', projectId: 'p-live', workspaceRoot: '/home/person/Projects', title: 'Projects' });
  engine.seed('new-live', 'new-live', []);
  engine.emitEvent('new-live', 'working-directory/change', { cwd: '/home/person/Projects' });
  host.flush();
  assert.equal(host.home.projectCounts()['p-live'], 1);
});

test('a failed session resume never falls through to a folder lookup that could create the session', async () => {
  const engine = new FakeEngine(); engine.seed('resume-fails', 'saved', []);
  const original = engine.request.bind(engine); let blocked = true;
  engine.request = async (method, params) => { if (blocked && method === 'session/resume' && params.sessionId === 'resume-fails') throw new Error('resume refused'); return original(method, params); };
  const { host } = connect(engine); await host.start();
  await assert.rejects(host.trustRequest('session/working-directory/get', { sessionId: 'resume-fails' }));
  assert.equal(engine.requests.some(r => r.method === 'session/working-directory/get' && r.params.sessionId === 'resume-fails'), false);
  blocked = false; await host.trustRequest('session/working-directory/get', { sessionId: 'resume-fails' });
  const methods = engine.requests.filter(r => r.params?.sessionId === 'resume-fails').map(r => r.method);
  assert(methods.indexOf('session/resume') < methods.indexOf('session/working-directory/get'));
});

test('an SDK session already open or opening remains usable after restart', async () => {
  const engine = new FakeEngine(); engine.seed('open-session', 'saved', []);
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/resume' && params.sessionId === 'open-session') throw new Error('SDK session is already open or opening: open-session');
    return original(method, params);
  };
  const { host } = connect(engine); await host.start();
  const folder = await host.trustRequest('session/working-directory/get', { sessionId: 'open-session' });
  assert.equal(folder.cwd, '/home/person/Documents/HoH');
});

test('user stop time survives a later final event and a history replay', () => {
  const make = () => new mod.threads.ThreadModel({ id: 'c11-stop', createdAt: 1000, model: 'opus', mode: 'confirm' });
  const events = [
    { seq: 1, type: 'turn/start', time: 1100, data: { turn: 1 } },
    { seq: 2, type: 'user/message', time: 1200, data: { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'count' }] } },
    { seq: 3, type: 'assistant/message', time: 5900, data: { turn: 1, step: 1, message: { id: 'a', content: [{ type: 'text', text: 'answer' }] } } },
    { seq: 4, type: 'turn/end', time: 6000, data: { reason: { kind: 'aborted', reason: { kind: 'user' } } } },
  ];
  const t=make(); t.sendLocal('local','count',1000); t.applyEvent(events[0]); t.markStopTime(5000); t.interrupt(5000); t.applyEvent(events[2]); t.applyEvent(events[3]);
  assert.equal(Date.parse(t.projection().runs[0].completedAt),5000);
  const replay=make(); replay.restoreStopTimes({ '1': 5000 }); for(const event of events) replay.applyEvent(event);
  assert.equal(Date.parse(replay.projection().runs[0].completedAt),5000);
});

test('Codex command approval shows the command once and restores the work item after approval', () => {
  const t = new mod.threads.ThreadModel({ id:'codex-approval',createdAt:1000,model:'gpt-6.2-sol',mode:'confirm',executor:'codex' });
  t.sendLocal('u','go',1001);
  t.applyEvent({seq:1,type:'tool/call',time:1002,data:{turn:1,callId:'cmd',name:'bash',arguments:{command:'echo hi'}}});
  t.applyEvent({seq:2,type:'approval/asked',time:1003,data:{id:'ask',callId:'cmd',toolName:'bash'}});
  t.approvalPending({approvalId:'ask',humanText:'Run an action that cannot be checked in advance'},1004);
  const pending=t.projection();
  assert.equal(pending.turnItems.find(item=>item.type==='approval_request').prompt,'echo hi');
  assert.equal(pending.turnItems.filter(item=>item.type==='command_execution').length,0);
  t.approvalResolved({approvalId:'ask',outcome:'allowed-once'},1005);
  assert.equal(t.projection().turnItems.filter(item=>item.type==='command_execution').length,1);
});

test('paging through nested work keeps global positions, open streams, and pending approvals', () => {
  const thread = new mod.threads.ThreadModel({ id: 'paged', createdAt: 1000, model: 'codex', mode: 'confirm', executor: 'codex' });
  let seq = 0;
  const event = (type, data) => thread.applyEvent({ seq: ++seq, time: 1000 + seq, type, data });
  const call = (callId, name, parentCallId) => event('tool/call', { turn: 1, callId, name, parentCallId, arguments: { command: callId } });
  // A transient card dismissed between turns leaves a hole in the ordinals.
  thread.approvalPending({ approvalId: 'old' }, 1000);
  thread.approvalResolved({ approvalId: 'old', outcome: 'rejected' }, 1001);
  thread.sendLocal('u', 'Investigate', 1002);
  call('run-command', 'Bash');
  event('approval/asked', { id: 'ask', callId: 'run-command', toolName: 'Bash' });
  thread.approvalPending({ approvalId: 'ask' }, 1003);
  thread.applyStreamFrame({ attemptId: 'stream', type: 'start', turn: 1, step: 1 }, 1004);
  thread.applyStreamFrame({ attemptId: 'stream', type: 'chunk', index: 0, chunk: { type: 'text-delta', text: 'Working' } }, 1005);
  call('read', 'Read');
  call('agent', 'Agent');
  call('child', 'Bash', 'agent');
  call('last', 'Grep');

  const full = thread.projection();
  const recent = thread.timelineSnapshot(2);
  const boundary = Number(recent.historyCursor);
  const keep = item => item.ordinal >= boundary || item.streaming === true || item.requestId === 'ask';
  assert.deepEqual(recent.projection.turnItems, full.turnItems.filter(keep));
  assert.deepEqual(recent.projection.visibleTurnItems, full.visibleTurnItems.filter(row => keep(row.item)));
  assert.deepEqual(recent.projection.runtimeRequests, full.runtimeRequests);
  assert.deepEqual(recent.projection.visibleTurnItems.map(row => row.item.type), ['approval_request', 'assistant_message', 'dynamic_tool', 'file_search']);
  const child = recent.projection.turnItems.find(item => item.parentItemId !== null);
  assert.equal(child.input, 'child');
  assert.match(recent.projection.visibleTurnItems.at(-2).item.output, /Command: child/);
  const beforeChild = thread.earlierTimeline(child.ordinal, 2);
  const end = full.visibleTurnItems.findIndex(row => row.item.ordinal > child.ordinal);
  assert.deepEqual(beforeChild.items, full.visibleTurnItems.slice(end - 4, end));
  assert.equal(recent.latestLocalTurnOrdinal, full.turnItems.at(-1).ordinal);

  thread.approvalResolved({ approvalId: 'ask', outcome: 'allowed-once' }, 1010);
  thread.applyStreamFrame({ attemptId: 'stream', type: 'end' }, 1010);
  const refreshed = thread.timelineSnapshot(2, boundary).projection;
  assert.deepEqual(refreshed.visibleTurnItems, thread.projection().visibleTurnItems.filter(row => row.item.ordinal >= boundary));
});

test('nested agent transcripts match live observation when the journal is replayed in a burst', () => {
  const make = () => new mod.threads.ThreadModel({ id: 'nested', createdAt: 1000, model: 'claude', mode: 'confirm' });
  const live = make();
  const replay = make();
  const children = [
    { callId: 'outer', name: 'Agent' },
    { callId: 'inner', name: 'Agent', parentCallId: 'outer' },
    { callId: 'inspect', name: 'Bash', parentCallId: 'inner', arguments: { command: 'Inspect the nested project' } },
    { callId: 'sibling', name: 'Read', parentCallId: 'outer' },
  ];
  for (const [seq, child] of children.entries()) {
    const event = { seq, time: 1001 + seq, type: 'tool/call', data: { turn: 1, ...child } };
    live.applyEvent(event);
    live.projection();
    replay.applyEvent(event);
    if (seq === 2) {
      // The next sibling changes the outer Task, so check both sides of that update.
      assert.deepEqual(replay.projection().turnItems, live.projection().turnItems);
    }
  }
  const expected = live.projection().turnItems;
  assert.match(expected[0].output, /Inspect the nested project/);
  assert.deepEqual(replay.projection().turnItems, expected);
});

test('Stop timestamp remains fixed across delayed engine end and a new host', async () => {
  const engine = new FakeEngine(); const id = 'stop-click-time';
  engine.seed(id, 'Stop time', []);
  const values = new Map();
  const storage = { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) };
  const first = connect(engine, { storage, now: () => engine.clock });
  const stream = await first.client.stream('orchestration.subscribeThread', { threadId: id });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitEvent(id, 'turn/start', { turn: 1 });
  engine.emitEvent(id, 'user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Count' }] });
  engine.clock += 4300;
  const stopAt = engine.clock;
  await first.client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop-click', threadId: id });
  engine.clock += 800;
  engine.emitEvent(id, 'assistant/message', { turn: 1, step: 1, message: { id: 'a', role: 'assistant', content: [{ type: 'text', text: 'partial' }] } });
  engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
  const live = await first.client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal(Date.parse(live.runs[0].completedAt), stopAt);
  first.host.stop();
  const second = connect(new FakeEngine({ store: engine.store }), { storage, now: () => engine.clock });
  const restored = await second.client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal(restored.runs[0].completedAt, live.runs[0].completedAt);
  assert.equal(restored.runs[0].startedAt, live.runs[0].startedAt);
  second.host.stop();
});

test('Codex approval obtains its actual command even when the native request arrives first', () => {
  const t = new mod.threads.ThreadModel({ id:'codex-reordered', createdAt:1000, model:'gpt-6.2-sol', mode:'confirm', executor:'codex' });
  t.sendLocal('u', 'go', 1001);
  t.applyEvent({ seq:1, type:'tool/call', time:1002, data:{turn:1,callId:'cmd',name:'bash',arguments:JSON.stringify({command:"/usr/bin/zsh -c 'echo hi > file'"})} });
  t.approvalPending({approvalId:'ask',humanText:'generic'},1003);
  t.applyEvent({seq:2,type:'approval/asked',time:1004,data:{id:'ask',callId:'cmd',toolName:'bash'}});
  const pending=t.projection();
  assert.equal(pending.turnItems.find(item=>item.type==='approval_request').prompt,"/usr/bin/zsh -c 'echo hi > file'");
  assert.equal(pending.turnItems.filter(item=>item.type==='command_execution').length,0);
});

test('a reasoning frame for the next turn never belongs to the previous completed run', () => {
  const t = new mod.threads.ThreadModel({ id:'early-next', createdAt:1000, model:'opus', mode:'confirm' });
  t.sendLocal('old','old message',1001);
  t.applyEvent({seq:1,type:'turn/end',time:2000,data:{turn:1,reason:{kind:'completed'}}});
  t.applyStreamFrame({type:'start',attemptId:'early',turn:2,step:1},3000);
  t.applyStreamFrame({type:'chunk',attemptId:'early',index:0,chunk:{type:'reasoning-delta',text:''}},3001);
  assert.equal(t.projection().turnItems.find(item=>item.type==='reasoning').runId,null);
  t.sendLocal('new','new message',3002);
  assert.equal(t.projection().turnItems.find(item=>item.type==='reasoning').runId,t.projection().runs[1].id);
});

test('late tool result cannot move a stopped run timeline beyond the Stop click', () => {
  const t = new mod.threads.ThreadModel({id:'late-stop-tool',createdAt:1000,model:'opus',mode:'confirm'});
  t.sendLocal('u','run',1100);
  t.applyEvent({seq:1,type:'tool/call',time:1200,data:{turn:1,callId:'c',name:'bash',arguments:{command:'sleep 1'}}});
  t.markStopTime(5000); t.interrupt(5000);
  t.applyEvent({seq:2,type:'tool/result',time:5800,data:{turn:1,message:{toolCallId:'c',content:[{type:'text',text:'stopped'}]}}});
  const item=t.projection().turnItems.find(item=>item.type==='command_execution');
  assert.equal(Date.parse(item.updatedAt),5000);
  assert.equal(Date.parse(item.completedAt),5000);
  const replay = new mod.threads.ThreadModel({id:'late-stop-tool',createdAt:1000,model:'opus',mode:'confirm'});
  replay.restoreStopTimes({'1':5000});
  replay.applyEvent({seq:1,type:'user/message',time:1100,data:{id:'u',source:{kind:'user'},content:[{type:'text',text:'run'}]}});
  replay.applyEvent({seq:2,type:'tool/call',time:1200,data:{turn:1,callId:'c',name:'bash',arguments:{command:'sleep 1'}}});
  replay.applyEvent({seq:3,type:'tool/result',time:5800,data:{turn:1,message:{toolCallId:'c',content:[{type:'text',text:'stopped'}]}}});
  replay.applyEvent({seq:4,type:'turn/end',time:5801,data:{turn:1,reason:{kind:'aborted',reason:{kind:'user'}}}});
  const replayed = replay.projection().turnItems.find(item=>item.type==='command_execution');
  assert.equal(replayed.updatedAt,item.updatedAt);
  assert.equal(replayed.completedAt,item.completedAt);
});

test('a live engine turn counter that differs from the UI run ordinal keeps its active run', () => {
  const t = new mod.threads.ThreadModel({id:'engine-turn-counter',createdAt:1000,model:'opus',mode:'confirm'});
  t.sendLocal('u','go',1001);
  t.applyStreamFrame({type:'start',attemptId:'stream',turn:9,step:1},1002);
  t.applyStreamFrame({type:'chunk',attemptId:'stream',index:0,chunk:{type:'text-delta',text:'partial'}},1003);
  assert.equal(t.projection().turnItems.find(item=>item.type==='assistant_message').runId,t.projection().runs[0].id);
});

for (const failure of ['duplicate sequence', 'wrong next cursor']) {
  test(`an invalid history page with a ${failure} leaves the cursor and timeline unchanged`, async () => {
    const id = 'invalid-page';
    const engine = new FakeEngine();
    const message = (id, text) => ({
      id, source: { kind: 'user' }, content: [{ type: 'text', text }],
    });
    const session = engine.seed(id, 'Stable history', [
      ['user/message', message('stable', 'Saved prefix')],
    ]);
    while (session.events.length < 1000) engine.persist(id, 'padding', {});
    const valid = engine.persist(id, 'user/message', message('valid', 'Accepted suffix'));
    const original = engine.request.bind(engine);
    const cursors = [];
    let invalid = true;
    engine.request = async (method, params) => {
      if (method !== 'session/events' || params.sessionId !== id) return original(method, params);
      cursors.push(params.afterSeq);
      if (invalid && params.afterSeq !== undefined) {
        invalid = false;
        const phantom = { ...valid, data: message('phantom', 'Must not appear') };
        return failure === 'duplicate sequence'
          ? { events: [phantom, phantom], nextSeq: phantom.seq }
          : { events: [phantom], nextSeq: phantom.seq + 1 };
      }
      return original(method, params);
    };
    const { host, client } = connectColdHistory(engine, id, { loadRetries: 0 });
    try {
      await assert.rejects(client.call('orchestration.getThreadProjection', { threadId: id }));
      assert.deepEqual(cursors, [undefined, 999]);

      const current = await client.call('orchestration.getThreadProjection', { threadId: id });
      assert.deepEqual(cursors, [undefined, 999, 999]);
      assert.deepEqual(current.messages.map(message => message.text), ['Saved prefix', 'Accepted suffix']);
    } finally {
      host.stop();
      client.close();
    }
  });
}

for (const completedFirst of [true, false]) {
  const order = completedFirst ? 'completed first' : 'stopped first';
  test(`restart keeps completed, stopped and interrupted chats distinct (${order})`, async (t) => {
    const engine = new FakeEngine();
    const events = (id, end) => [
      ['user/message', { id: `user-${id}`, source: { kind: 'user' }, content: [{ type: 'text', text: id }] }],
      ['turn/start', { turn: 1 }],
      ...end,
    ];
    const completed = ['recovery-completed', 'Completed', events('completed', [
      ['assistant/message', { turn: 1, message: { id: 'answer', content: [{ type: 'text', text: 'saved answer' }] } }],
      ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ])];
    const stopped = ['recovery-stopped', 'Stopped', events('stopped', [
      ['turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } }],
    ])];
    for (const seed of completedFirst ? [completed, stopped] : [stopped, completed]) engine.seed(...seed);
    engine.seed('recovery-interrupted', 'Interrupted', events('interrupted', [
      ['turn/end', { turn: 1, reason: { kind: 'interrupted' } }],
    ]));
    const { host, client } = connect(engine);
    t.after(() => { host.stop(); client.close(); });
    const check = async (id, predicate) => {
      const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
      const { projection } = await stream.until(value => value.kind === 'snapshot' && value.projection.runs.length > 0);
      assert.equal(projection.runs.length, 1);
      predicate(projection);
    };
    await check('recovery-completed', projection => {
      assert.equal(projection.runs[0].status, 'completed');
      assert.deepEqual(projection.turnItems.filter(item => item.type === 'assistant_message').map(item => item.text), ['saved answer']);
    });
    await check('recovery-stopped', projection => {
      assert(projection.turnItems.some(item => item.type === 'run_interrupt_result'));
    });
    await check('recovery-interrupted', projection => {
      assert.equal(projection.runs[0].status, 'interrupted');
      assert(!projection.turnItems.some(item => item.type === 'run_interrupt_result'));
    });
    assert.equal(engine.requests.filter(call => call.method === 'session/prompt').length, 0);
  });
}

for (const outcome of ['accepted', 'refused']) {
  test(`a sibling completes while another chat's Stop is ${outcome}`, async (t) => {
    const engine = new FakeEngine();
    const stopped = 'stop-in-progress';
    const sibling = 'stop-independent-sibling';
    for (const id of [stopped, sibling]) engine.seed(id, id, []);
    const request = engine.request.bind(engine);
    const cancelEntered = Promise.withResolvers();
    const cancelResult = Promise.withResolvers();
    engine.request = async (method, params) => {
      if (method === 'session/cancel' && params.sessionId === stopped) {
        cancelEntered.resolve();
        await cancelResult.promise;
        if (outcome === 'refused') throw new Error('test cancel refused');
      }
      return request(method, params);
    };
    const { client, host } = connect(engine, { throttleMs: 600000 });
    t.after(() => { host.stop(); client.close(); });
    for (const id of [stopped, sibling]) {
      const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
      await stream.until(value => value.kind === 'snapshot');
      engine.emitEvent(id, 'user/message', { id: `user-${id}`, source: { kind: 'user' }, content: [{ type: 'text', text: id }] });
      engine.emitEvent(id, 'turn/start', { turn: 1 });
    }
    const stop = client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'held-stop', threadId: stopped });
    const stopResult = outcome === 'refused' ? assert.rejects(stop, /test cancel refused/) : stop;
    await cancelEntered.promise;
    engine.emitEvent(sibling, 'assistant/message', { turn: 1, message: { id: 'sibling-answer', content: [{ type: 'text', text: 'independent completion' }] } });
    engine.emitEvent(sibling, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    host.flush();
    const siblingEntry = () => host.home.entries().find(entry => entry.id === sibling);
    assert.deepEqual([siblingEntry().state, siblingEntry().canComplete], ['waiting', true]);
    cancelResult.resolve();
    await stopResult;
    host.flush();
    assert.deepEqual([siblingEntry().state, siblingEntry().canComplete], ['waiting', true]);
    assert(!host.thread(sibling).projection().turnItems.some(item => item.type === 'run_interrupt_result'));
    if (outcome === 'refused') assert.equal(host.home.entries().find(entry => entry.id === stopped).state, 'working');
  });
}

for (const state of ['running', 'terminal-only']) {
  test(`repeated reconnects settle only the matching interrupted run (${state})`, async (t) => {
    const engine = new FakeEngine();
    const completed = 'reconnect-completed';
    const interrupted = 'reconnect-interrupted';
    for (const id of [completed, interrupted]) engine.seed(id, id, []);
    const { host, client } = connect(engine, { throttleMs: 600000 });
    t.after(() => { host.stop(); client.close(); });
    for (const id of [completed, interrupted]) {
      const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
      await stream.until(value => value.kind === 'snapshot');
      engine.emitEvent(id, 'user/message', { id: 'same-local-id', source: { kind: 'user' }, content: [{ type: 'text', text: id }] });
      engine.emitEvent(id, 'turn/start', { turn: 1 });
    }
    const entry = id => host.home.entries().find(row => row.id === id);
    engine.setStatus('restarting');
    host.flush();
    assert.equal(entry(completed).interrupted, true);
    assert.equal(entry(interrupted).interrupted, true);

    engine.setStatus('ready');
    if (state === 'running') engine.emitStatus(completed, 'running');
    const final = engine.emitEvent(completed, 'assistant/message', { turn: 1, message: { id: 'final', content: [{ type: 'text', text: 'durable result' }] } });
    const end = engine.emitEvent(completed, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    engine.setStatus('restarting');
    engine.setStatus('ready');
    engine.notify('session.event', { sessionId: completed, event: final });
    engine.notify('session.event', { sessionId: completed, event: end });
    host.flush();

    assert.deepEqual([entry(completed).state, entry(completed).interrupted, entry(completed).canComplete], ['waiting', undefined, true]);
    assert.equal(entry(interrupted).interrupted, true);
    const projection = host.thread(completed).projection();
    assert.equal(projection.runs.length, 1);
    assert.deepEqual(projection.turnItems.filter(item => item.type === 'assistant_message').map(item => item.text), ['durable result']);
    assert(!projection.turnItems.some(item => item.type === 'system_notice' && item.message === 'Interrupted'));
  });
}

for (const queuedOperation of ['mode change', 'prompt']) {
  test(`a queued ${queuedOperation} rechecks access after engine loss during an earlier mode write`, { timeout: 5000 }, async t => {
    const threadId = 'serialized-permission-loss';
    const engine = new FakeEngine();
    engine.seed(threadId, 'Permissions', []);
    const { client, host } = connect(engine);
    t.after(() => { host.stop(); client.close(); });
    const config = await client.stream('subscribeServerConfig', {});
    await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4);
    const entered = Promise.withResolvers();
    const held = Promise.withResolvers();
    const request = engine.request.bind(engine);
    let unavailable = false;
    engine.request = async (method, params) => {
      if (method === 'hoh/executor/access/set' && params.mode === 'full') {
        const accepted = await request(method, params);
        entered.resolve();
        await held.promise;
        return accepted;
      }
      if (unavailable && method === 'hoh/executor/access/get' && !params.sessionId) throw new Error('test access unavailable');
      return request(method, params);
    };
    const mode = (commandId, runtimeMode) => client.call('orchestration.dispatchCommand', {
      type: 'thread.runtime-mode.set', commandId, threadId, runtimeMode,
    });
    const prompt = commandId => client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId, threadId, messageId: commandId,
      text: 'send with current permissions', attachments: [], createdBy: 'user', creationSource: 'web',
      dispatchMode: { type: 'start_immediately' },
    });

    const first = assert.rejects(mode('old-full-mode', 'full-access'), /unavailable/i);
    await entered.promise;
    const queued = assert.rejects(
      queuedOperation === 'mode change' ? mode('queued-confirm-mode', 'approval-required') : prompt('queued-prompt'),
      /unavailable/i,
    );
    await tick(1);
    const wire = () => engine.requests.filter(call => ['hoh/executor/access/set', 'session/prompt'].includes(call.method))
      .map(call => call.method === 'session/prompt' ? 'prompt' : call.params.mode);
    assert.deepEqual(wire(), ['full']);

    unavailable = true;
    const lost = config.values.length;
    engine.setStatus('unavailable');
    await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 0, lost);
    held.resolve();
    await Promise.all([first, queued]);
    assert.deepEqual(wire(), ['full']);

    unavailable = false;
    const ready = config.values.length;
    engine.setStatus('ready');
    await config.until(value => value.type === 'snapshot' && value.config.providers[0].supportedRuntimeModes.length === 4, ready);
    await mode('new-confirm-mode', 'approval-required');
    await prompt('new-prompt');
    assert.deepEqual(wire(), ['full', 'confirm', 'prompt']);
  });
}

for (const heldRequest of ['approval', 'question']) {
  test(`an in-flight ${heldRequest} reply leaves another conversation's request independently actionable`, { timeout: 5000 }, async t => {
    const engine = new FakeEngine();
    const approvals = 'approval-lane';
    const questions = 'question-lane';
    for (const id of [approvals, questions]) engine.seed(id, id, []);
    const { client, host } = connect(engine, { throttleMs: 600000 });
    t.after(() => { host.stop(); client.close(); });
    const approvalStream = await client.stream('orchestration.subscribeThread', { threadId: approvals });
    const questionStream = await client.stream('orchestration.subscribeThread', { threadId: questions });
    await Promise.all([approvalStream, questionStream].map(stream => stream.until(value => value.kind === 'snapshot')));
    engine.askApproval(approvals, 'approval-1', 'Allow this action?');
    engine.askQuestion({ sessionId: questions, requestId: 'question-1', questions: [{ id: 'value', question: 'Choose a value' }] });
    host.flush();
    const pending = (id, requestId) => host.thread(id).projection().runtimeRequests.find(request => request.id === requestId)?.status;
    assert.equal(pending(approvals, 'approval-1'), 'pending');
    assert.equal(pending(questions, 'question-1'), 'pending');

    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const method = heldRequest === 'approval' ? 'decideApproval' : 'answerQuestion';
    const original = engine[method].bind(engine);
    engine[method] = async (...args) => {
      entered.resolve();
      await release.promise;
      return original(...args);
    };
    const respond = (threadId, requestId, response) => client.call('orchestration.dispatchCommand', {
      type: 'runtime-request.respond', commandId: `respond-${requestId}`, threadId, requestId, ...response,
    });
    const approve = () => respond(approvals, 'approval-1', { decision: 'decline' });
    const answer = () => respond(questions, 'question-1', { answers: { value: 'blue' } });
    const held = heldRequest === 'approval' ? approve() : answer();
    await entered.promise;
    if (heldRequest === 'approval') {
      await answer();
      assert.equal(pending(approvals, 'approval-1'), 'pending');
      assert.equal(pending(questions, 'question-1'), 'resolved');
      assert.equal(engine.decisions.length, 0);
    } else {
      await approve();
      assert.equal(pending(questions, 'question-1'), 'pending');
      assert.equal(pending(approvals, 'approval-1'), 'resolved');
      assert.equal(engine.answers.length, 0);
    }
    release.resolve();
    await held;
    assert.deepEqual(engine.decisions, [{ approvalId: 'approval-1', outcome: 'rejected' }]);
    assert.deepEqual(engine.answers, [{ requestId: 'question-1', answer: { answers: [{ id: 'value', selected: [], custom: 'blue' }] } }]);
    assert.equal(pending(approvals, 'approval-1'), 'resolved');
    assert.equal(pending(questions, 'question-1'), 'resolved');
  });
}

for (const heldPage of ['first', 'continuation']) {
  test(`deleting a cold chat discards its held ${heldPage} history page without changing a sibling`, { timeout: 5000 }, async t => {
    const removed = 'held-history-chat';
    const kept = 'independent-history-chat';
    const engine = new FakeEngine();
    const begin = text => [
      ['user/message', { id: 'local-u1', source: { kind: 'user' }, content: [{ type: 'text', text }] }],
      ['turn/start', { turn: 1 }],
    ];
    engine.seed(removed, 'Removed', begin('deleted journal'));
    engine.seed(kept, 'Kept', begin('kept journal'));
    if (heldPage === 'continuation') {
      while (engine.store.get(removed).events.length < 1000) engine.persist(removed, 'padding', {});
    }
    engine.persist(removed, 'assistant/message', { turn: 1, message: { id: 'removed-a1', content: [{ type: 'text', text: 'deleted result' }] } });
    engine.persist(removed, 'turn/end', { turn: 1, reason: { kind: 'completed' } });

    const entered = Promise.withResolvers();
    const release = Promise.withResolvers();
    const request = engine.request.bind(engine);
    engine.request = async (method, params) => {
      const result = await request(method, params);
      const requiredCursor = heldPage === 'first' ? undefined : 999;
      if (method === 'session/events' && params.sessionId === removed && params.afterSeq === requiredCursor) {
        entered.resolve();
        await release.promise;
      }
      return result;
    };
    const saved = new Map();
    const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
    const { client, host } = connect(engine, { storage, throttleMs: 600000 });
    t.after(() => { release.resolve(); host.stop(); client.close(); });
    const shell = await client.stream('orchestration.subscribeShell', {});
    await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
    await entered.promise;
    // Join the background Home replay after the released page reaches it.
    const homeReplay = host.peekInFlight;
    assert(homeReplay instanceof Promise);

    await client.call('orchestration.dispatchCommand', { type: 'thread.delete', commandId: 'remove-held-history', threadId: removed });
    const deletion = await shell.until(value => value.kind === 'thread.removed' && value.threadId === removed);
    engine.emitEvent(kept, 'assistant/message', { turn: 1, message: { id: 'kept-a1', content: [{ type: 'text', text: 'kept result' }] } });
    engine.emitEvent(kept, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    const sibling = await client.stream('orchestration.subscribeThread', { threadId: kept });
    await sibling.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'completed');
    release.resolve();
    await homeReplay;
    host.flush();
    const survivingProjection = await client.call('orchestration.getThreadProjection', { threadId: kept });

    assert.equal(host.thread(removed), undefined);
    assert.deepEqual(host.home.entries().map(row => row.id), [kept]);
    assert(!shell.values.some(value => value.sequence > deletion.sequence && value.kind === 'thread.updated' && value.thread.id === removed));
    assert.deepEqual(survivingProjection.turnItems.filter(item => item.type === 'assistant_message').map(item => item.text), ['kept result']);
  });
}

for (const length of [8192, 8193]) {
  test(`dynamic work keeps exact retained output at the ${length}-unit wire boundary and stable shell counts`, { timeout: 5000 }, async t => {
    const id = 'dynamic-output-boundary';
    const engine = new FakeEngine();
    const prefix = '🌿'.repeat(4095);
    const output = prefix + 'x'.repeat(length - prefix.length);
    engine.seed(id, 'Dynamic output', [
      ['turn/start', { turn: 1 }],
      ['user/message', { id: 'prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Run the audit' }] }],
      ['tool/call', { turn: 1, callId: 'native-dynamic', name: 'custom_audit', arguments: { target: 'fixture' } }],
      ['tool/result', { turn: 1, message: { toolCallId: 'native-dynamic', isError: true, content: [{ type: 'text', text: output }] } }],
      ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ]);
    const { host, client } = connect(engine, { throttleMs: 600000 });
    t.after(() => { host.stop(); client.close(); });
    const shell = await client.stream('orchestration.subscribeShell', {});
    const thread = await client.stream('orchestration.subscribeThread', { threadId: id, acceptBoundedSnapshot: true });
    const { projection } = await thread.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'completed');
    const row = projection.visibleTurnItems.find(entry => entry.item.type === 'dynamic_tool');
    assert.deepEqual([row.item.toolName, row.item.status, row.item.input], ['custom_audit', 'failed', { target: 'fixture' }]);
    assert.deepEqual([row.item.outputOmitted, row.item.output], length === 8192 ? [undefined, output] : [true, undefined]);
    const { item } = await client.call('orchestration.getTurnItem', { threadId: id, itemId: row.sourceItemId });
    assert.deepEqual([item.id, item.status, item.output], [row.sourceItemId, 'failed', output]);
    host.flush();
    const summary = await shell.until(value => value.kind === 'thread.updated' && value.thread.id === id && value.thread.status === 'completed');
    assert.deepEqual([summary.thread.itemCount, summary.thread.visibleItemCount], [projection.turnItems.length, projection.visibleTurnItems.length]);

    const cold = connect(new FakeEngine({ store: engine.store }));
    t.after(() => { cold.host.stop(); cold.client.close(); });
    const reconstructed = await cold.client.call('orchestration.getThreadProjection', { threadId: id });
    assert.deepEqual(reconstructed.visibleTurnItems.map(entry => entry.sourceItemId), projection.visibleTurnItems.map(entry => entry.sourceItemId));
    assert.equal((await cold.client.call('orchestration.getTurnItem', { threadId: id, itemId: row.sourceItemId })).item.output, output);
  });
}

test('late title generation from a stopped host cannot replace a fresh manual title', { timeout: 5000 }, async t => {
  const id = 'old-generation-title';
  const engine = new FakeEngine();
  engine.seed(id, 'Earlier title', [
    ['user/message', { id: 'old', source: { kind: 'user' }, content: [{ type: 'text', text: 'Diagnose the deferred report' }] }],
  ]);
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/title/generate') {
      entered.resolve();
      await release.promise;
      return { title: 'Obsolete provider title' };
    }
    return request(method, params);
  };
  const old = connect(engine);
  t.after(() => { release.resolve(); old.host.stop(); old.client.close(); });
  const result = old.host.chatTitles.rename(id).catch(error => error);
  await entered.promise;
  old.host.stop();
  old.client.close();

  const fresh = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { fresh.host.stop(); fresh.client.close(); });
  await fresh.client.call('orchestration.dispatchCommand', {
    type: 'thread.metadata.update', threadId: id, commandId: 'fresh-manual-title', title: 'Confirmed fresh title',
  });
  const before = fresh.host.thread(id).projection().thread.title;
  release.resolve();
  await result;
  assert.equal(before, 'Confirmed fresh title');
  assert.equal((await fresh.client.call('orchestration.getThreadProjection', { threadId: id })).thread.title, before);
  assert.deepEqual(engine.store.get(id).chatTitle, { kind: 'manual', title: before });
  assert.equal(engine.requests.some(call => call.method === 'session/chat-title/set'), false);
});

test('limited cold search preserves the exact matching message when another journal fails to read', { timeout: 30000 }, async t => {
  const engine = new FakeEngine();
  for (const [id, messages] of [
    ['wanted', [['a', 'Alpine briefing'], ['b', 'Distinct secondary text']]],
    ['failed-reader', [['c', 'Alpine briefing']]],
    ['unmatched', [['d', 'An unrelated transcript']]],
  ]) {
    engine.seed(id, id, messages.map(([messageId, text]) => ['user/message', {
      id: messageId, source: { kind: 'user' }, content: [{ type: 'text', text }],
    }]));
  }
  const request = engine.request.bind(engine);
  let failedReads = 0;
  const { promise: readyToFail, resolve: releaseFailure } = Promise.withResolvers();
  engine.request = (method, params) => {
    if (method === 'session/events' && params.sessionId === 'failed-reader') {
      failedReads++;
      return readyToFail.then(() => { throw new Error('test reader unavailable'); });
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  t.after(() => { releaseFailure(); client.close(); host.stop(); });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot'
    && ['wanted', 'failed-reader', 'unmatched'].every(id => value.snapshot.threads.some(row => row.id === id)), 0, 20000);
  const search = client.call('orchestration.searchThreads', { query: 'Alpine briefing', limit: 1 });
  releaseFailure();
  const { matches } = await search;
  assert(failedReads > 0);
  assert.deepEqual(matches.map(({ threadId, messageId, snippet }) => [threadId, messageId, snippet]),
    [['wanted', 'msg-a', 'Alpine briefing']]);
  assert.equal(engine.requests.some(call => call.method === 'session/resume'), false);
});

for (const resultOrder of ['before', 'after']) {
  test(`one-line command detail arriving ${resultOrder} the durable stop stays capped at its original run after reopen`, { timeout: 5000 }, async t => {
    const id = 'stopped-large-command';
    const siblingId = 'running-sibling';
    const engine = new FakeEngine();
    const kv = new Map();
    const storage = { getItem: key => kv.get(key) ?? null, setItem: (key, value) => kv.set(key, value) };
    for (const sessionId of [id, siblingId]) engine.seed(sessionId, sessionId, []);
    const { host, client } = connect(engine, { storage, now: () => engine.clock, throttleMs: 600000 });
    t.after(() => { host.stop(); client.close(); });
    const project = (client, threadId = id) => client.call('orchestration.getThreadProjection', { threadId });
    const details = (client, threadId, itemId) => client.call('orchestration.getTurnItem', { threadId, itemId });
    await Promise.all([project(client), project(client, siblingId)]);
    for (const sessionId of [id, siblingId]) {
      engine.emitEvent(sessionId, 'turn/start', { turn: 1 });
      engine.emitEvent(sessionId, 'user/message', { id: 'local-u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Run the command' }] });
      engine.emitEvent(sessionId, 'tool/call', { turn: 1, callId: 'local-tool', name: 'Bash', arguments: { command: 'cat report.txt' } });
    }
    const stoppedAt = new Date(engine.clock).toISOString();
    await client.call('orchestration.dispatchCommand', { type: 'thread.stop', threadId: id, commandId: 'stop-large-output' });
    const stopped = await project(client);
    assert.equal(stopped.runs[0].completedAt, null, 'the cancel receipt leaves the turn open until the durable end');
    const toolId = stopped.turnItems.find(item => item.type === 'command_execution').id;
    const output = 'a'.repeat(131072) + ' omitted [Command finished with exit code 130]';
    const result = () => engine.emitEvent(id, 'tool/result', { turn: 1, message: {
      toolCallId: 'local-tool', isError: true, content: [{ type: 'text', text: output }],
    } });
    const end = () => engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
    if (resultOrder === 'before') { result(); end(); }
    else { end(); result(); }
    engine.emitEvent(siblingId, 'tool/result', { turn: 1, message: {
      toolCallId: 'local-tool', content: [{ type: 'text', text: 'own result' }],
    } });
    host.flush();
    assert.deepEqual(engine.requests.filter(request => request.method === 'session/cancel').map(request => request.params.sessionId), [id]);
    const assertStopped = async client => {
      const timeline = await project(client);
      assert.deepEqual(timeline.runs.map(run => [run.status, run.completedAt]), [['interrupted', stoppedAt]]);
      assert.equal(timeline.turnItems.filter(item => item.type === 'run_interrupt_result').length, 1);
      const { item } = await details(client, id, toolId);
      assert.deepEqual([item.runId, item.completedAt, item.exitCode], [timeline.runs[0].id, stoppedAt, 130]);
      const marker = '\n\n…\n\n';
      const retained = 131_072 - marker.length;
      assert.equal(item.output, output.slice(0, Math.ceil(retained / 2)) + marker + output.slice(-Math.floor(retained / 2)));
      const sibling = await details(client, siblingId, toolId);
      assert.deepEqual([sibling.item.output, sibling.item.status], ['own result', 'completed']);
    };
    await assertStopped(client);
    host.stop();
    client.close();

    const fresh = connect(new FakeEngine({ store: engine.store }), { storage });
    t.after(() => { fresh.host.stop(); fresh.client.close(); });
    await assertStopped(fresh.client);
  });
}

test('a refused in-flight side chat releases its target id after the source disappears', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const seed = id => engine.seed(id, id, [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'local-u1', source: { kind: 'user' }, content: [{ type: 'text', text: id }] }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  seed('vanishing-source');
  seed('valid-source');
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/fork-side-chat' && params.sessionId === 'vanishing-source') {
      entered.resolve();
      await release.promise;
      if (!engine.store.has(params.sessionId)) throw new Error('test source disappeared');
    }
    return original(method, params);
  };
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const { host, client } = connect(engine, { storage });
  t.after(() => { release.resolve(); host.stop(); client.close(); });
  const shell = await client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.length === 2);
  const fork = sourceThreadId => client.call('orchestration.dispatchCommand', {
    type: 'thread.fork', commandId: 'fork-' + sourceThreadId, sourceThreadId, targetThreadId: 'same-target',
    sideChat: true, sourcePoint: { type: 'latest_stable' }, title: 'Separate',
  });
  const refused = assert.rejects(fork('vanishing-source'), /test source disappeared/);
  await entered.promise;
  await client.call('orchestration.dispatchCommand', { type: 'thread.delete', threadId: 'vanishing-source', commandId: 'remove-source' });
  release.resolve();
  await refused;
  assert.equal(host.thread('same-target'), undefined);
  assert.equal(engine.store.has('same-target'), false);
  assert.deepEqual(engine.requests.filter(call => call.method === 'session/delete').map(call => call.params.sessionId), ['vanishing-source']);

  await fork('valid-source');
  const { thread } = await client.call('orchestration.getThreadProjection', { threadId: 'same-target' });
  assert.equal(thread.lineage.parentThreadId, 'valid-source');
  assert.deepEqual((await client.call('orchestration.getThreadFamily', { threadId: 'same-target' })).threads.map(thread => thread.id),
    ['valid-source', 'same-target']);
});

test('replayed completion and usage from an earlier turn cannot settle the next live turn', { timeout: 5000 }, async t => {
  const id = 'late-completion-active-successor';
  const engine = new FakeEngine();
  const saved = engine.seed(id, id, []);
  const { host, client } = connect(engine, { throttleMs: 600000 });
  t.after(() => { host.stop(); client.close(); });
  const thread = await client.stream('orchestration.subscribeThread', { threadId: id });
  await thread.until(value => value.kind === 'snapshot');
  const message = (turn, text) => engine.emitEvent(id, 'user/message', {
    id: 'user-' + turn, source: { kind: 'user' }, content: [{ type: 'text', text }],
  });
  const count = (turn, inputTokens, outputTokens) => engine.emitEvent(id, 'turn/usage', {
    turn, usage: { inputTokens, outputTokens, cacheCreationInputTokens: 0, cacheReadInputTokens: 0 },
  });
  engine.emitEvent(id, 'turn/start', { turn: 1 });
  message(1, 'First prompt');
  const oldUsage = count(1, 21, 3);
  const oldEnd = engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitEvent(id, 'turn/start', { turn: 2 });
  message(2, 'Continue independently');
  count(2, 60, 2);
  engine.notify('session.event', { sessionId: id, event: oldEnd });
  engine.notify('session.event', { sessionId: id, event: oldUsage });
  host.flush();
  const project = client => client.call('orchestration.getThreadProjection', { threadId: id });
  const active = await project(client);
  const [first, second] = active.runs;
  assert.equal(first.status, 'completed');
  assert.equal(second.status, 'running');
  const shell = await client.stream('orchestration.subscribeShell', {});
  const { snapshot } = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(row => row.id === id));
  assert.equal(snapshot.threads.find(row => row.id === id).activeRunId, second.id);
  assert.deepEqual(active.providerTurns.map(turn => [turn.id, turn.tokenUsage.usedTokens]),
    [['provider-turn-' + first.id, 24], ['provider-turn-' + second.id, 62]]);

  engine.emitEvent(id, 'turn/end', { turn: 2, reason: { kind: 'completed' } });
  host.stop();
  const cold = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { cold.host.stop(); cold.client.close(); });
  const restored = await project(cold.client);
  assert.deepEqual(restored.runs.map(run => [run.id, run.status]), [[first.id, 'completed'], [second.id, 'completed']]);
  assert.deepEqual(restored.providerTurns.map(turn => turn.tokenUsage.usedTokens), [24, 62]);
  assert.equal(Date.parse(restored.runs[1].completedAt), saved.events.at(-1).time);
});

test('cold edits of matching message IDs retain only the selected journal attachment', { timeout: 5000 }, async () => {
  const saved = new FakeEngine();
  const sources = ['left-edit', 'right-edit'];
  const picture = id => ({ type: 'image', attachment: { sha256: 'picture-' + id } });
  for (const id of sources) {
    const session = saved.seed(id, id, [
      ['turn/start', { turn: 1 }],
      ['user/message', { id: 'matching-id', source: { kind: 'user' }, content: [
        picture(id), { type: 'text', text: 'Original ' + id },
      ] }],
      ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
    ]);
    Object.assign(session, { executor: 'claude', model: 'claude-sonnet' });
  }

  const cold = new FakeEngine({ store: saved.store });
  const { host, client } = connect(cold, { storage: null });
  try {
    const read = threadId => client.call('orchestration.getThreadProjection', { threadId });
    const checkOriginal = async id => assert.deepEqual((await read(id)).messages.map(message => [message.id, message.text]),
      [['msg-matching-id', 'Original ' + id]]);
    await Promise.all(sources.map(checkOriginal));
    const branches = await Promise.all(sources.map(id => host.editUserMessage(id, 'msg-matching-id', 'Edited ' + id)));

    assert.equal(new Set([...sources, ...branches]).size, 4);
    for (const [index, id] of sources.entries()) {
      const prompts = cold.requests.filter(request => request.method === 'session/prompt' && request.params.sessionId === branches[index]);
      assert.deepEqual(prompts.map(request => request.params.contentBlocks), [
        [picture(id), { type: 'text', text: 'Edited ' + id }],
      ]);
      await checkOriginal(id);
    }
    assert.deepEqual(sources.map(id => saved.store.get(id).events[1].data.content[0]), sources.map(picture));
  } finally { client.close(); host.stop(); }
});

test('cold nested tool results with the same tool name stay on their original Task and run', { timeout: 5000 }, async () => {
  const id = 'cold-nested-results';
  const engine = new FakeEngine();
  const call = (callId, name, args, parentCallId) => ['tool/call', {
    turn: 1, callId, name, arguments: JSON.stringify(args), ...(parentCallId ? { parentCallId } : {}),
  }];
  const result = (toolCallId, text, isError = false) => ['tool/result', {
    turn: 1, message: { toolCallId, isError, content: [{ type: 'text', text }] },
  }];
  engine.seed(id, 'Nested results', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Read both notes' }] }],
    call('task-alpha', 'Task', { description: 'Alpha', prompt: 'Read alpha' }),
    call('task-beta', 'Task', { description: 'Beta', prompt: 'Read beta' }),
    call('read-alpha', 'Read', { file_path: '/work/alpha.txt' }, 'task-alpha'),
    call('read-beta', 'Read', { file_path: '/work/beta.txt' }, 'task-beta'),
    result('read-beta', 'beta file missing', true),
    result('task-beta', 'beta unsuccessful', true),
    result('read-alpha', 'alpha file contents'),
    result('task-alpha', 'alpha complete'),
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);

  for (let reopen = 0; reopen < 2; reopen++) {
    const { host, client } = connect(new FakeEngine({ store: engine.store }), { storage: null });
    try {
      const projection = await client.call('orchestration.getThreadProjection', { threadId: id });
      const items = projection.turnItems;
      const parents = items.filter(item => item.toolName === 'Task');
      const children = items.filter(item => item.toolName === 'Read');
      assert.deepEqual([parents.length, children.length], [2, 2]);
      assert.deepEqual(children.map(item => [item.parentItemId, item.runId, item.output]), [
        [parents[0].id, 'run-msg-prompt', 'alpha file contents'],
        [parents[1].id, 'run-msg-prompt', 'beta file missing'],
      ]);
      assert.match(parents[0].output, /alpha complete/);
      assert.match(parents[1].output, /beta unsuccessful/);
      assert.doesNotMatch(parents[0].output, /beta file missing/);
      assert.doesNotMatch(parents[1].output, /alpha file contents/);
    } finally { client.close(); host.stop(); }
  }
});

test('Claude subagent stop binds two live telemetry identities and rejects foreign or completed tasks', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'claude-native-stop';
  engine.seed(id, 'Claude native stop', [
    ['plugin:external-harness/session', { harness: 'claude', nativeSessionId: 'native-session' }],
  ]);
  const stopCalls = [];
  const accessStarted = Promise.withResolvers();
  const accessResult = Promise.withResolvers();
  let holdAccess = false;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/subagent/stop') { stopCalls.push(structuredClone(params)); return { stopped: true }; }
    if (method === 'hoh/executor/access/get' && params.sessionId === id) {
      if (!holdAccess) return { session: null };
      accessStarted.resolve();
      return accessResult.promise;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  const telemetry = (taskId, toolUseId, status = 'running', subtype = 'task_started') => ({
    harness: 'claude',
    record: {
      provenance: { launchId: 'launch-live', nativeSessionId: 'native-session', turnId: '1' },
      payload: { kind: 'background-task', update: { subtype, status, task: { taskId, toolUseId, runId: `run-${taskId}`, taskType: 'local_agent' } } },
    },
  });
  const subagentId = (callId) => `subagent-claude-item-tool-1:${callId}`;
  const dispatchStop = (callId, runId = 'run-msg-msg-stop') => client.call('orchestration.dispatchCommand', {
    type: 'subagent.stop', commandId: `stop-${callId}`, threadId: id, runId, subagentId: subagentId(callId),
  });
  try {
    await host.start();
    const restored = await host.loaded(id);
    assert.ok(restored);
    const restoredAgent = restored.projection().subagents.find(agent => agent.id === subagentId('toolu-alpha'));
    assert.equal(restoredAgent, undefined);

    engine.emitEvent(id, 'turn/start', { turn: 1 });
    engine.emitEvent(id, 'user/message', { id: 'msg-stop', source: { kind: 'user' }, content: [{ type: 'text', text: 'Start two agents' }] });
    engine.emitEvent(id, 'tool/call', { turn: 1, step: 1, callId: 'toolu-alpha', name: 'Task', arguments: { description: 'alpha', prompt: 'alpha prompt', subagent_type: 'local_agent' } });
    engine.emitEvent(id, 'tool/call', { turn: 1, step: 2, callId: 'toolu-beta', name: 'Task', arguments: { description: 'beta', prompt: 'beta prompt', subagent_type: 'local_agent' } });
    await tick(5);

    engine.emitEvent(id, 'plugin:hoh-external-harness/telemetry', telemetry('task-alpha', 'toolu-alpha'));
    engine.emitEvent(id, 'plugin:hoh-external-harness/telemetry', telemetry('task-beta', 'toolu-beta'));
    engine.emitEvent(id, 'plugin:hoh-external-harness/telemetry', telemetry('task-foreign', 'toolu-foreign'));
    await tick(5);
    holdAccess = true;
    const projection = client.call('orchestration.getThreadProjection', { threadId: id });
    await accessStarted.promise;
    const alpha = dispatchStop('toolu-alpha');
    // Let the wire deliver the command while an authoritative projection still awaits access.
    await tick();
    assert.equal(stopCalls.length, 1, 'child Stop reaches the engine before the access read resolves');
    await alpha;
    await assert.rejects(dispatchStop('toolu-foreign'), /no longer available to stop/);
    await dispatchStop('toolu-beta');
    accessResult.resolve({ session: null });
    await projection;
    assert.deepEqual(stopCalls, [
      { sessionId: id, taskId: 'task-alpha', toolUseId: 'toolu-alpha' },
      { sessionId: id, taskId: 'task-beta', toolUseId: 'toolu-beta' },
    ]);

    engine.emitEvent(id, 'plugin:hoh-external-harness/telemetry', telemetry('task-alpha', 'toolu-alpha', 'completed', 'task_notification'));
    await assert.rejects(dispatchStop('toolu-alpha'), /no longer available to stop/);
    await assert.rejects(dispatchStop('toolu-beta', 'stale-run'), /no longer available to stop/);
    assert.equal(stopCalls.length, 2);

    const replay = new mod.threads.ThreadModel({ id, title: 'Claude native stop', createdAt: 1, model: 'claude-sonnet', mode: 'confirm', executor: 'claude' });
    for (const event of engine.store.get(id).events) replay.applyEvent(event);
    assert.equal(replay.projection().subagents.find(agent => agent.id === subagentId('toolu-beta')).nativeTaskRef, null,
      'replayed active telemetry does not restore process control');
    engine.setStatus('restarting');
    await assert.rejects(dispatchStop('toolu-beta'), /no longer available to stop/);
    assert.equal(stopCalls.length, 2, 'a previous engine launch cannot authorize a child Stop');
  } finally {
    accessResult.resolve({ session: null });
    host.stop(); client.close();
  }
});

test('a saved send waits for the current chat binding and keeps its original request after a refusal', async () => {
  const threadId = 'saved-binding';
  const messageId = 'pending-message';
  const contentBlocks = [{ type: 'text', text: 'Keep my pending request' }];
  const attempt = { threadId, messageId, text: contentBlocks[0].text, executor: 'claude', hasAttachments: false,
    request: { contentBlocks, interactionMode: 'default' } };
  const values = new Map([['hoh-host.send-attempts.v1', JSON.stringify([attempt])]]);
  const engine = new FakeEngine();
  Object.assign(engine.seed(threadId, 'Pending request', []), { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const request = engine.request.bind(engine);
  let bound = false;
  engine.request = (method, params) => method === 'hoh/executor/access/get' && params.sessionId === threadId && !bound
    ? Promise.resolve({ session: null }) : request(method, params);
  const { host, client } = connect(engine, {
    storage: { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) },
  });
  try {
    await host.start();
    await assert.rejects(host.home.retrySend(threadId, messageId), /executor and access mode are unavailable/);
    const prompts = () => engine.requests.filter(entry => entry.method === 'session/prompt');
    assert.equal(prompts().length, 0);
    assert.deepEqual(host.home.pendingSendAttempts(threadId).map(entry => entry.messageId), [messageId]);
    bound = true;
    await host.home.retrySend(threadId, messageId);
    assert.deepEqual(prompts().map(({ params }) => [params.messageId, params.contentBlocks]), [[messageId, contentBlocks]]);
    assert.deepEqual(host.home.pendingSendAttempts(threadId), []);
  } finally { client.close(); host.stop(); }
});

test('expanded command output follows the exact live command and settles from its journal', async t => {
  const threadId = 'running-command';
  const engine = new FakeEngine();
  const session = engine.seed(threadId, 'Live command', [['plugin:external-harness/session', { harness: 'codex', model: 'gpt-6-sol' }]]);
  Object.assign(session, { executor: 'codex', model: 'gpt-6-sol', runtimeMode: 'confirm' });
  const request = engine.request.bind(engine);
  const reads = [];
  let live = 'First part\n';
  engine.request = async (method, params) => {
    if (method !== 'hoh/executor/command-output') return request(method, params);
    reads.push(params);
    return { output: { text: live, truncated: false } };
  };
  const { host, client } = connect(engine);
  t.after(() => { host.stop(); client.close(); });
  const get = () => client.call('orchestration.getThreadProjection', { threadId });
  await get();
  engine.emitStatus(threadId, 'running');
  engine.emitEvent(threadId, 'turn/start', { turn: 1 });
  engine.emitEvent(threadId, 'user/message', { id: 'human', source: { kind: 'user' }, content: [{ type: 'text', text: 'Watch the job' }] });
  engine.emitEvent(threadId, 'tool/call', { turn: 1, callId: 'live-cmd', name: 'Bash', arguments: { command: 'printf progress' } });
  const itemId = (await get()).turnItems.find(item => item.type === 'command_execution').id;
  const open = () => client.stream('orchestration.subscribeCommandOutput', { threadId, itemId });
  const first = await open();
  assert.deepEqual(await first.until(value => value.text === live), { kind: 'replace', text: live, truncated: false, running: true });
  assert.deepEqual(reads[0], { sessionId: threadId, turn: 1, callId: 'live-cmd' });
  assert.equal((await get()).turnItems.find(item => item.id === itemId).output, undefined);

  client.interrupt(first);
  await tick(50);
  const paused = reads.length;
  await tick(350);
  assert.equal(reads.length, paused);
  live = 'First part\nSecond part\n';
  const second = await open();
  await second.until(value => value.running && value.text === live);
  engine.emitEvent(threadId, 'tool/result', {
    turn: 1, message: { toolCallId: 'live-cmd', content: [{ type: 'text', text: 'Finished output' }] },
  });
  assert.deepEqual(await second.until(value => !value.running), {
    kind: 'replace', text: 'Finished output', truncated: false, running: false,
  });
});

test('warm chat search, tool output, export and Mark Done work while its access check is pending', { timeout: 5000 }, async t => {
  const threadId = 'warm-find-and-tool';
  const engine = new FakeEngine();
  const session = engine.seed(threadId, 'Cached conversation', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'stored-prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Find the copper plate' }] }],
    ['tool/call', { turn: 1, callId: 'inspect', name: 'custom_audit', arguments: {} }],
    ['tool/result', { turn: 1, message: { toolCallId: 'inspect', content: [{ type: 'text', text: 'Stored tool output' }] } }],
    ['assistant/message', { turn: 1, message: { id: 'answer', content: [{ type: 'text', text: 'The result is ready' }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  Object.assign(session, { executor: 'claude', model: 'claude-sonnet', runtimeMode: 'confirm' });
  const pending = Promise.withResolvers();
  let hold = false;
  let checks = 0;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === threadId) {
      if (!hold) return { session: null };
      checks++;
      await pending.promise;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine);
  t.after(() => { pending.resolve(); host.stop(); client.close(); });
  const projection = await client.call('orchestration.getThreadProjection', { threadId });
  const itemId = projection.turnItems.find(item => item.toolName === 'custom_audit').id;
  assert.equal(projection.thread.runtimeMode, 'unknown');
  hold = true;
  const [found, detail, exported, completed] = await Promise.all([
    client.call('orchestration.searchThread', { threadId, query: 'copper plate' }),
    client.call('orchestration.getTurnItem', { threadId, itemId }),
    host.home.exportConversation(threadId),
    host.home.complete(threadId, 1),
  ]);
  assert.equal(checks, 1);
  assert.equal(found.match.entryId, 'msg-stored-prompt');
  assert.equal(detail.item.output, 'Stored tool output');
  assert.equal(exported.messages.at(-1).text, 'The result is ready');
  assert.equal(completed, true);
});

test('closed chat catalog defaults leave usage unassigned until the resumed session reports its own model', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'catalog-preview';
  Object.assign(engine.seed(id, 'Chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'm', source: { kind: 'user' }, content: [{ type: 'text', text: 'Hello' }] }],
    ['turn/usage', { turn: 1, usage: { inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 1 } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]), { executor: 'claude', model: 'resumed-B', runtimeMode: 'confirm' });
  engine.discovery.models = [{ id: 'catalog-A', displayName: 'Catalog A', isDefault: true }];
  const catalog = Promise.withResolvers();
  const followup = Promise.withResolvers();
  const homeRead = Promise.withResolvers();
  const inventoryRead = Promise.withResolvers();
  let lists = 0;
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/list' && ++lists === 2) await followup.promise;
    if (method === 'hoh/executor/discover' && params.executor === 'claude') await catalog.promise;
    const result = await request(method, params);
    if (method === 'hoh/executor/access/get' && params.sessionId === id && !engine.open.has(id)) {
      if (params.executor === 'codex') {
        if (lists === 1) return { ...result, session: null };
        inventoryRead.resolve();
      } else homeRead.resolve();
      return { ...result, session: { ...result.session, model: undefined } };
    }
    return result;
  };
  const { host, client } = connect(engine, { loadRetries: 1, loadRetryMs: 1 });
  const runModels = () => [...host.thread(id).usageTurns()].map(turn => turn.model);
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await homeRead.promise;
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(runModels(), ['unknown']);
    followup.resolve();
    await inventoryRead.promise;
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(runModels(), ['unknown'], 'an inventory binding without a per-session model');
    catalog.resolve();
    await shell.until(value => value.kind === 'thread.updated' && value.thread.modelSelection.model === 'catalog-A');
    assert.equal(engine.open.has(id), false);
    assert.deepEqual(runModels(), ['unknown'], 'a catalog model is only the display choice');
    const opened = await client.call('orchestration.getThreadProjection', { threadId: id });
    assert.equal(opened.thread.modelSelection.model, 'resumed-B');
    assert.equal(opened.runs[0].modelSelection.model, 'resumed-B');
    assert.equal(opened.providerTurns[0].model, 'resumed-B');
    assert.deepEqual(runModels(), ['resumed-B']);
  } finally { followup.resolve(); catalog.resolve(); host.stop(); client.close(); }
});

test('a late Home binding without a per-chat model keeps the closed chat catalog display', { timeout: 5000 }, async () => {
  const engine = new FakeEngine();
  const id = 'home-catalog';
  Object.assign(engine.seed(id, 'Chat', []), { executor: 'claude', runtimeMode: 'confirm' });
  const homeRead = Promise.withResolvers();
  const homeReply = Promise.withResolvers();
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === id && params.executor === 'claude') {
      homeRead.resolve();
      await homeReply.promise;
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  try {
    const shell = await client.stream('orchestration.subscribeShell', {});
    await homeRead.promise;
    const thread = host.thread(id);
    assert.equal(thread.shell().modelSelection.model, 'claude-sonnet');
    homeReply.resolve();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(thread.shell().modelSelection.model, 'claude-sonnet');
    assert.equal(thread.hasConfirmedModel, false);
    assert.equal(engine.open.has(id), false);
    client.interrupt(shell);
  } finally { homeReply.resolve(); host.stop(); client.close(); }
});

for (const launchBeforeBinding of [false, true]) {
  test(`a new live chat without a reported model attributes usage only after model discovery (launch before binding: ${launchBeforeBinding})`, { timeout: 5000 }, async () => {
    const engine = new FakeEngine();
    const id = 'live-missing-model';
    const firstRead = Promise.withResolvers();
    const reply = Promise.withResolvers();
    const request = engine.request.bind(engine);
    let reads = 0;
    engine.request = async (method, params) => {
      const result = await request(method, params);
      if (method === 'hoh/executor/access/get' && params.sessionId === id && ++reads === 1) {
        firstRead.resolve();
        await reply.promise;
      }
      return result;
    };
    const { host, client } = connect(engine, { loadRetries: 0 });
    try {
      await client.call('server.getConfig', {});
      const session = Object.assign(engine.seed(id, 'Live chat', []), { executor: 'claude', runtimeMode: 'confirm' });
      engine.emitEvent(id, 'user/message', { id: 'm', source: { kind: 'user' }, content: [{ type: 'text', text: 'Hello' }] });
      await firstRead.promise;
      if (launchBeforeBinding) engine.emitEvent(id, 'plugin:external-harness/launch', { runtimeMode: 'confirm', interactionMode: 'default' });
      reply.resolve();
      await new Promise(resolve => setImmediate(resolve));
      engine.emitEvent(id, 'turn/usage', { turn: 1, usage: { inputTokens: 10, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 1 } });
      const thread = host.thread(id);
      assert.equal(thread.bindingKnown, true);
      assert.equal(thread.shell().modelSelection.model, 'claude-sonnet');
      assert.deepEqual([...thread.usageTurns()].map(turn => turn.model), ['unknown']);
      session.model = 'verified-live-B';
      engine.emitStatus(id, 'idle');
      await new Promise(resolve => setImmediate(resolve));
      assert.deepEqual([...thread.usageTurns()].map(turn => turn.model), ['verified-live-B']);
    } finally { reply.resolve(); host.stop(); client.close(); }
  });
}

test('a late Codex binding starts the pending automatic title after the first turn completes', async t => {
  const threadId = 'late-codex-binding';
  const engine = new FakeEngine();
  const binding = Promise.withResolvers();
  const attempts = [];
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/access/get' && params.sessionId === threadId) await binding.promise;
    if (method === 'hoh/executor/title/generate') {
      attempts.push(params.executor);
      return { title: 'Workspace selection' };
    }
    return request(method, params);
  };
  const { host, client } = connect(engine, { loadRetries: 0 });
  t.after(() => { binding.resolve(); host.stop(); client.close(); });
  await client.call('server.getConfig', {});

  const session = Object.assign(engine.seed(threadId, 'New chat', []), { executor: 'codex', model: 'gpt-test', runtimeMode: 'confirm' });
  engine.open.add(threadId);
  engine.emitEvent(threadId, 'turn/start', { turn: 1 });
  await request('session/chat-title/set', { sessionId: threadId, chatTitle: { kind: 'pending', title: 'Check the workspace selection' } });
  engine.emitEvent(threadId, 'user/message', { id: 'first', source: { kind: 'user' }, content: [{ type: 'text', text: 'Check the workspace selection' }] });
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await tick(0);
  assert.equal(host.thread(threadId).bindingKnown, false);
  assert.deepEqual(attempts, []);

  binding.resolve();
  await tick(0);
  assert.equal(host.thread(threadId).bindingKnown, true);
  assert.deepEqual(attempts, ['codex']);
  assert.deepEqual(session.chatTitle, { kind: 'automatic', title: 'Workspace selection' });
});

for (const initialBinding of ['pending', 'failed', 'empty', 'unavailable']) {
  test(`manual chat title generation recovers the ${initialBinding} binding lookup of a newly discovered chat`, async t => {
    const threadId = 'manual-title-' + initialBinding + '-binding';
    const engine = new FakeEngine();
    const binding = Promise.withResolvers();
    const lookup = Promise.withResolvers();
    const request = engine.request.bind(engine);
    const executors = [];
    let bindingReads = 0;
    engine.request = async (method, params) => {
      if (method === 'hoh/executor/access/get' && params.sessionId === threadId) {
        bindingReads++;
        if (bindingReads === 1) {
          lookup.resolve();
          await binding.promise;
          if (initialBinding === 'failed') throw new Error('Temporary binding failure');
          if (initialBinding === 'empty') return { session: null };
        }
        if (initialBinding === 'unavailable') return { session: null };
      }
      if (method === 'hoh/executor/title/generate') {
        executors.push(params.executor);
        return { title: 'Workspace selection' };
      }
      return request(method, params);
    };
    const { host, client } = connect(engine, { loadRetries: 0 });
    t.after(() => { binding.resolve(); host.stop(); client.close(); });
    await client.call('server.getConfig', {});
    const session = Object.assign(engine.seed(threadId, 'New chat', []), { executor: 'codex', model: 'gpt-test', runtimeMode: 'confirm' });
    engine.open.add(threadId);
    engine.emitEvent(threadId, 'user/message', { id: 'm', source: { kind: 'user' }, content: [{ type: 'text', text: 'Check the workspace selection' }] });
    await lookup.promise;

    const rename = host.chatTitles.rename(threadId);
    void rename.catch(() => {});
    binding.resolve();
    if (initialBinding === 'unavailable') {
      await assert.rejects(rename, /unavailable for title generation/);
      assert.deepEqual(executors, []);
      assert.equal(session.chatTitle, undefined);
      return;
    }
    assert.equal(await rename, 'Workspace selection');
    assert.deepEqual(executors, ['codex']);
    assert.deepEqual(session.chatTitle, { kind: 'manual', title: 'Workspace selection' });
  });
}

test('voice control delivers a live completion, keeps the full reply, and can send to the same turn', async () => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  const id = 'voice-chat';
  host.voiceBrief = 'Voice instruction\n\n';
  const events = [];
  const off = host.home.listenVoice((entry, reply) => events.push({ entry, reply }));
  await client.call('orchestration.launchThread', {
    commandId: 'voice-command', threadId: id, projectId: 'hoh-project', title: 'Voice',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    initialMessage: { messageId: 'start-voice', text: 'Проверь', attachments: [] },
  });
  const reply = 'Всё готово.\n\nПодробный отчёт.';
  await finishTitleTurn(engine, id, reply);
  assert.equal(events.length, 1);
  assert.equal(events[0].reply, reply);
  assert.deepEqual((await host.home.voiceHistory(id, new AbortController().signal)).map(m => m.text), ['Проверь', reply]);
  const target = events[0].entry;
  const signal = new AbortController().signal;
  assert.equal(await host.home.voiceMessage({ ...target, turnOrdinal: -1 }, 'Пропусти', signal), false);
  assert.equal(await host.home.voiceMessage(target, 'Уточни', signal), true);
  assert.deepEqual(engine.requests.filter(e => e.method === 'session/prompt').map(e => e.params.contentBlocks.at(-1).text),
    ['Voice instruction\n\nПроверь', 'Voice instruction\n\nУточни']);
  off();
  assert.equal(await host.home.voiceMessage(host.home.entry(id), 'Пропусти', signal), false);
});

test('voice control answers only the current ordinary question and cannot grant approvals', async () => {
  const engine = new FakeEngine();
  const id = 'voice-question';
  engine.seed(id, 'Q', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'спроси меня' }] }]]);
  const { host, client } = connect(engine);
  const events = [];
  const off = host.home.listenVoice(entry => events.push(entry));
  const thread = await client.stream('orchestration.subscribeThread', { threadId: id });
  await thread.until(value => value.kind === 'snapshot');
  assert.equal(events.length, 0);
  engine.askQuestion({ requestId: 'q-voice', sessionId: id, questions: [{ id: 'name', question: 'Имя?' }] });
  await thread.until(value => value.kind === 'snapshot' && value.projection.runtimeRequests.some(r => r.kind === 'user_input'));
  const signal = new AbortController().signal;
  assert.equal(await host.home.voiceMessage(events[0], 'Вася', signal), true);
  assert.deepEqual(engine.answers.at(-1).answer, { answers: [{ id: 'name', selected: [], custom: 'Вася' }] });
  assert.equal(await host.home.voiceMessage(events[0], 'Уже поздно', signal), false);
  engine.askApproval(id, 'voice-approval', 'Approve?');
  await tick(5);
  assert.equal(events.at(-1).request.kind, 'approval');
  assert.equal(await host.home.voiceMessage(events.at(-1), 'Да', signal), false);
  assert.equal(engine.decisions.length, 0);
  off();
});

test('only an explicitly granted Codex voice turn receives the local desktop instructions', async () => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  const id = 'voice-hands';
  host.voiceBrief = 'Voice instruction\n\n';
  const off = host.home.listenVoice(() => {});
  await client.call('orchestration.launchThread', {
    commandId: 'voice-hands-command', threadId: id, projectId: 'hoh-project', title: 'Voice',
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required', interactionMode: 'default',
    initialMessage: { messageId: 'hands-start', text: 'Проверь', attachments: [] },
  });
  await finishTitleTurn(engine, id, 'Готово.');
  const signal = new AbortController().signal;
  const grant = '22479d16-0ce3-460f-94d6-e1f948b77aef';
  const task = 'Управляй компьютером, нажми Применить.';
  assert.equal(await host.home.voiceMessage(host.home.entry(id), task, signal, grant), true);
  const prompts = engine.requests.filter(e => e.method === 'session/prompt').map(e => e.params.contentBlocks.at(-1).text);
  assert.equal(prompts[0], 'Voice instruction\n\nПроверь');
  const normal = engine.requests.filter(e => e.method === 'session/prompt').at(-1).params;
  assert.equal(normal.executorModel, 'gpt-6-sol');
  assert.equal(normal.serviceTier, undefined);
  assert.ok(prompts.at(-1).includes('[niri-hands grant=' + grant + ']'));
  assert.match(prompts.at(-1), /playing: nothing/);
  assert.match(prompts.at(-1), /queued/);
  assert.match(prompts.at(-1), /held/);
  const { withoutComputerBrief } = await import('../../src/hoh-host/hands.ts');
  assert.equal(withoutComputerBrief(prompts.at(-1).slice(host.voiceBrief.length)), task);
  assert.ok(prompts.at(-1).endsWith(task));
  off();
});

test('voice corrections steer the same running Codex task with fresh desktop instructions', async t => {
  const engine = new FakeEngine({ access: { mode: 'confirm', selected: { executor: 'codex', model: 'gpt-6-sol' } } });
  const id = 'voice-assistant-' + crypto.randomUUID();
  const message = { id: 'active', content: [{ type: 'text', text: 'Открой документ' }], source: { kind: 'user', atelierQueuedUser: true } };
  engine.seed(id, 'Джарвис', [
    ['plugin:external-harness/session', { harness: 'codex', model: 'gpt-6-sol' }],
    ['plugin:external-harness/queued-user', { sessionId: id, message }],
    ['turn/start', { turn: 1 }],
    ['user/message', message],
    ['plugin:external-harness/steering-ready', { sessionId: id, messageId: message.id, turn: 1 }],
  ]);
  const calls = [];
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'session/prompt') {
      calls.push(params);
      return { messageId: params.messageId };
    }
    if (method === 'session/queue/steer') {
      calls.push(params);
      return { steered: true };
    }
    return original(method, params);
  };
  const { host, client } = connect(engine);
  const off = host.home.listenVoice(() => {});
  t.after(() => { off(); client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus(id, 'running');
  const entry = host.home.entry(id);
  const signal = new AbortController().signal;
  const marker = '00000000-0000-0000-0000-000000000001';
  assert.equal(await host.home.voiceSteer({ ...entry, turnOrdinal: -1 }, 'Не тот ход', signal, marker), false);
  assert.equal(calls.length, 0);
  assert.equal(await host.home.voiceSteer(entry, 'Выбери второй', signal, marker), true);
  assert.equal(calls.length, 2);
  const text = calls[0].contentBlocks.at(-1).text;
  assert.equal(calls[0].executorModel, 'gpt-6.2-sol');
  assert.equal(calls[0].effort, 'low');
  assert.equal(calls[0].serviceTier, 'ultrafast');
  assert.ok(text.includes('[niri-hands grant=' + marker + ']'));
  assert.ok(text.endsWith('Выбери второй'));
  assert.equal(calls[1].targetMessageId, message.id);
  assert.equal(calls[1].messageId, calls[0].messageId);
  assert.equal(calls[1].sessionId, id);
});

test('Jarvis opens one dedicated Codex session without a selected chat and resumes it', async () => {
  const engine = new FakeEngine();
  const { host } = connect(engine);
  const off = host.home.listenVoice(() => {});
  const signal = new AbortController().signal;
  const [a, b] = await Promise.all([host.home.voiceAssistant(signal), host.home.voiceAssistant(signal)]);
  assert.equal(a.id, b.id);
  assert.match(a.id, /^voice-assistant-/);
  assert.equal(a.providerInstanceId, 'codex');
  assert.deepEqual(engine.access.selected, { executor: 'claude', model: 'claude-sonnet' });
  assert.equal(engine.requests.some(r => r.method === 'session/prompt'), false);
  assert.equal(await host.home.voiceMessage(a, 'Что нового?', signal), true);
  await finishTitleTurn(engine, a.id, 'Всё готово.');
  const resumed = await host.home.voiceAssistant(signal);
  assert.equal(resumed.id, a.id);
  assert.equal(resumed.title, 'Джарвис');
  assert.equal(await host.home.voiceHistory(a.id, signal), null);
  assert.equal(await host.home.voiceMessage(resumed, 'Подробнее', signal), true);
  const prompts = engine.requests.filter(r => r.method === 'session/prompt');
  assert.equal(prompts.length, 2);
  for (const { params } of prompts) {
    assert.equal(params.executorModel, 'gpt-6.2-sol');
    assert.equal(params.effort, 'low');
    assert.equal(params.serviceTier, 'ultrafast');
  }
  off();
  await assert.rejects(host.home.voiceAssistant(signal));
  const reopened = connect(new FakeEngine({ store: engine.store }));
  const stop = reopened.host.home.listenVoice(() => {});
  assert.equal((await reopened.host.home.voiceAssistant(signal)).id, a.id);
  stop();
  reopened.host.stop();
  reopened.client.close();
});

test('Jarvis hears a new completion in an unopened chat without reading old results aloud', async t => {
  const engine = new FakeEngine();
  const id = 'unopened-voice';
  engine.seed(id, 'Проверка', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'm', source: { kind: 'user' }, content: [{ type: 'text', text: 'Проверь' }] }],
  ]);
  const { host, client } = connect(engine, { loadRetries: 0 });
  t.after(() => { host.stop(); client.close(); });
  await host.start();
  await host.loadSessions();
  const live = [];
  const off = host.home.listenVoice((entry, reply) => live.push([entry.id, reply]));
  await finishTitleTurn(engine, id, 'Готово.');
  assert.deepEqual(live, [[id, 'Готово.']]);
  await host.home.voiceHistory(id, new AbortController().signal);
  assert.equal(live.length, 1);
  off();
});

test('voice panel reads a live Codex MCP operation and clears it on completion', async t => {
  const id = 'voice-assistant-' + crypto.randomUUID();
  const engine = new FakeEngine();
  engine.seed(id, 'Джарвис', [['turn/start', {turn:1}], ['user/message',
    {id:'goal',source:{kind:'user'},content:[{type:'text',text:'Открой файлы'}]}]]);
  const {client,host} = connect(engine);
  t.after(() => { client.close(); host.stop(); });
  const stream = await client.stream('orchestration.subscribeThread', {threadId:id});
  await stream.until(value => value.kind === 'snapshot');
  engine.emitStatus(id,'running');
  const seen = [];
  t.after(host.home.subscribe(() => seen.push(host.home.entry(id)?.computerAction)));
  engine.emitEvent(id,'tool/call',{turn:1,step:1,callId:'open',name:'mcpToolCall',
    arguments:JSON.stringify({server:'niri_hands',tool:'desktop',arguments:{op:'open_application',target:'файловый менеджер'}})});
  host.flush();
  assert.ok(seen.includes('Niri · Открываю приложение'));
  engine.emitEvent(id,'tool/result',{turn:1,message:{toolCallId:'open',content:[{type:'text',text:'ok'}]}});
  host.flush();
  assert.equal(host.home.entry(id).computerAction, undefined);
});
