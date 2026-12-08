import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const origin = 'http://127.0.0.1:49153';
const tmp = await mkdtemp('/dev/shm/atelier-update-browser-');
process.env.TMPDIR = tmp;
const server = spawn(process.execPath, [
  join(ui, 'node_modules/vite/bin/vite.js'), '--configLoader', 'runner',
  '--config', join(ui, 'tests/desktop-update.vite.config.mjs'), '--mode', 't3',
  '--host', '127.0.0.1', '--port', '49153', '--strictPort',
], {
  cwd: ui,
  env: { ...process.env, TMPDIR: tmp, HOH_UPDATE_VITE_CACHE: join(tmp, 'vite-cache') },
  stdio: 'ignore',
});
let browser;
try {
  const readyBy = Date.now() + 30_000;
  while (Date.now() < readyBy) {
    try {
      if ((await fetch(origin)).ok) break;
    } catch { /* Wait for the local Vite server. */ }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  const fixtureModule = await fetch(`${origin}/tests/desktop-update.fixture.tsx`);
  assert.equal(fixtureModule.status, 200, 'Vite transforms the real updater UI fixture');
  assert.match(await fixtureModule.text(), /SidebarUpdateButton/);
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: join(tmp, 'config'), XDG_CACHE_HOME: join(tmp, 'cache') },
    args: [
      '--no-sandbox',
      '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run',
    ],
  });
  const page = await browser.newPage({ viewport: { width: 900, height: 700 }, reducedMotion: 'reduce' });
  const errors = [];
  const externalRequests = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', route => {
    if (new URL(route.request().url()).origin === origin) return route.continue();
    if (route.request().url() === 'http://hoh.local/.well-known/t3/environment') {
      // The desktop normally serves this synthetic URL from its in-page adapter.
      return route.fulfill({ status: 404, body: '' });
    }
    externalRequests.push(route.request().url());
    return route.abort();
  });
  await page.goto(`${origin}/tests/desktop-update.fixture.html`);
  await page.getByRole('button', { name: 'Update', exact: true }).waitFor();
  const update = page.getByRole('button', { name: 'Update', exact: true });

  await page.evaluate(() => window.runUpdateFixtureCheck({ kind: 'available', version: '0.1.7' }));
  await page.waitForFunction(() => window.__updateNotices.length === 1);
  assert.deepEqual(await page.evaluate(() => window.__updateNotices[0]), {
    type: 'info',
    title: 'Atelier 0.1.7 is available',
    description: 'Use Update next to Settings to install.',
  });
  assert.equal(await page.getByRole('dialog').count(), 0, 'stable availability is announced before opening Update');

  await page.evaluate(() => window.runUpdateFixtureCheck({ kind: 'macosPreviewAvailable', version: '0.1.8-macos-preview.3' }));
  await page.waitForFunction(() => window.__updateNotices.length === 2);
  assert.deepEqual(await page.evaluate(() => window.__updateNotices[1]), {
    type: 'info',
    title: 'Atelier 0.1.8-macos-preview.3 is available',
    description: 'Use Update next to Settings to open this macOS Preview release.',
  });
  assert.equal(await page.getByRole('dialog').count(), 0, 'Preview availability is announced before opening Update');
  assert.deepEqual(await page.evaluate(() => window.__updateCalls.map(call => call.command)), [
    'check_for_update', 'check_for_update',
  ], 'background Preview discovery never installs the Preview');

  await update.click();
  await page.getByText('Atelier 0.1.8 Preview is available for macOS.', { exact: false }).waitFor();
  await page.getByRole('button', { name: 'Open macOS Preview' }).click();
  assert.equal(await page.evaluate(() => window.__updateCalls[2].command), 'open_update_releases');
  assert.deepEqual(await page.evaluate(() => window.__updateCalls[2].args), { macosPreview: '0.1.8-macos-preview.3' });
  await page.keyboard.press('Escape');

  await page.evaluate(() => window.setUpdateFixtureState({ kind: 'manualUpdateAvailable', version: '0.1.9' }));
  await update.click();
  await page.getByText('Your data stays in its existing folder.', { exact: false }).waitFor();
  await page.getByRole('button', { name: 'Download the compatible package' }).click();
  assert.deepEqual(await page.evaluate(() => window.__updateCalls[3].args), { version: '0.1.9' });
  await page.keyboard.press('Escape');

  await page.evaluate(() => window.setUpdateFixtureState({ kind: 'unsupportedInstall' }));
  await update.click();
  await page.getByText('Install updates for this copy of Atelier from GitHub Releases.', { exact: true }).waitFor();
  assert.equal(await page.getByRole('button', { name: /Download the compatible package|View release packages|Check for updates/ }).count(), 0);
  await page.keyboard.press('Escape');

  await page.evaluate(() => window.setUpdateFixtureState({ kind: 'available', version: '0.1.9' }));
  await page.waitForFunction(() => window.__updateNotices.length === 4);
  await update.click();
  await page.getByRole('button', { name: 'Install and restart' }).click();
  await page.getByText('Atelier could not install version 0.1.9. Retry the update.', { exact: true }).waitFor();
  await page.waitForFunction(() => window.__updateNotices.length === 5);
  await page.getByText('Technical details', { exact: true }).click();
  await page.getByText('synthetic transfer interruption', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Check for updates' }).waitFor();
  await page.getByRole('button', { name: 'Retry update' }).click();
  await page.getByText('Downloading Atelier 0.1.9: 512 KB of 1.0 MB.', { exact: true }).waitFor();
  await page.getByText('Restarting in Atelier 0.1.9…', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__updateCalls.filter(call => call.command === 'auto_update').map(call => call.args.expectedVersion)), ['0.1.9', '0.1.9']);

  assert.equal(await page.evaluate(() => window.__updateCalls.length), 6);
  await page.reload();
  await update.waitFor();
  await page.evaluate(() => window.runUpdateFixtureCheck({ kind: 'rolledBack', version: '0.1.7' }));
  await page.waitForFunction(() => window.__updateNotices.some(notice => notice.type === 'warning'));
  assert.deepEqual(await page.evaluate(() => window.__updateNotices.find(notice => notice.type === 'warning')), {
    type: 'warning',
    title: 'The Atelier update was rolled back',
    description: 'Your previous Atelier 0.1.7 is running. Open Update to review the status.',
  });
  assert.equal(await page.getByRole('dialog').count(), 0, 'rollback is announced after startup check without opening Update');
  await update.click();
  await page.getByText('The update did not complete. Your previous Atelier 0.1.7 is running.', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Continue with previous version' }).click();
  assert.deepEqual(await page.evaluate(() => window.getUpdateFixtureState()), { kind: 'rolledBack', version: '0.1.7' });
  assert.equal(await page.evaluate(() => window.__updateCalls.length), 1);
  await update.click();
  await page.evaluate(() => { window.__nextUpdateCheck = { kind: 'available', version: '0.1.10' }; });
  await page.getByRole('button', { name: 'Check for updates' }).click();
  await page.getByRole('button', { name: 'Install and restart' }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.getUpdateFixtureState()), { kind: 'available', version: '0.1.10' });
  await page.evaluate(() => {
    window.__nextUpdateError = { githubRateLimitStatus: 403 };
    return window.runUpdateFixtureCheck({ kind: 'upToDate' });
  });
  await page.getByText('GitHub temporarily limited update requests. Try again later.', { exact: true }).waitFor();
  await page.getByText('Technical details', { exact: true }).click();
  await page.getByText('GitHub API rate limit reached (HTTP 403).', { exact: true }).waitFor();
  await page.evaluate(() => { delete window.__nextUpdateError; });
  await page.getByRole('button', { name: 'Retry check' }).click();
  await page.getByText('Atelier is up to date.', { exact: true }).waitFor();
  assert.deepEqual(errors, []);
  assert.deepEqual(externalRequests, []);
  console.log('passed: Preview release, unsupported architecture, selected-version retry, real-byte progress, rollback status, and recovery after GitHub rate limiting; all updater commands synthetic and no external requests');
} catch (error) {
  const page = browser?.contexts().at(-1)?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText({timeout:2000}).catch(()=>'No page body')).slice(0, 5000));
  throw error;
} finally {
  if (browser) await browser.close();
  server.kill('SIGTERM');
  if (server.exitCode === null) await new Promise(resolve => server.once('exit', resolve));
  await rm(tmp, { recursive: true, force: true });
}
