import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { chromium } from 'playwright-core';
import { extname, join, normalize } from 'node:path';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { FakeEngine } from './chat/fake-engine.mjs';

const DIST = process.env.HOH_T3_DIST;
const OUT = process.env.HOH_SCREENSHOTS ?? '/tmp/hoh-area10-shots';
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.wasm': 'application/wasm', '.woff2': 'font/woff2', '.woff': 'font/woff', '.png': 'image/png', '.svg': 'image/svg+xml', '.ttf': 'font/ttf' };
assert(DIST, 'HOH_T3_DIST must point to a built T3 distribution');
await mkdir(OUT, { recursive: true });
await mkdir('/dev/shm/hoh', { recursive: true });
if (process.env.TMPDIR) await mkdir(process.env.TMPDIR, { recursive: true });
const home = await mkdtemp('/dev/shm/hoh/area-10-chrome-');
const engine = new FakeEngine();
engine.access = 'confirm';
engine.claude = { installed: true, version: '2.1.0', auth: 'authenticated', models: [{ id: 'opus', displayName: 'Claude Opus', isDefault: true }] };
const request = engine.request.bind(engine);
engine.request = async (method, params) => {
  if (method === 'hoh/voice/whisper') {
    if (params.action === 'getSettings') return { kind: 'settings', serverUrl: 'http://127.0.0.1:8765' };
    if (params.action === 'transcribe') return { kind: 'transcript', text: 'synthetic dictation' };
    if (params.action === 'checkServer') return { kind: 'checked' };
  }
  return request(method, params);
};
const failures = [];
const assetServer = createServer(async (request, response) => {
  const relative = normalize(decodeURIComponent(new URL(request.url, 'http://127.0.0.1').pathname)).replace(/^\/+/, '');
  const file = join(DIST, relative && extname(relative) ? relative : 'index.html');
  if (!file.startsWith(DIST + '/')) {
    response.writeHead(404).end();
    return;
  }
  try {
    response.writeHead(200, { 'Content-Type': TYPES[extname(file)] ?? 'application/octet-stream' });
    response.end(await readFile(file));
  } catch {
    response.destroy();
  }
});
assetServer.listen(0, '127.0.0.1');
await once(assetServer, 'listening');
const ORIGIN = `http://127.0.0.1:${assetServer.address().port}`;
let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, HOME: home, XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache') },
    args: ['--no-sandbox', '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run', '--disable-default-apps', '--force-color-profile=srgb'],
  });
  for (const viewport of [{ width: 800, height: 550 }, { width: 1440, height: 900 }]) {
    const context = await browser.newContext({ viewport, deviceScaleFactor: 1, locale: 'en-US', reducedMotion: 'reduce', colorScheme: 'dark' });
    await context.grantPermissions(['microphone'], { origin: ORIGIN });
    const page = await context.newPage();
    page.setDefaultTimeout(12000);
    page.on('pageerror', error => failures.push(`${viewport.width}: ${error.message}`));
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      if (url.origin !== ORIGIN) return route.abort();
      if (url.pathname === '/api/auth/session') return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ authenticated: true, scopes: ['orchestration:read', 'orchestration:operate', 'settings:write', 'providers:manage', 'filesystem:read', 'filesystem:write'], auth: { policy: 'desktop-managed-local', bootstrapMethods: ['desktop-bootstrap'], sessionMethods: ['browser-session-cookie'], sessionCookieName: 'hoh_session' }, sessionMethod: 'browser-session-cookie' }) });
      if (url.pathname === '/.well-known/t3/environment') return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ environmentId: 'hoh-local', label: 'HoH', platform: { os: 'linux', arch: 'x64' }, serverVersion: '0.0.0-hoh', orchestrationProtocolVersion: 2, capabilities: { repositoryIdentity: false, connectionProbe: true, threadForceStop: true, inlineMessageContext: true } }) });
      if (url.pathname.startsWith('/api/')) return route.fulfill({ status: 503, body: '' });
      return route.continue();
    });
    await page.exposeBinding('__hohT3Request', (_, method, params) => engine.request(method, params).catch(error => ({ __hohError: String(error?.message ?? error) })));
    await page.addInitScript(() => {
      const media = navigator.mediaDevices;
      const enumerate = media.enumerateDevices.bind(media);
      let accessGranted = false;
      Object.defineProperty(media, 'enumerateDevices', { configurable: true, value: async () => {
        if (window.__area10DeviceState === 'error') throw new DOMException('Synthetic enumeration failure', 'NotReadableError');
        if (window.__area10DeviceState === 'empty') return [];
        if (!accessGranted) return [{ kind: 'audioinput', deviceId: '', label: '', groupId: '' }];
        const devices = await enumerate();
        return devices.filter(device => device.kind === 'audioinput').map((device, index) => ({ kind: 'audioinput', deviceId: device.deviceId || `synthetic-device-${index + 1}`, label: `Synthetic microphone ${index + 1}`, groupId: device.groupId }));
      } });
      const getUserMedia = media.getUserMedia.bind(media);
      Object.defineProperty(media, 'getUserMedia', { configurable: true, value: async constraints => {
        const stream = await getUserMedia(constraints);
        accessGranted = true;
        window.__area10DeviceState = 'named';
        return stream;
      } });
      const listeners = new Set();
      window.__hohT3Notify = notification => { for (const listener of listeners) listener(notification); };
      window.__HOH_T3_TEST_ENGINE__ = {
        request: async (method, params) => {
          const result = await window.__hohT3Request(method, params);
          if (result?.__hohError) throw new Error(result.__hohError);
          return result;
        },
        subscribe: async listener => { listeners.add(listener); return () => listeners.delete(listener); },
        subscribeStatus: async listener => { setTimeout(() => listener({ state: 'ready' }), 0); return () => {}; },
        subscribeQuestions: async () => () => {}, answerQuestion: async () => {}, decideApproval: async () => {},
      };
      window.__area10DeviceState = 'hidden';
    });
    const off = engine.subscribe(notification => { page.evaluate(value => window.__hohT3Notify?.(value), notification).catch(() => {}); });
    await page.clock.install({ time: new Date('2026-12-02T12:00:00Z') });
    await page.goto(`${ORIGIN}/settings/voice`);
    await page.getByText('Device names are hidden until microphone access is granted.').waitFor();
    const settingsSearch = page.getByRole('combobox', { name: 'Search settings' });
    if (!(await settingsSearch.isVisible())) await page.getByRole('button', { name: 'Search settings' }).click();
    await settingsSearch.fill('test microphone');
    const searchResult = page.getByRole('option', { name: /Test microphone/ });
    await searchResult.waitFor();
    await searchResult.click();
    await page.getByRole('button', { name: 'Record', exact: true }).waitFor();
    await page.screenshot({ path: join(OUT, `voice-hidden-${viewport.width}.png`), animations: 'disabled' });
    await page.getByRole('button', { name: 'Record', exact: true }).click();
    await page.getByRole('button', { name: 'Stop recording' }).waitFor();
    await page.clock.fastForward(400);
    await page.getByRole('button', { name: 'Stop recording' }).click();
    await page.getByText(/Synthetic microphone/).first().waitFor();
    assert.match(await page.locator('body').innerText(), /Audio stays on this device/);
    await page.screenshot({ path: join(OUT, `voice-named-${viewport.width}.png`), animations: 'disabled' });

    await page.evaluate(() => { window.__area10DeviceState = 'empty'; });
    await page.getByRole('button', { name: 'Refresh microphones' }).click();
    await page.getByText('No microphones found. Connect a microphone and refresh the list.').waitFor();
    await page.evaluate(() => { window.__area10DeviceState = 'error'; });
    await page.getByRole('button', { name: 'Refresh microphones' }).click();
    await page.getByRole('alert').filter({ hasText: 'Could not load microphones.' }).waitFor();
    await page.screenshot({ path: join(OUT, `voice-error-${viewport.width}.png`), animations: 'disabled' });

    await page.goto(ORIGIN);
    await page.getByRole('button', { name: 'Start', exact: true }).click();
    await page.evaluate(() => {
      window.__HOH_PLUGIN_CREATOR__ = {
        options: async () => ({ projects: [{ id: 'synthetic-project', title: 'Atelier Plugins', path: '/synthetic/atelier-plugins' }], harnesses: [{ executor: 'claude', name: 'Claude', model: 'opus', available: true }] }),
        subscribe: () => () => {},
        launch: async () => 'synthetic-thread',
      };
    });
    await page.getByText('Plugin Creator', { exact: true }).first().click();
    await page.getByRole('heading', { name: 'What should your plugin do?' }).waitFor();
    const brief = page.getByRole('textbox', { name: 'Plugin request' });
    await brief.fill('Add a synthetic plugin feature');
    await brief.focus();
    await page.keyboard.press('Control+Shift+D');
    await page.getByText(/0:[0-5][0-9] \/ 5:00/).waitFor();
    await page.clock.fastForward(290_000);
    await page.getByText('Recording will stop soon.', { exact: true }).waitFor();
    const body = await page.locator('body').innerText();
    assert.match(body, /5:00/);
    await page.screenshot({ path: join(OUT, `creator-limit-${viewport.width}.png`), animations: 'disabled' });
    await page.getByRole('button', { name: 'Cancel voice input' }).click();
    await page.getByText('What should your plugin do?').waitFor();
    assert.equal(await page.locator('.hoh-plugin-creator__send, .hoh-plugin-creator__setup').count(), 1, 'show exactly one primary call to action');
    off();
    await context.close();
    console.log(`PASS Voice and Plugin Creator at ${viewport.width}x${viewport.height}`);
  }
} catch (error) {
  const page = browser?.contexts().at(-1)?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText().catch(() => '')).slice(0, 4000));
  console.error(failures.join('\n'));
  throw error;
} finally {
  await browser?.close();
  assetServer.close();
  await rm(home, { recursive: true, force: true });
}
assert.deepEqual(failures, []);
