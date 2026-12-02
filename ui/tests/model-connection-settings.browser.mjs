import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { extname, join, normalize } from 'node:path';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';

const DIST = process.env.HOH_T3_DIST;
assert(DIST, 'HOH_T3_DIST must point to a built T3 distribution');
const ORIGIN = 'http://hoh.area18.test';
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.wasm': 'application/wasm', '.woff2': 'font/woff2', '.woff': 'font/woff', '.png': 'image/png', '.svg': 'image/svg+xml', '.ttf': 'font/ttf' };
const tmp = await mkdtemp('/dev/shm/hoh-area18-model-settings-');
await mkdir(join(tmp, 'config'), { recursive: true });
await mkdir(join(tmp, 'cache'), { recursive: true });
process.env.TMPDIR = tmp;
let browser;
const errors = [];
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: join(tmp, 'config'), XDG_CACHE_HOME: join(tmp, 'cache') },
    args: ['--no-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 390, height: 720 }, reducedMotion: 'reduce', colorScheme: 'dark' });
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== ORIGIN) return route.abort();
    const path = normalize(decodeURIComponent(url.pathname)).replace(/^\/+/, '');
    const file = join(DIST, path && extname(path) ? path : 'index.html');
    if (!file.startsWith(DIST)) return route.abort();
    try { return route.fulfill({ status: 200, body: await readFile(file), contentType: TYPES[extname(file)] ?? 'application/octet-stream' }); }
    catch { return route.fulfill({ status: 404, body: '' }); }
  });
  await page.addInitScript(() => {
    const requests = [];
    window.__HOH_T3_TEST_REQUESTS__ = requests;
    window.__HOH_T3_TEST_ENGINE__ = {
      request: async (method, params) => {
        requests.push({ method, params });
        if (method === 'session/list') return { sessions: [{ id: 'existing-fixture', title: 'Existing fixture', updatedAt: 1795000000000 }], inventoryComplete: true, inventoryGeneration: 1 };
        if (method === 'session/events') return { events: [], nextSeq: -1, hasMore: false };
        if (method === 'hoh/settings/get') return { model: { baseUrl: 'http://127.0.0.1:8080/v1', model: 'local' } };
        if (method === 'app/model-route/get') return { provider: 'openai-compatible', model: 'local' };
        if (method === 'hoh/model/probe') return { ok: true, latencyMs: 2, toolCalls: true, models: [params.model], modelListed: true };
        if (method === 'app/model-route/save') return { ...params, restarting: true };
        return {};
      },
      environmentPlatform: async () => ({ os: 'linux', arch: 'x64' }),
      subscribe: async () => () => {},
      subscribeStatus: async listener => { listener({ state: 'ready' }); return () => {}; },
      subscribeQuestions: async () => () => {},
      answerQuestion: async () => {},
      decideApproval: async () => {},
    };
  });
  await page.goto(ORIGIN);
  await page.getByRole('button', { name: 'Toggle main sidebar' }).click();
  await page.getByText('Settings', { exact: true }).first().waitFor();
  await page.evaluate(() => {
    window.__TAURI_INTERNALS__ = {
      invoke: (command, args) => {
        if (command === 'engine_request') return window.__HOH_T3_TEST_ENGINE__.request(args.method, args.params);
        throw new Error(`Unexpected fixture command ${command}`);
      },
    };
  });
  await page.getByText('Settings', { exact: true }).first().click();
  const trigger = page.getByRole('combobox', { name: 'Model provider' });
  await trigger.waitFor();
  await trigger.focus();
  await page.keyboard.press('Enter');
  const popup = page.getByRole('listbox');
  await popup.waitFor();
  const popupBox = await popup.boundingBox();
  assert.ok(popupBox, 'the themed Select popup is visible');
  assert.ok(popupBox.x >= 0 && popupBox.x + popupBox.width <= 390, `popup fits the 390 px window: ${JSON.stringify(popupBox)}`);
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await page.getByRole('option', { name: 'DeepSeek official' }).waitFor({ state: 'detached' });
  await assert.doesNotReject(() => trigger.getByText('DeepSeek official').waitFor());
  await page.getByLabel(/API key/).fill('synthetic-model-key');
  await page.getByRole('button', { name: 'Check and connect' }).click();
  await page.getByText('Model connection saved and Atelier is restarting.').waitFor();
  const writes = await page.evaluate(() => window.__HOH_T3_TEST_REQUESTS__
    .filter(call => ['hoh/model/probe', 'hoh/model/key/set', 'app/model-route/save'].includes(call.method)));
  assert.deepEqual(writes.map(call => call.method), ['hoh/model/probe', 'hoh/model/key/set', 'app/model-route/save']);
  assert.deepEqual(writes[2].params, {
    provider: 'deepseek-official', baseUrl: 'https://api.deepseek.com/anthropic', model: 'deepseek-flash',
  });

  assert.deepEqual(errors, []);
  console.log(`PASS themed Model provider Select opens and selects by keyboard at 390 px; popup ${Math.round(popupBox.width)}x${Math.round(popupBox.height)} remains on screen`);
} catch (error) {
  const page = browser?.contexts().at(-1)?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText().catch(() => '')).slice(0, 4000));
  console.error(errors.join('\n'));
  throw error;
} finally {
  await browser?.close();
  await rm(tmp, { recursive: true, force: true });
}
