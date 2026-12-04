import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { resolve, sep } from 'node:path';
import { chromium } from 'playwright-core';
import { deflateSync } from 'node:zlib';

const ui = resolve(import.meta.dirname, '..');
const tmp = await mkdtemp('/dev/shm/atelier-preview-followthrough-');
const dist = resolve(tmp, 'dist');
const viteCache = resolve(tmp, 'vite-cache');
const origin = 'http://atelier-fixture.local';
const vite = resolve(ui, 'node_modules/vite/bin/vite.js');
const htmlLayout = await readFile(resolve(ui, '../apps/hoh-desktop/src/html_preview/layout.html'), 'utf8');
const build = spawnSync(process.execPath, [vite, 'build', '--configLoader', 'runner', '--config', resolve(ui, 'tests/preview-followthrough.vite.config.mjs'), '--mode', 't3', '--outDir', dist], {
  cwd: ui,
  encoding: 'utf8',
  env: { ...process.env, TMPDIR: tmp, HOH_PREVIEW_FIXTURE_DIST: dist, HOH_T3_VITE_CACHE: viteCache },
  maxBuffer: 8 * 1024 * 1024,
});
if (build.status !== 0) throw new Error(`fixture Vite build failed\n${build.stdout}\n${build.stderr}`);

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  return (crc ^ 0xffffffff) >>> 0;
}
function pngChunk(type, payload) {
  const name = Buffer.from(type);
  const length = Buffer.alloc(4);
  length.writeUInt32BE(payload.length);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([name, payload])));
  return Buffer.concat([length, name, payload, crc]);
}
function pixelPng(r, g, b) {
  const header = Buffer.from([0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
  const ihdr = pngChunk('IHDR', header);
  const idat = pngChunk('IDAT', deflateSync(Buffer.from([0, r, g, b])));
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), ihdr, idat, pngChunk('IEND', Buffer.alloc(0))]);
}

let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: resolve(tmp, 'config'), XDG_CACHE_HOME: resolve(tmp, 'cache') },
    args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run'],
  });
  const page = await browser.newPage();
  const errors = [];
  const pngRequests = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url());
    if (url.hostname !== 'atelier-fixture.local') return route.abort();
    if (url.pathname === '/visual.html') {
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><style>body{margin:0}main{height:180px}main.grown{height:420px}</style>
          <main><button type="button" onclick="this.parentElement.classList.toggle('grown')">Resize visual</button></main>${htmlLayout}`,
      });
    }
    if (url.pathname === '/synthetic.png') {
      const revision = url.searchParams.get('revision');
      pngRequests.push(revision);
      return route.fulfill({ status: 200, contentType: 'image/png', body: revision === '0' ? pixelPng(220, 30, 30) : pixelPng(30, 60, 220) });
    }
    const relative = url.pathname === '/' ? 'tests/preview-followthrough.fixture.html' : decodeURIComponent(url.pathname.slice(1));
    const path = resolve(dist, relative);
    if (!path.startsWith(dist + sep)) return route.abort();
    try {
      const body = await readFile(path);
      const type = path.endsWith('.html') ? 'text/html' : path.endsWith('.css') ? 'text/css' : path.endsWith('.js') ? 'text/javascript' : 'application/octet-stream';
      return route.fulfill({ status: 200, contentType: type, body });
    } catch { return route.abort(); }
  });

  await page.goto(origin);
  // Chromium cannot register the desktop-only protocol. Exercise the message from
  // the actual sandboxed frame and verify that reload obtains a fresh native token.
  const frame = page.locator('iframe');
  await frame.waitFor();
  assert.match(await frame.getAttribute('src'), /a{48}$/);
  await frame.evaluate((element) => {
    window.dispatchEvent(new MessageEvent('message', {
      data: 'hoh-preview-unavailable',
      origin: 'null',
      source: element.contentWindow,
    }));
  });
  const expired = page.getByRole('alert').filter({ hasText: 'This HTML preview expired. Reload it to open the current file.' });
  await expired.waitFor();
  assert.equal(await page.getByRole('button', { name: 'Reload preview' }).count(), 1);
  await page.getByRole('button', { name: 'Restore preview' }).click();
  await page.getByRole('button', { name: 'Reload preview' }).click();
  await page.waitForFunction(() => /b{48}$/.test(document.querySelector('iframe')?.getAttribute('src') ?? ''));
  await expired.waitFor({ state: 'hidden' });
  assert.equal(await page.getByRole('button', { name: 'Open HTML preview' }).count(), 0);
  assert.equal(await frame.getAttribute('sandbox'), 'allow-scripts');

  // Load the real native layout bridge in an opaque sandbox via the fixture origin.
  await frame.evaluate((element) => { element.src = '/visual.html'; });
  const visual = frame.contentFrame().getByRole('button', { name: 'Resize visual' });
  await visual.waitFor();
  await page.waitForFunction(() => document.querySelector('iframe').style.height === '180px');
  const visualFrame = await (await frame.elementHandle()).contentFrame();
  await visualFrame.waitForFunction(() => getComputedStyle(document.documentElement).getPropertyValue('--background') !== '');
  await visual.click();
  await page.waitForFunction(() => document.querySelector('iframe').style.height === '420px');
  await page.getByRole('button', { name: 'Open full screen' }).click();
  await page.getByRole('dialog', { name: 'result.html' }).waitFor();
  assert.equal(await visual.evaluate((button) => button.parentElement.classList.contains('grown')), true);
  await visual.press('Escape');
  await page.getByRole('dialog', { name: 'result.html' }).waitFor({ state: 'hidden' });
  await visual.click();
  await page.waitForFunction(() => document.querySelector('iframe').style.height === '180px');
  await page.getByRole('button', { name: 'Close preview', exact: true }).click();

  await page.getByRole('button', { name: 'Use oversized HTML' }).click();
  await page.getByRole('button', { name: 'Open HTML preview' }).click();
  const limited = page.getByRole('alert').filter({ hasText: 'HTML preview is limited to 2 MiB.' });
  await limited.waitFor();
  await limited.getByRole('button', { name: 'Open source in Files' }).click();
  assert.deepEqual(await page.evaluate(() => window.__quickViewEvents), ['source']);

  await page.locator('.chat-markdown-file-link').click();
  await page.waitForFunction(() => window.__quickViewEvents.includes('full-chat'));
  assert.deepEqual(await page.evaluate(() => window.__quickViewEvents.slice(-2)), ['selected-file', 'full-chat']);

  const image = page.locator('#synthetic-image');
  await image.evaluate((element) => element.decode());
  const before = await image.evaluate((element) => {
    const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d'); context.drawImage(element, 0, 0);
    return [...context.getImageData(0, 0, 1, 1).data];
  });
  await page.getByRole('button', { name: 'Refresh selected image' }).click();
  await image.evaluate((element) => element.decode());
  const after = await image.evaluate((element) => {
    const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d'); context.drawImage(element, 0, 0);
    return [...context.getImageData(0, 0, 1, 1).data];
  });
  assert.notDeepEqual(before, after, 'refresh displays the replacement synthetic PNG bytes');
  assert.deepEqual(pngRequests, ['0', '1'], 'refresh increments the synthetic file revision');
  assert.deepEqual(errors, []);
  console.log('passed: inline HTML fit, theme, fullscreen, expired HTML reload, 2 MiB HTML limit and source action, Quick View file selection then full-chat transition, and synthetic PNG byte/revision refresh');
} finally {
  if (browser) await browser.close();
  await rm(tmp, { recursive: true, force: true });
}
