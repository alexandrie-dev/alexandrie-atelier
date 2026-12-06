// Adapted from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
// The Atelier totals come from stored chat events through server.getUsageSummary.
import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import { after, before, test } from 'node:test';
import { buildHost } from './build.mjs';
import { FakeEngine } from './fake-engine.mjs';
import { WireClient } from './wire-client.mjs';

let build, HohHost, HohWebSocket, WireServer, createHohLocalSettings;

before(async () => {
  build = await buildHost({ 'local-settings': 'src/t3-entry/local-settings.ts' });
  ({ HohHost } = await build.load('host'));
  ({ HohWebSocket } = await build.load('socket'));
  ({ WireServer } = await build.load('wire'));
  ({ createHohLocalSettings } = await build.load('local-settings'));
});

after(async () => {
  if (build) await rm(build.dir, { recursive: true, force: true });
});

function connect(t, engine, values = new Map()) {
  const host = new HohHost({
    engine, throttleMs: 0, createLocalSettings: createHohLocalSettings,
    storage: {
      getItem: key => values.get(key) ?? null,
      setItem: (key, value) => values.set(key, value),
    },
  });
  const client = new WireClient(HohWebSocket, new WireServer(host.handlers()));
  t.after(() => {
    client.close();
    host.stop();
  });
  return client;
}

const tokens = {
  inputTokens: 10,
  cacheCreationInputTokens: 2,
  cacheReadInputTokens: 3,
  outputTokens: 4,
};

function seedUsage(engine, id, model, records, executor = 'claude') {
  const session = engine.seed(id, id, []);
  Object.assign(session, { executor, model });
  records.forEach(({ at, reports = [tokens] }, index) => {
    const turn = index + 1;
    engine.persist(id, 'turn/start', { turn });
    engine.persist(id, 'user/message', {
      id: `${id}-message-${turn}`, source: { kind: 'user' },
      content: [{ type: 'text', text: `Question ${turn}` }],
    });
    for (const [report, usage] of reports.entries()) {
      const event = engine.persist(id, 'turn/usage', { turn, usage });
      event.time = Date.parse(at) - (reports.length - report - 1);
    }
    engine.persist(id, 'turn/end', { turn, reason: { kind: 'completed' } });
  });
  return id;
}

const summary = (client, overrides = {}) => client.call('server.getUsageSummary', {
  sinceDay: '2026-08-01', untilDay: '2026-08-31', timeZone: 'UTC', ...overrides,
});

async function loadJournals(client, ...ids) {
  for (const threadId of ids) {
    await client.call('orchestration.getThreadProjection', { threadId });
  }
}

function dayBuckets(result) {
  return result.buckets.map(bucket => [bucket.day, bucket.model, bucket.records]).sort();
}

for (const { zone, beforeMidnight, afterMidnight } of [
  { zone: 'UTC', beforeMidnight: '2026-08-01T23:59:59.999Z', afterMidnight: '2026-08-02T00:00:00.000Z' },
  { zone: 'America/Los_Angeles', beforeMidnight: '2026-08-02T06:59:59.999Z', afterMidnight: '2026-08-02T07:00:00.000Z' },
  { zone: 'Asia/Kathmandu', beforeMidnight: '2026-08-01T18:14:59.999Z', afterMidnight: '2026-08-01T18:15:00.000Z' },
  { zone: '+00:01', beforeMidnight: '2026-08-01T23:58:59.999Z', afterMidnight: '2026-08-01T23:59:00.000Z' },
]) {
  test(`usage splits by local day at midnight in ${zone}`, async t => {
    const engine = new FakeEngine();
    const first = seedUsage(engine, 'primary', 'claude-sonnet', [{ at: beforeMidnight }, { at: afterMidnight }]);
    const second = seedUsage(engine, 'secondary', 'claude-opus', [{ at: afterMidnight }]);
    const client = connect(t, engine);
    await loadJournals(client, first, second);

    assert.deepEqual(dayBuckets(await summary(client, { timeZone: zone })), [
      ['2026-08-01', 'claude-sonnet', 1],
      ['2026-08-02', 'claude-opus', 1],
      ['2026-08-02', 'claude-sonnet', 1],
    ]);
    assert.deepEqual(dayBuckets(await summary(client, { timeZone: zone, sinceDay: '2026-08-02', untilDay: '2026-08-02' })), [
      ['2026-08-02', 'claude-opus', 1],
      ['2026-08-02', 'claude-sonnet', 1],
    ]);
  });
}

test('hourly usage anchors exact bucket starts to the requested rolling window', async t => {
  const engine = new FakeEngine();
  const id = seedUsage(engine, 'rolling', 'claude-sonnet', [
    { at: '2026-08-07T02:40:13.944Z' },
    { at: '2026-08-07T03:40:13.944Z' },
  ]);
  const client = connect(t, engine);
  await loadJournals(client, id);

  const result = await summary(client, {
    timeZone: 'America/Los_Angeles', resolution: 'hour',
    sinceTime: '2026-08-06T04:37:05.250Z', untilTime: '2026-08-07T04:37:05.250Z',
  });
  assert.deepEqual(result.buckets.map(bucket => [bucket.day, bucket.hourStart]), [
    ['2026-08-06', '2026-08-07T02:37:05.250Z'],
    ['2026-08-06', '2026-08-07T03:37:05.250Z'],
  ]);
});

for (const [kind, sinceTime, untilTime] of [
  ['UTC', '2026-08-06T04:37:00.000Z', '2026-08-07T04:37:00.000Z'],
  ['UTC offset', '2026-08-06T10:22:00.000+05:45', '2026-08-07T10:22:00.000+05:45'],
]) {
  test(`hourly usage includes the starting instant and excludes the ending instant with ${kind} bounds`, async t => {
    const engine = new FakeEngine();
    const id = seedUsage(engine, 'boundaries', 'claude-sonnet', [
      { at: '2026-08-06T04:36:59.999Z' },
      { at: '2026-08-06T04:37:00.000Z' },
      { at: '2026-08-07T04:36:59.999Z' },
      { at: '2026-08-07T04:37:00.000Z' },
    ]);
    const client = connect(t, engine);
    await loadJournals(client, id);

    const result = await summary(client, { resolution: 'hour', sinceTime, untilTime });
    assert.deepEqual(result.buckets.map(bucket => [bucket.hourStart, bucket.records]), [
      ['2026-08-06T04:37:00.000Z', 1],
      ['2026-08-07T03:37:00.000Z', 1],
    ]);
  });
}

test('usage combines same-model records across chats with distinct session counts', async t => {
  const engine = new FakeEngine();
  const at = '2026-08-02T12:15:00.000Z';
  const first = seedUsage(engine, 'two-turns', 'claude-sonnet', [{ at }, { at: '2026-08-02T12:16:00.000Z' }]);
  const second = seedUsage(engine, 'one-turn', 'claude-sonnet', [{ at }]);
  const empty = seedUsage(engine, 'unmetered', 'claude-sonnet', []);
  const client = connect(t, engine);
  await loadJournals(client, first, second, empty);

  const result = await summary(client);
  assert.equal(result.buckets.length, 1);
  assert.deepEqual(result.buckets[0], {
    provider: 'claude', day: '2026-08-02', model: 'claude-sonnet', sourcePath: 'hoh:chat-history:claude',
    totals: {
      uncachedInputTokens: 30, cachedInputTokens: 9, cacheCreationTokens: 6,
      outputTokens: 12, reasoningTokens: 0,
    },
    costUsd: 0, cacheSavingsUsd: 0, costSource: 'unpriced',
    records: 3, unpricedRecords: 3, sessions: 2,
  });
  const claude = result.sources.find(source => source.fingerprint.provider === 'claude');
  assert.equal(claude.distinctSessions, 2);
  assert.equal(claude.scannedFiles, 3);
  assert.equal(claude.skippedFiles, 0);
});

test('model prices and aliases persist across hosts and apply to journal usage', async t => {
  const engine = new FakeEngine();
  const at = '2026-08-02T12:15:00.000Z';
  const preview = seedUsage(engine, 'preview-chat', 'preview', [{ at }, { at }]);
  const stable = seedUsage(engine, 'stable-chat', 'stable', [{ at }]);
  const values = new Map();
  const first = connect(t, engine, values);
  const price = {
    inputCostPerMillionTokens: 1_000_000,
    outputCostPerMillionTokens: 2_000_000,
    cacheReadCostPerMillionTokens: 500_000,
    cacheWriteCostPerMillionTokens: 1_500_000,
  };
  const settings = await first.call('server.updateSettings', {
    patch: {
      usagePriceOverrides: { stable: price, unrelated: price },
      usageModelAliases: { preview: 'release-candidate', 'release-candidate': 'stable' },
    },
  });
  assert.deepEqual(settings.usagePriceOverrides.stable, price);
  assert.equal((await first.call('server.getConfig', {})).environment.capabilities.usageModelAliases, true);
  first.close();

  const second = connect(t, engine, values);
  await loadJournals(second, preview, stable);
  const recorded = await second.call('server.getSettings', {});
  assert.deepEqual(recorded.usageModelAliases, { preview: 'release-candidate', 'release-candidate': 'stable' });
  assert.deepEqual(recorded.usagePriceOverrides.stable, price);
  const result = await summary(second);
  assert.equal(result.buckets.length, 1);
  const [bucket] = result.buckets;
  assert.equal(bucket.model, 'stable');
  assert.equal(bucket.sessions, 2);
  assert.equal(bucket.records, 3);
  assert.equal(bucket.costUsd, 67.5);
  assert.equal(bucket.cacheSavingsUsd, 4.5);
  assert.equal(bucket.costSource, 'modelPriced');
  assert.equal(bucket.unpricedRecords, 0);
  assert.deepEqual(bucket.categoryCostUsd, { input: 30, cacheRead: 4.5, cacheWrite: 9, output: 24 });
  const filtered = await summary(second, { modelFilter: { include: [{ model: 'preview' }] } });
  assert.deepEqual(filtered.buckets.map(({ model, records, sessions }) => [model, records, sessions]), [['stable', 2, 1]]);

  const cleared = await second.call('server.updateSettings', {
    patch: { usagePriceOverrides: { stable: null }, usageModelAliases: { 'release-candidate': 'preview' } },
  });
  assert.deepEqual(cleared.usagePriceOverrides, { unrelated: price });
  assert.deepEqual((await summary(second)).buckets.map(({ model, costSource }) => [model, costSource]).sort(),
    [['preview', 'unpriced'], ['stable', 'unpriced']]);
});

test('a custom price overflow preserves its token counts and other models’ costs', async t => {
  const engine = new FakeEngine();
  const at = '2026-08-02T12:15:00.000Z';
  const oversized = seedUsage(engine, 'oversized', 'oversized', [{ at, reports: [{ ...tokens, inputTokens: 2_000_000 }] }]);
  const stable = seedUsage(engine, 'stable', 'stable', [{ at }]);
  const client = connect(t, engine);
  await loadJournals(client, oversized, stable);
  await client.call('server.updateSettings', {
    patch: { usagePriceOverrides: {
      oversized: { inputCostPerMillionTokens: Number.MAX_VALUE, outputCostPerMillionTokens: 0 },
      stable: { inputCostPerMillionTokens: 1_000_000, outputCostPerMillionTokens: 1_000_000 },
    } },
  });
  const { buckets } = await summary(client);
  const large = buckets.find(bucket => bucket.model === 'oversized');
  assert.equal(large.totals.uncachedInputTokens, 2_000_000);
  assert.equal(large.unpricedRecords, 1);
  assert.equal(buckets.find(bucket => bucket.model === 'stable').costUsd, 19);
});

for (const [caseName, filter, expected] of [
  ['exact model independent of provider', { include: [{ model: 'common' }] }, ['claude/common', 'codex/common']],
  ['provider-scoped inclusion', { include: [{ provider: 'codex', model: 'common' }] }, ['codex/common']],
  ['exclusion takes precedence', { include: [{ model: 'common' }], exclude: [{ provider: 'claude', model: 'common' }] }, ['codex/common']],
]) {
  test(`usage model filter applies ${caseName} before counting records and sessions`, async t => {
    const engine = new FakeEngine();
    const at = '2026-08-02T12:15:00.000Z';
    const cl = seedUsage(engine, 'claude-shared', 'common', [{ at }]);
    const cx = seedUsage(engine, 'codex-shared', 'common', [{ at }], 'codex');
    const nearMatch = seedUsage(engine, 'claude-other', 'common-preview', [{ at }]);
    const client = connect(t, engine);
    await loadJournals(client, cl, cx, nearMatch);

    const result = await summary(client, { modelFilter: filter });
    assert.deepEqual(result.buckets.map(({ model, provider }) => `${provider}/${model}`).sort(), expected);
    assert.deepEqual(result.modelFilter, filter);
    assert.equal(result.buckets.reduce((sum, bucket) => sum + bucket.sessions, 0), expected.length);
    assert.equal(result.buckets.reduce((sum, bucket) => sum + bucket.records, 0), expected.length);
  });
}

test('repeated and malformed reports in one journal turn keep one valid unpriced usage record', async t => {
  const engine = new FakeEngine();
  const at = '2026-08-02T12:15:00.000Z';
  const id = seedUsage(engine, 'dedup', 'unlisted-model', [
    { at, reports: [tokens, tokens, { ...tokens, outputTokens: 20 }, { ...tokens, inputTokens: -1 }] },
  ]);
  const client = connect(t, engine);
  await loadJournals(client, id);

  const [bucket, ...unexpected] = (await summary(client)).buckets;
  assert.deepEqual(unexpected, []);
  assert.equal(bucket.records, 1);
  assert.equal(bucket.unpricedRecords, 1);
  assert.equal(bucket.costUsd, 0);
  assert.equal(bucket.costSource, 'unpriced');
  assert.equal(bucket.totals.outputTokens, 20);
  assert.equal(bucket.totals.cachedInputTokens, tokens.cacheReadInputTokens);
});

test('reopening journal-backed usage preserves counters and never resumes the session', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const id = seedUsage(engine, 'restored', 'claude-sonnet', [{ at: '2026-08-02T12:15:00.000Z' }]);
  const first = connect(t, engine);
  await loadJournals(first, id);
  const reopened = new FakeEngine({ store: engine.store });
  const request = reopened.request.bind(reopened);
  const journalRead = Promise.withResolvers();
  reopened.request = async (method, params) => {
    const result = await request(method, params);
    if (method === 'session/events' && params.sessionId === id) journalRead.resolve();
    return result;
  };
  const second = connect(t, reopened);
  await second.call('server.getConfig');
  await journalRead.promise;
  const current = await summary(first);
  const restored = await summary(second);

  assert.equal(current.buckets.length, 1);
  assert.deepEqual(restored.buckets, current.buckets);
  assert(!reopened.requests.some(request => request.method === 'session/resume'));
  assert(reopened.requests.some(request => request.method === 'session/events' && request.params.sessionId === id));
});

test('hourly usage applies exact bounds across day and daylight-saving transitions', async t => {
  const engine = new FakeEngine();
  const id = seedUsage(engine, 'fall-back', 'claude-sonnet', [
    { at: '2026-11-01T06:45:00.000Z' }, // October 31 locally.
    { at: '2026-11-01T08:30:45.000Z' }, // First 01:30.
    { at: '2026-11-01T09:30:45.000Z' }, // Second 01:30, at a different offset.
  ]);
  const client = connect(t, engine);
  await loadJournals(client, id);

  const result = await summary(client, {
    sinceDay: '2026-11-01', untilDay: '2026-11-01', timeZone: 'America/Los_Angeles', resolution: 'hour',
    sinceTime: '2026-11-01T06:10:00.000Z', untilTime: '2026-11-01T10:10:00.000Z',
  });
  assert.deepEqual(result.buckets.map(bucket => [bucket.day, bucket.hourStart, bucket.records]), [
    ['2026-10-31', '2026-11-01T06:10:00.000Z', 1],
    ['2026-11-01', '2026-11-01T08:10:00.000Z', 1],
    ['2026-11-01', '2026-11-01T09:10:00.000Z', 1],
  ]);
});

test('legacy hourly requests without exact bounds retain local-hour alignment', async t => {
  const engine = new FakeEngine();
  const id = seedUsage(engine, 'legacy', 'claude-sonnet', [{ at: '2026-08-02T18:35:10.123Z' }]);
  const client = connect(t, engine);
  await loadJournals(client, id);

  const result = await summary(client, { timeZone: 'Asia/Kathmandu', resolution: 'hour' });
  assert.deepEqual(result.buckets.map(bucket => [bucket.day, bucket.hourStart]), [
    ['2026-08-03', '2026-08-02T18:15:00.000Z'],
  ]);
});

test('usage reports partial journal coverage and restores the missing chat after reconnect', { timeout: 5000 }, async t => {
  const engine = new FakeEngine();
  const records = [{ at: '2026-08-02T18:35:10.123Z' }];
  const readable = seedUsage(engine, 'readable', 'claude-sonnet', records);
  const unreadable = seedUsage(engine, 'unreadable', 'claude-sonnet', records);
  const request = engine.request.bind(engine);
  const refusal = Promise.withResolvers();
  engine.request = (method, params) => {
    if (method === 'session/events' && params.sessionId === unreadable) {
      refusal.resolve();
      return Promise.reject(new Error('journal temporarily unavailable'));
    }
    return request(method, params);
  };
  const client = connect(t, engine);
  await loadJournals(client, readable);
  await refusal.promise;

  const result = await summary(client);
  assert.deepEqual(dayBuckets(result), [['2026-08-02', 'claude-sonnet', 1]]);
  const claude = result.sources.find(source => source.fingerprint.provider === 'claude');
  assert.equal(claude.status, 'partial');
  assert.equal(claude.distinctSessions, 1);
  assert.equal(claude.scannedFiles, 1);
  assert.equal(claude.skippedFiles, 1);

  const reconnected = connect(t, new FakeEngine({ store: engine.store }));
  await loadJournals(reconnected, readable, unreadable);
  const recovered = await summary(reconnected);
  assert.deepEqual(dayBuckets(recovered), [['2026-08-02', 'claude-sonnet', 2]]);
  const recoveredClaude = recovered.sources.find(source => source.fingerprint.provider === 'claude');
  assert.equal(recoveredClaude.status, 'ok');
  assert.equal(recoveredClaude.distinctSessions, 2);
  assert.equal(recoveredClaude.scannedFiles, 2);
  assert.equal(recoveredClaude.skippedFiles, 0);
});

for (const [label, sinceTime, untilTime] of [
  ['malformed start', 'later', '2026-08-03T00:00:00.000Z'],
  ['malformed end', '2026-08-02T00:00:00.000Z', 'soon'],
  ['zero duration', '2026-08-02T00:00:00.000Z', '2026-08-02T00:00:00.000Z'],
  ['inverted bounds', '2026-08-03T00:00:00.000Z', '2026-08-02T00:00:00.000Z'],
]) {
  test(`usage returns a typed invalid-window error for ${label}`, async t => {
    const client = connect(t, new FakeEngine());
    const exit = await client.request('server.getUsageSummary', {
      sinceDay: '2026-08-02', untilDay: '2026-08-03', timeZone: 'UTC', resolution: 'hour',
      sinceTime, untilTime,
    });
    assert.equal(exit._tag, 'Failure');
    assert.equal(exit.cause[0]._tag, 'Fail');
    assert.equal(exit.cause[0].error._tag, 'UsageReadError');
    assert.equal(exit.cause[0].error.reason, 'invalidWindow');
    assert.deepEqual((await summary(client)).buckets, []);
  });
}
