import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { extname, join, normalize, resolve } from 'node:path';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';
import { build as viteBuild } from 'vite';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tmp = await mkdtemp('/dev/shm/atelier-subagent-report-');
process.env.TMPDIR = tmp;
const dist = join(tmp, 'dist');
const config = join(ui, 'tests/subagent-report.fixture.vite.config.mjs');
process.env.SUBAGENT_REPORT_DIST = dist;
const loaded = await import(`${config}?fixture=${Date.now()}`);
await viteBuild({ ...loaded.default, configFile: false, root: resolve(ui, 'tests') });

let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: join(tmp, 'config'), XDG_CACHE_HOME: join(tmp, 'cache') },
    args: ['--no-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 900, height: 700 }, reducedMotion: 'reduce' });
  const pageErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'http://subagent.local') return route.abort();
    const relative = normalize(decodeURIComponent(url.pathname).replace(/^\/+/, ''));
    const file = resolve(dist, relative || 'subagent-report.fixture.html');
    if (!file.startsWith(dist + '/') && file !== dist) return route.abort();
    try {
      const body = await readFile(file);
      const type = extname(file) === '.js' ? 'text/javascript' : extname(file) === '.css' ? 'text/css' : 'text/html';
      return route.fulfill({ status: 200, contentType: type, body });
    } catch { return route.fulfill({ status: 404, body: 'not found' }); }
  });
  await page.goto('http://subagent.local/subagent-report.fixture.html');
  const dialog = page.getByRole('dialog', { name: 'Agent details' });
  await dialog.getByText(/Report preview shortened\. Full report: \d+ characters\./).waitFor();

  await dialog.getByRole('button', { name: 'Open work in chat' }).click();
  const work = page.getByRole('button', { name: 'Synthetic Agent work' });
  await work.waitFor({ state: 'visible' });
  await work.getByText('FINAL CONCLUSION: synthetic fixture confirms the requested work is complete.').waitFor();
  assert.equal(await work.getAttribute('aria-expanded'), 'true');
  assert.equal(await work.evaluate(element => document.activeElement === element), true);

  const summary = dialog.locator('summary').filter({ hasText: /^Read full report \(\d+ characters\)/ });
  await summary.focus();
  await page.keyboard.press('Enter');
  const report = dialog.getByLabel('Full subagent report');
  await report.waitFor();
  await report.focus();
  await report.press('End');
  await page.waitForFunction(() => document.querySelector('[aria-label="Full subagent report"]')?.scrollTop > 0);
  assert.match(await report.textContent(), /FINAL CONCLUSION: synthetic fixture confirms the requested work is complete\./);
  assert.deepEqual(pageErrors, []);
  process.stdout.write('subagent report browser fixture: mouse navigation, keyboard report access, 1 passed\n');
} finally {
  await browser?.close();
  await rm(tmp, { recursive: true, force: true });
}
