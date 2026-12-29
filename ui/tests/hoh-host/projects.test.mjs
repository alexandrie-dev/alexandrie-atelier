// "Add project" in T3 on the HoH host: folders listed through the Tauri host, a folder becomes a T3 project,
// a chat in it works in that folder (the engine's own folder request), and the projects survive a restart.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let built; let mod;
before(async () => {
  built = await buildHost();
  mod = { host: await built.load('host'), wire: await built.load('wire'), socket: await built.load('socket') };
});
after(async () => { await rm(built.dir, { recursive: true, force: true }); });

/** The window's localStorage, as a map that outlives one host. */
class MemoryStorage {
  constructor() { this.map = new Map(); }
  getItem(key) { return this.map.has(key) ? this.map.get(key) : null; }
  setItem(key, value) { this.map.set(key, String(value)); }
}
function connect(engine, storage, platform) {
  const host = new mod.host.HohHost({ engine, throttleMs: 0, storage, platform });
  const client = new WireClient(mod.socket.HohWebSocket, new mod.wire.WireServer(host.handlers()));
  return { host, client };
}
const create = (projectId, workspaceRoot, title = workspaceRoot.split('/').at(-1)) => ({
  type: 'project.create', commandId: 'cmd-' + projectId, projectId, title, workspaceRoot, createWorkspaceRootIfMissing: true, defaultModelSelection: null,
});
const failureOf = exit => exit.cause[0].error;

test('a project terminal restores its view without opening a shell, and reuses an explicitly opened lease', { timeout: 15000 }, async t => {
  const cwd = '/home/person/Projects/site';
  const threadId = 'terminal-project-chat';
  const terminalId = 'term-1';
  const address = { threadId, terminalId };
  const launch = { ...address, cwd };
  const engine = new FakeEngine();
  Object.assign(engine.seed(threadId, 'Terminal project', [['working-directory/change', { cwd }]]), { cwd });
  const operations = [];
  const openStarted = Promise.withResolvers();
  const openAccepted = Promise.withResolvers();
  let bytes = Buffer.from('✓ ready');
  let shellExit;
  engine.windowTerminal = async ({ sessionId, terminalId: id, request }) => {
    assert.equal(sessionId, threadId);
    assert.equal(id, terminalId);
    operations.push(request);
    if (request.operation === 'open') {
      openStarted.resolve();
      await openAccepted.promise;
      return { type: 'opened', cwd, lease: 'project-terminal-lease' };
    }
    assert.equal(request.lease, 'project-terminal-lease');
    if (request.operation === 'read') {
      // The first page stops inside the UTF-8 checkmark, as the native byte buffer can.
      const { after } = request;
      const nextByte = after === 0 ? 1 : bytes.length;
      return {
        type: 'output', fromByte: after, nextByte,
        outputBase64: bytes.subarray(after, nextByte).toString('base64'),
        ...(shellExit ? { exit: shellExit } : {}),
      };
    }
    return { type: 'applied' };
  };
  const { host, client } = connect(engine, new MemoryStorage(), { os: 'linux', arch: 'x64' });
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('terminal-project', cwd));
  const metadata = await client.stream('subscribeTerminalMetadata');
  assert.deepEqual((await metadata.until(event => event.type === 'snapshot')).terminals, []);
  const stale = await client.request('terminal.open', { ...launch, cwd: '/home/person/Projects/tools' });
  assert.equal(failureOf(stale)._tag, 'TerminalCwdStatError');
  assert.deepEqual(operations, []);

  const assertNoAttachment = async input => {
    const stream = await client.stream('terminal.attach', input);
    while (stream.exit === undefined && stream.values.length === 0 && operations.length === 0) {
      await Promise.race([openStarted.promise, new Promise(resolve => stream.waiters.push(resolve))]);
    }
    assert.deepEqual(operations, []);
    assert.equal(failureOf(stream.exit)._tag, 'TerminalSessionLookupError');
  };
  await assertNoAttachment({ ...launch, resume: true, restartIfNotRunning: true });

  const explicit = client.call('terminal.open', launch);
  await openStarted.promise;
  const first = await client.stream('terminal.attach', launch);
  openAccepted.resolve();
  assert.equal((await explicit).cwd, cwd);
  assert.equal((await first.until(event => event.type === 'snapshot')).snapshot.cwd, cwd);
  await first.until(event => event.type === 'output' && event.data === '✓ ready');
  const wrongCheckout = await client.stream('terminal.attach', { ...launch, worktreePath: '/work/other-checkout' });
  while (wrongCheckout.exit === undefined && wrongCheckout.values.length === 0) {
    await new Promise(resolve => wrongCheckout.waiters.push(resolve));
  }
  assert.equal(wrongCheckout.exit?._tag, 'Failure');
  assert.equal(failureOf(wrongCheckout.exit)._tag, 'TerminalSessionLookupError');
  assert.deepEqual(operations[0], { operation: 'open', cols: 80, rows: 24, expectedCwd: cwd });
  client.interrupt(first);
  bytes = Buffer.concat([bytes, Buffer.from('\r\nstill running')]);
  const second = await client.stream('terminal.attach', { ...launch, resume: true });
  assert.equal((await second.until(event => event.type === 'snapshot')).snapshot.history, '✓ ready');
  await second.until(event => event.type === 'output' && event.data === '\r\nstill running');
  await client.call('terminal.write', { ...address, data: '\u0000\u00ff', binary: true });
  assert.deepEqual(operations.find(operation => operation.operation === 'write'), {
    operation: 'write', lease: 'project-terminal-lease', inputBase64: 'AP8=',
  });
  shellExit = { code: 0 };
  await second.until(event => event.type === 'exited');
  const restored = await client.stream('terminal.attach', { ...launch, restartIfNotRunning: true });
  assert.equal((await restored.until(event => event.type === 'snapshot')).snapshot.status, 'exited');
  assert.equal(operations.filter(operation => operation.operation === 'open').length, 1);
  assert.equal(operations.filter(operation => operation.operation === 'close').length, 0);
  await client.call('terminal.close', address);
  await restored.until(event => event.type === 'closed');
  await metadata.until(event => event.type === 'remove' && event.threadId === threadId);
  await client.call('terminal.close', address);
  assert.equal(operations.filter(operation => operation.operation === 'close').length, 1);
});

test('absolute previews work before registration and prefer the file’s registered project afterwards', async () => {
  const first = '/work/first';
  const second = '/work/second';
  const worktree = '/work/first-feature';
  const nested = '/work/first/vendor';
  const path = `${worktree}/src/example.py`;
  const pathWithRepeatedSeparators = '/work//first-feature/./src/example.py';
  const engine = new FakeEngine({ folders: [first, second, worktree, nested] });
  const storage = new MemoryStorage();
  const reads = [];
  engine.readProjectFile = async input => {
    reads.push(input);
    const relativePath = input.externalPreview ? input.path.split('/').at(-1)
      : input.path.startsWith('/') ? input.path.slice(input.cwd.length + 1) : input.path;
    return { relativePath, contents: 'code', byteLength: 4, truncated: false };
  };
  const { client } = connect(engine, storage);
  await client.call('projects.mutate', create('first', first));
  await client.call('projects.mutate', create('second', second));
  await client.call('projects.mutate', create('nested', nested));

  const external = { cwd: second, relativePath: path };
  assert.equal((await client.call('projects.readFile', external)).contents, 'code');
  const optional = failureOf(await client.request('projects.readFile', { ...external, allowMissing: true }));
  assert.equal(optional.failure, 'workspace_path_outside_root');
  const relative = await client.request('projects.readFile', { cwd: worktree, relativePath: 'src/example.py' });
  assert.equal(failureOf(relative)._tag, 'ProjectReadFileError');
  const listing = await client.request('projects.listEntries', { cwd: worktree });
  assert.equal(failureOf(listing)._tag, 'ProjectListEntriesError');
  assert.deepEqual(reads, [{ cwd: second, path, allowMissing: false, externalPreview: true }]);
  reads.length = 0;

  await client.call('projects.mutate', create('feature', worktree));
  assert.equal((await client.call('projects.readFile', external)).contents, 'code');
  assert.equal((await connect(engine, storage).client.call('projects.readFile', { ...external, cwd: first })).contents, 'code');
  await client.call('projects.readFile', { cwd: second, relativePath: pathWithRepeatedSeparators });
  await client.call('projects.readFile', { cwd: second, relativePath: `${nested}/dependency.ts` });
  await client.call('projects.readFile', { cwd: first, relativePath: 'src/example.py', allowMissing: true });
  assert.deepEqual(reads, [
    { cwd: worktree, path, allowMissing: false },
    { cwd: worktree, path, allowMissing: false },
    { cwd: worktree, path: pathWithRepeatedSeparators, allowMissing: false },
    { cwd: nested, path: `${nested}/dependency.ts`, allowMissing: false },
    { cwd: first, path: 'src/example.py', allowMissing: true },
  ]);
});

test('the project icon persists independently and can be reset', async t => {
  const engine = new FakeEngine();
  const storage = new MemoryStorage();
  const first = connect(engine, storage);
  t.after(() => { first.client.close(); first.host.stop(); });
  await first.client.call('projects.mutate', create('p-icon', '/home/person/Projects/site'));
  const icon = { kind: 'emoji', emoji: '🛰️' };
  const update = (client, commandId, projectIcon) => client.call('projects.mutate', {
    type: 'project.update', projectId: 'p-icon', commandId, projectIcon,
  });
  assert.deepEqual((await update(first.client, 'pick-icon', icon)).projectIcon, icon);
  const second = connect(new FakeEngine(), storage);
  t.after(() => { second.client.close(); second.host.stop(); });
  const shell = await second.client.stream('orchestration.subscribeShell', {});
  const { snapshot } = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(snapshot.projects.find(project => project.id === 'p-icon').projectIcon, icon);
  assert.equal((await update(second.client, 'reset-icon', null)).projectIcon, null);
});

test('a project file icon is restored and only the saved path resolves for the project', async t => {
  const cwd = '/home/person/Projects/brand';
  const storage = new MemoryStorage();
  const setup = () => {
    const engine = new FakeEngine();
    engine.folders.add(cwd);
    const reads = [];
    engine.readProjectIcon = async input => {
      reads.push(input);
      if (input.path === null) return null;
      if (input.path !== 'brand/custom.png') throw new Error('No such icon');
      return {
        sizeBytes: 7, dataBase64: 'Zml4dHVyZQ==', mimeType: 'image/png',
        sourcePath: cwd + '/' + input.path, fileRevision: 'native-icon-v1',
      };
    };
    const connection = connect(engine, storage, { os: 'linux', arch: 'x64' });
    t.after(() => { connection.client.close(); connection.host.stop(); });
    return { ...connection, reads };
  };
  const first = setup();
  await first.client.call('projects.mutate', create('brand', cwd));
  const update = (client, faviconPath) => client.call('projects.mutate', {
    type: 'project.update', projectId: 'brand', commandId: 'choose-file-icon', projectIcon: null, faviconPath,
  });
  assert.equal((await update(first.client, 'brand/custom.png')).faviconPath, 'brand/custom.png');
  await assert.rejects(() => update(first.client, '../outside.png'));
  await assert.rejects(() => update(first.client, 'missing.png'));
  const second = setup();
  const getIcon = (root, path) => second.client.call('assets.createUrl', {
    resource: { _tag: 'project-favicon', cwd: root, path },
  });
  assert.match((await getIcon(cwd, 'forged-cache-hint.png')).relativeUrl, /^blob:/);
  assert.deepEqual(second.reads, [{ cwd, path: 'brand/custom.png' }]);
  assert.match((await getIcon('/home/person/AnotherProject')).relativeUrl, /project-favicon-missing$/);
  assert.equal(second.reads.length, 1);
  assert.equal((await update(second.client, null)).faviconPath, null);
  assert.match((await getIcon(cwd)).relativeUrl, /project-favicon-missing$/);
  assert.equal(second.reads.at(-1).path, null);
});

function managedProjectEngine(commitError) {
  const engine = new FakeEngine();
  const roots = '/home/person/Atelier Projects';
  const projectPath = roots + '/rapport-demo';
  const names = [];
  engine.newProjectsRoot = async () => roots;
  engine.createNamedProject = async name => {
    names.push(name);
    engine.folders.add(projectPath);
    return { workspaceRoot: projectPath, ...(commitError ? { commitError } : {}) };
  };
  return { engine, roots, projectPath, names };
}

test('New Project advertises the native root, registers the folder and opens chats there after restart', async t => {
  const { engine, roots, projectPath, names } = managedProjectEngine('Set Git user.name and user.email.');
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage);
  t.after(() => { client.close(); host.stop(); });
  assert.equal((await client.call('server.getConfig', {})).newProjectsRoot, roots);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const created = await client.call('projects.createNew', { name: '  Rapport Démo  ' });
  assert.deepEqual(names, ['Rapport Démo']);
  assert.equal(created.workspaceRoot, projectPath);
  assert.equal(created.commitError, 'Set Git user.name and user.email.');
  assert(engine.projectFolders.has(projectPath));
  assert(!engine.requests.some(entry => entry.method === 'session/prompt'));
  const event = await shell.until(value => value.kind === 'project.updated' && value.project.id === created.projectId);
  assert.equal(event.project.title, 'Rapport Démo');
  assert.equal(event.project.workspaceRoot, projectPath);

  const restartedEngine = new FakeEngine({ folders: [...engine.folders] });
  const restarted = connect(restartedEngine, storage);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const restartedShell = await restarted.client.stream('orchestration.subscribeShell', {});
  const { snapshot } = await restartedShell.until(value => value.kind === 'snapshot');
  assert(snapshot.projects.some(project => project.id === created.projectId && project.workspaceRoot === projectPath));
  await restarted.client.call('orchestration.launchThread', {
    commandId: 'new-project-chat', threadId: 'new-project-chat', projectId: created.projectId, title: 'First chat',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'first-message', text: 'Start here', attachments: [] },
  });
  const bound = restartedEngine.requests.findIndex(entry => entry.method === 'session/working-directory/set' && entry.params.path === projectPath);
  const prompt = restartedEngine.requests.findIndex(entry => entry.method === 'session/prompt');
  assert(bound >= 0 && prompt > bound);
});

test('New Project reports the published path if the sidebar cannot be saved', async t => {
  const { engine, roots, projectPath } = managedProjectEngine();
  const storage = new MemoryStorage();
  const write = storage.setItem.bind(storage);
  let quota = false;
  storage.setItem = (key, value) => {
    if (quota && key === 'hoh-host.projects.v1') throw new Error('Quota exhausted');
    write(key, value);
  };
  const { host, client } = connect(engine, storage);
  t.after(() => { client.close(); host.stop(); });
  assert.equal((await client.call('server.getConfig', {})).newProjectsRoot, roots);
  quota = true;
  const result = await client.request('projects.createNew', { name: 'Rapport Démo' });
  const failure = failureOf(result);
  assert.equal(failure._tag, 'OrchestrationDispatchCommandError');
  assert(failure.message.includes(projectPath));
  assert.match(failure.message, /Local folder/);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const { snapshot } = await shell.until(value => value.kind === 'snapshot');
  assert(!snapshot.projects.some(project => project.workspaceRoot === projectPath));
  quota = false;
  assert.equal((await client.call('projects.mutate', create('recovered', projectPath))).workspaceRoot, projectPath);
});

const worktreeProject = '/home/person/Projects/site';
const exampleWorktree = '/home/person/Atelier Worktrees/site-topic';
const worktreePlatform = { os: 'linux', arch: 'x64' };
const worktreeLaunch = (threadId, workspaceStrategy, message = 'Work here') => ({
  commandId: 'launch-' + threadId, threadId, projectId: 'site-project', title: 'Topic work',
  modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
  interactionMode: 'default', workspaceStrategy,
  initialMessage: { messageId: 'message-' + threadId, text: message, attachments: [] },
});

function worktreeFixture(engine, options = {}) {
  const calls = [];
  engine.folders.add(exampleWorktree);
  engine.projectWorktree = async input => {
    calls.push(input);
    assert.equal(input.cwd, worktreeProject);
    if (input.request.type === 'reuse' && input.request.worktreePath !== exampleWorktree) {
      throw new Error('This folder is no longer a worktree of the selected project.');
    }
    return { path: exampleWorktree, branch: 'topic', repositoryId: '1:2', checkoutId: options.changed ? '1:4' : '1:3' };
  };
  engine.projectGit = async input => ({ isRepo: input.cwd === exampleWorktree });
  return calls;
}

test('workspace edits require a live checkout and revision without replacing the create-only plan route', async t => {
  const engine = new FakeEngine();
  worktreeFixture(engine);
  const entry = { path: 'notes.txt', kind: 'file' };
  engine.files = [entry];
  const calls = [];
  engine.readProjectFile = async ({ path }) => ({
    relativePath: path, contents: 'old', byteLength: 3, truncated: false, exists: true, fileRevision: 'disk',
  });
  engine.writeProjectFile = async input => {
    calls.push(['edit', input]);
    if (input.expectedFileRevision !== 'disk') throw { failure: 'file_changed', message: 'File changed.' };
    if (input.contents === 'racing edit') {
      throw { failure: 'file_changed', message: 'Previous disk version saved.', recoveryPath: 'вложенная/.atelier-file-123' };
    }
    return { relativePath: input.path, fileRevision: 'saved' };
  };
  engine.saveProjectPlan = async input => {
    calls.push(['plan', input]);
    return { relativePath: input.path };
  };
  const { host, client } = connect(engine, new MemoryStorage(), worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  await client.call('orchestration.launchThread', worktreeLaunch('edit-worktree', { type: 'worktree', baseRef: 'main' }));

  const input = { cwd: exampleWorktree, relativePath: 'notes.txt' };
  const files = await client.call('projects.searchEntries', { cwd: exampleWorktree, query: 'notes', limit: 20 });
  assert.deepEqual(files.entries, [entry]);
  const read = await client.call('projects.readFile', input);
  assert.equal(read.fileRevision, 'disk');
  const request = { ...input, contents: 'new', expectedFileRevision: read.fileRevision };
  assert.deepEqual(await client.call('projects.writeFile', request), { relativePath: 'notes.txt', fileRevision: 'saved' });
  assert.deepEqual(calls[0], ['edit', {
    cwd: exampleWorktree, path: 'notes.txt', contents: 'new', expectedFileRevision: 'disk',
    identity: { repositoryId: '1:2', checkoutId: '1:3' },
  }]);
  const stale = failureOf(await client.request('projects.writeFile', { ...request, expectedFileRevision: 'stale' }));
  assert.equal(stale.failure, 'file_changed');
  assert.equal(stale.recoveryPath, undefined);
  const raced = failureOf(await client.request('projects.writeFile', { ...request, contents: 'racing edit' }));
  assert.equal(raced.failure, 'file_changed');
  assert.equal(raced.recoveryPath, 'вложенная/.atelier-file-123');
  assert.equal(failureOf(await client.request('projects.writeFile', {
    ...request, cwd: `${exampleWorktree}/nested`,
  }))._tag, 'ProjectWriteFileError');
  assert.deepEqual(await client.call('projects.writeFile', {
    cwd: exampleWorktree, relativePath: 'plan.md', contents: '# Plan',
  }), { relativePath: 'plan.md' });
  assert.deepEqual(calls.at(-1), ['plan', { cwd: exampleWorktree, path: 'plan.md', contents: '# Plan' }]);
  assert.equal(calls.length, 4);
});

test('worktree launch binds the real folder before prompting and restores the branch and project', async t => {
  const engine = new FakeEngine();
  const calls = worktreeFixture(engine);
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  assert.equal((await client.call('server.getConfig', {})).environment.capabilities.localWorktrees, true);
  const created = await client.call('orchestration.launchThread', worktreeLaunch('in-worktree', { type: 'worktree', baseRef: 'main' }));
  assert.equal(calls[0].request.type, 'create');
  assert.equal(calls[0].request.baseRef, 'main');
  assert.equal(created.projection.thread.worktreePath, exampleWorktree);
  assert.equal(created.projection.thread.branch, 'topic');
  const registeredAt = engine.requests.findIndex(({ method, params }) => method === 'hoh/workspace/add' && params.cwd === exampleWorktree);
  const boundAt = engine.requests.findIndex(({ method, params }) => method === 'session/working-directory/set' && params.path === exampleWorktree);
  const promptAt = engine.requests.findIndex(({ method }) => method === 'session/prompt');
  assert(registeredAt >= 0 && registeredAt < boundAt && boundAt < promptAt);
  assert.equal(engine.starts[0]?.cwd, exampleWorktree);
  assert.equal(JSON.parse(storage.getItem('hoh-host.thread-metadata.v1'))['in-worktree'].worktree.path, exampleWorktree);
  assert.equal((await client.call('vcs.refreshStatus', { cwd: exampleWorktree })).isRepo, true);
  engine.emitEvent('in-worktree', 'turn/end', { turn: 1, reason: { kind: 'completed' } });

  const restartedEngine = new FakeEngine({ store: engine.store });
  const restartedCalls = worktreeFixture(restartedEngine);
  const restarted = connect(restartedEngine, storage, worktreePlatform);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const shell = await restarted.client.stream('orchestration.subscribeShell', {});
  const entry = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === 'in-worktree'));
  const thread = entry.snapshot.threads.find(thread => thread.id === 'in-worktree');
  assert.equal(thread.projectId, 'site-project');
  assert.equal(thread.branch, 'topic');
  assert.equal(thread.worktreePath, exampleWorktree);
  const second = worktreeLaunch('in-worktree', { type: 'root' }, 'Continue in the same folder');
  second.initialMessage.messageId = 'message-after-restart';
  await restarted.client.call('orchestration.launchThread', second);
  assert.equal(restartedEngine.starts[0]?.cwd, exampleWorktree);
  assert.deepEqual(restartedCalls.map(call => call.request.type), ['reuse']);
});

test('forks, edited turns, side chats and delegated tasks retain the verified worktree', async t => {
  const engine = new FakeEngine();
  worktreeFixture(engine);
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  const source = 'worktree-parent';
  const originalMessage = 'message-' + source;
  const dispatch = command => client.call('orchestration.dispatchCommand', command);
  const projection = threadId => client.call('orchestration.getThreadProjection', { threadId });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  await client.call('orchestration.launchThread', worktreeLaunch(source, { type: 'worktree', baseRef: 'main' }));
  const stream = await client.stream('orchestration.subscribeThread', { threadId: source });
  await stream.until(frame => frame.projection?.messages.some(message => message.id === originalMessage));
  engine.emitEvent(source, 'assistant/message', { turn: 1, step: 1, message: { id: 'answer', content: [{ type: 'text', text: 'Ready to branch' }] } });
  engine.emitEvent(source, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitStatus(source, 'idle');

  const runId = (await projection(source)).runs.find(run => run.userMessageId === originalMessage).id;
  const common = { type: 'thread.fork', sourceThreadId: source, createdBy: 'user', creationSource: 'web' };
  await dispatch({ ...common, commandId: 'fork-worktree-command', targetThreadId: 'worktree-fork', sourcePoint: { type: 'run', runId } });
  await dispatch({ ...common, commandId: 'side-worktree-command', targetThreadId: 'worktree-side', sourcePoint: { type: 'latest_stable' }, sideChat: true });
  const edited = await host.editUserMessage(source, originalMessage, 'Edited task');
  const point = host.home.delegationParentPoint(source);
  await dispatch({
    type: 'delegated_task.request', commandId: 'worktree-task', parentThreadId: source,
    parentRunId: point.runId, parentNodeId: point.nodeId, task: 'Delegated task',
    createdBy: 'user', creationSource: 'web', modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' },
    runtimeMode: 'approval-required', interactionMode: 'default',
  });
  const childIds = ['worktree-fork', 'worktree-side', edited, 'hoh-task-worktree-task'];
  for (const id of childIds) {
    const { thread } = await projection(id);
    assert.deepEqual([thread.projectId, thread.branch, thread.worktreePath], ['site-project', 'topic', exampleWorktree]);
    assert.equal(JSON.parse(storage.getItem('hoh-host.thread-metadata.v1'))[id].worktree.checkoutId, '1:3');
  }
  assert.deepEqual(engine.starts.map(start => [start.sessionId, start.cwd]), [
    [source, exampleWorktree], [edited, exampleWorktree], ['hoh-task-worktree-task', exampleWorktree],
  ]);

  const reopenedEngine = new FakeEngine({ store: engine.store });
  worktreeFixture(reopenedEngine, { changed: true });
  const reopened = connect(reopenedEngine, storage, worktreePlatform);
  t.after(() => { reopened.client.close(); reopened.host.stop(); });
  const reloaded = await reopened.client.call('orchestration.getThreadProjection', { threadId: 'worktree-fork' });
  assert.equal(reloaded.thread.worktreePath, exampleWorktree);
  await assert.rejects(reopened.client.call('orchestration.launchThread', worktreeLaunch('worktree-fork', { type: 'root' })), /worktree folder or repository has changed/);
  assert.deepEqual(reopenedEngine.starts, []);
});

test('a delegated task uses its own worktree at the linked parent commit before sending and after retry', async t => {
  const source = 'isolated-delegation-parent';
  const commandId = 'isolated-task';
  const childId = 'hoh-task-' + commandId;
  const childPath = '/home/person/Atelier Worktrees/delegated-task';
  const sourceHead = 'f'.repeat(40);
  const checkout = { path: childPath, branch: 'atelier-chat-child', head: sourceHead, repositoryId: '1:2', checkoutId: '1:5' };
  const fixture = (engine, parentHead) => {
    const calls = worktreeFixture(engine);
    const baseWorktree = engine.projectWorktree;
    engine.folders.add(childPath);
    engine.projectWorktree = async input => {
      assert.equal(input.cwd, worktreeProject);
      if (input.request.threadId === childId || input.request.worktreePath === childPath) {
        calls.push(input);
        return checkout;
      }
      return { ...await baseWorktree(input), head: parentHead };
    };
    return calls;
  };
  const engine = new FakeEngine();
  const calls = fixture(engine, sourceHead);
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  await client.call('orchestration.launchThread', worktreeLaunch(source, { type: 'existing_worktree', worktreePath: exampleWorktree }));
  const stream = await client.stream('orchestration.subscribeThread', { threadId: source });
  await stream.until(frame => frame.projection?.messages.some(message => message.id === 'message-' + source));
  const point = host.home.delegationParentPoint(source);
  assert.equal(point.gitProjectRoot, worktreeProject);
  const command = {
    type: 'delegated_task.request', commandId, parentThreadId: source, parentRunId: point.runId, parentNodeId: point.nodeId,
    task: 'Review from another checkout', createdBy: 'user', creationSource: 'web',
    modelSelection: { instanceId: 'codex', model: 'gpt-6-sol' }, runtimeMode: 'approval-required', interactionMode: 'default',
    workspaceStrategy: { type: 'worktree', baseRef: 'HEAD', startFromOrigin: false },
  };
  const request = engine.request.bind(engine);
  let loseBindReceipt = true;
  engine.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/working-directory/set' && params.sessionId === childId && loseBindReceipt) {
      loseBindReceipt = false;
      throw new Error('Lost working directory receipt');
    }
    return result;
  };
  await assert.rejects(client.call('orchestration.dispatchCommand', command), /Lost working directory receipt/);
  assert.equal(engine.starts.length, 1);
  assert.equal(engine.store.get(childId).cwd, childPath);
  assert.deepEqual(calls.filter(call => call.request.type === 'create').map(call => call.request), [
    { type: 'create', threadId: childId, baseRef: sourceHead, branch: undefined },
  ]);
  assert.equal(engine.store.get(source).cwd, exampleWorktree);

  const restartedEngine = new FakeEngine({ store: engine.store });
  const restartedCalls = fixture(restartedEngine, 'e'.repeat(40));
  const restarted = connect(restartedEngine, storage, worktreePlatform);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const delegate = value => restarted.client.call('orchestration.dispatchCommand', value);
  await delegate(command);
  await delegate(command);
  const { thread } = await restarted.client.call('orchestration.getThreadProjection', { threadId: childId });
  assert.deepEqual([thread.projectId, thread.branch, thread.worktreePath], ['site-project', checkout.branch, childPath]);
  assert.equal(thread.lineage.parentThreadId, source);
  assert.equal(restartedEngine.starts.length, 1);
  assert.deepEqual(restartedEngine.starts[0], { sessionId: childId, executor: 'codex', cwd: childPath });
  assert(!restartedCalls.some(call => call.request.type === 'create'));
  assert(!restartedEngine.requests.some(request => request.method === 'session/working-directory/set'));
  await assert.rejects(delegate({ ...command, workspaceStrategy: undefined }), /already has its own worktree/);
});

test('a linked branch can open a second chat and a changed checkout blocks sending', async t => {
  const engine = new FakeEngine();
  const calls = worktreeFixture(engine);
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  const strategy = { type: 'existing_worktree', worktreePath: exampleWorktree, branch: 'topic' };
  const result = await client.call('orchestration.launchThread', worktreeLaunch('reusing', strategy));
  assert.equal(result.projection.thread.worktreePath, exampleWorktree);
  assert.deepEqual(calls[0].request, { type: 'reuse', worktreePath: exampleWorktree, branch: 'topic' });
  const refused = await client.request('orchestration.launchThread', worktreeLaunch('wrong-tree', { ...strategy, worktreePath: '/private/other-tree' }));
  assert.match(failureOf(refused).message, /no longer a worktree/);
  assert(!engine.requests.some(({ method, params }) => method === 'session/working-directory/set' && params.sessionId === 'wrong-tree'));
  assert.equal(engine.starts.length, 1);
  engine.emitEvent('reusing', 'turn/end', { turn: 1, reason: { kind: 'completed' } });

  const restartedEngine = new FakeEngine({ store: engine.store });
  worktreeFixture(restartedEngine, { changed: true });
  const restarted = connect(restartedEngine, storage, worktreePlatform);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const next = worktreeLaunch('reusing', { type: 'root' }, 'Do not use the replacement folder');
  next.initialMessage.messageId = 'message-after-replacement';
  const blocked = await restarted.client.request('orchestration.launchThread', next);
  assert.match(failureOf(blocked).message, /saved worktree folder or repository has changed/);
  assert.equal(restartedEngine.starts.length, 0);
});

test('Git writes carry the chat worktree identity and report a typed pull conflict', async t => {
  const engine = new FakeEngine();
  worktreeFixture(engine);
  const writes = [];
  engine.projectGitWrite = async request => {
    writes.push(request);
    if (request.mutation.type === 'pull') throw { message: 'Your branch and its upstream have diverged.' };
    if (request.mutation.type === 'switchRef') return { refName: request.mutation.refName };
    return { status: 'created', commitSha: 'abc', subject: request.mutation.message };
  };
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  assert.equal((await client.call('server.getConfig', {})).environment.capabilities.localGitWrite, true);
  const strategy = { type: 'existing_worktree', worktreePath: exampleWorktree, branch: 'topic' };
  await client.call('orchestration.launchThread', worktreeLaunch('git-write', strategy));

  const commit = await client.stream('git.runStackedAction', {
    cwd: exampleWorktree, actionId: 'act1', threadId: 'git-write', action: 'commit',
    commitMessage: 'Selected changes', filePaths: ['src/main.ts'],
  });
  const finished = await commit.until(event => event.kind === 'action_finished');
  assert.equal(finished.result.commit.status, 'created');
  assert.deepEqual(writes, [{
    cwd: exampleWorktree,
    mutation: { type: 'commit', message: 'Selected changes', filePaths: ['src/main.ts'] },
    identity: { repositoryId: '1:2', checkoutId: '1:3' },
  }]);

  await client.call('vcs.switchRef', { cwd: exampleWorktree, refName: 'release', threadId: 'git-write' });
  assert.equal(JSON.parse(storage.getItem('hoh-host.thread-metadata.v1'))['git-write'].worktree.branch, 'release');
  const result = await client.request('vcs.pull', { cwd: exampleWorktree, threadId: 'git-write' });
  assert.equal(failureOf(result)._tag, 'GitCommandError');
  assert.match(failureOf(result).detail, /upstream have diverged/);
  const other = await client.request('vcs.switchRef', { cwd: '/private/another-repo', refName: 'main' });
  assert.match(failureOf(other).detail, /Open this folder as a project/);
  const main = await client.request('vcs.pull', { cwd: worktreeProject, threadId: 'git-write' });
  assert.match(failureOf(main).detail, /attached to a different Git checkout/);
  assert(writes.every(write => write.cwd === exampleWorktree && write.identity?.checkoutId === '1:3'));
});

test('removing an owned worktree protects other chats and keeps the owner history read-only', async t => {
  const engine = new FakeEngine();
  const calls = worktreeFixture(engine);
  const projectWorktree = engine.projectWorktree;
  let dirty = true;
  engine.projectWorktree = async input => {
    const result = await projectWorktree(input);
    if (input.request.type === 'remove' && dirty) throw new Error('This worktree has extra files.');
    return result;
  };
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  const strategy = { type: 'worktree', baseRef: 'main' };
  const id = 'removes-worktree';
  const launched = await client.call('orchestration.launchThread', worktreeLaunch(id, strategy));
  assert.equal(launched.projection.thread.localWorktree.state, 'managed');
  const input = { cwd: worktreeProject, path: exampleWorktree, threadId: id };
  assert.match(failureOf(await client.request('vcs.removeWorktree', { ...input, force: true })).detail, /Confirm removal/);
  assert.match(failureOf(await client.request('vcs.removeWorktree', input)).detail, /current turn/);
  assert(!calls.some(call => call.request.type === 'remove'));
  engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  engine.emitStatus(id, 'idle');

  const metadataKey = 'hoh-host.thread-metadata.v1';
  const saved = JSON.parse(storage.getItem(metadataKey));
  storage.setItem(metadataKey, JSON.stringify({ ...saved, 'trashed-worktree-chat': { worktree: saved[id].worktree } }));
  assert.match(failureOf(await client.request('vcs.removeWorktree', input)).detail, /Another chat or project/);
  storage.setItem(metadataKey, JSON.stringify(saved));
  assert.match(failureOf(await client.request('vcs.removeWorktree', input)).detail, /extra files/);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: id })).thread.localWorktree.state, 'managed');

  dirty = false;
  await client.call('vcs.removeWorktree', input);
  assert.deepEqual(calls.at(-1), { cwd: worktreeProject, request: {
    type: 'remove', threadId: id, worktreePath: exampleWorktree, identity: { repositoryId: '1:2', checkoutId: '1:3' },
  } });
  assert.equal(JSON.parse(storage.getItem(metadataKey))[id].worktree.removed, true);
  assert.equal((await client.call('vcs.refreshStatus', { cwd: exampleWorktree })).isRepo, false);

  const restartedEngine = new FakeEngine({ store: engine.store });
  worktreeFixture(restartedEngine);
  const restarted = connect(restartedEngine, storage, worktreePlatform);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const shell = await restarted.client.stream('orchestration.subscribeShell', {});
  await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === id));
  const history = await restarted.client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal(history.thread.localWorktree.state, 'removed');
  assert(history.turnItems.some(item => item.type === 'user_message'));
  assert(!restartedEngine.requests.some(({ method, params }) => method === 'session/resume' && params.sessionId === id));
  const next = worktreeLaunch(id, { type: 'root' }, 'Must not go to the main checkout');
  next.initialMessage.messageId = 'message-after-removal';
  const blocked = await restarted.client.request('orchestration.launchThread', next);
  assert.match(failureOf(blocked).message, /worktree was removed/);
  assert.equal(restartedEngine.starts.length, 0);
});

test('links and unlinks a pull request in the chat checkout, keeping the link after reopening', async t => {
  const engine = new FakeEngine();
  worktreeFixture(engine);
  const gitReads = [];
  engine.projectGit = async input => {
    gitReads.push(input);
    return { remotes: [{ name: 'origin', url: 'https://github.com/demo/checkout.git' }] };
  };
  const storage = new MemoryStorage();
  const { host, client } = connect(engine, storage, worktreePlatform);
  t.after(() => { client.close(); host.stop(); });
  await client.call('projects.mutate', create('site-project', worktreeProject));
  const id = 'chat-with-verified-pr';
  await client.call('orchestration.launchThread', worktreeLaunch(id, { type: 'worktree', baseRef: 'main' }));
  assert.equal((await client.call('server.getConfig', {})).environment.capabilities.localPullRequestLinks, true);
  const identity = await host.home.pullRequestRepository(id);
  assert.equal(identity.canonicalKey, 'github.com/demo/checkout');

  const key = { threadId:id, host:'github.com', repository:'demo/checkout', number:42 };
  const link = { type:'thread.pull-request.link', commandId:'link-own-pr', ...key, source:'manual',
    url:'https://github.com/demo/checkout/pull/42?token=synthetic-to-strip#discussion_r42' };
  for (const [commandId, repository, url] of [
    ['link-foreign-pr', 'demo/unrelated', 'https://github.com/demo/unrelated/pull/42'],
    ['link-wrong-port', 'demo/checkout', 'https://github.com:8443/demo/checkout/pull/42'],
  ]) {
    const refused = await client.request('orchestration.dispatchCommand', { ...link, commandId, repository, url });
    assert.match(failureOf(refused).message, /does not match any remote/);
  }
  await client.call('orchestration.dispatchCommand', link);
  await client.call('orchestration.dispatchCommand', { ...link, commandId:'link-same-pr-again' });
  assert(gitReads.length > 0);
  for (const read of gitReads) assert.deepEqual(read, { cwd:exampleWorktree, query: {
    action:'repositoryRemotes', identity:{ repositoryId:'1:2', checkoutId:'1:3' },
  } });

  const metadataKey = 'hoh-host.thread-metadata.v1';
  const saved = JSON.parse(storage.getItem(metadataKey))[id].pullRequests;
  assert.equal(saved.length, 1);
  assert.equal(saved[0].url, 'https://github.com/demo/checkout/pull/42');
  assert.equal(saved[0].snapshot, null);
  const restartedEngine = new FakeEngine({ store: engine.store });
  worktreeFixture(restartedEngine);
  const restarted = connect(restartedEngine, storage, worktreePlatform);
  t.after(() => { restarted.client.close(); restarted.host.stop(); });
  const shell = await restarted.client.stream('orchestration.subscribeShell', {});
  const snapshot = await shell.until(value => value.kind === 'snapshot' && value.snapshot.threads.some(thread => thread.id === id));
  assert.deepEqual(snapshot.snapshot.threads.find(thread => thread.id === id).pullRequests, saved);
  assert.deepEqual((await restarted.client.call('orchestration.getThreadProjection', { threadId:id })).thread.pullRequests, saved);
  await restarted.client.call('orchestration.dispatchCommand', { type:'thread.pull-request.unlink', commandId:'unlink-own-pr', ...key });
  assert.deepEqual(JSON.parse(storage.getItem(metadataKey))[id].pullRequests, []);
  assert.equal(restartedEngine.starts.length, 0);
});

test('project content search uses the desktop search only for an opened project', async t => {
  const cwd = '/home/person/Projects/site';
  const input = { cwd, query: ' fox ', limit: 3, caseSensitive: false, wholeWord: true, useRegex: false };
  const expected = { matches: [{ path: 'note.md', lineNumber: 2, lineContent: '🦊 Fox foxes', matchRanges: [{ start: 3, end: 6 }] }], truncated: false };
  const engine = new FakeEngine();
  const calls = [];
  engine.searchProjectContents = async request => { calls.push(request); return expected; };
  const { host, client } = connect(engine, null);
  t.after(() => { client.close(); host.stop(); });
  const rejected = await client.request('projects.searchContents', input);
  assert.equal(failureOf(rejected)._tag, 'ProjectSearchContentsError');
  assert.equal(calls.length, 0);

  await client.call('projects.mutate', create('search-project', cwd));
  assert.deepEqual(await client.call('projects.searchContents', input), expected);
  assert.deepEqual(calls, [input]);
});

test('project paths keep trailing spaces and a changed resolved folder refuses the first message', async () => {
  const spaced = '/home/person/Projects/site ';
  const engine = new FakeEngine({ folders: ['/home/person/Documents/HoH', spaced, '/home/person/Projects/site'] });
  const { client } = connect(engine, null);
  assert.equal((await client.call('projects.mutate', create('p-spaced', spaced, 'Spaced'))).workspaceRoot, spaced);
  const request = engine.request.bind(engine);
  engine.request = async (method, params) => method === 'session/working-directory/set'
    ? { cwd: '/home/person/Projects/site' }
    : request(method, params);
  const result = await client.request('orchestration.launchThread', {
    commandId: 'changed-folder', threadId: 'changed-folder', projectId: 'p-spaced', title: 'Test',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'full-access',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'not-sent', text: 'Do not send', attachments: [] },
  });
  assert.match(failureOf(result).message, /folder changed/);
  assert(!engine.requests.some(entry => entry.method === 'session/prompt'));
});

test('the default chat folder can also be explicitly added as a project', async () => {
  const engine = new FakeEngine();
  const storage = new MemoryStorage();
  const { client } = connect(engine, storage);
  await client.call('orchestration.launchThread', {
    commandId: 'scratch', threadId: 'scratch-thread', projectId: 'hoh-project', title: 'Scratch',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  const root = '/home/person/Documents/HoH';
  const project = await client.call('projects.mutate', create('p-default', root));
  assert.equal(project.workspaceRoot, root);
  const again = connect(new FakeEngine({ store: engine.store }), storage);
  const shell = await again.client.stream('orchestration.subscribeShell', {});
  const snapshot = (await shell.until(value => value.kind === 'snapshot')).snapshot;
  assert(snapshot.projects.some(value => value.id === 'p-default' && value.workspaceRoot === root));
});

test('Add project: T3 browses folders through the Tauri host (folders only, hidden ones when asked), without it says so', async () => {
  const engine = new FakeEngine();
  const { client } = connect(engine, null);
  const home = await client.call('filesystem.browse', { partialPath: '~/' });
  assert.equal(home.parentPath, '/home/person');
  assert.deepEqual(home.entries.map(entry => entry.name), ['.config', 'Documents', 'Projects']);
  const typed = await client.call('filesystem.browse', { partialPath: '/home/person/Projects/s' });
  assert.deepEqual(typed, { parentPath: '/home/person/Projects', entries: [{ name: 'site', fullPath: '/home/person/Projects/site' }] });
  const missing = await client.request('filesystem.browse', { partialPath: '/nowhere/' });
  assert.deepEqual([failureOf(missing)._tag, failureOf(missing).failure, failureOf(missing).message], ['FilesystemBrowseError', 'read_directory_failed', 'No such folder: /nowhere']);
  // A Tauri host without the folder list: T3 shows the reason, and a typed full path still adds the project.
  const bare = new FakeEngine(); bare.browseFolders = undefined;
  const { client: other } = connect(bare, null);
  const unavailable = await other.request('filesystem.browse', { partialPath: '~/' });
  assert.match(failureOf(unavailable).message, /cannot list folders/);
  assert.equal((await other.call('projects.mutate', create('p-typed', '/home/person/Projects/tools'))).workspaceRoot, '/home/person/Projects/tools');
});

test('a Windows picker path becomes a project and opens a chat in its resolved folder', async () => {
  const drive = 'C:\\';
  const selected = String.raw`C:\Users\Ada\My Project`;
  const canonical = String.raw`\\?\C:\Users\Ada\My Project`;
  const engine = new FakeEngine({ folders: [canonical] });
  engine.browseFolders = async ({ partialPath }) => {
    if (partialPath === drive) return { parentPath: drive, entries: [{ name: 'Users', fullPath: `${drive}Users` }] };
    assert.equal(partialPath, `${selected}\\`);
    return { parentPath: selected, entries: [] };
  };
  const request = engine.request.bind(engine);
  engine.request = (method, params) => {
    if (method === 'hoh/workspace/add') {
      assert.deepEqual(params, { cwd: selected });
      return request(method, { cwd: canonical });
    }
    return request(method, params);
  };

  const { client } = connect(engine, null, { os: 'windows', arch: 'x64' });
  const driveFolders = await client.call('filesystem.browse', { partialPath: drive });
  assert.deepEqual(driveFolders, { parentPath: drive, entries: [{ name: 'Users', fullPath: `${drive}Users` }] });
  const project = await client.call('projects.mutate', { ...create('p-windows', `${selected}\\`), title: undefined });
  assert.equal(project.workspaceRoot, canonical);
  assert.equal(project.title, 'My Project');
  for (const invalid of ['C:', 'C:relative', String.raw`\\.\C:\Users`, String.raw`\\server`]) {
    const result = await client.request('projects.mutate', create('p-invalid', invalid));
    assert.match(failureOf(result).message, /full path/);
  }

  const launched = await client.call('orchestration.launchThread', {
    commandId: 'launch-windows', threadId: 'thread-windows', projectId: 'p-windows', title: 'First Windows chat',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'windows-first-message', text: 'First prompt', attachments: [] },
  });
  assert.equal(launched.projection.thread.projectId, 'p-windows');
  assert.deepEqual(engine.starts, [{ sessionId: 'thread-windows', executor: 'claude', cwd: canonical }]);
});

test('a project ID outside the memory limit still sends a regular prompt', async t => {
  const engine = new FakeEngine();
  const { host, client } = connect(engine, null);
  t.after(() => { host.stop(); client.close(); });
  const projectId = 'ё'.repeat(65);
  await client.call('projects.mutate', create(projectId, '/home/person/Projects/site'));
  await client.call('orchestration.launchThread', {
    commandId: 'legacy-id-launch', threadId: 'legacy-project-id', projectId,
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    initialMessage: { messageId: 'first-message', text: 'Start working', attachments: [] },
  });
  const prompt = engine.requests.find(request => request.method === 'session/prompt').params;
  assert.equal(prompt.sessionId, 'legacy-project-id');
  assert.ok(!('memoryScope' in prompt));
});

test('a folder becomes a T3 project; a chat in it runs in that folder; the list and the chat\'s place survive a restart', async () => {
  const storage = new MemoryStorage();
  const store = new Map();
  const engine = new FakeEngine({ store });
  const { client } = connect(engine, storage);
  const shell = await client.stream('orchestration.subscribeShell', {});
  const first = await shell.until(value => value.kind === 'snapshot');
  assert.deepEqual(first.snapshot.projects, []);

  const project = await client.call('projects.mutate', create('p-site', '/home/person/Projects/site/', 'site'));
  assert.deepEqual({ id: project.id, title: project.title, root: project.workspaceRoot, deletedAt: project.deletedAt }, { id: 'p-site', title: 'site', root: '/home/person/Projects/site', deletedAt: null });
  assert.equal((await shell.until(value => value.kind === 'project.updated')).project.id, 'p-site');
  // A folder that is not there, a path that is not full, the same folder twice: T3's ProjectMutationError.
  for (const [mutation, words] of [
    [create('p-gone', '/home/person/Gone'), /cannot be opened: No such folder/],
    [create('p-rel', 'Projects/site'), /full path/],
    [create('p-twice', '/home/person/Projects/site'), /already a project/],
  ]) {
    const exit = await client.request('projects.mutate', mutation);
    assert.equal(failureOf(exit)._tag, 'ProjectMutationError'); assert.match(failureOf(exit).message, words);
  }

  const launched = await client.call('orchestration.launchThread', {
    commandId: 'cmd-1', threadId: 'thread-site', projectId: 'p-site', title: 'Fix the build', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-1', text: 'Build it', attachments: [] },
  });
  assert.equal(launched.projection.thread.projectId, 'p-site');
  // The folder is set with the current window's request, before the message goes to Claude.
  const order = engine.requests.map(request => request.method).filter(method => method.startsWith('session/working-directory') || method === 'session/prompt');
  assert.deepEqual(order, ['session/working-directory/get', 'session/working-directory/set', 'session/prompt']);
  assert.deepEqual(engine.requests.find(request => request.method === 'session/prompt').params.memoryScope, { projectId: 'p-site' });
  assert.deepEqual(engine.requests.find(request => request.method === 'session/working-directory/set').params, { sessionId: 'thread-site', path: '/home/person/Projects/site' });
  assert.deepEqual(engine.starts, [{ sessionId: 'thread-site', executor: 'claude', cwd: '/home/person/Projects/site' }]);
  const moved = await client.request('orchestration.launchThread', {
    commandId: 'cmd-move', threadId: 'thread-site', projectId: 'hoh-project', title: 'Move',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-move', text: 'Do not send', attachments: [] },
  });
  assert.match(failureOf(moved).message, /cannot change its project folder/);
  const recreated = await client.request('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'cmd-recreate', threadId: 'thread-site', projectId: 'hoh-project', title: 'Move',
  });
  assert.match(failureOf(recreated).message, /cannot change its project folder/);
  assert.equal(engine.requests.filter(request => request.method === 'session/prompt').length, 1);
  assert.equal((await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'thread-site')).thread.projectId, 'p-site');
  // A rejected project transition is validated before the launch can widen Claude's global mode.
  const accessSetsBeforeRejectedLaunch = engine.requests.filter(request => request.method === 'hoh/executor/access/set').length;
  for (const projectId of ['p-missing', 'hoh-project']) {
    await assert.rejects(() => client.call('orchestration.launchThread', {
      commandId: `rejected-${projectId}`, threadId: 'thread-site', projectId, title: 'Must stay put',
      modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'full-access', interactionMode: 'default',
      initialMessage: { messageId: `rejected-message-${projectId}`, text: 'must not run', attachments: [] },
    }), /project/i);
  }
  assert.equal(engine.requests.filter(request => request.method === 'hoh/executor/access/set').length, accessSetsBeforeRejectedLaunch);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'thread-site' })).thread.runtimeMode, 'approval-required');
  // T3 may create a scratch draft before its project picker settles. The explicit launch project
  // wins before the first prompt, and that association is durable across a window restart.
  await client.call('orchestration.dispatchCommand', {
    type: 'thread.create', commandId: 'draft-create', threadId: 'draft-site', projectId: 'hoh-project', title: 'Draft',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
  });
  const draft = await client.call('orchestration.launchThread', {
    commandId: 'draft-launch', threadId: 'draft-site', projectId: 'p-site', title: 'Draft',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required', interactionMode: 'default',
    workspaceStrategy: { type: 'root' }, initialMessage: { messageId: 'draft-message', text: 'Use this project', attachments: [] },
  });
  assert.equal(draft.projection.thread.projectId, 'p-site');
  const draftSet = engine.requests.find(request => request.method === 'session/working-directory/set' && request.params.sessionId === 'draft-site');
  assert.deepEqual(draftSet?.params, { sessionId: 'draft-site', path: '/home/person/Projects/site' });
  // A chat without a project stays in "No project", the engine's default folder.
  await client.call('orchestration.launchThread', {
    commandId: 'cmd-2', threadId: 'thread-plain', projectId: 'hoh-project', title: 'Plain', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  assert.equal(engine.requests.filter(request => request.method === 'session/working-directory/set').length, 2);
  assert.equal(engine.requests.some(request => request.method === 'session/working-directory/set' && request.params.sessionId === 'thread-plain'), false);
  assert.equal((await client.call('server.getConfig', {})).scratchWorkspaceRoot, '/home/person/Documents/HoH');

  // Restart: a new engine process over the same sessions, a new page over the same storage.
  const restartedEngine = new FakeEngine({ store });
  const { client: again } = connect(restartedEngine, storage);
  const againShell = await again.stream('orchestration.subscribeShell', {});
  const restored = await againShell.until(value => value.kind === 'snapshot');
  assert.deepEqual(restored.snapshot.projects.map(p => [p.id, p.title, p.workspaceRoot]).sort(), [['hoh-project', 'No project', '/home/person/Documents/HoH'], ['p-site', 'site', '/home/person/Projects/site']]);
  assert.deepEqual(Object.fromEntries(restored.snapshot.threads.map(t => [t.id, t.projectId])), { 'thread-site': 'p-site', 'thread-plain': 'hoh-project', 'draft-site': 'p-site' });
  assert.equal(store.get('thread-site').cwd, '/home/person/Projects/site');
  await again.call('orchestration.launchThread', {
    commandId: 'cmd-after-restart', threadId: 'thread-site-2', projectId: 'p-site', title: 'After restart',
    modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' }, runtimeMode: 'approval-required',
    interactionMode: 'default', workspaceStrategy: { type: 'root' },
    initialMessage: { messageId: 'm-after-restart', text: 'Build again', attachments: [] },
  });
  assert.deepEqual(restartedEngine.starts, [{ sessionId: 'thread-site-2', executor: 'claude', cwd: '/home/person/Projects/site' }]);
  assert.equal((await again.call('server.getConfig', {})).scratchWorkspaceRoot, '/home/person/Documents/HoH');
  // Opening history preserves the supplied title when the engine has no title of its own.
  await again.call('orchestration.getThreadProjection', { threadId: 'thread-site' });
  assert.equal((await againShell.until(value => value.kind === 'thread.updated' && value.thread.id === 'thread-site')).thread.title, 'Fix the build');
});

test('changing a project folder updates new chats, preserves existing chat cwd, and refuses while a chat is active', async () => {
  const engine = new FakeEngine({ folders: [
    '/home/person/Documents/HoH', '/home/person/Projects/site', '/home/person/Projects/renamed',
  ] });
  engine.seed('history', 'Existing chat', [
    ['working-directory/change', { cwd: '/home/person/Projects/site' }],
    ['user/message', { id: 'old-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Keep this chat binding' }] }],
  ]);
  const { host, client } = connect(engine, null);
  await client.call('projects.mutate', create('p-site', '/home/person/Projects/site'));
  await client.call('orchestration.getThreadProjection', { threadId: 'history' });
  assert.equal(host.threads.get('history').projectId, 'p-site');

  engine.emitStatus('history', 'running');
  const active = await client.request('projects.mutate', {
    type: 'project.update', commandId: 'move-active', projectId: 'p-site', workspaceRoot: '/home/person/Projects/renamed',
  });
  assert.match(failureOf(active).message, /Stop active chats/);
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'history' })).thread.projectId, 'p-site');

  engine.emitStatus('history', 'idle');
  const moved = await client.call('projects.mutate', {
    type: 'project.update', commandId: 'move', projectId: 'p-site', workspaceRoot: '/home/person/Projects/renamed',
  });
  assert.equal(moved.workspaceRoot, '/home/person/Projects/renamed');
  assert.equal(host.threads.get('history').cwd, '/home/person/Projects/site');
  assert(engine.projectFolders.has('/home/person/Projects/renamed'));
  await client.call('projects.mutate', create('p-new', '/home/person/Projects/site'));
  assert.equal((await client.call('orchestration.getThreadProjection', { threadId: 'history' })).thread.projectId, 'p-new');
});

test('a chat whose history names a project folder joins that project; refusing the folder fails the start in English', async () => {
  const storage = new MemoryStorage();
  const engine = new FakeEngine();
  // A chat begun in the old window, in a folder the person later adds as a project.
  engine.seed('chat-old', 'Old', [['working-directory/change', { cwd: '/home/person/Projects/tools' }], ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'hi' }] }]]);
  const { client } = connect(engine, storage);
  const shell = await client.stream('orchestration.subscribeShell', {});
  assert.equal((await shell.until(value => value.kind === 'snapshot')).snapshot.threads[0].projectId, 'hoh-project');
  await client.call('projects.mutate', create('p-tools', '/home/person/Projects/tools'));
  await client.call('orchestration.getThreadProjection', { threadId: 'chat-old' });
  assert.equal((await shell.until(value => value.kind === 'thread.updated' && value.thread.id === 'chat-old' && value.thread.projectId === 'p-tools')).thread.projectId, 'p-tools');

  engine.refuseFolder = true;
  const refused = await client.request('orchestration.launchThread', {
    commandId: 'cmd-r', threadId: 'thread-r', projectId: 'p-tools', title: 'R', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  assert.deepEqual([failureOf(refused)._tag, failureOf(refused).message], ['OrchestrationV2ThreadLaunchError', 'You declined this in the HoH confirmation window.']);
  // A typed `~/…` folder (no folder list) becomes the folder the engine resolved once a chat starts in it.
  engine.refuseFolder = false;
  await client.call('projects.mutate', create('p-home', '~/Documents'));
  await client.call('orchestration.launchThread', {
    commandId: 'cmd-h', threadId: 'thread-h', projectId: 'p-home', title: 'H', modelSelection: { instanceId: 'claudeAgent', model: 'claude-sonnet' },
    runtimeMode: 'approval-required', interactionMode: 'default', workspaceStrategy: { type: 'root' },
  });
  assert.equal((await shell.until(value => value.kind === 'project.updated' && value.project.id === 'p-home' && value.project.workspaceRoot.startsWith('/'))).project.workspaceRoot, '/home/person/Documents');
  // Projects: renamed, pinned; one with chats is kept, an empty one is removed.
  assert.equal((await client.call('projects.mutate', { type: 'project.update', commandId: 'u', projectId: 'p-tools', title: 'Tools', pinned: true })).title, 'Tools');
  assert.match(failureOf(await client.request('projects.mutate', { type: 'project.delete', commandId: 'd', projectId: 'p-tools' })).message, /still has chats/);
  await client.call('projects.mutate', create('p-empty', '/home/person/Projects/site'));
  assert.equal((await client.call('projects.mutate', { type: 'project.delete', commandId: 'd2', projectId: 'p-empty' })).id, 'p-empty');
  assert.equal((await shell.until(value => value.kind === 'project.removed')).projectId, 'p-empty');
});

test('a failed turn and an unconfirmed send are T3\'s English "error" items, never the host\'s Russian words', async () => {
  const engine = new FakeEngine();
  engine.seed('chat-e', 'E', [
    ['user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'go' }] }], ['turn/start', { turn: 1 }],
    ['turn/end', { turn: 1, reason: { kind: 'error', error: { message: 'Claude exited with code 1', code: 'UNKNOWN' } } }],
    ['user/message', { id: 'u2', source: { kind: 'user' }, content: [{ type: 'text', text: 'again' }] }], ['turn/start', { turn: 2 }],
    ['turn/end', { turn: 2, reason: { kind: 'error', error: { message: 'Помощник упал', code: 'UNKNOWN' } } }],
  ]);
  const { client } = connect(engine, null);
  const projection = await client.call('orchestration.getThreadProjection', { threadId: 'chat-e' });
  const errors = projection.turnItems.filter(item => item.type === 'error');
  assert.deepEqual(errors.map(item => [item.title, item.status, item.failure.class, item.failure.message]), [
    ['Provider error', 'failed', 'provider_error', 'Claude exited with code 1'],
    ['Provider error', 'failed', 'provider_error', 'Provider turn failed.'],
  ]);
  assert.equal(projection.runs.at(-1).status, 'failed');
  const request = engine.request.bind(engine);
  engine.request = (method, params) => method === 'session/prompt' ? Promise.reject({ code: 'connecting', message: 'Помощник ещё подключается' }) : request(method, params);
  const sent = await client.request('orchestration.dispatchCommand', { type: 'message.dispatch', commandId: 'c1', threadId: 'chat-e', messageId: 'm-x', text: 'hello', attachments: [], createdBy: 'user', creationSource: 'web', dispatchMode: { type: 'start_immediately' } });
  assert.equal(failureOf(sent).message, 'Atelier is connecting to the assistant.');
  const after = await client.call('orchestration.getThreadProjection', { threadId: 'chat-e' });
  const unsent = after.turnItems.at(-1);
  assert.deepEqual([unsent.type, unsent.title, unsent.failure.class, unsent.failure.message, unsent.failure.code], ['error', 'Delivery unconfirmed', 'transport_error', 'Atelier could not confirm whether this message was sent. Check the conversation before trying again.', 'connecting']);
});

test('import keeps the original project and global selection, and replays history without sending a prompt or requesting a title', async () => {
  const storage = new MemoryStorage();
  const selected = { executor: 'codex', model: 'gpt-6-sol' };
  const engine = new FakeEngine({ access: { mode: 'confirm', selected } });
  const request = engine.request.bind(engine);
  const id = 'import-claude-abc';
  const original = '![image](local.png)\n\n[open](report.html "hoh-preview")\n\n\uE200visualize\uE202{"path":"report.html"}\uE201';
  engine.request = async (method, params) => {
    if (method !== 'session/import') return request(method, params);
    const created = !engine.store.has(id);
    if (created) {
      const row = engine.seed(id, 'New chat', [
        ['plugin:external-harness/session', { harness: 'claude', nativeSessionId: null, importedFrom: 'codex' }],
        ['session/title', { title: 'New chat', source: { kind: 'user' } }],
        ['turn/start', { turn: 1 }],
        ['user/message', { id: 'm', source: { kind: 'user', imported: true }, content: [{ type: 'text', text: 'Earlier question [file](secret.png)' }] }],
        ['assistant/message', { turn: 1, step: 1, imported: true, message: { id: 'a', content: [{ type: 'text', text: original }] } }],
        ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
        ['session/end-seed', { inherited: true }],
      ]);
      row.model = params.model;
      row.executor = params.executor;
    }
    const row = engine.store.get(id);
    return { created, session: { id, title: row.title, updatedAt: row.updatedAt } };
  };
  const { host, client } = connect(engine, storage);
  await host.start();
  await client.call('projects.mutate', create('p-site', '/home/person/Projects/site'));
  const source = { kind: 'file', text: '{"cwd":"/untrusted"}' };
  const first = await host.sessionImport.save(source, 'abc', 'claude', 'p-site');
  assert.equal(first.created, true);
  assert.equal(first.warning, undefined);
  const again = await host.sessionImport.save(source, 'abc', 'claude', 'hoh-project');
  assert.equal(again.created, false);
  assert.ok(again.warning);
  assert.deepEqual(engine.requests.filter(r => r.method === 'session/working-directory/set').map(r => r.params.path), ['/home/person/Projects/site']);
  assert.deepEqual(engine.access.selected, selected);
  const history = await client.call('orchestration.getThreadProjection', { threadId: first.id });
  assert.equal(history.thread.projectId, 'p-site');
  assert.ok(history.messages[0].text.startsWith('Earlier question'));
  assert.doesNotMatch(history.messages[0].text, /\[/);
  const answer = history.messages[1].text;
  assert.ok(answer.includes('local.png') && answer.includes('report.html'));
  assert.doesNotMatch(answer, /\[|\uE200/);
  host.stop();
  const next = new FakeEngine({ store: engine.store });
  const restarted = connect(next, storage);
  const stream = await restarted.client.stream('orchestration.subscribeShell', {});
  const { snapshot } = await stream.until(value => value.kind === 'snapshot');
  assert.equal(snapshot.threads.find(thread => thread.id === id)?.projectId, 'p-site');
  const replay = await restarted.client.call('orchestration.getThreadProjection', { threadId: id });
  assert.equal(replay.messages[1].text, answer);
  assert.deepEqual([...engine.requests, ...next.requests].filter(({ method }) =>
    ['session/prompt', 'hoh/executor/title/generate', 'hoh/executor/select'].includes(method)), []);
  restarted.host.stop();
});
