import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const ui = resolve(fileURLToPath(new URL('../..', import.meta.url)));
const temp = await mkdtemp('/dev/shm/atelier-storage-edges-');
process.env.TMPDIR = temp;
const dist = join(temp, 'dist');
const origin = 'http://atelier-storage.test';
const contentTypes = { '.css': 'text/css', '.html': 'text/html', '.js': 'text/javascript', '.json': 'application/json', '.svg': 'image/svg+xml', '.woff2': 'font/woff2' };
const build = spawnSync(process.execPath, [
  join(ui, 'node_modules/vite/bin/vite.js'), 'build', '--configLoader', 'runner',
  '--config', join(ui, 'tests/hoh-host/storage-edges.vite.config.mjs'), '--mode', 't3',
  '--outDir', dist, '--emptyOutDir',
], { cwd: ui, encoding: 'utf8', env: { ...process.env, TMPDIR: temp, HOH_STORAGE_EDGES_VITE_CACHE: join(temp, 'vite-cache') } });
if (build.status !== 0) {
  process.stderr.write(build.stdout ?? '');
  process.stderr.write(build.stderr ?? '');
  throw new Error(`Vite build failed with status ${build.status}`);
}
if (process.env.HOH_STORAGE_EDGES_BUILD_ONLY === '1') {
  await rm(temp, { recursive: true, force: true });
  console.log('passed: Vite built the storage browser fixture with --configLoader runner into its isolated /dev/shm dist');
  process.exit(0);
}

let browser;
try {
  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: temp, HOME: temp, XDG_CONFIG_HOME: join(temp, 'config'), XDG_CACHE_HOME: join(temp, 'cache') },
    args: ['--no-sandbox'],
  });
  const context = await browser.newContext({ locale: 'en-US' });
  const pages = [await context.newPage(), await context.newPage()];
  const errors = [];
  for (const page of pages) {
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      const relative = decodeURIComponent(url.pathname).replace(/^\/+/, '') || 'index.html';
      try {
        return await route.fulfill({ body: await readFile(join(dist, relative)), contentType: contentTypes[extname(relative)] ?? 'application/octet-stream' });
      } catch {
        return route.fulfill({ status: 404, body: '' });
      }
    });
    await page.goto(`${origin}/tests/hoh-host/storage-edges.fixture.html`);
    await page.waitForFunction(() => typeof window.__mutateProject === 'function');
  }

  const [first, second] = pages;
  await first.evaluate(() => window.__mutateProject({ type: 'project.create', projectId: 'fixture-alpha', workspaceRoot: '/home/person/Projects/site', title: 'Alpha' }));
  await second.evaluate(() => window.__mutateProject({ type: 'project.create', projectId: 'fixture-beta', workspaceRoot: '/home/person/Projects/tools', title: 'Beta' }));
  await first.evaluate(() => window.__mutateProject({ type: 'project.update', projectId: 'fixture-alpha', title: 'Alpha from first window' }));
  await second.evaluate(() => window.__mutateProject({ type: 'project.update', projectId: 'fixture-beta', title: 'Beta from second window' }));
  await first.evaluate(() => window.__createStorageHost());
  assert.equal(await first.evaluate(() => window.__storageHost.home.projectTitle('fixture-alpha')), 'Alpha from first window');
  assert.equal(await first.evaluate(() => window.__storageHost.home.projectTitle('fixture-beta')), 'Beta from second window');

  await first.evaluate(() => window.__setStorageQuotaFailure(true));
  await first.evaluate(() => window.__mutateProject({ type: 'project.update', projectId: 'fixture-alpha', title: 'Alpha after retry' }));
  await first.getByRole('status').filter({ hasText: 'Atelier could not save these changes' }).waitFor();
  const warning = first.getByRole('button', { name: 'Retry saving' });
  await warning.waitFor();
  await first.evaluate(() => window.__setStorageQuotaFailure(false));
  await warning.click();
  await first.getByText('Window data saved.', { exact: true }).waitFor();
  await first.evaluate(() => window.__createStorageHost());
  assert.equal(await first.evaluate(() => window.__storageHost.home.projectTitle('fixture-alpha')), 'Alpha after retry');
  assert.equal(await first.evaluate(() => window.__storageHost.home.projectTitle('fixture-beta')), 'Beta from second window');
  assert.deepEqual(errors, [], 'the actual browser pages must not report renderer exceptions');
  await context.close();
  console.log('passed: two browser pages sharing localStorage preserve independent project edits; quota refusal is visible, retry persists, and a fresh host restores both');
} catch (error) {
  const page = browser?.contexts().at(-1)?.pages().at(-1);
  if (page) console.error((await page.locator('body').innerText().catch(() => 'No page body')).slice(0, 4000));
  throw error;
} finally {
  if (browser) await browser.close();
  await rm(temp, { recursive: true, force: true });
}
