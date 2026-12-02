import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let built;
let mod;
before(async () => {
  built = await buildHost();
  mod = { host: await built.load('host'), wire: await built.load('wire'), socket: await built.load('socket') };
});
after(async () => { if (built) await rm(built.dir, { recursive: true, force: true }); });

test('Stop after a lost Kimi receipt targets one run, waits for journal confirmation, and never resends', async () => {
  const engine = new FakeEngine();
  const threadId = 'kimi-stop-lost-receipt';
  Object.assign(engine.seed(threadId, 'Kimi chat', []), { executor: 'kimi', model: 'kimi-code/pro', runtimeMode: 'full' });
  const request = engine.request.bind(engine);
  const stops = [];
  const promptIds = [];
  engine.request = (method, params) => {
    if (method === 'session/prompt') {
      promptIds.push(params.messageId);
      if (params.messageId === 'uncertain-send') return Promise.reject({ code: 'request-timeout', message: 'lost prompt receipt' });
    }
    if (method === 'session/cancel') { stops.push(params); return Promise.resolve({}); }
    return request(method, params);
  };
  const host = new mod.host.HohHost({ engine, throttleMs: 0 });
  const server = new mod.wire.WireServer(host.handlers());
  const client = new WireClient(mod.socket.HohWebSocket, server);
  const projection = () => client.call('orchestration.getThreadProjection', { threadId });
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId });
    await stream.until(value => value.kind === 'snapshot' && value.projection.thread.runtimeMode === 'full-access');
    await client.call('orchestration.dispatchCommand', {
      type: 'message.dispatch', commandId: 'uncertain-send', threadId, messageId: 'uncertain-send',
      text: 'Do not run twice', attachments: [],
    });
    await stream.until(value => value.kind === 'snapshot' && value.projection.turnItems.some(item =>
      item.type === 'system_notice' && /could not confirm whether it received this message/i.test(item.message)));

    await client.call('orchestration.dispatchCommand', { type: 'thread.stop', commandId: 'stop-uncertain', threadId });
    assert.equal(stops.length, 1);
    assert.equal(stops[0].hohStopGeneration.runId, 'run-uncertain-send');
    assert.deepEqual((await projection()).runs.map(run => run.status), ['queued'], 'RPC acknowledgement is not proof the run stopped');

    engine.emitEvent(threadId, 'turn/start', { turn: 1 });
    engine.emitEvent(threadId, 'user/message', {
      id: 'engine-uncertain-send', source: { kind: 'user' }, content: [{ type: 'text', text: 'Do not run twice' }],
    });
    engine.emitEvent(threadId, 'turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } });
    const stopped = await stream.until(value => value.kind === 'snapshot' && value.projection.runs[0]?.status === 'interrupted');
    assert.deepEqual(stopped.projection.runs.map(run => run.status), ['interrupted']);
    assert.equal(stopped.projection.turnItems.filter(item => item.type === 'run_interrupt_result').length, 1);

    await client.call('orchestration.dispatchCommand', {
      type: 'thread.stop', commandId: 'late-stop-old-run', threadId, runId: 'run-uncertain-send',
    });
    assert.equal(stops.length, 1, 'repeating Stop for the completed run cannot issue a second cancel');
    assert.deepEqual(promptIds, ['uncertain-send'], 'history reconciliation never repeats an uncertain prompt');
  } finally {
    host.stop();
    client.close();
  }
});
