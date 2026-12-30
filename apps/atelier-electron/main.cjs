'use strict';
const { app, BrowserWindow, clipboard, dialog, ipcMain, protocol, session, Menu, shell } = require('electron');
const { readFile, stat, realpath, open, rename, rm } = require('node:fs/promises');
const { randomUUID } = require('node:crypto');
const path = require('node:path');
const previewCsp = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
if (process.argv[1] === '--atelier-visual-probe') {
  require('./visual-capture.cjs')(previewCsp);
  return;
}
const { importWebKitStorage, readZoom } = require('./profile.cjs');
const { writeFileSync } = require('node:fs');
const { createLan } = require('./lan.cjs');
const { startServer } = require('./transport.cjs');
const { createPluginViews } = require('./plugin-views.cjs');

const build = process.env.HOH_BUILD_DIR;
const root = path.resolve(__dirname, '../..');
const dist = path.join(build, 'ui/dist');
const dataDir = path.join(process.env.XDG_DATA_HOME, 'local.hoh.desktop');
const origin = 'atelier://localhost';
const mainCsp = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' blob:; object-src 'none'; frame-src hoh-preview:; base-uri 'none'; form-action 'none'";
const permissions = require('../hoh-desktop/capabilities/main.json').permissions;
const commands = new Set(permissions.filter(x => x.startsWith('allow-')).map(x => x.slice(6).replaceAll('-', '_')));
commands.add('pending_engine_questions');
const focused = new Set(['copy_file_path', 'read_pasted_image', 'confirm_external_image', 'read_remote_image', 'project_action_run']);
const pluginCommands = new Set(['open_external_ui_plugin', 'layout_external_ui_workspace', 'update_external_ui_panel', 'reply_external_ui_secretary']);
const types = { '.js': 'text/javascript', '.css': 'text/css', '.woff': 'font/woff', '.woff2': 'font/woff2',
  '.ttf': 'font/ttf', '.png': 'image/png', '.svg': 'image/svg+xml', '.webp': 'image/webp',
  '.json': 'application/json', '.wasm': 'application/wasm', '.html': 'text/html; charset=utf-8' };
const trusted = url => url.startsWith(origin + '/');
const send = data => { if (win && !win.isDestroyed()) win.webContents.send('atelier:event', data); };
let win, server, views, lan, closing = false, pasteAt = -Infinity;
let panelOnly = process.argv.includes('--atelier-skydive');
function showAtelier() {
  panelOnly = false;
  if (!win || win.isDestroyed()) return;
  if (win.isMinimized()) win.restore();
  win.show();
  win.focus();
}
if (!build || !path.isAbsolute(build)) throw new Error('Use scripts/run-electron.sh');
app.setName('Atelier');
app.setPath('userData', path.join(process.env.XDG_CONFIG_HOME, 'atelier-electron'));
protocol.registerSchemesAsPrivileged(['atelier', 'hoh-preview', 'atelier-plugin'].map(scheme => ({
  scheme, privileges: { standard: true, secure: true, supportFetchAPI: scheme === 'atelier' },
})));
app.enableSandbox();
if (!app.requestSingleInstanceLock()) app.exit(0);
app.on('second-instance', (_event, argv) => {
  if (argv.includes('--atelier-skydive')) panel.toggle();
  else showAtelier();
});

async function asset(request) {
  if (!trusted(request.url) || request.method !== 'GET') return new Response(null, { status: 403 });
  const url = new URL(request.url);
  const name = url.pathname.slice(1);
  const page = request.destination === 'document' || request.mode === 'navigate' || !name || name === 'index.html';
  const headers = { 'Content-Security-Policy': mainCsp, 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'no-store' };
  try {
    let file;
    if (page) file = path.join(dist, 'index.html');
    else if (name === 'atelier-adapter.js') file = path.join(__dirname, 'adapter.js');
    else {
      if (!/^(?:t3-assets\/[\w./-]+|hoh-defaults\.js|boot-theme\.js)$/.test(name)) throw new Error();
      file = await realpath(path.join(dist, name));
      if (!file.startsWith(dist + path.sep)) throw new Error();
    }
    const bytes = await readFile(file);
    const body = page ? bytes.toString().replace('<head>', '<head><script src="/atelier-adapter.js"></script>') : bytes;
    headers['Content-Type'] = types[path.extname(file)] ?? 'application/octet-stream';
    return new Response(body, { headers });
  } catch { return new Response(null, { status: 404 }); }
}

async function preview(request) {
  const headers = { 'Content-Security-Policy': previewCsp, 'Content-Type': 'text/html; charset=utf-8',
    'Permissions-Policy': 'clipboard-read=(), clipboard-write=(), camera=(), microphone=(), geolocation=()', 'Cache-Control': 'no-store' };
  try {
    // T3 puts the current theme and shortcuts in the frame fragment. Electron
    // includes it in Request.url, but the document key is always the bare URL.
    const url = request.url.split('#', 1)[0];
    if (!/^hoh-preview:\/\/localhost\/[a-f0-9]{48}$/.test(url)) throw new Error();
    return new Response(await server.invoke('preview_document', { url }), { headers });
  } catch {
    return new Response('<!doctype html><meta charset="utf-8"><p>Preview unavailable. Reload the preview.</p><script>window.parent.postMessage("hoh-preview-unavailable","*")</script>', { status: 404, headers });
  }
}

async function folder(defaultPath) {
  const answer = await dialog.showOpenDialog(win, { properties: ['openDirectory'], defaultPath: defaultPath || undefined });
  return answer.canceled ? null : answer.filePaths[0];
}

async function nativeDialog(kind, data) {
  if (kind === 'closePlugin') return views.closePlugin(data);
  if (!win?.isFocused() || closing) return null;
  if (kind === 'folder') return folder();
  if (kind !== 'approval' && kind !== 'confirm') return null;
  const detail = kind === 'approval' ? [data.humanText, data.reason, data.details].filter(Boolean).join('\n\n') : data;
  const answer = await dialog.showMessageBox(win, {
    title: 'Atelier', type: 'question', message: 'Подтвердить действие?', detail,
    buttons: ['Отмена', 'Разрешить один раз'], defaultId: 0, cancelId: 0, noLink: true,
  });
  return answer.response === 1;
}

async function saveExport({ filename, contents, purpose }) {
  if (typeof filename !== 'string' || Buffer.byteLength(filename) > 350 || !filename.endsWith('.json') ||
      /[\x00-\x1f\x7f/\\]/.test(filename) || typeof contents !== 'string' ||
      (purpose != null && purpose !== 'windowData') || Buffer.byteLength(contents) > (purpose ? 8 : 128) * 1024 ** 2) {
    throw new Error('Invalid export');
  }
  const { canceled, filePath } = await dialog.showSaveDialog(win, { defaultPath: filename, filters: [{ name: 'JSON', extensions: ['json'] }] });
  if (canceled) return false;
  const tmp = path.join(path.dirname(filePath), '.' + randomUUID());
  const file = await open(tmp, 'wx', 0o600);
  try {
    try { await file.writeFile(contents); await file.sync(); } finally { await file.close(); }
    await rename(tmp, filePath);
  } finally { await rm(tmp, { force: true }); }
  return true;
}

const hands = require('./hands.cjs')(process.env.XDG_RUNTIME_DIR);

const panel = require('./voice-panel.cjs')({ send, hands, win: () => win, root });
if (panelOnly) panel.toggle();

function fromMain(event) {
  return !closing && win && !win.isDestroyed() && event.sender === win.webContents &&
    event.senderFrame === win.webContents.mainFrame && trusted(event.senderFrame.url);
}

async function command(event, name, args) {
  if (name === 'voice_panel' && fromMain(event)) return panel.request(args);
  if (name === 'voice_show' && fromMain(event)) {
    showAtelier();
    return true;
  }
  if (name === 'voice_hands' && fromMain(event)) return hands.request(args);
  if (!closing && lan?.isClient(event)) return lan.clientCommand(event, name, args);
  if (!fromMain(event) || !commands.has(name) || (focused.has(name) && !win.isFocused())) throw new Error('Unavailable to this window');
  if (name.startsWith('lan_')) return lan.mainCommand(name, args);
  switch (name) {
    case 'environment_platform': return { os: process.platform, arch: process.arch };
    case 'check_for_update': case 'auto_update': return { kind: 'unsupportedInstall' };
    case 'open_update_releases':
      return shell.openExternal('https://github.com/alexandrie-dev/alexandrie-atelier/releases');
    case 'desktop_ui_ready': return;
    case 'pick_folder': return folder(args.initialPath);
    case 'save_chat_export': return saveExport(args);
    case 'copy_file_path':
      if (!args.path || typeof args.path !== 'string' || args.path.includes('\0')) throw new Error('Invalid file path');
      return clipboard.writeText(args.path);
    case 'read_pasted_image': {
      if (performance.now() - pasteAt >= 1000) return null;
      pasteAt = -Infinity;
      const image = clipboard.readImage();
      if (image.isEmpty()) return null;
      const bytes = image.toPNG();
      if (bytes.length > 10 * 1024 ** 2) throw new Error('Clipboard images can be up to 10 MiB.');
      return { name: 'clipboard.png', mimeType: 'image/png', dataBase64: bytes.toString('base64') };
    }
  }
  const value = await server.invoke(name, args);
  if (pluginCommands.has(name)) return views.handle(name, args, value);
  return value;
}

async function launch() {
  Menu.setApplicationMenu(null);
  const ses = session.defaultSession;
  const isMain = (contents, url) => win && !win.isDestroyed() && contents === win.webContents &&
    trusted(contents.getURL()) && (url === origin || trusted(url ?? ''));
  ses.setPermissionRequestHandler((contents, permission, done, details) => {
    const allowed = permission === 'clipboard-sanitized-write' || (permission === 'media' &&
      details.mediaTypes?.length === 1 && details.mediaTypes[0] === 'audio');
    done(Boolean(allowed && details.isMainFrame && isMain(contents, details.requestingUrl)));
  });
  ses.setPermissionCheckHandler((contents, permission, url, details) => Boolean(
    isMain(contents, url) && (permission === 'clipboard-sanitized-write' ||
      (permission === 'media' && details.mediaType === 'audio'))));
  ses.on('will-download', event => event.preventDefault());
  ses.protocol.handle('hoh-preview', preview);
  win = new BrowserWindow({
    title: 'Atelier', width: 1200, height: 800, minWidth: 400, minHeight: 360,
    backgroundColor: '#171719', show: false, icon: path.join(root, 'apps/hoh-desktop/icons/icon.png'),
    webPreferences: { zoomFactor: readZoom(dataDir), preload: path.join(__dirname, 'preload.cjs'), nodeIntegration: false,
      contextIsolation: true, sandbox: true, webSecurity: true, webviewTag: false },
  });
  win.webContents.on('render-process-gone', () => { panel.reset(); hands.clear(); });
  win.webContents.on('did-start-navigation', (_event, _url, sameDocument, mainFrame) => {
    if (mainFrame && !sameDocument) { panel.reset(); hands.clear(); }
  });
  win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
  win.webContents.on('will-navigate', e => { if (!trusted(e.url)) e.preventDefault(); });
  win.webContents.on('will-attach-webview', event => event.preventDefault());
  win.webContents.on('before-input-event', (event, input) => {
    if (input.type === 'keyDown' && input.control && !input.shift && !input.alt && !input.meta &&
        (input.key.toLowerCase() === 'v' || input.code === 'KeyV')) pasteAt = performance.now();
    if (input.type !== 'keyDown' || !input.control || !['+', '=', '-', '0'].includes(input.key)) return;
    event.preventDefault();
    const level = win.webContents.getZoomLevel();
    win.webContents.setZoomLevel(input.key === '0' ? 0 : level + (input.key === '-' ? -0.5 : 0.5));
    try { writeFileSync(path.join(dataDir, 'zoom-level'), win.webContents.getZoomLevel() + '\n'); }
    catch { /* Keep the in-session zoom if the profile is read-only. */ }
  });
  win.once('close', () => { views?.dispose(); lan?.dispose(); });
  // A cold shortcut launch must keep the user's task window in front.
  win.once('ready-to-show', () => { if (!panelOnly) win.show(); });
  server = startServer(process.env.HOH_SERVER_PATH || path.join(build, 'desktop/debug/atelier-server'), {
    notify: data => { if (data.lanClient) lan?.notify(data); else send(data); }, dialog: nativeDialog, disconnected: error => {
      if (closing) return;
      lan?.dispose();
      send({ event: 'engine-status', payload: { state: 'unavailable', message: error.message } });
      dialog.showErrorBox('Atelier', error.message);
    },
  }, { ...process.env, HOH_VISUAL_NODE: process.execPath,
    HOH_VISUAL_WORKER: path.join(dist, 't3-assets/atelier-visuals.cjs') });
  await server.connected;
  await importWebKitStorage(ses, origin, dataDir);
  ses.protocol.handle('atelier', asset);
  lan = createLan({ win, server, asset, origin });
  views = createPluginViews(win, (channel, payload) => send({ channel, payload }), server.invoke);
  ipcMain.handle('atelier:request', async (event, name, args) => {
    try { return { value: await command(event, name, args) }; }
    catch (error) { return { error: error instanceof Error ? error.message : error }; }
  });
  ipcMain.on('atelier:drop', async (event, { paths, x, y }) => {
    if (!fromMain(event)) return;
    const folders = await Promise.all(paths.map(file => stat(file).then(s => s.isDirectory() ? file : null, () => null)));
    if (folders.some(Boolean)) send({ event: 'atelier-project-folder-drop', payload: { paths: folders.filter(Boolean), x, y } });
  });
  await win.loadURL(origin + '/');
}

app.on('window-all-closed', () => app.quit());
app.on('before-quit', event => {
  if (closing || !server) return;
  event.preventDefault();
  panel.reset();
  hands.clear();
  closing = true;
  lan?.dispose();
  views?.dispose();
  server.stop().finally(() => app.exit(0));
});
app.whenReady().then(launch).catch(error => {
  console.error(error.message);
  if (!closing) dialog.showErrorBox('Atelier', error.message);
  app.quit();
});
