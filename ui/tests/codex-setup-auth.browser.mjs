import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ui = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const tmp = await mkdtemp('/dev/shm/area13-auth-browser-');
process.env.TMPDIR = tmp;
const { chromium } = await import('playwright-core');
const dist = join(tmp, 'dist');
const vite = spawn(process.execPath, [
  join(ui, 'node_modules/vite/bin/vite.js'), 'build', '--configLoader', 'runner',
  '--config', join(ui, 'tests/codex-setup-auth.vite.config.mjs'), '--outDir', dist,
  '--emptyOutDir', '--mode', 'test',
], { cwd: ui, env: { ...process.env, TMPDIR: tmp, HOH_AUTH_VITE_CACHE: join(tmp, 'vite-cache') }, stdio: 'inherit' });
let browser;
try {
  const exitCode = await new Promise((resolveExit, reject) => {
    vite.once('error', reject);
    vite.once('exit', (code) => code === 0 ? resolveExit(code) : reject(new Error(`Vite exited ${code}`)));
  });
  assert.equal(exitCode, 0);
  const html = await readFile(join(dist, 'tests/codex-setup-auth.fixture.html'), 'utf8');
  const scriptPath = html.match(/src="([^"]+\.js)"/)?.[1];
  assert.ok(scriptPath, 'Vite emitted the fixture module');
  const js = await readFile(resolve(dist, 'tests', scriptPath), 'utf8');

  browser = await chromium.launch({
    executablePath: process.env.HOH_CHROMIUM ?? '/usr/bin/google-chrome',
    headless: true,
    env: { ...process.env, TMPDIR: tmp, HOME: tmp, XDG_CONFIG_HOME: join(tmp, 'config'), XDG_CACHE_HOME: join(tmp, 'cache') },
    args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking', '--disable-component-update', '--no-first-run'],
  });
  const page = await browser.newPage({ viewport: { width: 900, height: 700 }, reducedMotion: 'reduce' });
  const externalRequests = [];
  await page.context().route('http://127.0.0.1:4173/**', (route) => {
    const url = route.request().url();
    if (url === 'http://127.0.0.1:4173/authorize?flow=fixture-1') {
      return route.fulfill({ status: 200, contentType: 'text/html; charset=utf-8', body: '<!doctype html><title>Local authorization fixture</title><p>Фиктивный callback</p>' });
    }
    externalRequests.push(url);
    return route.abort();
  });
  await page.route('http://atelier.test/**', (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/tests/codex-setup-auth.fixture.html') return route.fulfill({ status: 200, contentType: 'text/html', body: html });
    if (path.endsWith('.js')) return route.fulfill({ status: 200, contentType: 'text/javascript', body: js });
    return route.fulfill({ status: 404, body: '' });
  });
  await page.goto('http://atelier.test/tests/codex-setup-auth.fixture.html');
  await page.getByRole('heading', { name: 'Настройки · Провайдеры' }).waitFor();
  await page.getByText('Codex · Управляется Atelier', { exact: true }).waitFor();
  const pageText = await page.locator('body').innerText();
  assert.doesNotMatch(pageText, /T3 Code|Selected by T3 Code|restart HoH/i);
  await page.getByText('Sign in to Kimi Code', { exact: true }).waitFor();
  await page.getByText('kimi login', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Retry check' }).waitFor();
  await page.getByText(/last known choices are shown as stale/i).waitFor();
  await page.getByText(/retry the provider check or choose Kimi Code default/i).waitFor();
  await page.getByText(/Claude Code's skill list could not be loaded/i).waitFor();
  await page.getByText('Команда /review остаётся доступной.', { exact: true }).waitFor();
  await page.getByText(/Full access.*Kimi Code/).waitFor();
  await page.getByText(/Full access.*Pi Agent/).waitFor();
  await page.getByRole('button', { name: 'Начать вход' }).click();
  const open = page.getByRole('button', { name: 'Открыть страницу входа' });
  await open.waitFor();
  const popupPromise = page.waitForEvent('popup');
  await open.click();
  const popup = await popupPromise;
  await popup.waitForURL('http://127.0.0.1:4173/authorize?flow=fixture-1');
  await popup.getByText('Фиктивный callback').waitFor();
  await open.click();
  assert.deepEqual(await page.evaluate(() => window.__authFixture.opened), [
    'http://127.0.0.1:4173/authorize?flow=fixture-1',
  ]);
  assert.equal(page.context().pages().length, 2);
  await page.getByText('Вход уже ожидается в браузере.', { exact: true }).waitFor();

  await page.getByRole('button', { name: 'Срок действия истёк' }).click();
  await page.getByText('Срок входа истёк. Повторите вход.', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Начать вход' }).waitFor();
  await page.getByRole('button', { name: 'Отменить вход' }).click();
  await page.getByText('Вход отменён. Повторите вход.', { exact: true }).waitFor();
  await page.getByRole('combobox', { name: 'Модель' }).selectOption('gpt-next');
  await page.getByRole('button', { name: 'Повторить проверку' }).click();
  assert.equal(await page.getByRole('combobox', { name: 'Модель' }).inputValue(), 'gpt-next');
  assert.equal(await page.evaluate(() => window.__authFixture.discoveryRetries), 1);
  assert.equal(await page.evaluate(() => window.__authFixture.selectedModel), 'gpt-next');
  assert.deepEqual(externalRequests, []);
  await popup.close();
  console.log('passed: Settings auth fixture opens one synthetic callback tab, expired/cancelled flows expose retry, and discovery retry preserves selected model');
} finally {
  if (browser) await browser.close();
  if (vite.exitCode === null) vite.kill('SIGTERM');
  await rm(tmp, { recursive: true, force: true });
}
