import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { extname, join, normalize, resolve } from 'node:path';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { chromium } from 'playwright-core';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tmp = await mkdtemp('/dev/shm/atelier-schedule-control-');
process.env.TMPDIR = tmp;
const dist = join(tmp, 'dist');
const config = join(ui, 'tests/schedule-manager.fixture.vite.config.mjs');
const build = spawnSync(process.execPath, [
  join(ui, 'node_modules/vite/bin/vite.js'), 'build', '--configLoader', 'runner', '--config', config,
], { cwd: ui, encoding: 'utf8', env: { ...process.env, TMPDIR: tmp, SCHEDULE_FIXTURE_DIST: dist } });
if (build.status !== 0) throw new Error(`Vite fixture build failed (status ${build.status}, signal ${build.signal}, error ${build.error ?? 'none'}):\n${build.stdout}\n${build.stderr}`);

let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: join(tmp, 'config'), XDG_CACHE_HOME: join(tmp, 'cache') },
    args: ['--no-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 }, reducedMotion: 'reduce' });
  const pageErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.route('**/*', async route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'http://schedule.local') return route.abort();
    const relative = normalize(decodeURIComponent(url.pathname).replace(/^\/+/, ''));
    const file = resolve(dist, relative || 'schedule-manager.fixture.html');
    if (!file.startsWith(dist + '/') && file !== dist) return route.abort();
    try {
      const body = await readFile(file);
      const type = extname(file) === '.js' ? 'text/javascript' : extname(file) === '.css' ? 'text/css' : 'text/html';
      return route.fulfill({ status: 200, contentType: type, body });
    } catch { return route.fulfill({ status: 404, body: 'not found' }); }
  });
  await page.goto('http://schedule.local/schedule-manager.fixture.html');
  await page.getByText('No saved schedules yet.').waitFor();

  await page.evaluate(() => window.__setScheduleMode('error'));
  await page.getByRole('button', { name: 'Refresh' }).click();
  await page.getByRole('alert').getByText('synthetic list failure').waitFor();

  await page.evaluate(() => window.__setScheduleMode('existing'));
  await page.getByRole('button', { name: 'Refresh' }).click();
  await page.getByRole('button', { name: 'Manage schedule' }).click();
  const pause = page.getByRole('button', { name: 'Pause' });
  await pause.click();
  await page.getByRole('button', { name: 'Resume' }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__scheduleCalls.filter(call => call.method === 'hoh/schedule/update').at(-1)), {
    method: 'hoh/schedule/update', params: { id: 'schedule-fixture-local-only', patch: { enabled: false } },
  });

  await page.getByRole('button', { name: 'Resume' }).click();
  await page.getByRole('button', { name: 'Run now' }).waitFor();
  await page.evaluate(() => window.__setScheduleMode('pending'));
  await page.getByRole('button', { name: 'Run now' }).click();
  await page.getByText('A run is already pending or active. Refresh to see its latest state.').waitFor();

  await page.evaluate(() => window.__setScheduleMode('existing'));
  const before = await page.evaluate(() => window.__scheduleCalls.filter(call => call.method === 'hoh/schedule/run-now').length);
  await page.evaluate(() => {
    const button = [...document.querySelectorAll('button')].find(item => item.textContent?.trim() === 'Run now');
    button?.click(); button?.click();
  });
  await page.getByText('Run started and is still running.').waitFor();
  const after = await page.evaluate(() => window.__scheduleCalls.filter(call => call.method === 'hoh/schedule/run-now').length);
  assert.equal(after - before, 1, 'same-tick repeated clicks issue one run request');
  assert.deepEqual(await page.evaluate(() => window.__scheduleCalls.filter(call => call.method === 'hoh/schedule/run-now').at(-1)), {
    method: 'hoh/schedule/run-now', params: { id: 'schedule-fixture-local-only' },
  });

  await page.evaluate(() => window.__setScheduleMode('history-error'));
  await page.getByRole('button', { name: 'Run history' }).click();
  await page.getByRole('alert').getByText('synthetic history failure').waitFor();
  await page.evaluate(() => window.__setScheduleMode('existing'));
  await page.getByRole('button', { name: 'Run history' }).click();
  await page.getByRole('button', { name: 'Open chat' }).click();
  await page.getByTestId('opened-chat').getByText('/hoh-local/fixture-session-only').waitFor();
  assert.deepEqual(await page.evaluate(() => window.__scheduleCalls.filter(call => call.method === 'hoh/schedule/history').at(-1)), {
    method: 'hoh/schedule/history', params: { id: 'schedule-fixture-local-only' },
  });

  assert.deepEqual(pageErrors, []);
  process.stdout.write('schedule manager browser fixture: 1 passed\n');
} finally {
  await browser?.close();
  await rm(tmp, { recursive: true, force: true });
}
