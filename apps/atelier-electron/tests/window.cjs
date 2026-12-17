'use strict';
// This is a separate Electron entrypoint used only with a disposable profile.
const { app, webContents } = require('electron');
const { strict: assert } = require('node:assert');
const { setTimeout: delay } = require('node:timers/promises');
const { join } = require('node:path');
const fs = require('node:fs');
const home = process.env.HOME;
assert.equal(process.env.XDG_DATA_HOME, join(home, 'data'));
assert.equal(fs.readFileSync(join(home, '.atelier-window-test'), 'utf8'), 'isolated');
const fixture = join(home, 'data/local.hoh.desktop/external_plugins/hello-workspace');
fs.mkdirSync(fixture, { recursive: true });
for (const name of ['ui.js', 'hoh-package.json']) {
  fs.copyFileSync(join(__dirname, '../../../docs/examples/hello-workspace', name), join(fixture, name));
}
const data = join(home, 'data/local.hoh.desktop');
const storage = join(data, 'localstorage');
const sample = 'Черновик 🧵 </script> "`';
if (process.env.TEST_RESTART === 'no') {
  fs.mkdirSync(storage, { recursive: true });
  const db = new (require('node:sqlite').DatabaseSync)(join(storage, 'tauri_localhost_0.localstorage'));
  db.exec('CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value BLOB)');
  const put = db.prepare('INSERT INTO ItemTable VALUES (?, ?)');
  put.run('draft-test', Buffer.from(sample, 'utf16le'));
  put.run('removed-test', 'initial');
  db.close();
  fs.writeFileSync(join(data, 'zoom-level'), '2');
}
async function waitFor(get) {
  for (let i = 0; i < 200; i++) {
    const value = await get();
    if (value) return value;
    await delay(50);
  }
  throw Error('Timed out waiting for the window');
}
async function verify(win) {
  const page = script => win.webContents.executeJavaScript(script);
  const invoke = (name, args = {}) => page('window.__TAURI_INTERNALS__.invoke(' + JSON.stringify(name) + ',' + JSON.stringify(args) + ')');
  await waitFor(async () => (await invoke('engine_request', { method:'app/engine-status', params:{} })).state === 'ready');
  await waitFor(() => page('document.body.innerText.includes("Start without an agent")'));
  assert.equal(await page('typeof require'), 'undefined');
  assert.equal(await page('typeof process'), 'undefined');
  assert.equal(await page('typeof window.atelierHost.token'), 'undefined');
  for (const name of ['preview_document', 'plugin_workspace_request', 'lan_client_pipe', 'not_a_command']) {
    await assert.rejects(invoke(name));
  }
  assert.equal(await invoke('read_pasted_image'), null);
  const restarted = process.env.TEST_RESTART === 'yes';
  assert.equal(await page('localStorage.getItem("draft-test")'), restarted ? 'edited' : sample);
  assert.equal(await page('localStorage.getItem("removed-test")'), restarted ? null : 'initial');
  await page('localStorage.setItem("draft-test", "edited");localStorage.removeItem("removed-test")');
  assert.ok(Math.abs(win.webContents.getZoomFactor() - 1.44) < 0.001);
  const previous = await page('localStorage.getItem("test-restart")');
  assert.equal(previous, process.env.TEST_RESTART === 'yes' ? 'saved' : null);
  await page('localStorage.setItem("test-restart", "saved")');
  const catalog = await invoke('list_external_ui_plugins');
  const item = catalog.packages.find(pkg => pkg.id === 'hello-workspace');
  assert.ok(item, JSON.stringify(catalog));
  await invoke('open_external_ui_plugin', { package: item });
  const plugin = await waitFor(() => webContents.getAllWebContents().find(w => w.getURL().startsWith('atelier-plugin:')));
  assert.equal(plugin.session.isPersistent(), false);
  assert.notEqual(plugin.session, win.webContents.session);
  const inside = script => plugin.executeJavaScript(script);
  await waitFor(() => inside('document.body?.innerText.includes("Hello Workspace")'));
  assert.equal(await inside('typeof window.atelierHost'), 'undefined');
  assert.equal(await inside('typeof require'), 'undefined');
  assert.equal(await inside('document.querySelector("button").click();document.querySelector("button").textContent'), 'Clicks: 1');
  console.log('PASS isolated plugin, renderer, engine, persistence', process.env.TEST_RESTART);
}
app.once('browser-window-created', (_event, win) => {
  win.webContents.once('did-finish-load', () => {
    verify(win).then(() => win.close(), error => {
      console.error('FAIL', error);
      app.quit();
    });
  });
});
require('../main.cjs');
