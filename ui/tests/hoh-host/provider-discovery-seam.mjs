// Run from the checkout whose UI should be tested. The actual engine handles all four
// discovery requests. FakeEngine supplies independent desktop/session methods so no prompt
// or account traffic ever reaches a live provider.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { tmpdir } from 'node:os';
import { parseArgs } from 'node:util';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

const { values } = parseArgs({ options: { engine: { type: 'string' }, codex: { type: 'string' } } });
assert(values.engine, 'Pass --engine /absolute/path/to/hoh');
const binary = resolve(values.engine);
await access(binary);

const fixture = `#!${process.execPath}
const { createInterface } = require('node:readline');
const results = {
  initialize: { serverInfo: { version: '0.172.0' } },
  'model/list': { data: [{ id: 'fixture-codex', model: 'fixture-codex', displayName: 'Fixture Codex', isDefault: true }], nextCursor: null },
  'account/read': { account: { type: 'apiKey' }, requiresOpenaiAuth: true },
  'configRequirements/read': { requirements: null },
};
createInterface({ input: process.stdin }).on('line', line => {
  const { id, method } = JSON.parse(line);
  if (id === undefined) return;
  const body = method in results ? { result: results[method] } : { error: { code: -32601, message: 'Method not found' } };
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, ...body }) + '\\n');
});
`;

const root = await mkdtemp(join(tmpdir(), 'atelier-provider-seam-'));
let host, client;
try {
  const dir = name => join(root, name);
  await Promise.all(['bin', 'home', 'profile', 'codex', 'tmp', 'workspace'].map(name => mkdir(dir(name), { mode: 0o700 })));
  if (values.codex) {
    await symlink(resolve(values.codex), dir('bin/codex'));
    // Local disposable API-mode credential, never loaded from the developer's profile.
    await writeFile(dir('codex/auth.json'), JSON.stringify({ OPENAI_API_KEY: 'sk-offline-fixture-only' }), { mode: 0o600 });
  } else {
    await writeFile(dir('bin/codex'), fixture, { mode: 0o700 });
  }
  const proxy = 'http://127.0.0.1:9';
  const native = spawn(binary, ['--profile', 'window'], {
    cwd: dir('workspace'), timeout: 90000, stdio: ['pipe', 'pipe', 'inherit'], env: {
      PATH: dir('bin'), HOME: dir('home'), DSH_HOME: dir('profile'), CODEX_HOME: dir('codex'), TMPDIR: dir('tmp'), LANG: 'C.UTF-8',
      HTTP_PROXY: proxy, HTTPS_PROXY: proxy, ALL_PROXY: proxy, OPENAI_BASE_URL: proxy + '/v1',
    },
  });
  const exited = once(native, 'exit');
  const lines = createInterface({ input: native.stdout })[Symbol.asyncIterator]();
  let nextId = 0;
  async function rpc(method, params) {
    const id = String(++nextId);
    native.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    for (;;) {
      const { value, done } = await lines.next();
      assert(!done, 'Engine exited while answering ' + method);
      const frame = JSON.parse(value);
      if (frame.id !== id || frame.method) continue;
      assert(!frame.error, JSON.stringify(frame.error));
      return frame.result;
    }
  }
  const discoveries = {};
  try {
    await rpc('initialize', { cwd: dir('workspace'), provider: 'openai-compatible', model: 'local',
      hoh: { protocolVersion: 1, approvalKey: '01'.repeat(32) }, capabilities: { approvals: 'host', userQuestions: true } });
    for (const executor of ['codex', 'claude', 'pi', 'kimi']) {
      discoveries[executor] = await rpc('hoh/executor/discover', { executor });
    }
  } finally {
    native.stdin.end();
    const stop = setTimeout(() => native.kill('SIGKILL'), 3000);
    try { await exited; } finally { clearTimeout(stop); }
  }
  const codex = discoveries.codex;
  assert.equal(codex.installed, true);
  assert.equal(codex.auth, 'authenticated');
  assert(codex.version && codex.models.length > 0);
  for (const executor of ['claude', 'pi', 'kimi']) assert.equal(discoveries[executor].installed, false, executor);
  process.env.TMPDIR = dir('tmp');
  const built = await buildHost();
  const [{ HohHost }, { WireServer }, { HohWebSocket }] = await Promise.all(['host', 'wire', 'socket'].map(built.load));
  const engine = new FakeEngine({ discovery: discoveries.claude, codexDiscovery: codex, piDiscovery: discoveries.pi, kimiDiscovery: discoveries.kimi });
  host = new HohHost({ engine, throttleMs: 0 });
  client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  await client.call('server.refreshProviders', {});
  const { providers } = await client.call('server.getConfig', {});
  const provider = providers.find(p => p.instanceId === 'codex');
  assert(provider && providers.length === 4);
  assert(providers.filter(p => p !== provider).every(p => p.status !== 'ready'));
  const model = codex.models.find(m => m.isDefault)?.id ?? codex.models[0].id;
  const threadId = 'single-codex-chat';
  const launch = () => client.call('orchestration.launchThread', {
    commandId: 'launch-single-codex', threadId, projectId: 'hoh-project', runtimeMode: 'approval-required',
    modelSelection: { instanceId: 'codex', model },
    initialMessage: { messageId: 'first-message', text: 'Offline readiness check', attachments: [] },
  });
  console.log(JSON.stringify({ version: codex.version, auth: codex.auth, models: codex.models.length, wireStatus: codex.versionStatus,
    providerStatus: provider.status, providerMessage: provider.message, readyProviders: providers.filter(p => p.status === 'ready').map(p => p.instanceId) }));
  assert.equal(provider.status, 'ready');
  assert.equal(provider.availability, 'available');
  const { projection } = await launch();
  assert.equal(projection.thread.modelSelection.instanceId, 'codex');
  assert.equal(engine.requests.find(r => r.method === 'session/prompt')?.params.sessionId, threadId);
} finally {
  host?.stop();
  client?.close();
  await rm(root, { force: true, recursive: true });
}
