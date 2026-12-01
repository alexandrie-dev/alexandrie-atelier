// Browser scenario inspired by T3 Code apps/web/src/components/chat browser tests,
// commit 803f21f6 (MIT), for Atelier's packaged UI and host bridge.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { FakeEngine } from '../../chat/fake-engine.mjs';
const UI = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const DIST = process.env.HOH_T3_DIST ? resolve(process.env.HOH_T3_DIST) : join(UI, 'dist');
const ORIGIN = 'http://hoh-align.test';
const TYPES = { '.js':'text/javascript', '.css':'text/css', '.html':'text/html', '.png':'image/png', '.svg':'image/svg+xml', '.woff2':'font/woff2', '.woff':'font/woff', '.json':'application/json', '.wasm':'application/wasm' };
async function open(browser, engine, width, height, path = '/', stored = {}) {
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 1, locale: 'en-US', reducedMotion: 'reduce', colorScheme: 'dark' });
  const page = await context.newPage();
  page.setDefaultTimeout(30_000);
  const problems = [];
  page.on('pageerror', error => problems.push(`pageerror: ${error.message}`));
  page.on('console', message => { if (message.type() === 'error') problems.push(`console: ${message.text().slice(0, 240)}`); });
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== ORIGIN) { problems.push(`remote: ${url.href}`); return route.abort(); }
    const file = extname(url.pathname) ? url.pathname : '/index.html';
    try { return await route.fulfill({ body: await readFile(join(DIST, file)), contentType: TYPES[extname(file)] ?? 'application/octet-stream' }); }
    catch { return route.fulfill({ status: 404, body: '' }); }
  });
  await page.exposeBinding('__hohT3Request', (_, method, params) => engine.request(method, params).catch(error => ({ __hohError: String(error?.message ?? error) })));
  if (engine.readImageAsset) await page.exposeBinding('__hohT3ReadImageAsset', (_, input) => engine.readImageAsset(input));
  await page.addInitScript(({ stored, canReadImage }) => {
    for (const [key, value] of Object.entries(stored)) localStorage.setItem(key, value);
    window.__HOH_T3_TEST_REQUESTS__ = [];
    const listeners = new Set();
    window.__hohT3Notify = notification => { for (const listener of listeners) listener(notification); };
    window.__HOH_T3_TEST_ENGINE__ = {
      ...(canReadImage ? { readImageAsset: input => window.__hohT3ReadImageAsset(input) } : {}),
      request: async (method, params) => { const result = await window.__hohT3Request(method, params); if (result?.__hohError) throw new Error(result.__hohError); return result; },
      subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
      subscribeStatus: async listener => { setTimeout(() => listener({ state: 'ready' }), 0); return () => {}; },
      subscribeQuestions: async () => () => {}, answerQuestion: async () => {}, decideApproval: async () => {},
    };
  }, { stored, canReadImage: Boolean(engine.readImageAsset) });
  const off = engine.subscribe(notification => { page.evaluate(value => window.__hohT3Notify?.(value), notification).catch(() => {}); });
  await page.goto(ORIGIN + path);
  return { context, page, problems, off };
}


const engine = new FakeEngine();
engine.access = 'confirm';
engine.claude = { installed: true, version: '2.1.0', auth: 'authenticated', models: [{ id: 'opus', displayName: 'Claude Opus', isDefault: true }] };
for (const [id, title] of [['history-one', 'History one'], ['history-two', 'History two']]) {
  const session = engine.open(id, title);
  engine.append(session, 'user/message', { id: id + '-u', source: { kind: 'user' }, content: [{ type: 'text', text: `Question for ${title}` }] });
  engine.append(session, 'turn/start', { turn: 1 });
  engine.append(session, 'assistant/message', { message: { id: id + '-a', content: [{ type: 'text', text: `Answer for ${title}` }] } });
  engine.append(session, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
}
const longSession = engine.open('history-long', 'Tool-heavy history');
engine.append(longSession, 'user/message', { id: 'early-user', source: { kind: 'user' }, content: [{ type: 'text', text: 'Earliest history question' }] });
engine.append(longSession, 'turn/start', { turn: 1 });
for (let index = 0; index < 130; index++) {
  const callId = `history-tool-${index}`;
  engine.append(longSession, 'tool/call', { callId, turn: 1, name: 'Bash', arguments: { command: `printf tool-${index}` } });
  engine.append(longSession, 'tool/result', { turn: 1, message: { toolCallId: callId, content: [{ type: 'text', text: `result-${index}` }] } });
}
engine.append(longSession, 'assistant/message', { message: { id: 'recent-assistant', content: [{ type: 'text', text: 'Most recent history answer' }] } });
engine.append(longSession, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
const browser = await chromium.launch({ executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome', headless: true, args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking'] });
try {
  const { page, context, off, problems } = await open(browser, engine, 1200, 900, '/hoh-local/history-one');
  try {
    await page.getByText('Question for History one', { exact: true }).waitFor();
    await page.getByText('Answer for History one', { exact: true }).waitFor();
    const editor = page.locator('[contenteditable=true]').first();
    await editor.fill('Unsent draft for history one');
    await page.goto(ORIGIN + '/hoh-local/history-two');
    await page.getByText('Question for History two', { exact: true }).waitFor();
    await page.getByText('Answer for History two', { exact: true }).waitFor();
    assert.equal(await page.getByText('Answer for History one', { exact: true }).count(), 0);
    await page.goBack();
    await page.getByText('Answer for History one', { exact: true }).waitFor();
    assert.equal(await page.locator('[contenteditable=true]').first().innerText(), 'Unsent draft for history one');
    await page.locator('[contenteditable=true]').first().press('Enter');
    const sent = page.getByText('Unsent draft for history one', { exact: true });
    await sent.waitFor();
    await page.getByText('Ответ на: Unsent draft for history one', { exact: true }).waitFor();
    assert.equal(await sent.count(), 1, 'optimistic and confirmed messages must not duplicate');
    assert.equal((await page.locator('[contenteditable=true]').first().innerText()).trim(), '');
    await page.locator('[contenteditable=true]').first().evaluate((editor) => {
      const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/l1sAAAAASUVORK5CYII='), c => c.charCodeAt(0));
      const clipboardData = new DataTransfer();
      clipboardData.items.add(new File([bytes], 'pasted.png', { type: 'image/png' }));
      editor.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
    });
    const image = page.getByAltText('pasted.png');
    await image.waitFor();
    await page.waitForFunction(() => [...document.images].some(image => image.alt === 'pasted.png' && image.naturalWidth === 1));
    await page.getByRole('button', { name: 'Preview pasted.png' }).click();
    const preview = page.getByRole('dialog');
    await preview.getByText('pasted.png', { exact: true }).waitFor();
    await page.keyboard.press('Escape');
    await preview.waitFor({ state: 'hidden' });
    await image.waitFor();
    assert.deepEqual(problems, []);
    console.log('History navigation, draft restoration, sending, and image paste/preview passed');
  } finally { off(); await context.close(); }
  const long = await open(browser, engine, 1200, 900, '/hoh-local/history-long');
  try {
    await long.page.getByText('Most recent history answer', { exact: true }).waitFor();
    assert.equal(await long.page.getByText('Earliest history question', { exact: true }).count(), 0);
    await long.page.getByRole('button', { name: 'Load earlier turns' }).click();
    await long.page.getByText('Earliest history question', { exact: true }).waitFor();
    assert.equal(await long.page.getByRole('button', { name: 'Load earlier turns' }).count(), 0);
    const event = engine.append(longSession, 'user/message', { id: 'later-live', source: { kind: 'user' }, content: [{ type: 'text', text: 'Live update after loading history' }] });
    engine.emit('session.event', { sessionId: longSession.id, event });
    await long.page.getByText('Live update after loading history', { exact: true }).waitFor();
    await long.page.getByText('Most recent history answer', { exact: true }).waitFor();
    await long.page.getByText('Earliest history question', { exact: true }).waitFor();
    assert.deepEqual(long.problems, []);
    console.log('Tool-heavy earlier history survives a live update');
  } finally { long.off(); await long.context.close(); }
} finally { await browser.close(); }
