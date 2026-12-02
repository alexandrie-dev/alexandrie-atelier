// Area 19 browser acceptance: packaged T3, synthetic engine events, and no live profile/network.
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { FakeEngine } from '../tests/chat/fake-engine.mjs';

const UI = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const DIST = resolve(process.env.HOH_T3_DIST ?? join(UI, 'dist'));
const ORIGIN = 'http://area-19.test';
const WIDTH = Number(process.env.AREA_19_WIDTH ?? 320);
const HEIGHT = Number(process.env.AREA_19_HEIGHT ?? 800);
const MIME = { '.js': 'text/javascript', '.css': 'text/css', '.html': 'text/html', '.png': 'image/png', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.woff': 'font/woff', '.json': 'application/json', '.wasm': 'application/wasm' };
const problems = [];
const forbiddenWrites = [];
const longTitle = 'Review the complete accessibility remediation for the plugin workflow';
const engine = new FakeEngine();
engine.clock = new Date('2026-12-02T12:00:00Z').getTime();
engine.access = 'confirm';
engine.claude = { installed: true, version: '2.1.0', auth: 'authenticated', models: [{ id: 'opus', displayName: 'Claude Opus', isDefault: true }] };
const session = engine.open('area-19-chat', longTitle);
engine.bindings.set(session.id, { executor: 'claude', model: 'opus', running: 'confirm' });
engine.append(session, 'user/message', { id: 'u1', source: { kind: 'user' }, content: [{ type: 'text', text: 'Review the plugin workflow and report what needs attention.' }] });
engine.append(session, 'turn/start', { turn: 1 });
engine.append(session, 'tool/call', { callId: 'read-1', turn: 1, name: 'Read', arguments: JSON.stringify({ file_path: 'README.md' }) });
engine.append(session, 'tool/result', { turn: 1, message: { toolCallId: 'read-1', content: [{ type: 'text', text: 'Read the project overview.' }] } });
engine.append(session, 'tool/call', { callId: 'agent-1', turn: 1, name: 'Agent', arguments: JSON.stringify({ subagent_type: 'general-purpose', description: 'Check the keyboard flow', prompt: 'Check the keyboard flow' }) });
engine.append(session, 'tool/call', { callId: 'child-1', parentCallId: 'agent-1', turn: 1, name: 'Bash', arguments: JSON.stringify({ command: 'Inspect keyboard flow' }) });

const folderState = {
  version: 1, defaultFolder: '/work/atelier-plugins',
  projects: [{ id: 'atelier-plugins', title: 'Atelier Plugins', workspaceRoot: '/work/atelier-plugins', createdAt: engine.clock - 60_000, updatedAt: engine.clock, pinnedAt: null, archivedAt: null }],
  threads: { 'area-19-chat': 'atelier-plugins' }, homeDispositions: {},
};

const tempHome = await mkdtemp(join(tmpdir(), 'area-19-browser-home-'));
let browser;
let context;
let off = () => {};
try {
  await readFile(join(DIST, 'index.html'));
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, HOME: tempHome, XDG_CONFIG_HOME: join(tempHome, 'config'), XDG_CACHE_HOME: join(tempHome, 'cache') },
    args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run'],
  });
  context = await browser.newContext({ viewport: { width: WIDTH, height: HEIGHT }, deviceScaleFactor: 1, locale: 'en-US', reducedMotion: 'reduce', colorScheme: 'dark' });
  const page = await context.newPage();
  page.setDefaultTimeout(15_000);
  page.on('pageerror', error => problems.push(`pageerror: ${error.message}`));
  page.on('console', message => { if (message.type() === 'error') problems.push(`console: ${message.text().slice(0, 240)}`); });
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== ORIGIN) { problems.push(`external request: ${url.href}`); return route.abort(); }
    const path = extname(url.pathname) ? url.pathname : '/index.html';
    try { return await route.fulfill({ body: await readFile(join(DIST, path)), contentType: MIME[extname(path)] ?? 'application/octet-stream' }); }
    catch { problems.push(`missing packaged asset: ${path}`); return route.fulfill({ status: 404, body: '' }); }
  });
  await page.exposeBinding('__area19Request', (_, method, params) => {
    if (/\/(?:set|select|delete|create|prompt|cancel|archive|complete|remove|install|import|export|pin|unpin|rename)$/.test(method)) forbiddenWrites.push(method);
    if (method === 'hoh/voice/whisper') return Promise.resolve({ kind: 'settings', serverUrl: 'http://127.0.0.1:1' });
    return engine.request(method, params).catch(error => ({ __error: String(error?.message ?? error) }));
  });
  await page.addInitScript(({ folderState, now }) => {
    localStorage.setItem('t3code:theme', 'hoh');
    localStorage.setItem('t3code:theme-appearance-mode', 'dark');
    localStorage.setItem('hoh-host.projects.v1', JSON.stringify(folderState));
    Date.now = () => now;
    const listeners = new Set();
    window.__hohT3Notify = notification => { for (const listener of listeners) listener(notification); };
    window.__HOH_T3_TEST_ENGINE__ = {
      request: async (method, params) => {
        const result = await window.__area19Request(method, params);
        if (result?.__error) throw new Error(result.__error);
        return result;
      },
      subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
      subscribeStatus: async listener => { setTimeout(() => listener({ state: 'ready' }), 0); return () => {}; },
      subscribeQuestions: async () => () => {}, answerQuestion: async () => {}, decideApproval: async () => {},
    };
  }, { folderState, now: engine.clock });
  off = engine.subscribe(notification => { page.evaluate(value => window.__hohT3Notify?.(value), notification).catch(() => {}); });
  await page.goto(ORIGIN + '/');
  await page.getByText(/Good (night|morning|afternoon|evening)/).first().waitFor();

  // 19-13/14: inspect real packaged Home semantics from synthetic tool events.
  const card = page.locator('.hoh-card[data-thread-id="area-19-chat"]');
  await card.waitFor();
  engine.emit('session.status', { sessionId: session.id, status: 'running' });
  await card.locator('.hoh-sub__status').getByText('Working', { exact: true }).waitFor();
  engine.emit('approval.pending', { sessionId: session.id, approvalId: 'area19-synthetic', expiresAt: engine.clock + 60_000, humanText: 'Synthetic review only', risk: 'unassessed' });
  await card.getByText('1 of 1 steps', { exact: true }).waitFor();
  const status = card.locator('.hoh-sub__status');
  assert.equal(await status.getAttribute('role'), 'status');
  assert.equal((await status.innerText()).trim(), 'Working');
  const progress = await card.locator('.hoh-steps__label').innerText();
  assert.equal(progress.trim(), '1 of 1 steps');

  // 19-10: open a long-title Quick View, use Escape, then reopen by keyboard and inspect all actions.
  const trigger = page.getByRole('button', { name: `Open ${longTitle}`, exact: true });
  await trigger.focus();
  await page.keyboard.press('Enter');
  let dialog = page.getByRole('dialog').last();
  await dialog.waitFor();
  await dialog.getByRole('heading', { name: longTitle }).waitFor();
  const firstView = await dialog.evaluate(node => {
    const rect = element => { const r = element.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height }; };
    return {
      dialog: rect(node), title: rect(node.querySelector('.hoh-quick-view__title')),
      actions: [...node.querySelectorAll('.hoh-quick-view__actions > button')].map(button => ({ name: button.getAttribute('aria-label') || button.innerText.trim(), rect: rect(button) })),
      close: rect(node.querySelector('button[aria-label="Close"]')),
    };
  });
  assert(firstView.dialog.left >= -1 && firstView.dialog.right <= WIDTH + 1, `Quick View outside viewport: ${JSON.stringify(firstView.dialog)}`);
  assert(firstView.close, 'Quick View close button is missing');
  assert(firstView.close.left >= -1 && firstView.close.right <= WIDTH + 1, `Quick View close button clipped: ${JSON.stringify(firstView.close)}`);
  assert(firstView.actions.length >= 1, 'Quick View exposes no actions');
  for (const action of firstView.actions) assert(action.rect.left >= -1 && action.rect.right <= WIDTH + 1, `Quick View action clipped: ${JSON.stringify(action)}`);
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')), `Open ${longTitle}`, 'Escape restores focus to the Home card');
  await page.keyboard.press('Enter');
  dialog = page.getByRole('dialog').last();
  await dialog.waitFor();
  const openFull = dialog.getByRole('button', { name: `Open ${longTitle} in full conversation` });
  await openFull.focus();
  assert.equal(await openFull.evaluate(node => node === document.activeElement), true, 'full conversation action receives keyboard focus');
  const quickText = (await dialog.innerText()).replace(/\s+/g, ' ').trim();
  assert.match(quickText, /Review the plugin workflow and report what needs attention/);
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });

  // 19-22: inspect the actual Plugin Creator with dictation enabled via a synthetic settings response.
  const creatorNav = page.locator('[data-hoh-page-item="plugin-creator"]');
  if (!await creatorNav.isVisible()) await page.getByRole('button', { name: 'Toggle main sidebar' }).click();
  await creatorNav.waitFor({ state: 'visible' });
  await creatorNav.focus();
  await page.keyboard.press('Enter');
  const creator = page.locator('.hoh-plugin-creator');
  await creator.waitFor();
  await creator.getByRole('heading', { name: 'What should your plugin do?' }).waitFor();
  await page.getByRole('combobox', { name: 'Plugin folder: Atelier Plugins, /work/atelier-plugins' }).waitFor();
  await page.getByRole('combobox', { name: 'Harness', exact: true }).waitFor();
  await creator.getByRole('textbox', { name: 'Plugin request' }).waitFor();
  await creator.getByRole('button', { name: 'Send plugin request' }).waitFor();
  await creator.getByRole('button', { name: /voice|dictation|microphone/i }).first().waitFor({ state: 'visible' });
  const creatorBounds = await creator.evaluate(node => {
    const box = element => { const r = element.getBoundingClientRect(); return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height }; };
    const selectors = ['.hoh-plugin-creator__folder-selection', '#plugin-creator-project', '#plugin-creator-harness', 'button[aria-label="Start voice input"]', 'button[aria-label="Send plugin request"]'];
    return {
      root: box(node), scrollWidth: document.documentElement.scrollWidth, viewportWidth: innerWidth,
      targets: selectors.map(selector => ({ selector, node: node.querySelector(selector), rect: node.querySelector(selector) ? box(node.querySelector(selector)) : null })),
      text: node.innerText.replace(/\s+/g, ' ').trim(),
      unnamedButtons: [...node.querySelectorAll('button')].filter(button => !(button.innerText.trim() || button.getAttribute('aria-label') || button.title)).length,
    };
  });
  assert(creatorBounds.root.left >= -1 && creatorBounds.root.right <= WIDTH + 1, `Plugin Creator root outside viewport: ${JSON.stringify(creatorBounds.root)}`);
  assert(creatorBounds.scrollWidth <= WIDTH + 1, `horizontal overflow at ${WIDTH}px: ${creatorBounds.scrollWidth}px`);
  for (const target of creatorBounds.targets) {
    assert(target.rect, `missing geometry target ${target.selector}`);
    assert(target.rect.left >= -1 && target.rect.right <= WIDTH + 1, `Plugin Creator target clipped: ${JSON.stringify(target)}`);
    assert(target.rect.width > 0 && target.rect.height > 0, `Plugin Creator target has no area: ${target.selector}`);
  }
  assert.match(creatorBounds.text, /What should your plugin do\?/);
  assert.match(creatorBounds.text, /Atelier Plugins/);
  assert.equal(creatorBounds.unnamedButtons, 0, 'all visible Creator buttons have readable names');

  // Keyboard-select the real shared Harness picker, then Escape. Do not send the draft or start capture.
  const harness = page.getByRole('combobox', { name: 'Harness', exact: true });
  await harness.focus();
  await page.keyboard.press('ArrowDown');
  await page.getByRole('listbox').waitFor({ state: 'visible' });
  await page.keyboard.press('Escape');
  await page.getByRole('listbox').waitFor({ state: 'hidden' });
  assert.equal(await harness.evaluate(node => node === document.activeElement), true, 'Escape restores focus to Harness picker');
  await page.keyboard.press('Tab');
  const nextFocus = await page.evaluate(() => ({ tag: document.activeElement?.tagName, label: document.activeElement?.getAttribute('aria-label'), text: document.activeElement?.textContent?.trim() }));
  assert(nextFocus.tag === 'BUTTON' || nextFocus.tag === 'TEXTAREA' || nextFocus.tag === 'INPUT', `keyboard focus left interactive controls: ${JSON.stringify(nextFocus)}`);
  assert.deepEqual(forbiddenWrites, [], `unexpected host writes or prompts: ${forbiddenWrites.join(', ')}`);
  assert.deepEqual(problems, [], `browser errors or external requests: ${problems.join('; ')}`);

  console.log(JSON.stringify({ result: 'passed', viewport: `${WIDTH}x${HEIGHT}`, package: DIST, home: { status: (await status.innerText()).trim(), progress: progress.trim() }, quickView: firstView, pluginCreator: { ...creatorBounds, targets: creatorBounds.targets.map(({ selector, rect }) => ({ selector, rect })) }, hostWrites: forbiddenWrites, browserProblems: problems }, null, 2));
} catch (error) {
  const page = context?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText().catch(() => '')).slice(0, 4000));
  throw error;
} finally {
  off();
  await context?.close();
  await browser?.close();
  await rm(tempHome, { recursive: true, force: true });
}
