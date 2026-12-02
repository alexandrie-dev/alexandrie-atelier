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

test('durability warning retries through session/wait, clears on recovery, and live events do not read history', async () => {
  const engine = new FakeEngine();
  const id = 'durability-thread';
  engine.seed(id, 'Durability', [
    ['turn/start', { turn: 1 }],
    ['user/message', { id: 'durability-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Keep this safe' }] }],
  ]);
  let releaseRetry;
  let waitCount = 0;
  const request = engine.request.bind(engine);
  engine.request = (method, params) => {
    if (method === 'session/wait' && params.sessionId === id) {
      waitCount++;
      if (waitCount === 1) return Promise.reject(JSON.stringify({ code: 'session-not-durable', fromSeq: 2, throughSeq: 5, message: '/private/path/log.jsonl write failed' }));
      if (waitCount === 2) return new Promise(resolve => { releaseRetry = resolve; });
      return Promise.resolve({});
    }
    return request(method, params);
  };

  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const host = new HohHost({ engine, storage, throttleMs: 0 });
  host.durabilityRetryMs = 0;
  const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
    await stream.until(value => value.kind === 'snapshot');
    const initialHistoryReads = engine.requests.filter(entry => entry.method === 'session/events').length;

    for (let turn = 0; turn < 4; turn++) {
      engine.emitEvent(id, 'assistant/message', { turn: 1, message: { id: `live-${turn}`, content: [{ type: 'text', text: 'live' }] } });
      engine.emitFrame(id, { type: 'text_delta', text: 'stream' });
    }
    await tick(20);
    assert.equal(engine.requests.filter(entry => entry.method === 'session/events').length, initialHistoryReads,
      'normal streamed events must not start additional history reads');

    engine.emitEvent(id, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
    const warned = await stream.until(value => value.kind === 'snapshot' &&
      value.projection.visibleTurnItems.some(row => row.item.id === `durability-warning-${id}`));
    const notices = warned.projection.visibleTurnItems.filter(row => row.item.id === `durability-warning-${id}`);
    assert.equal(notices.length, 1);
    assert.equal(notices[0].item.type, 'system_notice');
    assert.match(notices[0].item.message, /not saved yet/i);
    assert.match(notices[0].item.message, /Events 2–5 \(4 total\)/);
    assert.doesNotMatch(notices[0].item.message, /private|log\.jsonl|write failed/i);
    assert.equal(waitCount, 2, 'a bounded retry should be in flight while warning remains visible');

    releaseRetry();
    await stream.until(value => value.kind === 'snapshot' &&
      !value.projection.visibleTurnItems.some(row => row.item.id === `durability-warning-${id}`));
    assert.equal(waitCount, 2, 'a successful retry clears the warning');
    assert.equal(engine.requests.filter(entry => entry.method === 'session/events').length, initialHistoryReads);
    client.close();
    host.stop();

    const restartedHost = new HohHost({ engine, storage, throttleMs: 0 });
    const restartedClient = new WireClient(HohWebSocket, new WireServer(restartedHost.handlers()));
    try {
      const restarted = await restartedClient.stream('orchestration.subscribeThread', { threadId: id });
      const snapshot = await restarted.until(value => value.kind === 'snapshot');
      assert.equal(snapshot.projection.visibleTurnItems.some(row => row.item.id === `durability-warning-${id}`), false,
        'a durable retry clears the persisted warning across an app restart');
    } finally {
      restartedClient.close();
      restartedHost.stop();
    }
  } finally {
    client.close();
    host.stop();
  }
});

test('engine loss keeps the exact unsaved range interrupted through a window restart', async () => {
  const engine = new FakeEngine();
  const id = 'durability-lost-thread';
  engine.seed(id, 'Durability lost', [['turn/start', { turn: 1 }]]);
  let waitCount = 0;
  engine.request = async (method, params) => {
    engine.requests.push({ method, params });
    if (method === 'session/wait' && params.sessionId === id) {
      waitCount++;
      throw JSON.stringify({ code: 'session-not-durable', fromSeq: 0, throughSeq: 3 });
    }
    if (method === 'session/events') return { events: [...engine.store.get(id).events], nextSeq: engine.store.get(id).events.at(-1)?.seq ?? null };
    if (method === 'session/list') return { sessions: [{ id, title: 'Durability lost', updatedAt: 1 }] };
    return {};
  };
  const saved = new Map();
  const storage = { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) };
  const host = new HohHost({ engine, storage, throttleMs: 0 });
  const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  try {
    const stream = await client.stream('orchestration.subscribeThread', { threadId: id });
    await stream.until(value => value.kind === 'snapshot');
    engine.emitStatus(id, 'idle');
    const warning = await stream.until(value => value.kind === 'snapshot' &&
      value.projection.visibleTurnItems.some(row => row.item.id === `durability-warning-${id}`));
    assert.match(warning.projection.visibleTurnItems.find(row => row.item.id === `durability-warning-${id}`).item.message,
      /Events 0–3 \(4 total\)/);
    assert.equal(waitCount, 1, 'live events must not trigger one wait RPC per event');

    engine.setStatus('restarting');
    const interrupted = await stream.until(value => value.kind === 'snapshot' &&
      value.projection.visibleTurnItems.some(row => row.item.id === `durability-warning-${id}` && /engine stopped/i.test(row.item.message)));
    assert.match(interrupted.projection.visibleTurnItems.find(row => row.item.id === `durability-warning-${id}`).item.message,
      /Events 0–3 \(4 total\)/);

    client.close();
    host.stop();
    const restartedHost = new HohHost({ engine: new FakeEngine({ store: engine.store }), storage, throttleMs: 0 });
    const restartedClient = new WireClient(HohWebSocket, new WireServer(restartedHost.handlers()));
    try {
      const restarted = await restartedClient.stream('orchestration.subscribeThread', { threadId: id });
      const snapshot = await restarted.until(value => value.kind === 'snapshot');
      const notice = snapshot.projection.visibleTurnItems.find(row => row.item.id === `durability-warning-${id}`);
      assert.match(notice.item.message, /engine stopped/i);
      assert.match(notice.item.message, /Events 0–3 \(4 total\)/);
    } finally {
      restartedClient.close();
      restartedHost.stop();
    }
  } finally {
    client.close();
    host.stop();
  }
});
