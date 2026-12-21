// The host against T3's real client stack: effect's RpcClient.make(WsRpcGroup) with
// makeProtocolSocket + RpcSerialization.json over the host's in-memory WebSocket, exactly as
// packages/client-runtime/src/rpc/session.ts builds it. Every answer is decoded by T3's own schemas.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import * as Effect from 'effect/Effect';
import * as Layer from 'effect/Layer';
import * as Stream from 'effect/Stream';
import * as Fiber from 'effect/Fiber';
import * as Exit from 'effect/Exit';
import * as Cause from 'effect/Cause';
import * as DateTime from 'effect/DateTime';
import * as Socket from 'effect/socket/Socket';
import { RpcClient, RpcSerialization } from 'effect/rpc';
import { buildHost } from './build.mjs';
import { buildContracts } from './contracts.mjs';
import { FakeEngine } from './fake-engine.mjs';

let built; let contracts; let mod; let WsRpcGroup;
before(async () => {
  built = await buildHost({ lan: 'src/hoh-host/lan.ts' });
  contracts = await buildContracts();
  WsRpcGroup = (await contracts.load('index')).WsRpcGroup;
  mod = { host: await built.load('host'), wire: await built.load('wire'), socket: await built.load('socket'), lan: await built.load('lan') };
});
after(async () => {
  await rm(built.dir, { recursive: true, force: true });
  await rm(contracts.dir, { recursive: true, force: true });
});

/** Runs `body(client, engine)` with a real T3 RPC client connected to a host over `engine`. */
function withClient(engine, body, onRequest, lan = false) {
  const data = new Map();
  const storage = { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, value) };
  const host = new mod.host.HohHost({ engine, storage, throttleMs: 0 });
  const server = new mod.wire.WireServer(lan ? host.lanHandlers() : host.handlers(), {
    onError: () => {}, onRequest,
    ...(lan ? { lan: { maxPending: 64, decode: mod.lan.decodeLanPayload, disconnect: () => {} } } : {}),
  });
  const layerProtocol = Layer.effect(RpcClient.Protocol, RpcClient.makeProtocolSocket({ pingTimeout: '15 seconds', retryTransientErrors: false })).pipe(
    Layer.provide(Layer.mergeAll(
      Socket.layerWebSocket('ws://hoh.local/ws?frameParts=1', { openTimeout: '5 seconds' }).pipe(
        Layer.provide(Layer.succeed(Socket.WebSocketConstructor, url => new mod.socket.HohWebSocket(url, server))),
      ),
      RpcSerialization.layerJson,
    )),
  );
  return Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const context = yield* Layer.build(layerProtocol);
    const client = yield* RpcClient.make(WsRpcGroup).pipe(Effect.provide(context));
    return yield* Effect.promise(() => body(client, engine, host));
  })));
}
const run = effect => Effect.runPromise(effect);
const runExit = effect => Effect.runPromise(Effect.exit(effect));
/** Collects items of a stream in the background; `until` waits for a decoded item that matches. */
async function collect(stream) {
  const items = [];
  const fiber = Effect.runFork(Stream.runForEach(stream, item => Effect.sync(() => { items.push(item); })));
  return {
    items,
    async until(match, ms = 3000) {
      const deadline = Date.now() + ms;
      for (;;) {
        const found = items.find(match);
        if (found) return found;
        const exit = fiber.pollUnsafe?.();
        if (exit && Exit.isFailure(exit)) throw new Error('stream failed: ' + Cause.pretty(exit.cause));
        if (Date.now() > deadline) throw new Error('no matching item; last: ' + JSON.stringify(items.slice(-2)).slice(0, 800));
        await new Promise(resolve => setTimeout(resolve, 10));
      }
    },
    stop: () => Effect.runPromise(Fiber.interrupt(fiber)),
  };
}

test('T3 client: handshake decodes (config stream, getConfig, probe, settings, updateSettings)', () => withClient(new FakeEngine(), async client => {
  const config = await collect(client['subscribeServerConfig']({ environmentThemes: true, usageLimitSources: true, usageLimitsCommand: true, workspaceSnapshotsOnDemand: true }));
  const snapshot = await config.until(event => event.type === 'snapshot');
  assert.equal(snapshot.config.environment.environmentId, 'hoh-local');
  assert.equal(snapshot.config.providers[0].instanceId, 'claudeAgent');
  assert.equal(snapshot.config.settings.defaultRuntimeMode, 'full-access');
  assert.equal(snapshot.config.settings.responseStreamingMode, 'paragraph', 'defaults filled in by T3\'s schema');
  // "Add project" offers no repository host to clone from.
  assert.deepEqual({ ...snapshot.config.settings.offeredSourceControlProviders }, { github: false });
  await config.stop();
  assert.deepEqual(await run(client['server.probe']({})), {});
  await run(client['server.reportClientActivity']({ clientId: 'window-1', clientKind: 'web', visible: true, focused: true, recentlyInteracted: true, scopes: [], observedAt: DateTime.makeUnsafe('2026-11-22T19:00:00.000Z') }));
  const direct = await run(client['server.getConfig']({}));
  assert.equal(direct.environment.orchestrationProtocolVersion, 2);
  const settings = await run(client['server.getSettings']({}));
  assert.deepEqual({ ...settings.defaultModelSelection }, { instanceId: 'claudeAgent', model: 'claude-sonnet' });
  const updated = await run(client['server.updateSettings']({ patch: { responseStreamingMode: 'turn' } }));
  assert.equal(updated.responseStreamingMode, 'turn');
  const providers = await run(client['server.refreshProviders']({}));
  assert.equal(providers.providers[0].models.length, 2);
}));

test('T3 schema decodes an unknown conversation and its pending approval', () => {
  const engine = new FakeEngine();
  engine.seed('unknown-cold', 'Cold', []);
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/access/get' ? Promise.reject(new Error('unavailable')) : request(method, params);
  return withClient(engine, async (client, engine) => {
    const shell = await collect(client['orchestration.subscribeShell']({}));
    const rows = await shell.until(event => event.kind === 'snapshot' && event.snapshot.threads.some(row => row.id === 'unknown-cold'));
    const row = rows.snapshot.threads.find(row => row.id === 'unknown-cold');
    assert.equal(row.providerInstanceId, 'unknown');
    assert.equal(row.runtimeMode, 'unknown');
    const thread = await collect(client['orchestration.subscribeThread']({ threadId: 'unknown-cold' }));
    engine.askApproval('unknown-cold', 'unknown-id', 'Allow?');
    const approval = await thread.until(event => event.kind === 'snapshot' && event.projection.runtimeRequests.some(request => request.id === 'unknown-id'));
    assert.equal(approval.projection.thread.runtimeMode, 'unknown');
    await thread.stop(); await shell.stop();
  });
});

test('LAN clients share host projects and chat operations with host-controlled permissions', () => {
  const engine = new FakeEngine();
  engine.seed('existing-chat', 'Host chat', []);
  return withClient(engine, async (client, engine, host) => {
    await host.handlers().unary['projects.mutate']({
      type: 'project.create', commandId: randomUUID(), projectId: 'site', title: 'Site', workspaceRoot: '/home/person/Projects/site',
    });
    const shell = await collect(client['orchestration.subscribeShell']({ requestCompletionMarker: true }));
    await shell.until(item => item.kind === 'snapshot'
      && item.snapshot.projects.some(project => project.title === 'Site')
      && item.snapshot.threads.some(thread => thread.id === 'existing-chat'));
    const config = await run(client['server.getConfig']({}));
    assert.equal(config.settings.defaultRuntimeMode, 'approval-required');
    assert.equal(config.availableEditors.length, 0);
    assert(!config.environment.capabilities.fileAttachments);
    assert(Exit.isFailure(await runExit(client['server.updateSettings']({ patch: { defaultRuntimeMode: 'full-access' } }))));
    const threadId = randomUUID();
    const launch = {
      commandId: randomUUID(), threadId, projectId: 'hoh-project', title: 'LAN chat',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'full-access',
      interactionMode: 'default', workspaceStrategy: { type: 'root' },
      initialMessage: { messageId: randomUUID(), text: 'Start on the host', attachments: [] },
    };
    const rejected = await runExit(client['orchestration.launchThread']({
      ...launch, workspaceStrategy: { type: 'existing_worktree', worktreePath: '/private' },
    }));
    assert(Exit.isFailure(rejected));
    assert(Exit.isFailure(await runExit(client['orchestration.launchThread']({
      ...launch, modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
    }))));
    assert(!engine.requests.some(call => call.method === 'hoh/executor/select'));
    assert(!engine.requests.some(call => call.method === 'session/prompt'));
    assert.equal((await run(client['orchestration.launchThread'](launch))).threadId, threadId);
    assert.equal(engine.sessionAccess.get(threadId), 'confirm');
    assert(Exit.isFailure(await runExit(client['orchestration.launchThread']({
      ...launch, commandId: randomUUID(), initialMessage: { ...launch.initialMessage, messageId: randomUUID() },
    }))));
    const dispatch = (type, fields) => client['orchestration.dispatchCommand']({ type, threadId, commandId: randomUUID(), ...fields });
    const accessRequests = engine.requests.filter(call => call.method === 'hoh/executor/access/set').length;
    await run(dispatch('message.dispatch', {
      messageId: randomUUID(), text: 'Continue on the host', attachments: [],
      createdBy: 'user', creationSource: 'web',
      runtimeMode: 'full-access', modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' },
      dispatchMode: { type: 'queue_after_active' },
    }));
    assert.equal(engine.requests.filter(call => call.method === 'hoh/executor/access/set').length, accessRequests);
    assert.equal(engine.requests.filter(call => call.method === 'session/prompt').at(-1).params.executorModel, 'claude-sonnet');
    engine.askQuestion({ requestId: 'host-ordinary', sessionId: threadId, questions: [
      { id: 'name', question: 'Choose a name' },
    ] });
    await run(dispatch('runtime-request.respond', { requestId: 'host-ordinary', answers: { name: 'Site' } }));
    assert.equal(engine.answers.at(-1)?.requestId, 'host-ordinary');
    engine.askQuestion({ requestId: 'host-intent', sessionId: threadId, questions: [{
      id: 'access', question: 'Connect?', options: [{ label: 'allow' }, { label: 'deny' }],
      intent: { kind: 'approval', approve: 'allow', reject: 'deny', subject: { name: 'Workspace connector' } },
    }] });
    assert(Exit.isFailure(await runExit(dispatch('runtime-request.respond', {
      requestId: 'host-intent', answers: { access: 'allow' },
    }))));
    assert(!engine.answers.some(answer => answer.requestId === 'host-intent'));
    engine.askApproval(threadId, 'host-approval', 'Allow this operation?');
    assert(Exit.isFailure(await runExit(dispatch('runtime-request.respond', { requestId: 'host-approval', decision: 'accept' }))));
    assert.equal(engine.decisions.length, 0);
    await run(dispatch('thread.stop', {}));
    assert.equal(engine.cancelled, 1);
    await shell.stop();
  }, undefined, true);
});

test('T3 decodes usage while an agent or subagent approval waits, and stop works', () => withClient(new FakeEngine(), async (client, engine) => {
  await run(client['orchestration.launchThread']({ commandId: 'waiting-launch', threadId: 'waiting-thread', projectId: 'hoh-project', title: 'Waiting', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'waiting-message', text: 'Work', attachments: [] } }));
  const stream = await collect(client['orchestration.subscribeThread']({ threadId: 'waiting-thread' }));
  await stream.until(event => event.kind === 'snapshot');
  engine.emitEvent('waiting-thread', 'turn/usage', { usage: { inputTokens: 200, cacheCreationInputTokens: 0, cacheReadInputTokens: 0, outputTokens: 10, maxTokens: 200000 } });
  engine.emitEvent('waiting-thread', 'tool/call', { turn: 1, callId: 'child-agent', name: 'Agent', arguments: { description: 'Inspect', prompt: 'Inspect files' } });
  for (const [n, tool] of ['Bash', 'Write', 'WebFetch', 'WebSearch'].entries()) {
    const id = `approval-${n}`;
    engine.emitEvent('waiting-thread', 'tool/call', { turn: 1, callId: `tool-${n}`, ...(n % 2 ? {} : { parentCallId: 'child-agent' }), name: tool, arguments: {} });
    engine.askApproval('waiting-thread', id, `Allow ${tool}?`);
    const pending = await stream.until(event => event.kind === 'snapshot' && event.projection.runtimeRequests.some(request => request.id === id && request.status === 'pending'));
    assert.equal(pending.projection.runs[0].status, 'waiting');
    assert.equal(pending.projection.providerTurns[0].status, 'running');
    assert(pending.projection.visibleTurnItems.some(entry => entry.item.requestId === id && entry.item.type === 'approval_request'));
    if (n < 3) await run(client['orchestration.dispatchCommand']({ type: 'runtime-request.respond', commandId: `answer-${n}`, threadId: 'waiting-thread', requestId: id, decision: 'accept' }));
  }
  const request = engine.request.bind(engine);
  const cancelGate = Promise.withResolvers();
  let cancelCalls = 0;
  engine.request = async (method, params) => {
    if (method === 'session/cancel') { cancelCalls++; await cancelGate.promise; }
    return request(method, params);
  };
  const stop = commandId => run(client['orchestration.dispatchCommand']({ type: 'thread.stop', commandId, threadId: 'waiting-thread' }));
  const firstStop = stop('waiting-stop');
  const repeatedStop = stop('waiting-stop-repeat');
  const stopping = await stream.until(event => event.kind === 'snapshot'
    && event.projection.turnItems.some(item => item.type === 'run_interrupt_request'));
  assert.equal(stopping.projection.runs.at(-1).status, 'waiting');
  assert.equal(stopping.projection.turnItems.filter(item => item.type === 'run_interrupt_request').length, 1);
  await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(cancelCalls, 1);
  cancelGate.resolve();
  await Promise.all([firstStop, repeatedStop]);
  const acknowledged = await run(client['orchestration.getThreadProjection']({ threadId: 'waiting-thread' }));
  assert.equal(acknowledged.runs.at(-1).status, 'waiting');
  assert(acknowledged.turnItems.some(item => item.type === 'run_interrupt_request'));
  await stop('waiting-stop-after-ack');
  assert.equal(cancelCalls, 1);
  assert.equal(engine.cancelled, 1);
  engine.emitEvent('waiting-thread', 'turn/end', { reason: { kind: 'aborted', reason: { kind: 'user' } } });
  const stopped = await stream.until(event => event.kind === 'snapshot' && event.projection.runs[0].status === 'interrupted');
  assert.equal(stopped.projection.providerTurns[0].status, 'interrupted');
  await stream.stop();
}));

test('T3 shows a gapped partial answer during recovery, then decodes one durable replacement', () => withClient(new FakeEngine(), async (client, engine) => {
  await run(client['orchestration.launchThread']({ commandId: 'gap-launch', threadId: 'gap-thread', projectId: 'hoh-project', title: 'Gap', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'gap-message', text: 'Answer', attachments: [] } }));
  const stream = await collect(client['orchestration.subscribeThread']({ threadId: 'gap-thread' }));
  await stream.until(event => event.kind === 'snapshot');
  engine.emitFrame('gap-thread', { type: 'start', attemptId: 'gap-stream', revision: 1, turn: 1, step: 1 });
  engine.emitFrame('gap-thread', { type: 'chunk', attemptId: 'gap-stream', revision: 1, index: 0, chunk: { type: 'text-delta', text: 'Partial' } });
  engine.emitFrame('gap-thread', { type: 'gap', attemptId: 'gap-stream', revision: 1, index: 1 });
  const recovery = await stream.until(event => event.kind === 'snapshot'
    && event.projection.turnItems.some(item => item.type === 'system_notice' && /Recovering the complete response/.test(item.message)));
  assert(recovery.projection.turnItems.some(item => item.type === 'assistant_message' && item.text === 'Partial'));
  await new Promise(resolve => setTimeout(resolve, 15));
  engine.emitEvent('gap-thread', 'assistant/message', { turn: 1, step: 1, message: { id: 'gap-final', content: [{ type: 'text', text: 'Durable final' }] } });
  const restored = await stream.until(event => event.kind === 'snapshot'
    && event.projection.turnItems.some(item => item.type === 'assistant_message' && item.text === 'Durable final'));
  assert.equal(restored.projection.turnItems.filter(item => item.type === 'assistant_message').length, 1);
  assert(!restored.projection.turnItems.some(item => item.type === 'system_notice' && /Recovering the complete response/.test(item.message)));
  await stream.stop();
}));

test('T3 credential cards bind a private answer to its chat and project only its status', () => {
  const engine = new FakeEngine();
  engine.seed('secret-chat', 'Credential', []);
  engine.seed('other-chat', 'Other', []);
  const delivered = [];
  const reported = [];
  const value = 'synthetic-credential-for-tests';
  engine.answerSecret = async (...args) => {
    delivered.push(args);
    if (args[2] === value) engine.emitEvent(args[0], 'turn/end', { reason: { kind: 'completed' } });
  };

  return withClient(engine, async client => {
    const stream = await collect(client['orchestration.subscribeThread']({ threadId: 'secret-chat' }));
    try {
      await stream.until(event => event.kind === 'snapshot');
      engine.emitEvent('secret-chat', 'user/message', {
        id: 'prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Ask for a test credential' }],
      });
      engine.emitEvent('secret-chat', 'turn/start', { turn: 1 });
      const ask = requestId => engine.askQuestion({
        requestId, sessionId: 'secret-chat', questions: [
          { id: 'credential', header: 'Test credential', question: 'To run the test', intent: { kind: 'secret-file' } },
        ],
      });
      const pending = async requestId => {
        ask(requestId);
        const itemId = 'item-question-' + requestId;
        const event = await stream.until(entry => entry.kind === 'snapshot'
          && entry.projection.visibleTurnItems.some(({ item }) => item.id === itemId && item.secretStatus === 'pending'));
        assert.equal(event.projection.runtimeRequests.length, 0);
        return itemId;
      };
      const turnItemId = await pending('private-one');
      const answer = { turnItemId, answer: { type: 'save', secret: value } };
      const wrong = await runExit(client['secrets.answerRequest']({ ...answer, threadId: 'other-chat' }));
      assert(Exit.isFailure(wrong));
      assert.equal(Cause.squash(wrong.cause).reason, 'not_found');
      const normalAnswer = await runExit(client['orchestration.dispatchCommand']({
        type: 'runtime-request.respond', commandId: 'ordinary', threadId: 'secret-chat',
        requestId: 'private-one', answers: { credential: 'ordinary answer' },
      }));
      assert(Exit.isFailure(normalAnswer));
      assert.match(Cause.squash(normalAnswer.cause).message, /private credential form/);

      await run(client['secrets.answerRequest']({ ...answer, threadId: 'secret-chat' }));
      await stream.until(event => event.kind === 'snapshot'
        && event.projection.visibleTurnItems.some(({ item }) => item.id === turnItemId && item.secretStatus === 'saved'));
      const repeated = await runExit(client['secrets.answerRequest']({ ...answer, threadId: 'secret-chat' }));
      assert(Exit.isFailure(repeated));
      assert.equal(Cause.squash(repeated.cause).reason, 'not_found');
      assert.deepEqual(delivered, [['secret-chat', 'private-one', value]]);

      engine.emitEvent('secret-chat', 'user/message', {
        id: 'second-prompt', source: { kind: 'user' }, content: [{ type: 'text', text: 'Ask again' }],
      });
      engine.emitEvent('secret-chat', 'turn/start', { turn: 2 });
      const declinedId = await pending('private-two');
      await run(client['secrets.answerRequest']({ threadId: 'secret-chat', turnItemId: declinedId, answer: { type: 'decline' } }));
      await stream.until(event => event.kind === 'snapshot'
        && event.projection.visibleTurnItems.some(({ item }) => item.id === declinedId && item.secretStatus === 'declined'));
      assert.deepEqual(delivered.at(-1), ['secret-chat', 'private-two', null]);

      const cancelledId = await pending('private-three');
      engine.setStatus('restarting');
      await stream.until(event => event.kind === 'snapshot'
        && event.projection.visibleTurnItems.some(({ item }) => item.id === cancelledId && item.secretStatus === 'cancelled'));
      assert.deepEqual(engine.answers, []);
      assert(!JSON.stringify(stream.items).includes(value));
      assert(!reported.some(({ method }) => method === 'secrets.answerRequest'));
      assert(!JSON.stringify(reported).includes(value));
    } finally {
      await stream.stop();
    }
  }, (method, payload) => reported.push({ method, payload }));
});

test('T3 client: unsupported methods fail with the typed error; hidden streams stay quiet', () => withClient(new FakeEngine(), async client => {
  const exit = await runExit(client['projects.writeFile']({ cwd: '/x', relativePath: 'a', contents: 'text' }));
  assert(Exit.isFailure(exit));
  const error = Cause.squash(exit.cause);
  assert.equal(error._tag, 'EnvironmentAuthorizationError');
  assert.equal(error.message, 'Not available in HoH.');
}));

test('T3 client: Files and Open in editor use the authorized project folder', () => {
  const engine = new FakeEngine();
  const cwd = '/home/person/Projects/site';
  const calls = [];
  engine.availableProjectEditors = async () => ['vscode'];
  engine.listProjectEntries = async input => {
    calls.push(input);
    return { entries: [{ path: 'src/main.ts', kind: 'file' }], truncated: false };
  };
  engine.readProjectFile = async input => {
    calls.push(input);
    if (input.path === 'src') throw { failure: 'path_not_file', message: 'This is a folder.' };
    return { relativePath: input.path, contents: 'export {};', byteLength: 10, truncated: false, exists: true };
  };
  engine.openProjectEditor = async input => { calls.push(input); };
  return withClient(engine, async client => {
    const refused = await runExit(client['projects.listEntries']({ cwd, directoryPath: '' }));
    assert(Exit.isFailure(refused));
    assert.equal(Cause.squash(refused.cause)._tag, 'ProjectListEntriesError');
    assert.equal(calls.length, 0);

    await run(client['projects.mutate']({
      commandId: 'project-files', type: 'project.create', projectId: 'site', title: 'Site',
      workspaceRoot: cwd, createWorkspaceRootIfMissing: false, defaultModelSelection: null,
    }));
    assert.deepEqual((await run(client['server.getConfig']({}))).availableEditors, ['vscode']);
    assert.deepEqual(
      (await run(client['projects.listEntries']({ cwd, directoryPath: 'src' }))).entries,
      [{ path: 'src/main.ts', kind: 'file' }],
    );
    assert.equal((await run(client['projects.readFile']({ cwd, relativePath: 'src/main.ts' }))).contents, 'export {};');
    const folder = await runExit(client['projects.readFile']({ cwd, relativePath: 'src' }));
    assert(Exit.isFailure(folder));
    assert.equal(Cause.squash(folder.cause).failure, 'path_not_file');
    const target = cwd + '/src/main.ts';
    await run(client['shell.openInEditor']({ cwd: target, editor: 'vscode', position: { line: 2 } }));
    assert.deepEqual(calls.at(-1), { cwd, path: target, editor: 'vscode', position: { line: 2 } });
  });
});

test('T3 client: @, / and $ before the first turn, and a picture — all decode', () => {
  const engine = new FakeEngine();
  engine.commands = [{ name: 'review', description: 'Review a pull request', argumentHint: '[pr]' }];
  engine.skills = [{ name: 'release-notes', description: 'Write the release notes' }];
  engine.files = [{ path: 'src', kind: 'directory' }, { path: 'src/main.ts', kind: 'file' }];
  return withClient(engine, async client => {
    const cwd = '/home/person/Documents/HoH';
    const refreshed = await run(client['server.refreshProviders']({ instanceId: 'claudeAgent', cwd, workspaceSnapshotsOnDemand: true }));
    const snapshot = refreshed.providers[0].workspaceSnapshots[0];
    assert.equal(snapshot.cwd, cwd);
    assert.deepEqual(snapshot.slashCommands.map(command => [command.name, command.input?.hint]), [['review', '[pr]']]);
    assert.deepEqual(snapshot.skills.map(skill => [skill.name, skill.enabled]), [['release-notes', true]]);
    // "No project": T3's empty menu, decoded.
    const none = await run(client['projects.searchEntries']({ cwd, query: 'src', limit: 80 }));
    assert.deepEqual([...none.entries], []);
    const png = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==';
    const persisted = await run(client['assets.persistChatAttachments']({
      threadId: 'thread-p', messageId: 'm-p',
      attachments: [{ type: 'image', id: 'img-1', name: 'red.png', mimeType: 'image/png', sizeBytes: Buffer.from(png, 'base64').length, dataUrl: `data:image/png;base64,${png}` }],
    }));
    assert.deepEqual(persisted.attachments.map(attachment => [attachment.type, attachment.id, attachment.name]), [['image', 'img-1', 'red.png']]);
    const refused = await runExit(client['assets.persistChatAttachments']({
      threadId: 'thread-p', messageId: 'm-q',
      attachments: [{ type: 'image', id: 'img-2', name: 'big.png', mimeType: 'image/png', sizeBytes: 10 * 1024 * 1024, dataUrl: `data:image/png;base64,${png}` }],
    }));
    assert(Exit.isFailure(refused));
    assert.equal(Cause.squash(refused.cause)._tag, 'PersistChatAttachmentsError');
    // How this T3 sends pictures: an upload address, then the bytes there (answered in the window).
    const minted = await run(client['attachments.createUploadUrl']({ name: 'red.png', mimeType: 'image/png', sizeBytes: Buffer.from(png, 'base64').length }));
    assert.match(minted.relativeUrl, /^\/api\/attachments\/upload\/img-/);
    const file = await run(client['attachments.createUploadUrl']({ type: 'file', name: 'report.pdf', mimeType: 'application/pdf', sizeBytes: 28 }));
    assert.match(file.relativeUrl, /^\/api\/attachments\/upload\/file-/);
    await run(client['attachments.delete']({ attachmentId: file.attachmentId }));
    const missing = await runExit(client['assets.createUrl']({ resource: { _tag: 'attachment', attachmentId: minted.attachmentId } }));
    assert(Exit.isFailure(missing));
    assert.equal(Cause.squash(missing.cause)._tag, 'AssetAttachmentNotFoundError');
    await run(client['attachments.delete']({ attachmentId: minted.attachmentId }));
  });
});

test('T3 client: list, new chat, streamed answer, tool step, permission, question, Stop — all decode', () => {
  const engine = new FakeEngine();
  engine.seed('chat-old', 'Старый', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Привет' }] }], ['turn/start', {}], ['assistant/message', { turn: 1, step: 1, message: { id: 'a1', content: [{ type: 'text', text: 'Здравствуйте' }] } }], ['turn/end', { reason: { kind: 'completed' } }]]);
  return withClient(engine, async client => {
    const shell = await collect(client['orchestration.subscribeShell']({ requestCompletionMarker: true }));
    const first = await shell.until(item => item.kind === 'snapshot');
    assert.deepEqual(first.snapshot.threads.map(thread => thread.id), ['chat-old']);
    assert(DateTime.isDateTime(first.snapshot.threads[0].createdAt));
    await shell.until(item => item.kind === 'synchronized');

    const old = await run(client['orchestration.getThreadProjection']({ threadId: 'chat-old' }));
    assert.deepEqual(old.turnItems.map(item => item.type), ['user_message', 'assistant_message']);
    assert.equal(old.visibleTurnItems.length, 2);

    const launched = await run(client['orchestration.launchThread']({
      commandId: 'cmd-1', threadId: 'thread-1', projectId: 'hoh-project', title: 'Hello', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
      runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
      initialMessage: { messageId: 'm-1', text: 'Сделай', attachments: [] },
    }));
    assert.equal(launched.threadId, 'thread-1');
    assert.equal(launched.projection.runs[0].status, 'running');

    const thread = await collect(client['orchestration.subscribeThread']({ threadId: 'thread-1', requestCompletionMarker: true, acceptBoundedSnapshot: true, acceptCompactIds: true }));
    await thread.until(item => item.kind === 'synchronized');
    const items = () => thread.items.filter(item => item.kind === 'snapshot').at(-1).projection.turnItems;

    engine.emitFrame('thread-1', { type: 'start', attemptId: 'x1', revision: 1, turn: 1, step: 1 });
    engine.emitFrame('thread-1', { type: 'chunk', attemptId: 'x1', revision: 1, index: 0, time: 1, chunk: { type: 'text-delta', text: 'Работаю' } });
    await thread.until(item => item.kind === 'snapshot' && item.projection.turnItems.some(entry => entry.type === 'assistant_message' && entry.streaming));
    engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c1', name: 'Write', arguments: { file_path: '/home/person/Documents/HoH/a.txt', content: 'hi' } });
    engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c2', name: 'Read', arguments: { file_path: 'b.txt' } });
    engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c3', name: 'Grep', arguments: { pattern: 'x' } });
    engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c4', name: 'WebSearch', arguments: { query: 'q' } });
    engine.emitEvent('thread-1', 'tool/call', { turn: 1, callId: 'c5', name: 'Bash', arguments: { command: 'false' } });
    engine.emitEvent('thread-1', 'tool/result', { turn: 1, message: { toolCallId: 'c5', isError: true, content: [{ type: 'text', text: 'boom [Command finished with exit code 1]' }] } });
    await thread.until(item => item.kind === 'snapshot' && item.projection.turnItems.some(entry => entry.type === 'command_execution' && entry.status === 'failed'));
    assert.deepEqual(items().map(item => item.type), ['user_message', 'assistant_message', 'file_change', 'dynamic_tool', 'file_search', 'web_search', 'command_execution']);
    assert.equal(items().at(-1).exitCode, 1);

    engine.askApproval('thread-1', 'appr-1', 'Claude wants to run: rm x');
    const asked = await thread.until(item => item.kind === 'snapshot' && item.projection.runtimeRequests.length === 1);
    assert.equal(asked.projection.runtimeRequests[0].responseCapability.type, 'live');
    const result = await run(client['orchestration.dispatchCommand']({ type: 'runtime-request.respond', commandId: 'c-1', threadId: 'thread-1', requestId: 'appr-1', decision: 'accept' }));
    assert(Number.isInteger(result.sequence));
    assert.deepEqual(engine.decisions, [{ approvalId: 'appr-1', outcome: 'allowed-once' }]);

    engine.askQuestion({ requestId: 'q-1', sessionId: 'thread-1', questions: [{ id: 'pick', header: 'Pick', question: 'Which?', options: [{ label: 'A' }, { label: 'B', description: 'second' }], multiSelect: true }] });
    await thread.until(item => item.kind === 'snapshot' && item.projection.turnItems.some(entry => entry.type === 'user_input_request'));
    await run(client['orchestration.dispatchCommand']({ type: 'runtime-request.respond', commandId: 'c-2', threadId: 'thread-1', requestId: 'q-1', answers: { pick: ['A', 'B'] } }));
    assert.deepEqual(engine.answers.at(-1).answer, { answers: [{ id: 'pick', selected: ['A', 'B'] }] });

    await run(client['orchestration.dispatchCommand']({ type: 'thread.stop', commandId: 'c-3', threadId: 'thread-1' }));
    assert.equal(engine.cancelled, 1);
    engine.emitEvent('thread-1', 'turn/end', { reason: { kind: 'aborted' } });
    const stopped = await thread.until(item => item.kind === 'snapshot' && item.projection.runs[0].status === 'interrupted');
    assert(stopped.projection.turnItems.every(item => item.status !== 'running'));
    await shell.until(item => item.kind === 'thread.updated' && item.thread.id === 'thread-1' && item.thread.status === 'interrupted');

    const titles = await run(client['orchestration.getThreadTitles']({ threadIds: ['thread-1', 'nope'] }));
    assert.deepEqual({ ...titles }, { 'thread-1': 'Hello' });
    const cancels = engine.requests.filter(request => request.method === 'session/cancel').length;
    const force = await run(client['orchestration.forceStopThread']({ threadId: 'thread-1' }));
    assert.deepEqual(force, { outcome: 'released', sharedWithThreadIds: [] });
    const stale = await runExit(client['orchestration.forceStopThread']({ threadId: 'thread-1', runId: 'earlier-run' }));
    assert.equal(stale._tag, 'Failure');
    assert.equal(Cause.squash(stale.cause).reason, 'superseded');
    assert.equal(engine.requests.filter(request => request.method === 'session/cancel').length, cancels);
    await run(client['orchestration.dispatchCommand']({ type: 'thread.runtime-mode.set', commandId: 'c-4', threadId: 'thread-1', runtimeMode: 'full-access' }));
    await run(client['orchestration.dispatchCommand']({ type: 'thread.model-selection.set', commandId: 'c-5', threadId: 'thread-1', modelSelection: { instanceId: 'claudeAgent', model: 'claude-opus' } }));
    await run(client['orchestration.dispatchCommand']({ type: 'thread.delete', commandId: 'c-6', threadId: 'thread-1' }));
    await shell.until(item => item.kind === 'thread.removed' && item.threadId === 'thread-1');
    await thread.stop(); await shell.stop();
  });
});

test('T3 schemas: the HTTP answers before the socket decode (session state, environment descriptor)', async () => {
  const Schema = await import('effect/Schema');
  const index = await contracts.load('index');
  const http = await built.load('http');
  const session = Schema.decodeUnknownSync(index.AuthSessionState)(await http.hohHttpResponse('GET', '/api/auth/session').json());
  assert.equal(session.authenticated, true);
  const descriptor = Schema.decodeUnknownSync(index.ExecutionEnvironmentDescriptor)(await http.hohHttpResponse('GET', '/.well-known/t3/environment').json());
  assert.equal(descriptor.environmentId, 'hoh-local');
});

test('T3 client: the welcome that opens the app, and a folder that is not a git repository — decode', () => withClient(new FakeEngine(), async client => {
  const lifecycle = await collect(client['subscribeServerLifecycle']({}));
  const welcome = await lifecycle.until(event => event.type === 'welcome');
  assert.equal(welcome.payload.environment.environmentId, 'hoh-local');
  assert.equal(welcome.payload.bootstrapThreadId, undefined);
  await lifecycle.stop();
  const vcs = await collect(client['subscribeVcsStatus']({ cwd: '/home/person/Documents/HoH' }));
  const status = await vcs.until(event => event._tag === 'snapshot');
  assert.equal(status.local.isRepo, false);
  await vcs.stop();
  assert.equal((await run(client['vcs.refreshStatus']({ cwd: '/x' }))).isRepo, false);
  assert.equal((await run(client['vcs.listRefs']({ cwd: '/x' }))).isRepo, false);
}));

/** What T3's FirstRunGate passes to its own `isFreshFirstRunWorkspace`, built from the host's decoded answers. */
async function firstRunInput(client) {
  const config = await run(client['server.getConfig']({}));
  const lifecycle = await collect(client['subscribeServerLifecycle']({}));
  const { payload } = await lifecycle.until(event => event.type === 'welcome');
  await lifecycle.stop();
  const shell = await collect(client['orchestration.subscribeShell']({}));
  const { snapshot } = await shell.until(item => item.kind === 'snapshot');
  const environmentId = config.environment.environmentId;
  return {
    config, shell, snapshot,
    workspace: {
      primaryEnvironmentId: environmentId, serverCwd: config.cwd,
      bootstrapProjectId: payload.bootstrapProjectId, bootstrapThreadId: payload.bootstrapThreadId,
      bootstrapProjectCreated: payload.bootstrapProjectCreated, bootstrapThreadCreated: payload.bootstrapThreadCreated,
      projects: snapshot.projects.map(project => ({ id: project.id, environmentId, workspaceRoot: project.workspaceRoot })),
      threads: snapshot.threads.length === 1 ? [{ ...snapshot.threads[0], environmentId, runtime: snapshot.threads[0].runtime ?? null }] : [],
    },
  };
}
/** T3's welcome page grouping (apps/web/src/components/onboarding/WelcomePage.tsx `useWelcomeAgents`). */
async function welcomeAgents(config) {
  const { groupWelcomeAgents } = await contracts.loadWeb('web/welcomePage.logic');
  const { isManagedDriverAllowed } = await contracts.load('index');
  return groupWelcomeAgents(config.providers, config.settings, provider => provider.displayName, provider => isManagedDriverAllowed(config.managedPolicy, provider.driver));
}

test('T3 first run: an engine without chats is a fresh workspace, Claude and Codex are ready, "Start without a project" gets T3\'s No project', () => withClient(new FakeEngine(), async client => {
  const { isFreshFirstRunWorkspace } = await contracts.loadWeb('web/firstRun.logic');
  const { isManagedDriverAllowed } = await contracts.load('index');
  const { config, shell, snapshot, workspace } = await firstRunInput(client);
  assert.deepEqual([snapshot.projects.length, snapshot.threads.length], [0, 0]);
  assert.equal(isFreshFirstRunWorkspace(workspace), true);
  const agents = await welcomeAgents(config);
  assert.deepEqual({ ready: agents.readyCount, checking: agents.checking, found: agents.found.map(p => p.instanceId), available: agents.available.length }, { ready: 2, checking: false, found: ['claudeAgent', 'codex', 'kimi', 'pi'], available: 0 });
  // Pi and Kimi Code expose their setup in the detected provider list.
  assert.equal(isManagedDriverAllowed(config.managedPolicy, 'acpRegistry'), false);
  assert.equal(isManagedDriverAllowed(config.managedPolicy, 'codex'), true);
  assert.deepEqual({ connect: config.managedPolicy.limits.connect, telemetry: config.managedPolicy.limits.telemetry }, { connect: false, telemetry: false });
  // The Projects section (other agents' history to import) has nothing.
  assert.equal((await run(client['agentSessions.scan']({}))).candidates.length, 0);
  // "Start without a project": T3 needs the scratch root, asks for the project and waits for it in the list.
  assert.equal(config.scratchWorkspaceRoot, config.cwd);
  assert.equal((await run(client['projects.ensureScratch']({}))).projectId, 'hoh-project');
  const project = (await shell.until(item => item.kind === 'project.updated')).project;
  assert.deepEqual({ title: project.title, root: project.workspaceRoot, icon: project.projectIcon?.name }, { title: 'No project', root: config.scratchWorkspaceRoot, icon: 'message-square-dashed' });
  await shell.stop();
}));

test('mode chip: T3 shows it under the composer of a started thread whose mode is not the default setting, so it can be switched back', () => withClient(new FakeEngine(), async client => {
  const { resolveComposerControlsOwnership } = await contracts.loadWeb('web/composerControlsOwnership');
  const settings = await run(client['server.getSettings']({}));
  // ComposerControlsBar.tsx: `matchesDefault` = the thread's mode equals `defaultRuntimeMode` (permissionsShownInStrip is false in a started thread).
  const chip = mode => resolveComposerControlsOwnership({ matchesDefault: mode === settings.defaultRuntimeMode, collapsed: false, measuredHiddenBlockCount: 0 }).showModeBlock;
  const launched = await run(client['orchestration.launchThread']({
    commandId: 'cmd-c', threadId: 'thread-c', projectId: 'hoh-project', title: 'Chip', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'full-access', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-c', text: 'go', attachments: [] },
  }));
  assert.equal(launched.projection.thread.runtimeMode, 'unknown', 'the launch has not reported its actual mode yet');
  await new Promise(resolve => setTimeout(resolve, 20));
  const running = await run(client['orchestration.getThreadProjection']({ threadId: 'thread-c' }));
  assert.equal(running.thread.runtimeMode, 'full-access');
  assert.equal(chip(running.thread.runtimeMode), false, 'Full access is the default mode');
  await run(client['orchestration.dispatchCommand']({ type: 'thread.runtime-mode.set', commandId: 'c-m', threadId: 'thread-c', runtimeMode: 'approval-required' }));
  const back = await run(client['orchestration.getThreadProjection']({ threadId: 'thread-c' }));
  assert.deepEqual([back.thread.runtimeMode, chip(back.thread.runtimeMode)], ['full-access', false], 'the running Full turn remains factual while Supervised is pending for the next turn');
}));

test('T3 first run: an engine with a chat opens the app; Claude not found, or not checked, is said so and Start waits for an agent', async () => {
  const { isFreshFirstRunWorkspace } = await contracts.loadWeb('web/firstRun.logic');
  const { welcomeAgentState } = await contracts.loadWeb('web/welcomePage.logic');
  const seeded = new FakeEngine();
  seeded.seed('chat-1', 'One', [['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Привет' }] }]]);
  await withClient(seeded, async client => {
    const { shell, snapshot, workspace } = await firstRunInput(client);
    assert.deepEqual([snapshot.projects.map(p => p.title), snapshot.threads.map(t => t.projectId)], [['No project'], ['hoh-project']]);
    assert.equal(isFreshFirstRunWorkspace(workspace), false);
    await shell.stop();
  });
  await withClient(new FakeEngine({ discovery: { executor: 'claude', installed: false, version: null, auth: 'unknown', models: [] } }), async client => {
    const { config, shell } = await firstRunInput(client);
    const agents = await welcomeAgents(config);
    assert.deepEqual([agents.readyCount, agents.checking, welcomeAgentState(config.providers[0], config.settings)], [1, false, 'attention']);
    await shell.stop();
  });
  const cloudOnly = new FakeEngine({ discovery: {
    executor: 'claude', installed: true, version: '2.1.332', versionStatus: 'supported', auth: 'unknown',
    models: [{ id: 'default' }], warning: 'The cloud provider will check credentials on the first request.',
  }, codexDiscovery: { executor: 'codex', installed: false, version: null, versionStatus: 'unknown', auth: 'unknown', models: [] } });
  await withClient(cloudOnly, async client => {
    const { config, shell } = await firstRunInput(client);
    assert.deepEqual([(await welcomeAgents(config)).readyCount, welcomeAgentState(config.providers[0], config.settings)], [1, 'attention']);
    const pending = { ...config.providers[0], installed: false, availability: 'unavailable', auth: { status: 'unknown' } };
    assert.equal(welcomeAgentState(pending, config.settings), 'checking');
    await shell.stop();
  });
  const unchecked = new FakeEngine({ discovery: {
    executor: 'claude', installed: true, version: null, auth: 'unknown', models: [],
    failure: { kind: 'timeout', operation: 'version', timeoutSeconds: 20 },
  } });
  await withClient(unchecked, async client => {
    const { config, shell } = await firstRunInput(client);
    const agents = await welcomeAgents(config);
    assert.deepEqual([agents.readyCount, agents.checking, config.providers[0].installed, config.providers[0].message], [1, false, true, 'Claude Agent CLI health check timed out after 20 seconds while running `claude --version`.']);
    await shell.stop();
  });
});

test('T3 client: Add project — folder list, its error, the project, the chat in it, a failed turn, a removed project — all decode', () => {
  const projectName = 'лекции и всякое ';
  const projectsDir = '/home/person/Projects';
  const projectPath = projectsDir + '/' + projectName;
  const engine = new FakeEngine();
  engine.folders.add(projectPath);
  engine.seed('chat-e', 'E', [
    ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'go' }] }], ['turn/start', { turn: 1 }],
    ['turn/end', { turn: 1, reason: { kind: 'error', error: { message: 'Claude exited with code 1', code: 'UNKNOWN' } } }],
  ]);
  return withClient(engine, async client => {
    const listing = await run(client['filesystem.browse']({ partialPath: '~/' }));
    assert.deepEqual(listing.entries.map(entry => entry.name), ['.config', 'Documents', 'Projects']);
    const directories = await run(client['filesystem.browse']({ partialPath: projectPath }));
    assert.deepEqual(directories.entries, [{ name: projectName, fullPath: projectPath }]);
    const opened = await run(client['filesystem.browse']({ partialPath: projectPath + '/' }));
    assert.equal(opened.parentPath, projectPath);
    const missing = Cause.squash((await runExit(client['filesystem.browse']({ partialPath: '/nowhere/' }))).cause);
    assert.deepEqual([missing._tag, missing.failure], ['FilesystemBrowseError', 'read_directory_failed']);
    const shell = await collect(client['orchestration.subscribeShell']({}));
    await shell.until(item => item.kind === 'snapshot');
    const project = await run(client['projects.mutate']({ type: 'project.create', commandId: 'c-p', projectId: 'p-site', title: 'site', workspaceRoot: projectPath, createWorkspaceRootIfMissing: true, defaultModelSelection: null }));
    assert.deepEqual([project.id, project.workspaceRoot, project.deletedAt], ['p-site', projectPath, null]);
    assert.equal((await shell.until(item => item.kind === 'project.updated' && item.project.id === 'p-site')).project.workspaceRoot, projectPath);
    const taken = Cause.squash((await runExit(client['projects.mutate']({ type: 'project.create', commandId: 'c-q', projectId: 'p-q', title: 'q', workspaceRoot: projectPath }))).cause);
    assert.equal(taken._tag, 'ProjectMutationError');
    const launched = await run(client['orchestration.launchThread']({
      commandId: 'c-l', threadId: 'thread-site', projectId: 'p-site', title: 'Build', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
      runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
      initialMessage: { messageId: 'm-1', text: 'Build it', attachments: [] },
    }));
    assert.equal(launched.projection.thread.projectId, 'p-site');
    assert.equal(engine.starts.find(start => start.sessionId === 'thread-site')?.cwd, projectPath);
    const failed = await run(client['orchestration.getThreadProjection']({ threadId: 'chat-e' }));
    const error = failed.turnItems.find(item => item.type === 'error');
    assert.deepEqual([error.title, error.failure.class, error.failure.message], ['Provider error', 'provider_error', 'Claude exited with code 1']);
    await run(client['projects.mutate']({ type: 'project.create', commandId: 'c-t', projectId: 'p-tools', title: 'tools', workspaceRoot: '/home/person/Projects/tools' }));
    const removed = await run(client['projects.mutate']({ type: 'project.delete', commandId: 'c-d', projectId: 'p-tools' }));
    assert.notEqual(removed.deletedAt, null);
    assert.equal((await shell.until(item => item.kind === 'project.removed')).projectId, 'p-tools');
    await shell.stop();
  });
});

test('T3 decodes checkout status, a refresh, and deferred workspace diffs', () => {
  const engine = new FakeEngine();
  const cwd = '/work/parity';
  engine.folders.add(cwd);
  let refName = 'main';
  const queried = [];
  engine.projectGit = async ({ cwd: root, query }) => {
    assert.equal(root, cwd);
    queried.push(query.action);
    if (query.action === 'status') return {
      isRepo: true, refName, isDefaultRef: refName === 'main', hasPrimaryRemote: false,
      hasWorkingTreeChanges: true, hasUpstream: false, aheadCount: 0, behindCount: 0, pr: null,
      workingTree: { rootPath: cwd, files: [{ path: 'note.txt', insertions: 1, deletions: 0 }], insertions: 1, deletions: 0 },
    };
    if (query.action === 'diffPreview') return { cwd, sources: [{
      id: 'working-tree', kind: 'working-tree', title: 'Uncommitted', baseRef: 'HEAD', headRef: null,
      diff: '', diffHash: 'fixture', truncated: false, patchesDeferred: true,
      files: [{ path: 'note.txt', previousPath: null, changeType: 'new', additions: 1, deletions: 0 }],
    }] };
    throw new Error('Unexpected Git request: ' + query.action);
  };
  return withClient(engine, async client => {
    await run(client['projects.mutate']({ type: 'project.create', commandId: 'add-repo', projectId: 'repo', title: 'Fixture', workspaceRoot: cwd }));
    assert.equal((await run(client['vcs.refreshStatus']({ cwd: '/unregistered' }))).isRepo, false);
    assert.deepEqual(queried, []);
    const status = await collect(client.subscribeVcsStatus({ cwd }));
    const branch = await collect(client.subscribeVcsBranch({ cwd }));
    try {
      const initial = await status.until(event => event._tag === 'snapshot');
      assert.equal(initial.local.workingTree.files[0].path, 'note.txt');
      assert.equal((await branch.until(event => event.refName === 'main')).isRepo, true);

      refName = 'topic';
      await run(client['vcs.refreshBranch']({ cwd }));
      await status.until(event => event.local.refName === 'topic');
      await branch.until(event => event.refName === 'topic');
      const preview = await run(client['review.getDiffPreview']({ cwd, sourceKind: 'working-tree', metadataOnly: true }));
      assert.equal(preview.sources[0].files[0].changeType, 'new');
      assert.equal(preview.sources[0].patchesDeferred, true);
    } finally {
      await branch.stop();
      await status.stop();
    }
  });
});
