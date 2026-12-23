// Replay Claude stream notifications captured from the real engine before the final answer.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { FakeEngine } from '../tests/chat/fake-engine.mjs';
const UI = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const DIST = join(UI, 'dist');
const ORIGIN = 'http://hoh-align.test';
const TYPES = { '.js':'text/javascript', '.css':'text/css', '.html':'text/html', '.png':'image/png', '.svg':'image/svg+xml', '.woff2':'font/woff2', '.woff':'font/woff', '.json':'application/json', '.wasm':'application/wasm' };
const CLAUDE = { installed:true, version:'2.1.0', auth:'authenticated', models:[{ id:'opus', displayName:'Claude Opus', isDefault:true }] };
const CHAT = { id:'c7-real', title:'U2a stream' };
function storage(grouped) {
  const at = Date.now() - 60_000;
  return {
    't3code:theme': 'hoh', 't3code:theme-appearance-mode': 'dark', chat_thread_sidebar_open: 'true',
    't3code:client-settings:v1': JSON.stringify({ boringSidebarEnabled: true }),
    'hoh-home.group-agents-by-project.v1': String(grouped),
    'hoh-host.projects.v1': JSON.stringify({
      version: 1, defaultFolder: '/work/no-project',
      projects: [
        { id: 'project-alpha', title: 'Alexandrie', workspaceRoot: '/work/alexandrie', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
        { id: 'project-beta', title: 'Harness over Harness', workspaceRoot: '/work/hoh', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
        { id: 'project-gamma', title: 'Archive', workspaceRoot: '/work/archive', createdAt: at, updatedAt: at, pinnedAt: null, archivedAt: null },
      ],
      threads: { 'alpha-1': 'project-alpha', 'alpha-2': 'project-alpha', 'alpha-done': 'project-alpha', 'beta-1': 'project-beta', 'scratch-1': 'hoh-project', 'gamma-done': 'project-gamma' },
      homeDispositions: { 'alpha-done': { turnOrdinal: 1, state: 'done' }, 'gamma-done': { turnOrdinal: 1, state: 'waiting', stopped: true } },
    }),
  };
}

function conversationStorage() {
  const stored = storage(false);
  const projects = JSON.parse(stored['hoh-host.projects.v1']);
  projects.threads[CHAT.id] = 'project-alpha';
  // The engine default can be the same folder the person explicitly added as a project.
  projects.defaultFolder = '/work/alexandrie';
  stored['hoh-host.projects.v1'] = JSON.stringify(projects);
  return stored;
}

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




const engine = new FakeEngine(); engine.access = 'confirm'; engine.claude = CLAUDE;
const ids = ['alpha-1', 'alpha-2', 'alpha-done', 'alpha-four'];
for (const id of ids) {
  const session = engine.open(id, id);
  engine.append(session, 'user/message', { id: id + '-u', source: { kind: 'user' }, content: [{ type: 'text', text: id }] });
  engine.append(session, 'turn/start', { turn: 1 });
  engine.append(session, 'assistant/message', { message: { id: id + '-a', content: [{ type: 'text', text: 'answer' }] } });
  engine.append(session, 'turn/end', { turn: 1, reason: { kind: 'completed' } });
}
const stored = storage(false); const projects = JSON.parse(stored['hoh-host.projects.v1']); projects.threads['alpha-four'] = 'project-alpha'; stored['hoh-host.projects.v1'] = JSON.stringify(projects);
const browser = await chromium.launch({ executablePath: '/usr/bin/google-chrome', headless: true, args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking'] });
const {page,context,off,problems} = await open(browser,engine,1200,900,'/hoh-local/alpha-1',stored);
try {
  const folder = page.getByTestId('sidebar-project-folder').filter({hasText:'Alexandrie'}); await folder.waitFor();
  const toggle = folder.getByRole('button').first();
  if (await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
  await page.mouse.move(0, 0); await page.waitForTimeout(500);
  await page.waitForFunction(() => [...document.querySelectorAll('[data-testid=sidebar-project-folder]')].some(el => el.textContent.includes('Alexandrie') && el.textContent.includes('4')), null, { timeout: 10000 });
  assert.match(await folder.innerText(), /\b4\b/, 'collapsed folder must count all four conversations including the open one');

  const rail = page.locator('[data-slot="sidebar-inner"]');
  const label = rail.locator('.hoh-side__home [data-hoh-rail-label]');
  const recent = rail.locator('.hoh-side__recent-trigger');
  await rail.locator('[data-hoh-sidebar-toggle]').click();
  await page.mouse.move(600, 450);
  await recent.waitFor();
  await label.waitFor({ state: 'hidden' });
  const compact = await rail.boundingBox();
  const content = page.locator('[data-slot="sidebar-inset"]');
  const before = await content.boundingBox();

  // Enter through the empty part of the rail, then cross onto a revealed label.
  await rail.hover({ position: { x: 8, y: compact.height * 0.65 } });
  await label.waitFor();
  assert.ok((await rail.boundingBox()).width > compact.width);
  assert.deepEqual(await content.boundingBox(), before);
  await recent.locator('[data-hoh-rail-label]').hover();
  await page.mouse.move(600, 450);
  await label.waitFor({ state: 'hidden' });
  assert.equal((await rail.boundingBox()).width, compact.width);

  await recent.click();
  await page.mouse.move(600, 450);
  await folder.waitFor();
  assert.ok((await content.boundingBox()).x > before.x);

  // The cutout follows the active destination, independent of the hovered row.
  await rail.locator('.hoh-side__home').click();
  await recent.waitFor();
  const outline = () => rail.evaluate(element => {
    const glass = getComputedStyle(element, '::before');
    const rim = getComputedStyle(element, '::after');
    return { glass: glass.clipPath, rim: rim.clipPath, width: parseFloat(rim.width) };
  });
  await rail.locator('.hoh-side__home[aria-current="page"]').waitFor();
  const plugins = rail.locator('[data-hoh-page-item="plugins"]');
  await plugins.hover();
  const home = await outline();
  assert.notEqual(home.glass, 'none');
  assert.notEqual(home.rim, 'none');
  assert.equal(home.width, (await rail.boundingBox()).width);
  const homeBody = content.locator('[data-hoh-home-body]');
  await homeBody.waitFor();
  await plugins.click();
  await content.locator('[data-hoh-page="plugins"]').waitFor();
  assert.equal(await homeBody.isVisible(), false, 'Plugins must hide Home');
  await rail.locator('[data-hoh-page-item="plugins"][aria-current="page"]').waitFor();
  const selected = await outline();
  assert.notEqual(selected.glass, home.glass);
  assert.notEqual(selected.rim, home.rim);
  await page.mouse.move(600, 450);
  assert.equal((await outline()).rim, selected.rim);
  await rail.locator('.hoh-side__home').click();
  await homeBody.waitFor();
  assert.deepEqual(problems, []); console.log('Collapsed project: 4 chats including open chat');
} finally { off(); await context.close(); await browser.close(); }
