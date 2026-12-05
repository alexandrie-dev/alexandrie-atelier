import assert from 'node:assert/strict';
import { readFile, rm } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';

const cwd = '/home/person/Projects/tools';
const brief = 'Write a Markdown skill for reviewing changes.';
const skill = await readFile(new URL('../../src/t3-entry/skills/hoh-plugin-authoring/SKILL.md', import.meta.url), 'utf8');
const guide = await readFile(new URL('../../../docs/plugin-authoring-kit.md', import.meta.url), 'utf8');
let built;
let HohHost;
before(async () => {
  built = await buildHost();
  ({ HohHost } = await built.load('host'));
});
after(async () => { if (built) await rm(built.dir, { recursive: true, force: true }); });

async function setup(t, engine = new FakeEngine()) {
  const host = new HohHost({ engine, storage: null, throttleMs: 0 });
  t.after(() => host.stop());
  const api = host.pluginCreator(skill, guide);
  assert.deepEqual((await api.options()).projects, []);
  const changed = [];
  const close = api.subscribe(() => changed.push(true));
  t.after(close);
  await host.handlers().unary['projects.mutate']({
    type: 'project.create', commandId: 'add-plugin-folder', projectId: 'author', title: 'Standalone plugin project',
    workspaceRoot: cwd,
  });
  assert(changed.length > 0);
  assert.deepEqual((await api.options()).projects, [{ id: 'author', title: 'Standalone plugin project', path: cwd }]);
  return { host, api, engine };
}

for (const executor of ['claude', 'codex']) {
  test(`Plugin Creator launches ${executor} in an ordinary folder with the bundled standalone workflow`, async t => {
    const { api, engine, host } = await setup(t);
    await host.handlers().unary['server.updateSettings']({ patch: { defaultRuntimeMode: 'approval-required' } });
    const selected = (await api.options()).harnesses.find(item => item.executor === executor);
    assert(selected.available);
    const threadId = await api.launch({ projectId: 'author', executor, brief });
    const prompts = engine.requests.filter(call => call.method === 'session/prompt');
    assert.equal(prompts.length, 1);
    assert.equal(prompts[0].params.sessionId, threadId);
    assert.ok(!('memoryScope' in prompts[0].params));
    const [{ text }] = prompts[0].params.contentBlocks;
    assert(text.startsWith('# Author an external HoH plugin\n'));
    assert.match(text, /Do not require Git, a HoH checkout, or a build of the app/);
    assert.match(text, /If the request already explains the intended behavior, start implementing it/);
    assert.doesNotMatch(text, /The first reply must ask a question/);
    assert.match(text, /Wait for the user's explicit approval before writing or activating a permission change/);
    assert.match(text, /Never infer permission approval/);
    assert.match(text, /hoh plugin pack/);
    assert.match(text, /SKILL\.md and hoh-package\.json/);
    assert.match(text, /dist\/ui\.js/);
    assert.match(text, /export a synchronous mount\(root\) function/);
    assert.match(text, /"sidebarLabel": "Your Workspace label" to its entry in contributes\.ui\.pages/);
    assert.match(text, /"protocolVersions": \[2\]/);
    assert.match(text, /sdk\.reviewQueue\.subscribe\(listener\)/);
    assert.match(text, /sdk\.openChat\(threadId\)/);
    assert.match(text, /Only suggest a browser app if the user asks for one/);
    assert.doesNotMatch(text, /This release does not include the external package loader/);
    assert.doesNotMatch(text, /cargo run --offline -p hoh/);
    assert(!engine.requests.some(call => call.method === 'hoh/workspace/entries'));
    assert(text.endsWith(brief));
    const user = host.threads.get(threadId).projection().messages.find(message => message.role === 'user');
    assert.equal(user.text, brief);
    const card = host.home.projectEntries().find(entry => entry.id === threadId);
    assert.equal(card.pluginCreator, true);
    assert.equal(card.projectId, 'author');
    assert.deepEqual(engine.starts, [{ sessionId: threadId, executor, cwd }]);
    assert.equal(engine.sessionAccess.get(threadId), 'confirm');
  });
}

test('a side chat forked from Plugin Creator keeps its prompts out of memory', async t => {
  const { api, engine, host } = await setup(t);
  const threadId = await api.launch({ projectId: 'author', executor: 'claude', brief });
  engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  const sideId = 'plugin-creator-side-chat';
  await host.handlers().unary['orchestration.dispatchCommand']({
    type: 'thread.fork', commandId: 'create-private-side-chat', sourceThreadId: threadId, targetThreadId: sideId,
    sourcePoint: { type: 'latest_stable' }, title: 'Side chat', sideChat: true,
  });
  await host.handlers().unary['orchestration.launchThread']({
    commandId: 'private-side-prompt', threadId: sideId, projectId: 'author',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'side-message', text: 'Discuss the authoring brief', attachments: [] },
  });
  const sent = engine.requests.find(request => request.method === 'session/prompt' && request.params.sessionId === sideId);
  assert.ok(sent);
  assert.ok(!('memoryScope' in sent.params));
});

test('replays old Plugin Creator chats with the brief visible and leaves later messages intact', async () => {
  const { ThreadModel } = await built.load('threads');
  const { pluginAuthoringPrefixes } = await built.load('plugin-creator');
  const previousInstructions = skill.slice(skill.indexOf('Work in the selected HoH checkout.')).trim();
  const original = `# HoH plugin authoring\n\n${previousInstructions}`;
  const previous = skill.slice(skill.indexOf('# HoH plugin authoring')).trim();
  const oldStandalone = pluginAuthoringPrefixes(skill, guide)
    .find(prefix => prefix.includes('This release does not include the external package loader.'));
  assert.ok(oldStandalone);
  const panelStandalone = pluginAuthoringPrefixes(skill, guide)
    .find(prefix => prefix.includes('sdk.reviewQueue.subscribe') && !prefix.includes('Your Workspace label'));
  assert.ok(panelStandalone);
  for (const instructions of [original, previous, ...[oldStandalone, panelStandalone].map(prefix =>
    prefix.split('\n\n## Plugin request\n\n')[0])]) {
    const thread = new ThreadModel({ id: 'legacy', title: 'Renamed plugin chat', createdAt: 1, model: 'model', mode: 'confirm' });
    thread.pluginAuthoringPrefixes = pluginAuthoringPrefixes(skill, guide);
    const savedPrompt = instructions + `\n\n## Plugin request\n\n${brief}`;
    for (const seq of [1, 2]) {
      thread.applyEvent({
        seq, time: seq, type: 'user/message', data: {
          id: String(seq), source: { kind: 'user' }, content: [{ type: 'text', text: savedPrompt }],
        },
      });
    }
    const messages = thread.projection().messages.filter(message => message.role === 'user');
    assert.deepEqual(messages.map(message => message.text), [brief, savedPrompt]);
    assert.equal(thread.home().pluginCreator, true);
  }
});

test('a missing folder or unavailable harness never sends a prompt', async t => {
  const engine = new FakeEngine();
  engine.codexDiscovery = { ...engine.codexDiscovery, auth: 'unauthenticated' };
  const { api } = await setup(t, engine);
  const options = await api.options();
  assert.equal(options.harnesses.find(item => item.executor === 'codex').available, false);
  await assert.rejects(api.launch({ projectId: 'author', executor: 'codex', brief }), /not authenticated/);
  await assert.rejects(api.launch({ projectId: 'hoh-project', executor: 'claude', brief }), /Choose a folder for the plugin/);
  assert.deepEqual(engine.starts, []);
  assert.equal(engine.requests.some(call => call.method === 'session/prompt'), false);
});
