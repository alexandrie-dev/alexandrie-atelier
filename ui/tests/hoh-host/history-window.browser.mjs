// End-to-end historical-window journey against the built Vite app and a synthetic engine.
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { FakeEngine } from '../chat/fake-engine.mjs';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const dist = process.env.HOH_HISTORY_WINDOW_DIST || join(ui, 'dist');
const origin = 'http://localhost:49149';
const contentTypes = {
  '.css': 'text/css', '.html': 'text/html', '.js': 'text/javascript', '.json': 'application/json',
  '.png': 'image/png', '.svg': 'image/svg+xml', '.wasm': 'application/wasm', '.woff2': 'font/woff2',
};
const engine = new FakeEngine();
engine.access = 'confirm';
engine.claude = { installed: true, version: '2.1.0', auth: 'authenticated', models: [{ id: 'opus', displayName: 'Claude Opus', isDefault: true }] };
engine.clock = Date.now() - 1_000 * 60_000;
const sessionId = 'synthetic-long-history';
const events = [];
for (let index = 1; index <= 10_000; index++) {
  events.push(['turn/start', { turn: index }]);
  events.push(['user/message', {
    id: `user-${index}`, source: { kind: 'user' },
    content: [{ type: 'text', text: index === 7 ? 'Find this synthetic needle in the old chat' : index === 197 ? 'Restore this distinct historical anchor' : `Question ${index}` }],
  }]);
  events.push(['assistant/message', {
    message: {
      id: `assistant-${index}`,
      content: [{ type: 'text', text: index === 7 ? 'The old synthetic answer is here.' : `Answer ${index}` }],
    },
  }]);
  events.push(['turn/end', { turn: index, reason: { kind: 'completed' } }]);
}
const citationQuery = new URLSearchParams({ text: 'old synthetic answer', start: '4', end: '24', prefix: 'The ', suffix: ' is here.' });
const citationHref = `t3-citation://v1/hoh-local/${encodeURIComponent(sessionId)}/msg-a-assistant-7?${citationQuery}`;
events.push(['turn/start', { turn: 10_001 }]);
events.push(['user/message', { id: 'user-10001', source: { kind: 'user' }, content: [{ type: 'text', text: 'Keep reading' }] }]);
events.push(['assistant/message', {
  message: { id: 'assistant-10001', content: [{ type: 'text', text: `Latest answer.\n\n[Assistant quote](${citationHref})` }] },
}]);
events.push(['turn/end', { turn: 10_001, reason: { kind: 'completed' } }]);
const session = engine.open(sessionId, 'Synthetic long history');
for (const [type, data] of events) engine.append(session, type, data);
const searchSession = engine.open('synthetic-search-history', 'Ancient retained history');
for (let index = 1; index <= 10_001; index++) {
  engine.append(searchSession, 'turn/start', { turn: index });
  engine.append(searchSession, 'user/message', {
    id: `search-user-${index}`, source: { kind: 'user' },
    content: [{ type: 'text', text: index === 1 ? 'The ancient zircon ledger is in this old exchange.' : `Routine retained question ${index}.` }],
  });
  engine.append(searchSession, 'assistant/message', {
    message: { id: `search-assistant-${index}`, content: [{ type: 'text', text: `Routine retained answer ${index}.` }] },
  });
  engine.append(searchSession, 'turn/end', { turn: index, reason: { kind: 'completed' } });
}
let replayReleased = false;
let releaseReplay;
const replayGate = new Promise(resolve => { releaseReplay = () => { replayReleased = true; resolve(); }; });
const requestEngine = engine.request.bind(engine);
engine.request = async (method, params) => {
  if (method === 'session/events' && params.tail !== true && !replayReleased) await replayGate;
  return requestEngine(method, params);
};

const home = await mkdtemp(join(tmpdir(), 'hoh-history-window-'));
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache') },
    args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run'],
  });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: 'en-US', reducedMotion: 'reduce' });
  const page = await context.newPage();
  const pageErrors = [];
  const externalRequests = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) { externalRequests.push(url.href); return route.abort(); }
    const file = extname(url.pathname) ? url.pathname : '/index.html';
    try {
      return await route.fulfill({ body: await readFile(join(dist, file)), contentType: contentTypes[extname(file)] ?? 'application/octet-stream' });
    } catch {
      return route.fulfill({ status: 404, body: '' });
    }
  });
  await page.exposeBinding('__hohHistoryRequest', (_, method, params) =>
    engine.request(method, params).catch(error => ({ __hohError: String(error?.message ?? error) })));
  await page.addInitScript(() => {
    const listeners = new Set();
    window.__HOH_T3_TEST_ENGINE__ = {
      request: async (method, params) => {
        const result = await window.__hohHistoryRequest(method, params);
        if (result?.__hohError) throw new Error(result.__hohError);
        return result;
      },
      subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
      subscribeStatus: async listener => { listener({ state: 'ready' }); return () => {}; },
      subscribeQuestions: async () => () => {},
      answerQuestion: async () => {},
      decideApproval: async () => {},
    };
  });

  await page.goto(origin + '/');
  await page.getByText('Synthetic long history', { exact: true }).first().click({ timeout: 20000 });
  await page.getByText('Latest answer.', { exact: true }).waitFor({ timeout: 20000 });
  assert.equal(engine.requests.filter(request => request.method === 'session/events' && request.params.tail === true).length, 1,
    'one tail request paints the first screen');
  assert.equal(engine.requests.filter(request => request.method === 'session/events' && request.params.tail !== true).length, 0,
    'the first screen paints before the ordered full replay starts');
  releaseReplay();
  await page.keyboard.press('Control+f');
  const anchorFind = page.locator('[data-thread-find-bar] input');
  await anchorFind.waitFor();
  await page.getByText('Searches messages and plans; tool output is not included.').waitFor();
  await anchorFind.fill('distinct historical anchor');
  const oldAnswer = page.getByText('Answer 197', { exact: true });
  await oldAnswer.waitFor({ timeout: 30000 });
  await page.getByText('Showing an earlier chat fragment.').waitFor();
  await oldAnswer.hover();
  await page.mouse.wheel(0, -180);
  const positionKey = `hoh.timeline-position.v1:${encodeURIComponent(`hoh-local:${sessionId}`)}`;
  await page.waitForFunction(key => {
    const position = JSON.parse(localStorage.getItem(key) ?? '{}');
    return position.atEnd === false && typeof position.rowId === 'string';
  }, positionKey);
  const savedPosition = await page.evaluate(key => JSON.parse(localStorage.getItem(key) ?? 'null'), positionKey);
  assert.ok(Number.isFinite(savedPosition.offsetWithinRow));
  await page.reload();
  await page.getByText('Showing an earlier chat fragment.').waitFor({ timeout: 30000 });
  const restoredRow = page.locator('[data-timeline-row-id]').and(page.locator(`[data-timeline-row-id=${JSON.stringify(savedPosition.rowId)}]`));
  await restoredRow.waitFor({ timeout: 30000 });
  assert.equal(await page.evaluate(key => JSON.parse(localStorage.getItem(key) ?? 'null')?.rowId, positionKey), savedPosition.rowId,
    'reload restores the actual row anchor saved during ordinary scrolling');
  await page.getByRole('button', { name: 'Return to latest' }).click();
  await page.getByText('Latest answer.', { exact: true }).waitFor();
  await page.getByText('Showing an earlier chat fragment.').waitFor({ state: 'detached' });

  await page.evaluate(() => {
    const request = window.fetch;
    const calls = window.__historyFixtureCalls = [];
    window.fetch = (input, init) => {
      const address = new URL(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url, location.href);
      if (address.pathname.endsWith('/history') && address.searchParams.has('throughEntryId')) {
        calls.push(address.searchParams.get('throughEntryId'));
        if (calls.length === 1) return Promise.resolve(new Response(null, { status: 503 }));
      }
      return request(input, init);
    };
  });
  await page.keyboard.press('Control+f');
  const find = page.locator('[data-thread-find-bar] input');
  await find.waitFor();
  await find.fill('synthetic needle');
  const retry = page.getByRole('search', { name: 'Find in chat' }).getByRole('button', { name: 'Retry', exact: true });
  await retry.waitFor({ timeout: 12_000 });
  const beforeRetry = await page.evaluate(() => window.__historyFixtureCalls);
  assert.ok(beforeRetry.length > 0);
  await retry.click();
  await page.waitForFunction(count => window.__historyFixtureCalls.length > count, beforeRetry.length);
  const attempts = await page.evaluate(() => window.__historyFixtureCalls);
  assert.ok(attempts.slice(beforeRetry.length).includes(beforeRetry[0]), 'Retry asks for the exact same historical match');
  await page.getByText('Showing an earlier chat fragment.').waitFor({ timeout: 30000 });
  await page.getByText('The old synthetic answer is here.', { exact: true }).waitFor();
  assert.equal(await page.getByText('Latest answer.', { exact: true }).count(), 0, 'old search result is isolated from the live tail');
  await page.getByRole('button', { name: 'Return to latest' }).click();
  await page.getByText('Latest answer.', { exact: true }).waitFor();
  await page.getByText('Showing an earlier chat fragment.').waitFor({ state: 'detached' });

  await page.keyboard.press('Control+k');
  const globalSearch = page.locator('[data-testid="command-palette"] input[data-slot="autocomplete-input"]');
  await globalSearch.waitFor();
  await globalSearch.fill('ancient zircon ledger');
  const deeperSearch = page.locator('[data-testid="command-palette"]').getByRole('option').filter({ hasText: 'Искать глубже' });
  await deeperSearch.waitFor({ timeout: 30000 });
  await page.getByText(/20,000 messages · .* MiB checked/).waitFor({ timeout: 30000 });
  await deeperSearch.click();
  const oldMessageMatch = page.locator('[data-testid="command-palette"]').getByRole('option')
    .filter({ hasText: 'The ancient zircon ledger is in this old exchange.' });
  await oldMessageMatch.click();
  await page.locator('[data-testid="command-palette"]').waitFor({ state: 'detached', timeout: 30000 });
  await page.getByText('Showing an earlier chat fragment.').waitFor({ timeout: 30000 });
  await page.locator('[data-timeline-row-id]').filter({ hasText: 'The ancient zircon ledger is in this old exchange.' }).waitFor({ timeout: 30000 });

  console.log('passed: bounded global search continues past 20,000 retained messages on request and opens the exact historical match.');
  await page.goto(`${origin}/hoh-local/${sessionId}`);
  const sourceLink = page.getByRole('link', { name: /Go to quoted response/ });
  await sourceLink.waitFor();
  assert.equal(await page.getByText('The old synthetic answer is here.', { exact: true }).count(), 0);
  await sourceLink.click();
  await page.getByText('Showing an earlier chat fragment.').waitFor({ timeout: 30000 });
  await page.getByText('The old synthetic answer is here.', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Return to latest' }).click();
  await page.getByText('Latest answer.', { exact: true }).waitFor();
  await page.getByText('Showing an earlier chat fragment.').waitFor({ state: 'detached' });

  // The initial 80 rows start inside a completed turn. The first rendered row
  // is its "Worked for…" disclosure, which has no journal entry of its own.
  const folded = engine.open('folded-history', 'Folded history');
  for (let turn = 1; turn <= 105; turn++) {
    engine.append(folded, 'turn/start', { turn });
    engine.append(folded, 'user/message', {
      id: `prompt-${turn}`, source: { kind: 'user' }, content: [{ type: 'text', text: `Prompt ${turn}` }],
    });
    for (let step = 0; step < (turn === 105 ? 3 : 2); step++) {
      const callId = `call-${turn}-${step}`;
      engine.append(folded, 'tool/call', { turn, callId, name: 'Bash', arguments: { command: 'ls' } });
      engine.append(folded, 'tool/result', { turn, message: { toolCallId: callId, content: [{ type: 'text', text: 'ok' }] } });
    }
    engine.append(folded, 'assistant/message', {
      turn, step: 1, message: { id: `reply-${turn}`, role: 'assistant', content: [{ type: 'text', text: `Reply ${turn}` }] },
    });
    engine.append(folded, 'turn/end', { turn, reason: { kind: 'completed' } });
  }
  await page.goto(`${origin}/hoh-local/${folded.id}`);
  await page.getByText('Prompt 105', { exact: true }).waitFor();
  const timeline = page.locator('.messages-timeline-scroll');
  const earlier = page.getByRole('button', { name: 'Load earlier turns' });
  await timeline.hover();
  await page.mouse.wheel(0, -100000);
  await page.waitForFunction(() => {
    const saved = JSON.parse(localStorage.getItem('hoh.timeline-position.v1:hoh-local%3Afolded-history') ?? '{}');
    return !saved.atEnd && saved.rowId?.startsWith('turn-fold:');
  });
  await page.reload();
  await page.getByText('Reply 86', { exact: true }).waitFor();
  for (const prompt of [85, 45, 5]) {
    await earlier.click();
    await page.getByText(`Prompt ${prompt}`, { exact: true }).waitFor();
    await timeline.evaluate(node => { node.scrollTop = 0; });
  }
  await page.getByText('Prompt 1', { exact: true }).waitFor();
  assert.equal(await earlier.count(), 0, 'history ends at the first prompt');

  assert.deepEqual(pageErrors, [], 'renderer exceptions');
  assert.deepEqual(externalRequests, [], 'no external requests');
  const historyRequests = engine.requests.filter(request => request.method === 'session/events' && request.params.sessionId === sessionId);
  assert(historyRequests.length > 40, 'the 10,001-message journal was read in multiple ordered pages');
  assert.ok(historyRequests.filter(request => request.params.tail === true).length <= 3, 'at most one tail read on each of the three chat visits');
  console.log(`passed: built UI painted 10,001-message tail first (${historyRequests.length} history requests), opened search and citation windows, returned to latest`);
  await context.close();
} catch (error) {
  const page = browser?.contexts().at(-1)?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText()).slice(0, 8000));
  throw error;
} finally {
  releaseReplay();
  if (browser) await browser.close();
  await rm(home, { recursive: true, force: true });
}
