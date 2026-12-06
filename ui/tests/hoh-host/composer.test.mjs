// HOH-41 package 1 on the HoH host: what T3's composer promises ("@ files, $ skills, / commands") and pictures.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { readFile, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { loadConfigFromFile } from 'vite';
import { buildHost } from './build.mjs';
import { DEFAULT_FOLDER, FakeEngine } from './fake-engine.mjs';
import { WireClient, tick } from './wire-client.mjs';

let built; let mod;
before(async () => {
  built = await buildHost({
    'composer-context': 'src/t3/base/shared/composerContextReferences.ts',
    'composer-stop': 'src/t3-entry/composer-stop.ts',
  });
  mod = { host: await built.load('host'), wire: await built.load('wire'), socket: await built.load('socket'), context: await built.load('composer-context'), threads: await built.load('threads'), composer: await built.load('composer') };
});
after(async () => { await rm(built.dir, { recursive: true, force: true }); });

const SITE = '/home/person/Projects/site';
/** A red 2×2 PNG. */
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==';
const PNG_BYTES = Buffer.from(PNG, 'base64').length;
const STATIC_PROFILE = { canvasPixels: 4, decodedFramePixels: 4, animationPixelsPerSecond: 0, frameCount: 1 };

function connect(engine, options = {}) {
  const readImageAsset = engine.readImageAsset?.bind(engine);
  if (readImageAsset) engine.readImageAsset = async input => {
    const image = await readImageAsset(input);
    return { decodeProfile: STATIC_PROFILE, ...image };
  };
  const host = new mod.host.HohHost({ engine, throttleMs: 0, storage: null, ...options });
  const client = new WireClient(mod.socket.HohWebSocket, new mod.wire.WireServer(host.handlers()));
  return { host, client };
}
const failureOf = exit => exit.cause[0].error;
const sent = (engine, method) => engine.requests.filter(request => request.method === method);
const upload = (overrides = {}) => ({ type: 'image', id: 'img-1', name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES, dataUrl: `data:image/png;base64,${PNG}`, ...overrides });
const dispatch = (threadId, messageId, text, attachments = []) => ({
  type: 'message.dispatch', commandId: 'c-' + messageId, threadId, messageId, text, attachments, createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' },
});
const createThread = (threadId, projectId = 'hoh-project') => ({
    type: 'thread.create', commandId: 'c0-' + threadId, threadId, projectId, title: 'T', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default', branch: null, worktreePath: null,
});
async function newThread(client, threadId, projectId = 'hoh-project') {
  await client.call('orchestration.dispatchCommand', createThread(threadId, projectId));
}
async function siteProject(client) {
  await client.call('projects.mutate', { type: 'project.create', commandId: 'cp', projectId: 'p-site', title: 'site', workspaceRoot: SITE, createWorkspaceRootIfMissing: false, defaultModelSelection: null });
}

test('local chat references deliver journal excerpts and survive reopening as chips', async t => {
  const engine = new FakeEngine();
  const sourceId = 'previous-chat';
  const targetId = 'chat-with-references';
  const answer = 'A saved answer with the real release date. The earlier prompt mentioned $release-notes here.';
  engine.seed(sourceId, 'Previous chat', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'release-question', source: { kind: 'user' }, content: [{ type: 'text', text: 'Which day is the release?' }] }],
    ['tool/call', { turn: 1, callId: 'private-tool', name: 'shell', arguments: JSON.stringify({ command: 'internal tool output' }) }],
    ['assistant/message', { turn: 1, step: 1, message: { id: 'release-reply', content: [{ type: 'text', text: answer }] } }],
    ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]);
  const reference = { version: 1, kind: 'thread', contextId: 'source', label: 'Previous chat', environmentId: 'hoh-local', threadId: sourceId, title: 'Previous chat' };
  const response = {
    version: 1, kind: 'response', contextId: 'the-reply', label: 'Release response', itemId: 'item-live-reply',
    citation: { version: 1, environmentId: 'hoh-local', threadId: sourceId, messageId: 'msg-a-release-reply', text: 'A saved answer', start: 0, end: 14, prefix: '', suffix: '' },
  };
  const display = `${mod.context.formatComposerContextReference(reference)} and ${mod.context.formatComposerContextReference(response)}. Summarize.`;
  const first = connect(engine);
  t.after(() => { first.client.close(); first.host.stop(); });
  await newThread(first.client, targetId);
  const call = (messageId, records) => first.client.call('orchestration.dispatchCommand', { ...dispatch(targetId, messageId, display), context: { version: 1, records } });
  await assert.rejects(call('foreign', [{ ...reference, environmentId: 'other-environment' }, response]), /this Atelier instance/);
  await assert.rejects(call('missing', [reference, { ...response, citation: { ...response.citation, messageId: 'missing-reply' } }]), /attached response is unavailable/);
  assert.equal(sent(engine, 'session/prompt').length, 0);

  await call('send-references', [reference, response]);
  const request = sent(engine, 'session/prompt').at(-1).params;
  const body = request.contentBlocks.at(-1).text;
  assert.match(body, /Which day is the release\?/);
  assert.ok(JSON.parse(body.split('\n').at(-1))[1].messages.some(message => message.text === answer));
  assert.doesNotMatch(body, /t3-context:|internal tool output|\$release-notes/);
  assert.deepEqual(request.promptPresentation, { text: display, records: [reference, response] });
  assert.equal(sent(engine, 'session/resume').some(request => request.params.sessionId === sourceId), false);

  // The fake engine publishes the same source metadata it keeps in the stored user message.
  await tick(8);
  const reopened = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const snapshot = await reopened.client.call('orchestration.getThreadProjection', { threadId: targetId });
  const message = snapshot.messages.find(item => item.role === 'user');
  assert.equal(message.text, display);
  assert.deepEqual(message.context, { version: 1, records: [reference, response] });
  assert.deepEqual(snapshot.turnItems.find(item => item.type === 'user_message').context, message.context);

  engine.emitEvent(targetId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  const edited = display.replace('Summarize.', 'Compare the excerpts.');
  const branch = await first.host.editUserMessage(targetId, 'send-references', edited);
  const branchPrompt = sent(engine, 'session/prompt').at(-1).params;
  assert.equal(branchPrompt.sessionId, branch);
  assert.deepEqual(branchPrompt.promptPresentation, { text: edited, records: [reference, response] });
  assert.match(branchPrompt.contentBlocks.at(-1).text, /Compare the excerpts/);
});

test('a selected diff comment reaches the provider and reopens as a chat chip', async t => {
  const engine = new FakeEngine();
  const threadId = 'diff-comment-chat';
  const comment = {
    version: 1, kind: 'review-comment', contextId: 'review-comment-selected',
    label: 'src/summary.ts:42–43', sectionId: 'branch', sectionTitle: 'Working tree',
    filePath: 'src/summary.ts', startIndex: 41, endIndex: 42, rangeLabel: 'L42–43',
    text: 'Keep the fallback for older records.', diff: '-return fallback;\n+return current;',
  };
  const unrelated = { ...comment, contextId: 'review-comment-other', text: 'Unattached comment.' };
  const display = `Please address ${mod.context.formatComposerContextReference(comment)}.`;
  const first = connect(engine);
  t.after(() => { first.client.close(); first.host.stop(); });
  await newThread(first.client, threadId);
  await first.client.call('orchestration.dispatchCommand', {
    ...dispatch(threadId, 'review-message', display),
    context: { version: 1, records: [unrelated, comment] },
  });
  const { contentBlocks, promptPresentation } = sent(engine, 'session/prompt').at(-1).params;
  const body = contentBlocks.at(-1).text;
  assert.match(body, /\[Attached diff comment\]/);
  assert.doesNotMatch(body, /t3-context:|Unattached comment/);
  assert.deepEqual(JSON.parse(body.split('\n').at(-1)), [{
    kind: comment.kind, filePath: comment.filePath, rangeLabel: comment.rangeLabel,
    sectionTitle: comment.sectionTitle, comment: comment.text, diff: comment.diff,
  }]);
  assert.deepEqual(promptPresentation, { text: display, records: [comment] });

  await tick(8);
  const reopened = connect(new FakeEngine({ store: engine.store }));
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const snapshot = await reopened.client.call('orchestration.getThreadProjection', { threadId });
  assert.equal(snapshot.messages.find(message => message.role === 'user').text, display);
  assert.deepEqual(snapshot.turnItems.find(item => item.type === 'user_message').context, {
    version: 1, records: [comment],
  });
});

test('Codex offers /goal before a workspace command lookup succeeds', async () => {
  const engine = new FakeEngine();
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'hoh/executor/commands'
    ? Promise.reject(new Error('Unknown folder'))
    : request(method, params);
  const { client } = connect(engine);
  const { providers } = await client.call('server.refreshProviders', { instanceId: 'codex', cwd: SITE });
  assert.equal(providers[0].slashCommands[0].name, 'goal');
  assert.match(providers[0].slashCommands[0].description, /separate from its first request/);
  assert.match(providers[0].slashCommands[0].input.hint, /view.*edit <objective>.*pause.*resume.*clear/);
  assert.equal(providers[0].workspaceSnapshots[0].slashCommands[0].name, 'goal');
});

test('Codex goal state replays with its native binding and clears when the binding changes', () => {
  const thread = new mod.threads.ThreadModel({
    id: 'goal-chat', executor: 'codex', model: 'gpt-stub', mode: 'confirm', createdAt: 1,
  });
  const event = (seq, type, data) => thread.applyEvent({ seq, type: 'plugin:external-harness/' + type, data });
  const current = { objective: 'Verify the migration', status: 'active', tokensUsed: 1800, tokenBudget: 3000, timeUsedSeconds: 62 };
  event(0, 'session', { nativeSessionId: null });
  event(1, 'goal', { nativeSessionId: 'parent', goal: current });
  assert.equal(thread.shell().goal, null);
  event(2, 'session', { nativeSessionId: 'codex-native' });
  assert.equal(event(3, 'goal', { nativeSessionId: 'codex-native', goal: current }), true);
  assert.deepEqual(thread.shell().goal, current);
  event(4, 'goal', { nativeSessionId: 'codex-native', goal: { ...current, status: 'complete' } });
  assert.equal(thread.shell().goal.status, 'complete');
  event(5, 'goal', { nativeSessionId: 'codex-native', goal: null });
  assert.equal(thread.shell().goal, null);
  event(6, 'goal', { nativeSessionId: 'codex-native', goal: current });
  assert.equal(event(7, 'session', { nativeSessionId: 'replacement' }), true);
  assert.equal(thread.shell().goal, null);
});

test('Kimi Stop invalidates only its composer, and both Kimi and native subagent stops bypass the send command lane', async () => {
  const { composerSendGeneration } = await built.load('composer-stop');
  const first = { current: true };
  const second = { current: true };
  const sendGeneration = ++composerSendGeneration(first).current;
  const otherGeneration = ++composerSendGeneration(second).current;
  ++composerSendGeneration(first).current;
  assert.notEqual(composerSendGeneration(first).current, sendGeneration);
  assert.equal(composerSendGeneration(second).current, otherGeneration);

  const ui = new URL('../../', import.meta.url);
  const config = await loadConfigFromFile(
    { command: 'build', mode: 't3' }, fileURLToPath(new URL('vite.config.ts', ui)),
    fileURLToPath(ui), 'silent', undefined, 'runner',
  );
  const plugin = config.config.plugins.find(plugin => plugin.name === 'hoh-t3-entry');
  const transform = async source => {
    const path = fileURLToPath(new URL('src/t3/base/' + source, ui));
    return (await plugin.transform(await readFile(path, 'utf8'), path)).code;
  };
  const [chat, composer, commands, scheduler] = await Promise.all([
    transform('web/components/ChatView.tsx'),
    transform('web/components/chat/useComposerSend.ts'),
    transform('client-runtime/operations/commands.ts'),
    transform('client-runtime/state/threadCommands.ts'),
  ]);
  assert.match(chat, /if \(immediateStop\) \+\+composerSendGeneration\(sendInFlightRef\).current;\s+const result = await interruptThreadTurn/);
  assert.match(composer, /const turnAttachmentsResult = await settlePromise[\s\S]*?if \(kimiSend && !isCurrentSend\(\)\) \{\s+discardStoppedSend\(\);\s+return;/);
  assert.match(commands, /const attachments = yield\* persistAttachments\([\s\S]*?\);\s+if \(input.isCurrentSend\?\.\(\) === false\) return yield\* Effect.interrupt/);
  assert.match(scheduler, /execute: interruptTurn,\s+scheduler,\s+concurrency: \{\s+\.\.\.concurrency,\s+key: \(command\) => command\.input\.immediateStop \|\| command\.input\.nativeSubagentRunId !== undefined\s+\? JSON.stringify\(\[command\.environmentId, command\.input\.threadId, "stop"\]\)\s+: concurrency\.key\(command\)/);
});

test('a picture: T3 gives the bytes, the host keeps them, the message carries them to the engine before the text', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const persisted = await client.call('assets.persistChatAttachments', { threadId: 'chat-img', messageId: 'm-1', attachments: [upload()] });
  // T3's ChatImageAttachment: no bytes and no path go back to the page.
  assert.deepEqual(persisted, { attachments: [{ type: 'image', id: 'img-1', name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES }] });
  await newThread(client, 'chat-img');
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-img' });
  await thread.until(value => value.kind === 'snapshot');
  await client.call('orchestration.dispatchCommand', dispatch('chat-img', 'm-1', 'what is on it?', persisted.attachments));
  const prompt = sent(engine, 'session/prompt').at(-1).params;
  assert.deepEqual(prompt.contentBlocks, [
    { type: 'image', data: PNG, mimeType: 'image/png', name: 'red.png' },
    { type: 'text', text: 'what is on it?' },
  ]);
  // The chat shows the picture with the message (T3 hands its local preview over to it), once.
  const shown = await thread.until(value => value.kind === 'snapshot' && value.projection.messages.length === 1 && value.projection.runs[0]?.status === 'running');
  assert.deepEqual(shown.projection.messages[0].attachments, persisted.attachments);
  await new Promise(resolve => setTimeout(resolve, 10));
  const echoed = await client.call('orchestration.getThreadProjection', { threadId: 'chat-img' });
  assert.equal(echoed.messages.filter(message => message.role === 'user').length, 1);
  // A picture alone goes without an empty text block. The bytes are not kept once the engine has them.
  await client.call('assets.persistChatAttachments', { threadId: 'chat-img', messageId: 'm-2', attachments: [upload({ id: 'img-2' })] });
  await client.call('orchestration.dispatchCommand', dispatch('chat-img', 'm-2', '', [{ type: 'image', id: 'img-2', name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES }]));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks.map(block => block.type), ['image']);
  const again = await client.request('orchestration.dispatchCommand', dispatch('chat-img', 'm-3', 'again', persisted.attachments));
  assert.match(failureOf(again).message, /no longer here/);
});

test('an attached image context link stays in the conversation but is not duplicated in Claude text', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  await client.call('assets.persistChatAttachments', { threadId: 'chat-ref', messageId: 'm-ref', attachments: [upload()] });
  await newThread(client, 'chat-ref');
  const text = 'Describe this\n![red.png](t3-context://v1/image/image_img-1)';
  await client.call('orchestration.dispatchCommand', dispatch('chat-ref', 'm-ref', text, [{ type: 'image', id: 'img-1', name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES }]));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [
    { type: 'image', data: PNG, mimeType: 'image/png', name: 'red.png' },
    { type: 'text', text: 'Describe this' },
  ]);
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-ref' });
  assert.equal(projection.messages.find(message => message.role === 'user').text, text);
});

test('an image-only chat keeps its image label across a restart until a text prompt can name it', async t => {
  const { ATTACHMENT_ONLY_BOOTSTRAP_PROMPT } = mod.context;
  const engine = new FakeEngine();
  const data = new Map();
  const storage = { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, value) };
  const { host, client } = connect(engine, { storage });
  t.after(() => host.stop());
  const threadId = 'image-title';
  const admitted = Promise.withResolvers();
  const unsubscribe = await engine.subscribe(({ method, params }) => {
    if (method === 'session.event' && params.sessionId === threadId && params.event.type === 'user/message') admitted.resolve();
  });
  t.after(unsubscribe);
  const { attachments } = await client.call('assets.persistChatAttachments', { threadId, messageId: 'image', attachments: [upload()] });
  const launched = await client.call('orchestration.launchThread', {
    commandId: 'image-title-launch', threadId, projectId: 'hoh-project', title: 'Attached image', generateTitle: true,
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'image', text: ATTACHMENT_ONLY_BOOTSTRAP_PROMPT, attachments },
  });
  assert.equal(launched.projection.thread.title, 'Attached image');
  assert.equal(sent(engine, 'hoh/executor/title/generate').length, 0);
  assert.equal(sent(engine, 'session/prompt').at(-1).params.contentBlocks.at(-1).text, ATTACHMENT_ONLY_BOOTSTRAP_PROMPT);
  await admitted.promise;
  const rename = assert.rejects(host.chatTitles.rename(threadId), /not enough context/);
  await client.call('orchestration.getThreadProjection', { threadId });
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await rename;
  assert.equal(sent(engine, 'hoh/executor/title/generate').length, 0);
  host.stop();

  const restartedEngine = new FakeEngine({ store: engine.store });
  restartedEngine.store.get(threadId).title = '[User attached one';
  const request = restartedEngine.request.bind(restartedEngine);
  restartedEngine.request = (method, params) => {
    if (method !== 'hoh/executor/title/generate') return request(method, params);
    restartedEngine.requests.push({ method, params });
    return Promise.resolve({ title: 'Login Redirect' });
  };
  const restarted = connect(restartedEngine, { storage });
  t.after(() => restarted.host.stop());
  assert.equal((await restarted.client.call('orchestration.getThreadProjection', { threadId })).thread.title, 'Attached image');
  const stream = await restarted.client.stream('orchestration.subscribeThread', { threadId });
  await stream.until(value => value.kind === 'snapshot');
  await restarted.client.call('orchestration.dispatchCommand', dispatch(threadId, 'text', 'Fix login redirect'));
  await tick(5);
  restartedEngine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  await stream.until(value => value.projection?.thread.title === 'Login Redirect');
  assert.deepEqual(sent(restartedEngine, 'hoh/executor/title/generate').map(({ params }) => [params.executor, params.sessionId]), [['codex', threadId]]);
});

test('clipboard tokens are matched by their draft context IDs on launch and follow-up', async t => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  t.after(() => host.stop());
  const threadId = 'chat-clipboard';
  for (const messageId of ['first', 'follow-up']) {
    const { attachments } = await client.call('assets.persistChatAttachments', {
      threadId, messageId, attachments: [upload({ id: 'img-minted-' + messageId })],
    });
    const clipboardRef = '![clipboard.png](t3-context://v1/image/image_draft-' + messageId + ')';
    const unmatched = '![other.png](t3-context://v1/image/image_other)';
    const text = 'Describe this ' + unmatched + '\n' + clipboardRef;
    const context = { version: 1, records: [
      { ...attachments[0], kind: 'image', version: 1, contextId: 'image_draft-' + messageId, attachmentId: attachments[0].id },
      { kind: 'image', contextId: 'image_other', attachmentId: 'unused-upload' },
    ] };
    if (messageId === 'first') {
      await client.call('orchestration.launchThread', {
        commandId: 'launch-clipboard', threadId, title: 'Clipboard', projectId: 'hoh-project',
        modelSelection: { instanceId: 'codex', model: 'gpt-6' },
        initialMessage: { messageId, text, attachments, context },
      });
    } else {
      await client.call('orchestration.dispatchCommand', { ...dispatch(threadId, messageId, text, attachments), context });
    }
    assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [
      { type: 'image', data: PNG, mimeType: 'image/png', name: 'red.png' },
      { type: 'text', text: 'Describe this ' + unmatched },
    ]);
  }
  assert.deepEqual(engine.starts.map(start => start.executor), ['codex', 'codex']);
});

test('a picture too big, of another type, or not what it says is refused with T3\'s words; nothing reaches the engine', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const cases = [
    [upload({ sizeBytes: 10 * 1024 * 1024 + 1 }), /too large to attach: a picture can be up to 10 MiB/],
    [upload({ mimeType: 'image/svg+xml', dataUrl: `data:image/svg+xml;base64,${PNG}` }), /not a supported image type\. Attach GIF, JPEG, PNG, or WebP/],
    [upload({ mimeType: 'image/heic', dataUrl: `data:image/heic;base64,${PNG}` }), /not a supported image type/],
    [upload({ dataUrl: `data:image/jpeg;base64,${PNG}` }), /invalid image payload/],
    [upload({ sizeBytes: PNG_BYTES + 1 }), /size does not match its payload/],
    [upload({ dataUrl: 'data:image/png;base64,%%%%' }), /not valid base64/],
    [{ ...upload(), type: 'file' }, /through the upload endpoint/],
  ];
  for (const [attachment, message] of cases) {
    const refused = await client.request('assets.persistChatAttachments', { threadId: 't', messageId: 'm', attachments: [attachment] });
    assert.equal(failureOf(refused)._tag, 'PersistChatAttachmentsError');
    assert.match(failureOf(refused).message, message, JSON.stringify(attachment).slice(0, 80));
  }
  const many = Array.from({ length: 101 }, (_, index) => upload({ id: 'img-' + index }));
  assert.match(failureOf(await client.request('assets.persistChatAttachments', { threadId: 't', messageId: 'm', attachments: many })).message, /up to 100 files/);
  // A file T3 staged elsewhere, or a picture never given here, is not sent.
  await newThread(client, 'chat-file');
  const file = await client.request('orchestration.dispatchCommand', dispatch('chat-file', 'm-f', 'read it', [{ type: 'file', id: 'f-1', name: 'a.txt', mimeType: 'text/plain', sizeBytes: 3 }]));
  assert.match(failureOf(file).message, /The attachment a.txt is no longer here/);
  assert.equal(sent(engine, 'session/prompt').length, 0);
});

test('@ lists a folder project\'s files; "No project" is empty and an engine refusal stays visible as an error', async () => {
  const engine = new FakeEngine();
  engine.files = [
    { path: 'src', kind: 'directory' },
    { path: 'src/main.ts', kind: 'file' },
    { path: 'logo.png', kind: 'file' },
    { path: '../.env', kind: 'file' },
    { path: 'src/../.env', kind: 'file' },
    { path: '/etc/passwd', kind: 'file' },
    { path: ' /etc/passwd', kind: 'file' },
    { path: 'src/main.ts ', kind: 'file' },
    { path: '\\etc\\passwd', kind: 'file' },
  ];
  const { client } = connect(engine);
  // No project: nothing is asked of the engine.
  assert.deepEqual(await client.call('projects.searchEntries', { cwd: DEFAULT_FOLDER, query: '', limit: 80 }), { entries: [], truncated: false });
  assert.equal(sent(engine, 'hoh/workspace/entries').length, 0);
  // A folder the engine does not know (a project added before it learned project folders) is a real search failure.
  engine.folders.add('/home/person/Projects/old');
  await client.call('projects.mutate', { type: 'project.create', commandId: 'co', projectId: 'p-old', title: 'old', workspaceRoot: '/home/person/Projects/old', createWorkspaceRootIfMissing: false, defaultModelSelection: null });
  engine.projectFolders.delete('/home/person/Projects/old');
  const refused = await client.request('projects.searchEntries', { cwd: '/home/person/Projects/old', query: 'src', limit: 80 });
  assert.equal(failureOf(refused)._tag, 'ProjectSearchEntriesError');
  assert.match(failureOf(refused).message, /not a folder this engine knows/);
  // "Add project" tells the engine the folder: `@` answers before the project's first chat.
  await siteProject(client);
  assert.deepEqual(sent(engine, 'hoh/workspace/add').at(-1).params, { cwd: SITE });
  const found = await client.call('projects.searchEntries', { cwd: SITE + '/', query: 'src', limit: 80 });
  assert.deepEqual(found, { entries: [{ path: 'src', kind: 'directory' }, { path: 'src/main.ts', kind: 'file' }], truncated: false });
  assert.deepEqual(sent(engine, 'hoh/workspace/entries').at(-1).params, { cwd: SITE, query: 'src', limit: 80 });
  assert.deepEqual((await client.call('projects.searchEntries', { cwd: SITE, query: '', limit: 80, kind: 'directory' })).entries, [{ path: 'src', kind: 'directory' }]);
  assert.deepEqual((await client.call('projects.searchEntries', { cwd: SITE, query: '', limit: 80, imageOnly: true })).entries, [{ path: 'logo.png', kind: 'file' }]);
  assert.deepEqual((await client.call('projects.searchEntries', { cwd: SITE, query: '', limit: 80 })).entries, [
    { path: 'src', kind: 'directory' }, { path: 'src/main.ts', kind: 'file' }, { path: 'logo.png', kind: 'file' },
  ]);
  // A successful engine response with no matches is still a normal empty result.
  assert.deepEqual(await client.call('projects.searchEntries', { cwd: SITE, query: 'missing-name', limit: 80 }), { entries: [], truncated: false });
  // A folder that is not a project is not passed on.
  const before = sent(engine, 'hoh/workspace/entries').length;
  assert.deepEqual(await client.call('projects.searchEntries', { cwd: '/home/person/.config', query: '', limit: 80 }), { entries: [], truncated: false });
  assert.equal(sent(engine, 'hoh/workspace/entries').length, before);
});

test('@ search errors stay distinct from empty results and a retry can return files', async () => {
  const engine = new FakeEngine();
  engine.files = [{ path: 'src/main.ts', kind: 'file' }];
  const request = engine.request.bind(engine);
  let failOnce = true;
  engine.request = (method, params) => {
    if (method === 'hoh/workspace/entries' && failOnce) {
      failOnce = false;
      return Promise.reject(new Error('Workspace permission was denied'));
    }
    return request(method, params);
  };
  const { client } = connect(engine);
  await siteProject(client);
  const input = { cwd: SITE, query: 'src', limit: 80 };

  const first = await client.request('projects.searchEntries', input);
  assert.equal(failureOf(first)._tag, 'ProjectSearchEntriesError');
  assert.match(failureOf(first).message, /Workspace permission was denied/);

  // This is the same request the menu's single Retry search action issues.
  assert.deepEqual(await client.call('projects.searchEntries', input), {
    entries: [{ path: 'src/main.ts', kind: 'file' }], truncated: false,
  });
});

test('skill preview reads the exact provider catalog ID and reports an unavailable source', async t => {
  const engine = new FakeEngine();
  const previewId = 'c'.repeat(64);
  const contents = '<img src="https://invalid.example/preview.png">\n$(touch no-tool)';
  engine.commandCatalogs = {
    codex: { skills: [{ name: 'review', previewId }] },
    pi: { skills: [{ name: 'ship', previewId: 'd'.repeat(64) }] },
    claude: { skills: [{ name: 'review' }] },
  };
  const previews = [];
  const original = engine.request.bind(engine);
  engine.request = async (method, params) => {
    if (method === 'hoh/executor/skill/read') {
      previews.push(params);
      return { contents };
    }
    return original(method, params);
  };
  const { host, client } = connect(engine);
  t.after(() => { client.close(); host.stop(); });

  const catalogs = await client.call('server.refreshProviders', { cwd: DEFAULT_FOLDER, workspaceSnapshotsOnDemand: true });
  const path = id => catalogs.providers.find(provider => provider.instanceId === id).workspaceSnapshots[0].skills[0].path;
  assert.equal(await host.home.readSkillInstructions(path('codex')), contents);
  assert.equal(await host.home.readSkillInstructions(path('pi')), contents);
  assert.deepEqual(previews, [
    { executor: 'codex', cwd: DEFAULT_FOLDER, skillId: previewId },
    { executor: 'pi', cwd: DEFAULT_FOLDER, skillId: 'd'.repeat(64) },
  ]);
  await assert.rejects(host.home.readSkillInstructions(path('claudeAgent')), /did not report an instruction file/);
  await assert.rejects(host.home.readSkillInstructions('/tmp/SKILL.md'), /did not report an instruction file/);
  assert.equal(previews.length, 2);
  assert.equal(sent(engine, 'session/prompt').length, 0);
});

test('/ and $ before the first turn: the folder\'s snapshot is what Claude declared; $skill goes as /skill', async () => {
  const engine = new FakeEngine();
  engine.commands = [{ name: 'review', description: 'Review a pull request', argumentHint: '[pr]' }, { name: 'init' }];
  engine.skills = [{ name: 'release-notes', description: 'Write the release notes' }];
  const { client } = connect(engine);
  const refreshed = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: DEFAULT_FOLDER, workspaceSnapshotsOnDemand: true });
  const [provider] = refreshed.providers;
  assert.equal(provider.instanceId, 'claudeAgent');
  const [snapshot] = provider.workspaceSnapshots;
  assert.equal(snapshot.cwd, DEFAULT_FOLDER);
  assert.equal(snapshot.slashCommandsPending, undefined);
  assert.deepEqual(snapshot.slashCommands, [{ name: 'review', description: 'Review a pull request', input: { hint: '[pr]' } }, { name: 'init' }]);
  assert.deepEqual(snapshot.skills, [{ name: 'release-notes', path: 'hoh-skill:release-notes', enabled: true, description: 'Write the release notes' }]);
  assert.equal(sent(engine, 'session/prompt').length, 0);
  assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'claude', cwd: DEFAULT_FOLDER });

  await newThread(client, 'chat-skill');
  const thread = await client.stream('orchestration.subscribeThread', { threadId: 'chat-skill' });
  await thread.until(value => value.kind === 'snapshot');
  await client.call('orchestration.dispatchCommand', dispatch('chat-skill', 'm-s', '$release-notes for v2, not $5k or $unknown'));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [{ type: 'text', text: '/release-notes for v2, not $5k or $unknown' }]);
  await new Promise(resolve => setTimeout(resolve, 10));
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-skill' });
  // The person's words stay as typed, and the engine's echo is the same message.
  assert.deepEqual(projection.messages.filter(message => message.role === 'user').map(message => message.text), ['$release-notes for v2, not $5k or $unknown']);

  // Claude's session owns inline dispatch so the last known skill can begin its own native block.
  await newThread(client, 'chat-inline-skill');
  await client.call('orchestration.dispatchCommand', dispatch('chat-inline-skill', 'm-inline', 'Check $release-notes with $unknown'));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [{ type: 'text', text: 'Check $release-notes with $unknown' }]);

  // Claude could not be asked: T3's pending snapshot, which it asks for again later.
  engine.commandsFail = true;
  const pending = await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: DEFAULT_FOLDER });
  assert.equal(pending.providers[0].workspaceSnapshots[0].slashCommandsPending, true);
  assert.deepEqual(pending.providers[0].workspaceSnapshots[0].slashCommands, []);
  // Without a folder the answer is the machine's provider, as before.
  assert.equal((await client.call('server.refreshProviders', {})).providers[0].workspaceSnapshots, undefined);
});

test('Codex and Pi use the selected harness catalog and native skill syntax', async () => {
  const engine = new FakeEngine({
    piDiscovery: {
      executor: 'pi', installed: true, version: '1.6.1', versionStatus: 'supported',
      auth: 'unknown', models: [{ id: 'local/demo', isDefault: true }],
    },
  });
  engine.commandCatalogs = {
    codex: { skills: [{ name: 'repo-review', description: 'Review changes' }] },
    pi: { skills: [{ name: 'ship' }], commands: [{ name: 'summary' }] },
  };
  const restored = engine.seed('chat-restored-skill', 'Previous Pi chat', [
    ['user/message', { id: 'earlier', source: { kind: 'user' }, content: [{ type: 'text', text: 'Earlier turn' }] }],
  ]);
  Object.assign(restored, { executor: 'pi', model: 'local/demo' });
  const { client, host } = connect(engine);
  try {
    const catalog = async (instanceId, cwd) => {
      const { providers } = await client.call('server.refreshProviders', { instanceId, cwd });
      return providers[0].workspaceSnapshots[0];
    };
    const fresh = await catalog('codex', '~/Documents/HoH');
    assert.deepEqual(fresh.skills.map(skill => skill.name), ['repo-review']);
    assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'codex' });

    await siteProject(client);
    const pi = await catalog('pi', SITE);
    assert.deepEqual(pi.skills.map(skill => skill.name), ['ship']);
    assert.deepEqual(pi.slashCommands.map(command => command.name), ['summary']);
    assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'pi', cwd: SITE });
    assert.equal(sent(engine, 'session/prompt').length, 0);

    const cases = [
      ['codex', 'gpt-6-sol', 'hoh-project', 'Please £repo-review, then $unknown', 'Please £repo-review, then $unknown'],
      ['codex', 'gpt-6-sol', 'hoh-project', 'Please £repo-review and $ship', 'Please $repo-review and $ship'],
      ['pi', 'local/demo', 'p-site', '$ship release with $repo-review', '/skill:ship release with $repo-review'],
      ['pi', 'local/demo', 'p-site', '/summary the release', '/summary the release'],
    ];
    for (const [index, [instanceId, model, projectId, text, nativeText]] of cases.entries()) {
      await client.call('orchestration.launchThread', {
        commandId: 'launch-skills-' + index, threadId: 'chat-skills-' + index, projectId,
        modelSelection: { instanceId, model }, runtimeMode: 'full-access', interactionMode: 'default',
        workspaceStrategy: { type: 'root' },
        initialMessage: { messageId: 'msg-' + index, text, attachments: [] },
      });
      const prompt = sent(engine, 'session/prompt').at(-1).params;
      assert.equal(engine.store.get(prompt.sessionId).executor, instanceId);
      assert.deepEqual(prompt.contentBlocks, [{ type: 'text', text: nativeText }]);
    }

    await client.call('orchestration.getThreadProjection', { threadId: 'chat-restored-skill' });
    const scratch = await catalog('pi', DEFAULT_FOLDER);
    assert.deepEqual(scratch.skills.map(skill => skill.name), ['ship']);
    await client.call('orchestration.dispatchCommand', dispatch('chat-restored-skill', 'msg-restored', '$ship the next release'));
    const restoredPrompt = sent(engine, 'session/prompt').at(-1).params;
    assert.equal(restoredPrompt.sessionId, 'chat-restored-skill');
    assert.deepEqual(restoredPrompt.contentBlocks, [{ type: 'text', text: '/skill:ship the next release' }]);
  } finally {
    client.close();
    host.stop();
  }
});

test('/ and $ in a fresh window: "No project" asks for the engine\'s own folder and learns it; a new project is asked by its folder', async () => {
  const engine = new FakeEngine();
  engine.commands = [{ name: 'review' }];
  engine.skills = [{ name: 'release-notes' }];
  const { client } = connect(engine);
  const config = await client.call('server.getConfig', {});
  // Before any chat the host does not know the engine's folder: T3's "No project" shows a placeholder.
  assert.equal(config.scratchWorkspaceRoot, '~/Documents/HoH');
  const first = (await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: '~/Documents/HoH', workspaceSnapshotsOnDemand: true })).providers[0].workspaceSnapshots[0];
  assert.deepEqual([first.cwd, first.slashCommands.map(command => command.name), first.skills.map(skill => skill.name)], ['~/Documents/HoH', ['review'], ['release-notes']]);
  assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'claude' });
  assert.equal((await client.call('server.getConfig', {})).scratchWorkspaceRoot, DEFAULT_FOLDER);
  // A $skill in "No project" goes as /skill.
  await newThread(client, 'chat-plain');
  await client.call('orchestration.dispatchCommand', dispatch('chat-plain', 'm-p', '$release-notes now'));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [{ type: 'text', text: '/release-notes now' }]);
  // A project just added: its folder, before its first chat.
  await siteProject(client);
  const site = (await client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd: SITE, workspaceSnapshotsOnDemand: true })).providers[0].workspaceSnapshots[0];
  assert.equal(site.slashCommandsPending, undefined);
  assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'claude', cwd: SITE });
});

test('/ and $ in "No project" of the desktop (the engine runs in its own data): pending until a chat names the folder, then asked by it', async () => {
  const engine = new FakeEngine();
  engine.defaultIsData = true;
  engine.commands = [{ name: 'review' }];
  const { client } = connect(engine);
  const ask = cwd => client.call('server.refreshProviders', { instanceId: 'claudeAgent', cwd, workspaceSnapshotsOnDemand: true }).then(answer => answer.providers[0].workspaceSnapshots[0]);
  const before = await ask('~/Documents/HoH');
  assert.deepEqual([before.slashCommandsPending, before.slashCommands], [true, []]);
  assert.equal((await client.call('server.getConfig', {})).scratchWorkspaceRoot, '~/Documents/HoH');
  await newThread(client, 'chat-plain');
  await client.call('orchestration.dispatchCommand', dispatch('chat-plain', 'm-p', 'hello'));
  assert.equal((await client.call('server.getConfig', {})).scratchWorkspaceRoot, DEFAULT_FOLDER);
  const after = await ask(DEFAULT_FOLDER);
  assert.deepEqual(after.slashCommands.map(command => command.name), ['review']);
  assert.deepEqual(sent(engine, 'hoh/executor/commands').at(-1).params, { executor: 'claude', cwd: DEFAULT_FOLDER });
});

test('Add project: the engine is told the folder and names it as it resolved it; its refusal fails the add in English', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine);
  const project = await client.call('projects.mutate', { type: 'project.create', commandId: 'ch', projectId: 'p-docs', title: 'Docs', workspaceRoot: '~/Documents', createWorkspaceRootIfMissing: false, defaultModelSelection: null });
  assert.equal(project.workspaceRoot, '/home/person/Documents');
  assert.deepEqual(sent(engine, 'hoh/workspace/add').at(-1).params, { cwd: '~/Documents' });
  // The same folder typed another way is already a project.
  const twice = await client.request('projects.mutate', { type: 'project.create', commandId: 'c2', projectId: 'p-docs-2', title: 'Docs', workspaceRoot: '/home/person/Documents', createWorkspaceRootIfMissing: false, defaultModelSelection: null });
  assert.match(failureOf(twice).message, /already a project/);
  engine.refuseFolder = true;
  const refused = await client.request('projects.mutate', { type: 'project.create', commandId: 'c3', projectId: 'p-site', title: 'site', workspaceRoot: SITE, createWorkspaceRootIfMissing: false, defaultModelSelection: null });
  assert.equal(failureOf(refused)._tag, 'ProjectMutationError');
  assert.match(failureOf(refused).message, /cannot be a project: You declined this in the HoH confirmation window\./);
  const shell = await client.stream('orchestration.subscribeShell', {});
  assert.deepEqual((await shell.until(value => value.kind === 'snapshot')).snapshot.projects.map(p => p.id), ['p-docs']);
});

test('a picture T3 uploads: an address for it, its bytes there, the message carries them; another type, size or address is refused', async () => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  const png = Buffer.from(PNG, 'base64');
  const announce = (fields = {}) => client.call('attachments.createUploadUrl', { name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES, ...fields });
  const minted = await announce();
  assert.match(minted.relativeUrl, /^\/api\/attachments\/upload\/img-[\w.-]+$/);
  assert.equal(minted.relativeUrl, `/api/attachments/upload/${minted.attachmentId}`);
  // The bytes of another type or size, or to an address never given or already used: refused.
  assert.equal((await host.receiveUpload('/api/attachments/upload/img-never', 'image/png', new Blob([png]))).status, 404);
  const wrongType = await announce();
  assert.equal((await host.receiveUpload(wrongType.relativeUrl, 'image/jpeg', new Blob([png]))).status, 415);
  const wrongSize = await announce();
  assert.equal((await host.receiveUpload(wrongSize.relativeUrl, 'image/png', new Blob([png.subarray(1)]))).status, 400);
  assert.equal((await host.receiveUpload(minted.relativeUrl, 'image/png', new Blob([png]))).status, 204);
  assert.equal((await host.receiveUpload(minted.relativeUrl, 'image/png', new Blob([png]))).status, 404);
  // T3 checks an uploaded picture before sending: held here, or T3's "not found" (it uploads again).
  const verified = await client.call('assets.createUrl', { resource: { _tag: 'attachment', attachmentId: minted.attachmentId } });
  assert.match(verified.relativeUrl, /^blob:/);
  assert.equal(Buffer.from(await (await fetch(verified.relativeUrl)).arrayBuffer()).toString('base64'), PNG);
  const lost = await client.request('assets.createUrl', { resource: { _tag: 'attachment', attachmentId: wrongType.attachmentId } });
  assert.equal(failureOf(lost)._tag, 'AssetAttachmentNotFoundError');
  // T3's server refusals for what cannot be a picture for Claude.
  for (const [fields, words] of [
    [{ type: 'file', name: 'report.pdf', mimeType: 'application/pdf', sizeBytes: 50 * 1024 * 1024 + 1 }, /too large to attach: a file can be up to 50 MiB/],
    [{ name: 'logo.svg', mimeType: 'image/svg+xml' }, /'logo.svg' is not a supported image type/],
    [{ name: 'huge.png', sizeBytes: 10 * 1024 * 1024 + 1 }, /'huge.png' is too large to attach/],
  ]) {
    const refused = await client.request('attachments.createUploadUrl', { name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES, ...fields });
    assert.equal(failureOf(refused)._tag, 'EnvironmentAuthorizationError');
    assert.match(failureOf(refused).message, words);
  }
  // A removed picture is gone.
  const removed = await announce();
  await client.call('attachments.delete', { attachmentId: removed.attachmentId });
  assert.equal((await host.receiveUpload(removed.relativeUrl, 'image/png', new Blob([png]))).status, 404);
  // The message names the upload; the engine gets the picture's bytes before the text.
  await newThread(client, 'chat-up');
  await client.call('orchestration.dispatchCommand', dispatch('chat-up', 'm-up', 'What is this?', [{ type: 'image', id: minted.attachmentId, name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES }]));
  assert.deepEqual(sent(engine, 'session/prompt').at(-1).params.contentBlocks, [
    { type: 'image', data: PNG, mimeType: 'image/png', name: 'red.png' },
    { type: 'text', text: 'What is this?' },
  ]);
  // T3 normally deletes the completed upload slot after send. The sent message, not that slot,
  // owns the preview; a later/reminted asset lookup must still return readable bytes.
  await client.call('attachments.delete', { attachmentId: minted.attachmentId });
  const reminted = await client.call('assets.createUrl', { resource: { _tag: 'attachment', attachmentId: minted.attachmentId } });
  assert.equal(reminted.relativeUrl, verified.relativeUrl);
  assert.equal(Buffer.from(await (await fetch(reminted.relativeUrl)).arrayBuffer()).toString('base64'), PNG);
  host.stop();
  await assert.rejects(fetch(reminted.relativeUrl));
});

test('a pasted file keeps its byte count, text chip, and original bytes after reopening the chat', async () => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine);
  const bytes = Buffer.from('Большой текст\n'.repeat(50_000));
  const mimeType = 'text/plain;charset=utf-8';
  const id = 'file-thread';
  const format = { type: 'file', name: 'pasted-text.txt', mimeType, sizeBytes: bytes.length };
  const upload = await client.call('attachments.createUploadUrl', format);
  const attachment = { ...format, id: upload.attachmentId, source: { _tag: 'pasted-text' } };
  const result = await host.receiveUpload(upload.relativeUrl, mimeType, new Blob([bytes]));
  assert.equal(result.status, 204);
  await newThread(client, id);
  const context = { version: 1, records: [{ kind: 'file', contextId: 'file_draft', attachmentId: attachment.id }] };
  const text = '[pasted-text.txt](t3-context://v1/file/file_draft) Кратко перескажи.';
  const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
  await client.call('orchestration.dispatchCommand', { ...dispatch(id, 'paste-1', text, [attachment]), context });
  const matchMessage = projection => projection?.messages?.find(message => message.text === text);
  await stream.until(frame => matchMessage(frame.projection));
  const prompt = sent(engine, 'session/prompt').at(-1).params.contentBlocks;
  assert.equal(prompt[0].data, bytes.toString('base64'));
  assert.deepEqual(prompt[0].display, { id: attachment.id, mimeType, pastedText: true, contextId: 'file_draft' });
  assert.equal(prompt[1].text, text);
  await tick(20);
  await client.call('attachments.delete', { attachmentId: attachment.id });
  host.stop();
  client.close();

  const reopened = connect(engine);
  try {
    const history = await reopened.host.readTimeline(id);
    const message = matchMessage(history.projection);
    assert.deepEqual(message.attachments, [attachment]);
    assert.equal(message.context.records[0].contextId, 'file_draft');
    const { relativeUrl } = await reopened.client.call('assets.createUrl', { resource: { _tag: 'attachment', attachmentId: attachment.id } });
    assert.deepEqual(Buffer.from(await (await fetch(relativeUrl)).arrayBuffer()), bytes);
    assert.deepEqual(sent(engine, 'session/attachment/read').map(request => request.params.offset), [0, 1024 * 1024]);
  } finally {
    reopened.host.stop();
    reopened.client.close();
  }
});

test('message limits are independent from the host-wide memory guard for other drafts', () => {
  const { uploadSlot, MAX_TOTAL_IMAGE_BYTES, MAX_ATTACHMENTS, MAX_KEPT_ATTACHMENT_BYTES, MAX_KEPT_ATTACHMENTS } = mod.composer;
  const input = { name: 'red.png', mimeType: 'image/png', sizeBytes: PNG_BYTES };
  assert(uploadSlot(input, { count: MAX_ATTACHMENTS, bytes: MAX_TOTAL_IMAGE_BYTES }, 1).slot,
    'one draft at its shared message limit must not consume another draft\'s budget');
  assert.match(uploadSlot(input, { count: MAX_KEPT_ATTACHMENTS, bytes: 0 }, 1).error, /too many unsent attachments/);
  assert.match(uploadSlot(input, { count: 0, bytes: MAX_KEPT_ATTACHMENT_BYTES }, 1).error, /too many unsent attachments/);
});

test('an external image snapshot requires confirmation and is confined to its chat and exact path', async () => {
  const path = '/tmp/hoh-qa/screenshot.png';
  const message = "Image unavailable: the file is outside this conversation's project.";
  const engine = new FakeEngine();
  engine.readImageAsset = async () => { throw new Error(message); };
  let approved = false;
  engine.confirmExternalImage = async input => {
    assert.deepEqual(input, { sessionId: 'chat-approved-image', path });
    return approved ? {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES, sourcePath: path,
      fileRevision: 'confirmed-image', decodeProfile: STATIC_PROFILE,
    } : null;
  };
  const { host, client } = connect(engine);
  try {
    await newThread(client, 'chat-approved-image');
    await newThread(client, 'chat-other-image');
    const read = (threadId, requested = path) => client.call('assets.createUrl', {
      resource: { _tag: 'media-file', threadId, path: requested },
    });
    await assert.rejects(read('chat-approved-image'));
    assert.equal(await host.showExternalImage('chat-approved-image', path), false);
    await assert.rejects(read('chat-approved-image'));
    approved = true;
    assert.equal(await host.showExternalImage('chat-approved-image', path), true);
    const preview = await read('chat-approved-image');
    assert.match(preview.relativeUrl, /^blob:/);
    assert.equal((await fetch(preview.relativeUrl)).headers.get('content-type'), 'image/png');
    await assert.rejects(read('chat-other-image'));
    await assert.rejects(read('chat-approved-image', path.replace('screenshot', 'other')));
  } finally {
    host.stop();
  }
});

test('a new conversation accepts its first-turn image before subscribe/create, then rebases it to the project folder', async () => {
  const engine = new FakeEngine();
  const originalRequest = engine.request.bind(engine);
  let announceDirectory;
  const directoryStarted = new Promise(resolve => { announceDirectory = resolve; });
  let releaseDirectory;
  const directoryGate = new Promise(resolve => { releaseDirectory = resolve; });
  const threadId = 'chat-first-local-image';
  engine.request = async (method, params) => {
    if (method === 'session/working-directory/get' && params.sessionId === threadId) {
      announceDirectory();
      await directoryGate;
    }
    return originalRequest(method, params);
  };
  const reads = [];
  engine.readImageAsset = async input => {
    reads.push(input);
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${SITE}/shots/test-image.png`, fileRevision: 'first-turn',
    };
  };
  const { host, client } = connect(engine);
  await siteProject(client);
  let imageSettled = false;
  const image = client.call('assets.createUrl', { resource: {
    _tag: 'media-file', threadId, path: '~/Documents/HoH/shots/test-image.png', hostOnly: true,
  } }).finally(() => { imageSettled = true; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.threadSinks.has(threadId), false, 'the media query really precedes draft subscription');
  assert.equal(host.creatingThreads.has(threadId), false, 'the media query really precedes thread.create');
  assert.equal(host.localImageContextWaiters.has(threadId), true);
  const thread = await client.stream('orchestration.subscribeThread', { threadId });
  const creating = client.call('orchestration.dispatchCommand', createThread(threadId, 'p-site'));
  await directoryStarted;
  assert.equal(imageSettled, false, 'the optimistic render remains loading while the folder is provisional');
  assert.equal(reads.length, 0, 'no native image read starts before the authoritative folder exists');
  assert.equal(host.localImageAttempts.has(threadId), false);
  assert.equal(host.localImageReservations.size, 0);
  assert.equal(host.localImageFailures.size, 0);

  releaseDirectory();
  await creating;
  await client.call('orchestration.dispatchCommand', dispatch(
    threadId, 'm-first-local-image', '![alt](shots/test-image.png)',
  ));
  const minted = await image;
  assert.match(minted.relativeUrl, /^blob:/);
  assert.deepEqual(reads, [{ sessionId: threadId, path: `${SITE}/shots/test-image.png` }]);
  assert.equal(host.localImageAttempts.get(threadId).length, 1);
  assert.equal(host.localImageFailures.size, 0);
  client.interrupt(thread);
  host.stop();
});

test('an unregistered image context expires without native reads, cache, or budget use', async () => {
  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async () => { reads++; throw new Error('must not read'); };
  const { host, client } = connect(engine, { localImageContextGraceMs: 10 });
  const refused = await client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'not-a-draft', path: 'shots/test-image.png', hostOnly: true,
  } });
  assert.equal(failureOf(refused)._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(reads, 0);
  assert.equal(host.localImageContextWaiters.size, 0);
  assert.equal(host.localImageContextInflight.size, 0);
  assert.equal(host.localImageAttempts.size, 0);
  assert.equal(host.localImageFailures.size, 0);
  host.stop();
});

test('a first image keeps its pre-registration identity while slow startup admits subscribe/create', async () => {
  const engine = new FakeEngine();
  const originalRequest = engine.request.bind(engine);
  let announceList;
  const listStarted = new Promise(resolve => { announceList = resolve; });
  let releaseList;
  const listGate = new Promise(resolve => { releaseList = resolve; });
  engine.request = async (method, params) => {
    if (method === 'session/list') {
      announceList();
      await listGate;
    }
    return originalRequest(method, params);
  };
  const reads = [];
  engine.readImageAsset = async input => {
    reads.push(input);
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/shots/test-image.png`, fileRevision: 'slow-start',
    };
  };
  const { host, client } = connect(engine);
  const threadId = 'chat-slow-start-image';
  const image = client.call('assets.createUrl', { resource: {
    _tag: 'media-file', threadId, path: '~/Documents/HoH/shots/test-image.png', hostOnly: true,
  } });
  await listStarted;
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  const creating = client.call('orchestration.dispatchCommand', createThread(threadId));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.threadSinks.has(threadId), true);
  assert.equal(reads.length, 0);
  releaseList();
  await creating;
  assert.match((await image).relativeUrl, /^blob:/);
  assert.deepEqual(reads, [{ sessionId: threadId, path: `${DEFAULT_FOLDER}/shots/test-image.png` }]);
  client.interrupt(stream);
  host.stop();
});

test('an existing nested project thread keeps its already-authoritative hostOnly path', async () => {
  const engine = new FakeEngine();
  engine.cwd = SITE;
  const reads = [];
  engine.readImageAsset = async input => {
    reads.push(input);
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: input.path, fileRevision: 'nested-project',
    };
  };
  const { host, client } = connect(engine);
  await newThread(client, 'chat-default-root');
  engine.folders.add(`${SITE}/nested`);
  await client.call('projects.mutate', {
    type: 'project.create', commandId: 'cp-nested', projectId: 'p-nested', title: 'nested',
    workspaceRoot: `${SITE}/nested`, createWorkspaceRootIfMissing: false, defaultModelSelection: null,
  });
  await newThread(client, 'chat-nested', 'p-nested');
  await client.call('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-nested', path: `${SITE}/nested/shots/test-image.png`, hostOnly: true,
  } });
  assert.deepEqual(reads, [{ sessionId: 'chat-nested', path: `${SITE}/nested/shots/test-image.png` }]);
  host.stop();
});

test('draft image waiters end on create failure, last unsubscribe, and host stop without native reads', async () => {
  const within = promise => Promise.race([
    promise,
    new Promise((_, reject) => setTimeout(() => reject(new Error('draft image request did not settle')), 250)),
  ]);
  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async () => { reads++; throw new Error('must not read'); };
  const originalRequest = engine.request.bind(engine);
  let releaseFailure;
  const failureGate = new Promise(resolve => { releaseFailure = resolve; });
  let announceFailure;
  const failureStarted = new Promise(resolve => { announceFailure = resolve; });
  engine.request = async (method, params) => {
    if (method === 'session/working-directory/get' && params.sessionId === 'chat-create-fails') {
      announceFailure();
      await failureGate;
      throw new Error('folder creation failed');
    }
    if (method === 'session/working-directory/get' && params.sessionId === 'chat-created-without-folder') {
      await originalRequest(method, params);
      return { cwd: null };
    }
    return originalRequest(method, params);
  };
  const { host, client } = connect(engine);
  const failedStream = await client.stream('orchestration.subscribeThread', { threadId: 'chat-create-fails' });
  const creation = client.request('orchestration.dispatchCommand', createThread('chat-create-fails'));
  await failureStarted;
  const waiting = client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-create-fails', path: 'shots/test-image.png', hostOnly: true,
  } });
  releaseFailure();
  assert.equal((await creation)._tag, 'Failure');
  assert.equal(failureOf(await within(waiting))._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(host.localImageContextWaiters.size, 0);
  assert.equal(host.failedLocalImageContexts.has('chat-create-fails'), true);
  const late = await within(client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-create-fails', path: 'shots/late.png', hostOnly: true,
  } }));
  assert.equal(failureOf(late)._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(reads, 0);
  client.interrupt(failedStream);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.failedLocalImageContexts.has('chat-create-fails'), false);

  const unsubscribed = await client.stream('orchestration.subscribeThread', { threadId: 'chat-draft-closes' });
  const closes = client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-draft-closes', path: 'shots/test-image.png', hostOnly: true,
  } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.localImageContextWaiters.has('chat-draft-closes'), true);
  client.interrupt(unsubscribed);
  assert.equal(failureOf(await within(closes))._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(host.localImageContextWaiters.has('chat-draft-closes'), false);

  const noFolderStream = await client.stream('orchestration.subscribeThread', { threadId: 'chat-created-without-folder' });
  await client.call('orchestration.dispatchCommand', createThread('chat-created-without-folder'));
  const noFolder = client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-created-without-folder', path: 'shots/test-image.png', hostOnly: true,
  } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.localImageContextWaiters.has('chat-created-without-folder'), true);
  client.interrupt(noFolderStream);
  assert.equal(failureOf(await within(noFolder))._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(host.localImageContextWaiters.has('chat-created-without-folder'), false);
  assert.equal(host.threadSinks.has('chat-created-without-folder'), false);
  const noFolderLate = await within(client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-created-without-folder', path: 'shots/late.png', hostOnly: true,
  } }));
  assert.equal(failureOf(noFolderLate)._tag, 'AssetWorkspaceContextNotFoundError');

  await client.stream('orchestration.subscribeThread', { threadId: 'chat-window-closes' });
  const stops = client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-window-closes', path: 'shots/test-image.png', hostOnly: true,
  } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.localImageContextWaiters.has('chat-window-closes'), true);
  host.stop();
  assert.equal(failureOf(await within(stops))._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(host.localImageContextWaiters.size, 0);
  assert.equal(reads, 0);
});

test('draft image context lookups deduplicate identical paths and bound distinct waiters', async () => {
  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async () => { reads++; throw new Error('must not read'); };
  const { host, client } = connect(engine);
  const threadId = 'chat-bounded-draft-images';
  const stream = await client.stream('orchestration.subscribeThread', { threadId });
  const request = path => client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId, path, hostOnly: true,
  } });
  const first = request('shots/one.png');
  const duplicate = request('shots/one.png');
  const second = request('shots/two.png');
  const third = request('shots/three.png');
  const deadline = Date.now() + 1_000;
  while (host.localImageContextWaiters.get(threadId)?.size !== 3 && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  assert.equal(host.localImageContextInflight.size, 3);
  assert.equal(host.localImageContextWaiters.get(threadId)?.size, 3);
  const overflow = await request('shots/four.png');
  assert.equal(failureOf(overflow)._tag, 'AssetWorkspaceAssetNotFoundError');
  assert.match(failureOf(overflow).detail, /too many project images are waiting/i);
  assert.equal(host.localImageContextInflight.size, 3);
  client.interrupt(stream);
  for (const result of await Promise.all([first, duplicate, second, third])) {
    assert.equal(failureOf(result)._tag, 'AssetWorkspaceContextNotFoundError');
  }
  assert.equal(host.localImageContextWaiters.size, 0);
  assert.equal(host.localImageContextInflight.size, 0);
  assert.equal(reads, 0);
  host.stop();
});

test('one transient unknown-folder read is refunded; a persistent one is counted and cached', async () => {
  const engine = new FakeEngine();
  const reads = new Map();
  let emptyFolder = false;
  const originalRequest = engine.request.bind(engine);
  engine.request = async (method, params) => method === 'session/working-directory/get'
    && params.sessionId === 'chat-folder-transient' && emptyFolder
    ? { cwd: null }
    : originalRequest(method, params);
  engine.readImageAsset = async ({ path }) => {
    const count = (reads.get(path) ?? 0) + 1;
    reads.set(path, count);
    if (path === 'shots/once.png' && count > 1) return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/${path}`, fileRevision: 'ready',
    };
    if (path === 'shots/no-folder.png') emptyFolder = true;
    throw new Error('Image unavailable: the conversation project folder is unknown.');
  };
  const { host, client } = connect(engine);
  const threadId = 'chat-folder-transient';
  await newThread(client, threadId);
  const resource = path => ({ _tag: 'media-file', threadId, path, hostOnly: true });
  const once = await client.call('assets.createUrl', { resource: resource('shots/once.png') });
  assert.match(once.relativeUrl, /^blob:/);
  assert.equal(reads.get('shots/once.png'), 2);
  assert.equal(host.localImageAttempts.get(threadId).length, 1, 'only the successful retry is charged');
  assert.equal(host.localImageFailures.size, 0);

  const persistent = await client.request('assets.createUrl', { resource: resource('shots/persistent.png') });
  assert.match(failureOf(persistent).detail, /project folder is unknown/i);
  assert.equal(reads.get('shots/persistent.png'), 2);
  assert.equal(host.localImageAttempts.get(threadId).length, 2, 'the second consecutive transient is charged');
  assert.equal(host.localImageFailures.size, 1);
  await client.request('assets.createUrl', { resource: resource('shots/persistent.png') });
  assert.equal(reads.get('shots/persistent.png'), 2, 'the persistent error uses the bounded negative cache');
  assert.equal(host.localImageAttempts.get(threadId).length, 2);

  const noFolder = await client.request('assets.createUrl', { resource: resource('shots/no-folder.png') });
  assert.match(failureOf(noFolder).detail, /project folder is unknown/i);
  assert.equal(reads.get('shots/no-folder.png'), 1, 'an absent refreshed cwd does not enter an unbounded retry');
  assert.equal(host.localImageAttempts.get(threadId).length, 3, 'the failed native read remains charged');
  await client.request('assets.createUrl', { resource: resource('shots/no-folder.png') });
  assert.equal(reads.get('shots/no-folder.png'), 1, 'the persistent error is cached negatively');
  host.stop();
});

test('a local reply image is minted only for its conversation and native failures keep a visible reason', async () => {
  const engine = new FakeEngine();
  const reads = [];
  let now = 1_000_000;
  engine.readImageAsset = async input => {
    reads.push(input);
    if (input.path.endsWith('missing.png')) throw new Error('Image unavailable: the file was not found.');
    return {
      dataBase64: PNG,
      mimeType: 'image/png',
      sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/shots/red.png`,
      fileRevision: 'dev:ino:size:time',
    };
  };
  const { host, client } = connect(engine, { now: () => now });
  await newThread(client, 'chat-local');
  const resource = { _tag: 'media-file', threadId: 'chat-local', path: 'shots/red.png', hostOnly: true };
  const first = await client.call('assets.createUrl', { resource });
  assert.match(first.relativeUrl, /^blob:/);
  assert.equal(first.sourcePath, `${DEFAULT_FOLDER}/shots/red.png`);
  assert.equal(first.fileRevision, 'dev:ino:size:time');
  assert.equal(Buffer.from(await (await fetch(first.relativeUrl)).arrayBuffer()).toString('base64'), PNG);
  // A remint after the reuse window revalidates, preserving the live URL for the same revision.
  now += 30_001;
  const second = await client.call('assets.createUrl', { resource });
  assert.equal(second.relativeUrl, first.relativeUrl);
  const alias = await client.call('assets.createUrl', { resource: { ...resource, path: 'shots/alias.png' } });
  assert.equal(alias.relativeUrl, first.relativeUrl, 'canonical source path deduplicates aliases');
  assert.deepEqual(reads, [
    { sessionId: 'chat-local', path: 'shots/red.png' },
    { sessionId: 'chat-local', path: 'shots/red.png' },
    { sessionId: 'chat-local', path: 'shots/alias.png' },
  ]);

  const other = await client.request('assets.createUrl', { resource: { ...resource, threadId: 'another-project' } });
  assert.equal(failureOf(other)._tag, 'AssetWorkspaceContextNotFoundError');
  assert.equal(reads.length, 3);
  const missing = await client.request('assets.createUrl', { resource: { ...resource, path: 'missing.png' } });
  assert.equal(failureOf(missing)._tag, 'AssetWorkspaceAssetNotFoundError');
  assert.match(failureOf(missing).detail, /file was not found/);
  const missingAgain = await client.request('assets.createUrl', { resource: { ...resource, path: 'missing.png' } });
  assert.match(failureOf(missingAgain).detail, /file was not found/);
  assert.equal(reads.length, 4, 'a native failure is cached negatively');
  host.stop();
  await assert.rejects(fetch(first.relativeUrl));
});

test('an explicit Files image refresh bypasses the recent cache once per token', async () => {
  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async ({ path }) => ({
    dataBase64: PNG,
    mimeType: 'image/png',
    sizeBytes: PNG_BYTES,
    sourcePath: `${DEFAULT_FOLDER}/${path}`,
    fileRevision: `revision-${++reads}`,
  });
  const { host, client } = connect(engine);
  await newThread(client, 'chat-files-refresh');
  const resource = {
    _tag: 'media-file',
    threadId: 'chat-files-refresh',
    path: `${DEFAULT_FOLDER}/notes/photo.png`,
  };
  const first = await client.call('assets.createUrl', { resource });
  const cached = await client.call('assets.createUrl', { resource });
  assert.equal(cached.relativeUrl, first.relativeUrl);
  assert.equal(reads, 1, 'ordinary remints retain the recent-read cache');

  const refreshedResource = { ...resource, manualRefreshToken: 'files-refresh-1' };
  const refreshed = await client.call('assets.createUrl', { resource: refreshedResource });
  assert.match(refreshed.relativeUrl, /^blob:/);
  assert.notEqual(refreshed.relativeUrl, first.relativeUrl);
  assert.equal(refreshed.fileRevision, 'revision-2');
  assert.equal(reads, 2, 'the explicit refresh reads new native bytes');

  const repeatedToken = await client.call('assets.createUrl', { resource: refreshedResource });
  assert.equal(repeatedToken.relativeUrl, refreshed.relativeUrl);
  assert.equal(reads, 2, 'replaying the same token does not read again');
  assert.equal(host.localImageAttempts.get('chat-files-refresh').length, 2);
  host.stop();
});

test('repeated previews reuse an image without spending the budget for new files', async () => {
  const engine = new FakeEngine();
  let now = 1_000_000;
  let reads = 0;
  let revision = 'initial';
  engine.readImageAsset = async ({ path }) => {
    reads++;
    return { dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/${path}`, fileRevision: revision };
  };
  const { host, client } = connect(engine, { now: () => now });
  await newThread(client, 'chat-preview-reuse');
  const call = path => client.call('assets.createUrl', {
    resource: { _tag: 'media-file', threadId: 'chat-preview-reuse', path, hostOnly: true },
  });
  try {
    const initial = await call('shots/repeated.png');
    for (let index = 0; index < 80; index++) {
      now += 100;
      assert.equal((await call('shots/repeated.png')).relativeUrl, initial.relativeUrl);
    }
    assert.equal(reads, 1);
    assert.notEqual((await call('shots/new.png')).relativeUrl, initial.relativeUrl);
    assert.equal(reads, 2);
    now += 30_001;
    revision = 'updated';
    const updated = await call('shots/repeated.png');
    assert.equal(updated.fileRevision, revision);
    assert.notEqual(updated.relativeUrl, initial.relativeUrl);
    assert.equal(reads, 3);
  } finally {
    host.stop();
  }
});

test('local reply image retention is bounded per conversation with a visible failure', async () => {
  let now = 1_000_000;
  const budget = overrides => mod.host.localImageRetentionFits({
    globalBytes: 0, globalEntries: 0, threadBytes: 0, threadEntries: 0,
    replacedBytes: 0, replacing: false, sizeBytes: 1, ...overrides,
  });
  assert.equal(budget({ globalEntries: 64 }), false, 'global entry limit');
  assert.equal(budget({ threadEntries: 32 }), false, 'conversation entry limit');
  assert.equal(budget({ globalBytes: 128 * 1024 * 1024 }), false, 'global byte limit');
  assert.equal(budget({ threadBytes: 64 * 1024 * 1024 }), false, 'conversation byte limit');
  assert.equal(budget({
    globalBytes: 128 * 1024 * 1024, globalEntries: 64,
    threadBytes: 64 * 1024 * 1024, threadEntries: 32,
    replacedBytes: 20 * 1024 * 1024, replacing: true, sizeBytes: 20 * 1024 * 1024,
  }), true, 'same-size replacement does not grow either budget');
  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async ({ path, sessionId }) => {
    reads++;
    const sourcePath = path.startsWith('aliases/foreign/')
      ? `${DEFAULT_FOLDER}/shots/foreign-${sessionId}.png`
      : `${DEFAULT_FOLDER}/${path}`;
    return {
      dataBase64: PNG,
      mimeType: 'image/png',
      sizeBytes: PNG_BYTES,
      sourcePath,
      fileRevision: `revision:${sourcePath}`,
    };
  };
  const { host, client } = connect(engine, { now: () => now });
  await newThread(client, 'chat-image-budget');
  let firstAtCapacity;
  for (let index = 0; index < 32; index++) {
    const result = await client.call('assets.createUrl', { resource: {
      _tag: 'media-file', threadId: 'chat-image-budget', path: `shots/${index}.png`, hostOnly: true,
    } });
    assert.match(result.relativeUrl, /^blob:/);
    if (index === 0) firstAtCapacity = result;
  }
  const overflow = await client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-image-budget', path: 'shots/overflow.png', hostOnly: true,
  } });
  assert.equal(failureOf(overflow)._tag, 'AssetWorkspaceAssetNotFoundError');
  assert.match(failureOf(overflow).detail, /too many project images/i);
  assert.equal(reads, 32, 'the retention budget is enforced before native I/O');
  for (let thread = 0; thread < 4; thread++) {
    const threadId = `chat-image-foreign-${thread}`;
    await newThread(client, threadId);
    for (let alias = 0; alias < 50; alias++) {
      await client.call('assets.createUrl', { resource: {
        _tag: 'media-file', threadId,
        path: `aliases/foreign/${thread}/${alias}.png`, hostOnly: true,
      } });
    }
  }
  assert.equal(reads, 232, '200 aliases from other conversations complete within their own identity sets');
  now += 30_001;
  const revalidateAtCapacity = await client.call('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-image-budget', path: 'shots/0.png', hostOnly: true,
  } });
  assert.equal(revalidateAtCapacity.relativeUrl, firstAtCapacity.relativeUrl);
  assert.equal(reads, 233, 'foreign alias churn cannot evict a retained conversation identity');
  host.stop();

  const byteEngine = new FakeEngine();
  let byteReads = 0;
  byteEngine.readImageAsset = async () => {
    byteReads++;
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/shots/0.png`, fileRevision: 'new',
    };
  };
  const { host: byteHost, client: byteClient } = connect(byteEngine);
  const byteThread = 'chat-image-byte-budget';
  await newThread(byteClient, byteThread);
  for (let index = 0; index < 4; index++) {
    const sourcePath = `${DEFAULT_FOLDER}/shots/${index}.png`;
    byteHost.localImageUrls.set(`${byteThread}\0${sourcePath}`, {
      url: `blob:retained-${index}`, revision: 'old', sourcePath,
      sizeBytes: 16 * 1024 * 1024, threadId: byteThread,
      decodeProfile: STATIC_PROFILE,
      requestKeys: new Map(index === 0 ? [[`${byteThread}\0shots/0.png`, null]] : []),
    });
  }
  byteHost.localImageBytes = 64 * 1024 * 1024;
  const byteRefresh = await byteClient.call('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: byteThread, path: 'shots/0.png', hostOnly: true,
  } });
  assert.match(byteRefresh.relativeUrl, /^blob:/);
  assert.equal(byteReads, 1, 'a retained key refreshes without speculative byte growth at the byte cap');
  byteHost.stop();
});

test('verified decoded and animation costs are retained before minting another project-image Blob', async () => {
  const zero = { canvasPixels: 0, decodedFramePixels: 0, animationPixelsPerSecond: 0, frameCount: 0 };
  const one = { canvasPixels: 1, decodedFramePixels: 1, animationPixelsPerSecond: 1, frameCount: 2 };
  assert.equal(mod.host.localImageDecodeRetentionFits({
    global: zero,
    thread: { ...zero, canvasPixels: 80_000_000 },
    replaced: zero, incoming: one,
  }), false, 'conversation canvas budget');
  assert.equal(mod.host.localImageDecodeRetentionFits({
    global: zero,
    thread: { ...zero, decodedFramePixels: 200_000_000 },
    replaced: zero, incoming: one,
  }), false, 'conversation aggregate frame-pixel budget');
  assert.equal(mod.host.localImageDecodeRetentionFits({
    global: zero,
    thread: { ...zero, animationPixelsPerSecond: 200_000_000 },
    replaced: zero, incoming: one,
  }), false, 'conversation animation-rate budget');

  const engine = new FakeEngine();
  let reads = 0;
  engine.readImageAsset = async ({ path, sessionId }) => ({
    dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
    sourcePath: `${DEFAULT_FOLDER}/${sessionId}/${path}`, fileRevision: `revision:${sessionId}:${path}`,
    decodeProfile: { canvasPixels: 40_000_000, decodedFramePixels: 40_000_000, animationPixelsPerSecond: 0, frameCount: 1 },
    readNumber: ++reads,
  });
  const { host, client } = connect(engine);
  for (const threadId of ['decode-a', 'decode-b', 'decode-c']) await newThread(client, threadId);
  let minted = 0;
  const createObjectURL = URL.createObjectURL;
  URL.createObjectURL = blob => { minted++; return createObjectURL(blob); };
  try {
    const payload = (threadId, path) => ({ resource: {
      _tag: 'media-file', threadId, path, hostOnly: true,
    } });
    const open = (threadId, path) => client.call('assets.createUrl', payload(threadId, path));
    const request = (threadId, path) => client.request('assets.createUrl', payload(threadId, path));
    for (const path of ['a.png', 'b.png']) assert.match((await open('decode-a', path)).relativeUrl, /^blob:/);
    const threadOverflow = await request('decode-a', 'c.png');
    assert.match(failureOf(threadOverflow).detail, /decoded-image or animation budget/i);
    for (const path of ['a.png', 'b.png']) assert.match((await open('decode-b', path)).relativeUrl, /^blob:/);
    const globalOverflow = await request('decode-c', 'a.png');
    assert.match(failureOf(globalOverflow).detail, /decoded-image or animation budget/i);
    assert.equal(minted, 4, 'over-budget native responses are rejected before Blob URL minting');
    assert.equal(reads, 6, 'compressed-byte and native-read budgets remain independent');
  } finally {
    URL.createObjectURL = createObjectURL;
    host.stop();
  }
});

test('identical local image reads in flight are combined and failure history is a bounded LRU', async () => {
  const engine = new FakeEngine();
  let release;
  let reads = 0;
  engine.readImageAsset = ({ path }) => {
    reads++;
    if (path === 'shots/shared.png') return new Promise(resolve => { release = resolve; });
    throw new Error(`Image unavailable: ${path} was not found.`);
  };
  const { host, client } = connect(engine);
  const threadIds = ['chat-image-cache', 'chat-image-cache-2', 'chat-image-cache-3'];
  for (const threadId of threadIds) await newThread(client, threadId);
  const resource = (path, threadId = threadIds[0]) => ({ _tag: 'media-file', threadId, path, hostOnly: true });
  const first = client.call('assets.createUrl', { resource: resource('shots/shared.png') });
  const second = client.call('assets.createUrl', { resource: resource('shots/shared.png') });
  while (!release) await new Promise(resolve => setImmediate(resolve));
  assert.equal(reads, 1, 'only one native read starts for an identical in-flight request');
  release({
    dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
    sourcePath: `${DEFAULT_FOLDER}/shots/shared.png`, fileRevision: 'shared',
  });
  assert.equal((await first).relativeUrl, (await second).relativeUrl);

  const failed = (path, threadId) => client.request('assets.createUrl', { resource: resource(path, threadId) });
  await failed('missing/first.png');
  await failed('missing/first.png');
  assert.equal(reads, 2, 'a repeated failure uses the negative cache');
  for (let index = 0; index < 128; index++) await failed(`missing/${index}.png`, threadIds[index % threadIds.length]);
  assert.equal(reads, 130);
  await failed('missing/first.png');
  assert.equal(reads, 131, 'the oldest failure is evicted from the 128-entry LRU');
  host.stop();
});

test('a burst of project images waits for read slots and loads without reopening the chat', async () => {
  const engine = new FakeEngine();
  const firstWave = [];
  const reads = [];
  engine.readImageAsset = async ({ sessionId, path }) => {
    reads.push({ sessionId, path });
    if (reads.length <= 6) await new Promise(resolve => firstWave.push(resolve));
    if (path === 'shots/missing.png') throw new Error('Image unavailable: the file was not found.');
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/${path}`, fileRevision: path,
    };
  };
  const { host, client } = connect(engine);
  const threadIds = ['chat-image-burst-a', 'chat-image-burst-b', 'chat-image-burst-c'];
  for (const threadId of threadIds) await newThread(client, threadId);
  const request = (threadId, path) => client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId, path, hostOnly: true,
  } });
  try {
    const missing = request(threadIds[0], 'shots/missing.png');
    const images = threadIds.flatMap(threadId => Array.from({ length: 4 }, (_, index) =>
      request(threadId, `shots/${index}.png`)));
    const duplicate = request(threadIds[0], 'shots/3.png');
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(reads.map(read => read.sessionId), [
      ...Array(3).fill(threadIds[0]), ...Array(3).fill(threadIds[1]),
    ]);

    for (const release of firstWave) release();
    assert.match(failureOf(await missing).detail, /file was not found/i);
    const results = await Promise.all(images);
    for (const result of results) assert.match(result.value.relativeUrl, /^blob:/);
    assert.equal((await duplicate).value.relativeUrl, results[3].value.relativeUrl);
    assert.equal(reads.length, 13, 'the queued duplicate shares its native read');
  } finally {
    for (const release of firstWave) release();
    host.stop();
  }
});

test('retained raw image identity slots are reserved before concurrent native reads', async () => {
  const engine = new FakeEngine();
  let reads = 0;
  let now = 2_000_000;
  let releaseConcurrent;
  engine.readImageAsset = async ({ path }) => {
    reads++;
    if (path.startsWith('concurrent/')) {
      return new Promise(resolve => { releaseConcurrent = () => resolve({
        dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
        sourcePath: `${DEFAULT_FOLDER}/shots/0.png`, fileRevision: 'revision:0',
      }); });
    }
    const canonical = path.startsWith('aliases/') ? 'shots/0.png' : path;
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/${canonical}`,
      fileRevision: canonical === 'shots/0.png' ? 'revision:0' : `revision:${canonical}`,
    };
  };
  const { host, client } = connect(engine, { now: () => now });
  const threadId = 'chat-image-identities';
  await newThread(client, threadId);
  const payload = path => ({ resource: {
    _tag: 'media-file', threadId, path, hostOnly: true,
  } });
  let attemptsInWindow = 0;
  const read = async path => {
    if (attemptsInWindow === 64) {
      now += 10 * 60_000 + 1;
      attemptsInWindow = 0;
    }
    const result = await client.call('assets.createUrl', payload(path));
    attemptsInWindow++;
    return result;
  };

  const original = await read('shots/0.png');
  for (let index = 0; index < 254; index++) await read(`aliases/${index}.png`);
  assert.equal(reads, 255);

  const admitted = client.call('assets.createUrl', payload('concurrent/admitted.png'));
  while (!releaseConcurrent) await new Promise(resolve => setImmediate(resolve));
  const blockedA = client.request('assets.createUrl', payload('concurrent/blocked-a.png'));
  const blockedB = client.request('assets.createUrl', payload('concurrent/blocked-b.png'));
  assert.equal(reads, 256, 'the final identity slot is reserved before native I/O');
  releaseConcurrent();
  await admitted;
  for (const blocked of [await blockedA, await blockedB]) {
    assert.match(failureOf(blocked).detail, /too many project image paths/i);
  }
  assert.equal(reads, 256);

  const overCap = await client.request('assets.createUrl', payload('aliases/over-cap.png'));
  assert.match(failureOf(overCap).detail, /too many project image paths/i);
  assert.equal(reads, 256, 'an unknown identity over the lifetime cap is refused before native I/O');

  now += 10 * 60_000 + 1;
  const refreshed = await client.call('assets.createUrl', payload('shots/0.png'));
  assert.equal(refreshed.relativeUrl, original.relativeUrl);
  assert.equal(reads, 257, 'an admitted original identity still refreshes at the identity cap');
  host.stop();
});

test('native image attempts are bounded per conversation across failures and aliases', async () => {
  const engine = new FakeEngine();
  let reads = 0;
  let now = 1_000_000;
  engine.readImageAsset = async ({ path }) => {
    reads++;
    if (path.startsWith('missing/')) throw new Error('Image unavailable: missing.');
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/shots/shared.png`, fileRevision: 'shared',
    };
  };
  const { host, client } = connect(engine, { now: () => now });
  await newThread(client, 'chat-image-attempts');
  const payload = (path, threadId = 'chat-image-attempts') => ({ resource: {
    _tag: 'media-file', threadId, path, hostOnly: true,
  } });
  const request = path => client.request('assets.createUrl', payload(path));
  const call = path => client.call('assets.createUrl', payload(path));
  for (let index = 0; index < 4; index++) await request(`missing/${index}.png`);
  for (let index = 0; index < 60; index++) {
    const result = await call(`aliases/${index}.png`);
    assert.match(result.relativeUrl, /^blob:/);
  }
  assert.equal(reads, 64);
  const refused = await request('aliases/blocked.png');
  assert.match(failureOf(refused).detail, /too many project image reads/i);
  assert.equal(reads, 64, 'the exhausted attempt budget refuses before native I/O');

  now += 30_001;
  assert.match((await call('aliases/0.png')).relativeUrl, /^blob:/);
  assert.equal(reads, 64, 'an already opened image stays visible while the quota is exhausted');

  for (let index = 0; index < 128; index++) {
    const threadId = `chat-image-churn-${index}`;
    await newThread(client, threadId);
    await client.request('assets.createUrl', payload(`missing/churn-${index}.png`, threadId));
  }
  assert.equal(reads, 192);
  const stillRefused = await request('aliases/blocked-after-churn.png');
  assert.match(failureOf(stillRefused).detail, /too many project image reads/i);
  assert.equal(reads, 192, 'active attempt history survives churn from 128 other conversations');

  now += 10 * 60_000 + 1;
  const afterWindow = await call('aliases/after-window.png');
  assert.match(afterWindow.relativeUrl, /^blob:/);
  assert.equal(reads, 193);
  host.stop();
});

test('stopping the host cancels queued image reads and prevents late Blob URLs', async () => {
  const engine = new FakeEngine();
  const releases = [];
  engine.readImageAsset = () => new Promise(resolve => { releases.push(resolve); });
  const { host, client } = connect(engine);
  await newThread(client, 'chat-image-stop');
  const request = index => client.request('assets.createUrl', { resource: {
    _tag: 'media-file', threadId: 'chat-image-stop', path: `shots/late-${index}.png`, hostOnly: true,
  } });
  const pending = [request(0), request(1), request(2)];
  const queued = request(3);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(releases.length, 3);
  const createObjectURL = URL.createObjectURL;
  let minted = 0;
  URL.createObjectURL = value => { minted++; return createObjectURL(value); };
  try {
    host.stop();
    for (const release of releases) release({
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/shots/late.png`, fileRevision: 'late',
    });
    for (const result of await Promise.all([...pending, queued])) {
      assert.equal(failureOf(result)._tag, 'AssetWorkspaceAssetNotFoundError');
      assert.match(failureOf(result).detail, /window has closed/i);
    }
    assert.equal(releases.length, 3, 'the queued request never reaches the native bridge');
    assert.equal(minted, 0);
  } finally {
    URL.createObjectURL = createObjectURL;
  }
});

test('T3\'s XMLHttpRequest to the HoH address is answered in the window; any other goes to the platform', async () => {
  const http = await built.load('http');
  const calls = [];
  class PlatformXhr extends EventTarget {
    open(method, url) { calls.push(['open', method, String(url)]); }
    setRequestHeader(name, value) { calls.push(['header', name, value]); }
    send(body) { calls.push(['send', body]); }
    abort() { calls.push(['abort']); }
    get status() { return 299; }
    get readyState() { return 1; }
  }
  const target = { XMLHttpRequest: PlatformXhr };
  const received = [];
  const restore = http.installHohXhr(url => new URL(url).host === 'hoh.local', async (...args) => { received.push(args); return { status: 204 }; }, target);
  const xhr = new target.XMLHttpRequest();
  xhr.open('POST', 'http://hoh.local/api/attachments/upload/img-1', true);
  xhr.setRequestHeader('Content-Type', 'image/png');
  const file = new Blob([Buffer.from(PNG, 'base64')], { type: 'image/png' });
  const loaded = new Promise(resolve => xhr.addEventListener('load', resolve));
  xhr.send(file);
  await loaded;
  assert.deepEqual([xhr.status, xhr.readyState], [204, 4]);
  assert.deepEqual(received, [['POST', '/api/attachments/upload/img-1', 'image/png', file]]);
  assert.deepEqual(calls, []);
  const other = new target.XMLHttpRequest();
  other.open('POST', 'https://example.test/upload');
  other.send('x');
  assert.equal(other.status, 299);
  assert.deepEqual(calls.map(call => call[0]), ['open', 'send']);
  restore();
  assert.equal(target.XMLHttpRequest, PlatformXhr);
});

test('a failed local image path remains scoped while another conversation reuses its own preview', { timeout: 15000 }, async t => {
  const engine = new FakeEngine();
  const path = 'shots/shared-name.png';
  const reads = [];
  const { promise: entered, resolve: startFailure } = Promise.withResolvers();
  const { promise: blocked, resolve: releaseFailure } = Promise.withResolvers();
  engine.readImageAsset = async input => {
    reads.push(input);
    if (input.sessionId === 'missing-preview') {
      startFailure();
      await blocked;
      throw new Error('Image unavailable: the file was not found.');
    }
    return {
      dataBase64: PNG, mimeType: 'image/png', sizeBytes: PNG_BYTES,
      sourcePath: `${DEFAULT_FOLDER}/${path}`, fileRevision: 'valid-sibling-image',
    };
  };
  const { host, client } = connect(engine, { now: () => 1_000_000 });
  t.after(() => { releaseFailure(); client.close(); host.stop(); });
  await newThread(client, 'missing-preview');
  await newThread(client, 'healthy-preview');
  const read = threadId => client.request('assets.createUrl', {
    resource: { _tag: 'media-file', threadId, path, hostOnly: true },
  });

  const failure = read('missing-preview');
  await entered;
  const healthy = await read('healthy-preview');
  assert.equal(healthy._tag, 'Success');
  assert.equal(healthy.value.fileRevision, 'valid-sibling-image');
  assert.equal(Buffer.from(await (await fetch(healthy.value.relativeUrl)).arrayBuffer()).toString('base64'), PNG);
  releaseFailure();
  assert.match(failureOf(await failure).detail, /file was not found/);
  assert.match(failureOf(await read('missing-preview')).detail, /file was not found/);
  const cached = await read('healthy-preview');
  assert.equal(cached._tag, 'Success');
  assert.equal(cached.value.relativeUrl, healthy.value.relativeUrl);
  assert.deepEqual(reads, [
    { sessionId: 'missing-preview', path },
    { sessionId: 'healthy-preview', path },
  ]);
});
