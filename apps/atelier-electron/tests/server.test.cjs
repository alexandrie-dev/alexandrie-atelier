'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs/promises');
const { tmpdir } = require('node:os');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { createInterface } = require('node:readline');
const { startServer } = require('../transport.cjs');
const build = process.env.HOH_BUILD_DIR;
const executable = path.join(build, 'desktop/debug/atelier-server');

async function environment(t) {
  const base = await fs.mkdtemp(path.join(tmpdir(), 'atelier-electron-test-'));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  await fs.mkdir(path.join(base, 'Documents'));
  return {
    HOME: base, PATH: process.env.PATH, HOH_WINDOW_HOME: base,
    XDG_CONFIG_HOME: path.join(base, 'config'), XDG_DATA_HOME: path.join(base, 'data'),
    XDG_CACHE_HOME: path.join(base, 'cache'), DSH_AGENTS_HOME: path.join(base, 'agents'),
    HOH_ENGINE_PATH: path.join(build, 'engine/debug/hoh'),
  };
}

test('loopback rejects an unauthenticated upgrade and exits on parent EOF', async t => {
  const env = await environment(t);
  const child = spawn(executable, [], { env });
  const exit = once(child, 'close');
  t.after(() => { child.stdin.end(); return exit; });
  const lines = createInterface({ input: child.stdout });
  const [{ port }] = (await once(lines, 'line')).map(JSON.parse);
  const second = startServer(executable, { disconnected: assert.fail }, env);
  await assert.rejects(second.connected, /Close the running Atelier window/);
  await second.stop();
  const ws = new WebSocket('ws://127.0.0.1:' + port + '/desktop', 'wrong');
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', () => reject(new Error('Unauthorized connection')));
    ws.addEventListener('error', resolve);
  });
  child.stdin.end();
  assert.deepEqual(await exit, [0, null]);
});

test('native approval broker, file scope, engine recovery and shutdown with real hoh', async t => {
  const env = await environment(t);
  const folder = path.join(env.HOME, 'sample');
  await fs.mkdir(folder);
  await fs.writeFile(path.join(folder, 'hello.txt'), 'hello');
  const { EventEmitter } = require('node:events');
  const events = new EventEmitter();
  let disconnected = false;
  const server = startServer(executable, {
    notify: ({event, payload}) => { if (event === 'engine-status') events.emit(payload.state, payload); },
    dialog: () => { throw new Error('Unexpected modal'); },
    disconnected: () => { disconnected = true; },
  }, env);
  t.after(() => server.stop());
  const rpc = (method, params = {}) => server.invoke('engine_request', { method, params });
  const ready = once(events, 'ready');
  await server.connected;
  await ready;
  assert.equal((await rpc('app/engine-status')).state, 'ready');
  await assert.rejects(rpc('initialize'));
  await assert.rejects(rpc('shutdown'));
  await assert.rejects(server.invoke('project_read_file', {cwd: folder, path:'hello.txt', allowMissing:false}));
  const result = await rpc('hoh/workspace/add', {cwd:folder});
  assert.equal(result.cwd, folder);
  const [file, settings, listing] = await Promise.all([
    server.invoke('project_read_file', {cwd:folder, path:'hello.txt', allowMissing:false}),
    rpc('hoh/settings/get'), rpc('session/list', {headersOnly:true}),
  ]);
  assert.match(JSON.stringify(file), /hello/);
  assert.ok(settings && listing);
  await assert.rejects(server.invoke('project_read_file', {cwd:folder, path:'../other', allowMissing:false}));
  const outside = path.join(env.HOME, 'sample-feature', 'example.py');
  await fs.mkdir(path.dirname(outside));
  await fs.writeFile(outside, 'print(42)');
  const preview = { cwd: folder, path: outside, allowMissing: false, externalPreview: true };
  const source = await server.invoke('project_read_file', preview);
  assert.equal(source.contents, 'print(42)');
  assert.equal(source.fileRevision, undefined);
  await assert.rejects(server.invoke('project_read_file', { ...preview, externalPreview: false }));
  await assert.rejects(server.invoke('project_read_file', { ...preview, allowMissing: true }));
  await assert.rejects(server.invoke('project_list_entries', { cwd: path.dirname(outside), directoryPath: '' }));
  await assert.rejects(server.invoke('approval_decide', {approvalId:'missing', outcome:'allowed-once'}));
  const again = once(events, 'ready');
  await rpc('app/restart-engine');
  await again;
  assert.equal((await rpc('app/engine-status')).state,'ready');
  assert.equal(disconnected, false);
  assert.equal(await server.stop(), 0);
});

test('a streamed local chat survives a complete desktop server restart', { timeout: 30000 }, async t => {
  const { createServer } = require('node:http');
  const { EventEmitter } = require('node:events');
  const { setTimeout: delay } = require('node:timers/promises');
  const env = await environment(t);
  env.XDG_RUNTIME_DIR = path.join(env.HOME, 'runtime');
  await fs.mkdir(env.XDG_RUNTIME_DIR, { mode: 0o700 });
  const sessionId = 'window-main';
  const network = createServer(async (req, res) => {
    req.resume();
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    for (const [index, content] of ['Local ', 'stream.'].entries()) {
      const delta = index === 0 ? { role: 'assistant', content } : { content };
      const chunk = { id: 'local', object: 'chat.completion.chunk', model: 'window-mock',
        choices: [{ index: 0, delta, finish_reason: null }] };
      res.write('data: ' + JSON.stringify(chunk) + '\n\n');
      await delay(80);
    }
    res.end('data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n');
  });
  network.listen(0, '127.0.0.1');
  await once(network, 'listening');
  t.after(() => network.close());
  const baseUrl = 'http://127.0.0.1:' + network.address().port + '/v1';
  const frames = [];
  const events = new EventEmitter();
  let server;
  t.after(() => server?.stop());
  async function launch() {
    const ready = once(events, 'ready');
    server = startServer(executable, {
      notify({event, payload}) {
        if (event === 'engine-status') events.emit(payload.state);
        if (event !== 'engine-notification') return;
        frames.push(payload);
        if (payload.method === 'session.event' && payload.params.event.type === 'turn/end') events.emit('done');
      },
      async dialog(kind, data) {
        if (kind !== 'approval' || !data.humanText) return false;
        await delay(1100);
        return true;
      },
      disconnected() { events.emit('error', Error('Unexpected shutdown')); },
    }, env);
    await server.connected;
    await ready;
  }
  const rpc = (method, params) => server.invoke('engine_request', { method, params });
  await launch();
  await rpc('hoh/model/key/set', {apiKey: 'fixture-only', baseUrl});
  await rpc('hoh/settings/set', {model: {model: 'window-mock', baseUrl}});
  const done = once(events, 'done');
  const result = await rpc('session/prompt', {sessionId, contentBlocks: [{type:'text', text:'Local test question'}]});
  assert.equal(typeof result.messageId, 'string');
  await done;
  const wire = JSON.stringify(frames);
  assert.doesNotMatch(wire, /fixture-only/);
  const deltas = frames.filter(event => event.method === 'session.assistant-stream' &&
    event.params.sessionId === sessionId && event.params.frame?.chunk?.type === 'text-delta');
  assert.deepEqual(deltas.map(event => event.params.frame.chunk.text), ['Local ', 'stream.']);
  await server.stop();
  await launch();
  await rpc('session/resume', {sessionId});
  const history = await rpc('session/events', {sessionId, limit: 1000});
  assert.match(JSON.stringify(history), /Local test question/);
  assert.match(JSON.stringify(history), /Local stream\./);

  // Reopening an existing chat must also resolve absolute reports outside its project.
  const report = path.join(env.HOME, 'saved reports', 'example.html');
  await fs.mkdir(path.dirname(report));
  await fs.writeFile(report, '<p>External report</p>');
  const cwd = (await rpc('session/working-directory/get', { sessionId })).cwd;
  assert.ok(path.relative(cwd, report).startsWith('..' + path.sep));
  const url = await server.invoke('preview_html', { sessionId, path: report });
  assert.match(url, /^hoh-preview:\/\/localhost\/[a-f0-9]{48}$/);
  assert.match(await server.invoke('preview_document', { url }), /^<p>External report<\/p>/);
  await assert.rejects(server.invoke('project_list_entries', { cwd: path.dirname(report), directoryPath: '' }));
});
