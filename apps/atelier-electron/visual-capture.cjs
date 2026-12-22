'use strict';
// A separate, short-lived, sandboxed browser process. No window preload,
// engine, persistent browser partition, local file access or incoming sockets.
const { app, BrowserWindow, protocol, session, nativeTheme } = require('electron');

async function capture(csp) {
  app.enableSandbox();
  app.disableHardwareAcceleration();
  protocol.registerSchemesAsPrivileged([{ scheme: 'hoh-preview', privileges: { standard: true, secure: true } }]);
  await app.whenReady();
  const chunks = [];
  for await (const chunk of process.stdin) chunks.push(chunk);
  const { html, fragment, appearance, width, widths } = JSON.parse(Buffer.concat(chunks).toString());
  nativeTheme.themeSource = appearance;
  const ses = session.fromPartition('visual');
  const url = 'hoh-preview://localhost/chart';
  ses.setPermissionRequestHandler((_contents, _permission, done) => done(false));
  ses.setPermissionCheckHandler(() => false);
  ses.on('will-download', event => event.preventDefault());
  ses.webRequest.onBeforeRequest((request, done) => {
    done({ cancel: request.url.split('#')[0] !== url && !/^(data|blob):/.test(request.url) });
  });
  ses.protocol.handle('hoh-preview', () => new Response(html, { headers: {
    'Content-Type': 'text/html; charset=utf-8', 'Content-Security-Policy': csp, 'Cache-Control': 'no-store',
  } }));
  const window = new BrowserWindow({
    show: false, width: width ?? widths[0], height: 800, useContentSize: true,
    webPreferences: { session: ses, sandbox: true, contextIsolation: true, nodeIntegration: false,
      webSecurity: true, backgroundThrottling: false, disableDialogs: true, offscreen: true },
  });
  const contents = window.webContents;
  contents.setWindowOpenHandler(() => ({ action: 'deny' }));
  contents.on('will-frame-navigate', event => event.preventDefault());
  const consoleMessages = [];
  let omitted = 0;
  contents.on('console-message', (details) => {
    if (consoleMessages.length >= 20) { omitted++; return; }
    const text = details.message.slice(0, 500).replace(/[\uD800-\uDBFF]$/, '');
    consoleMessages.push({ level: details.level, text });
  });
  await contents.loadURL(url + fragment);
  const measure = async width => {
    window.setContentSize(width, 800);
    return contents.executeJavaScriptInIsolatedWorld(1, [{ code: `
      document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => {
        const root = document.documentElement;
        resolve(Math.ceil(root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height));
      }))))` }]);
  };
  if (widths) {
    const heights = [];
    for (const w of widths) heights.push([w, await measure(w)]);
    return heights;
  }
  const contentHeight = await measure(width);
  const capturedHeight = Math.min(4000, Math.max(1, contentHeight));
  // capturePage clips to the window. Keep the viewport used for layout while
  // capturing the whole document, including content below the fold.
  contents.debugger.attach();
  const { data: png } = await contents.debugger.sendCommand('Page.captureScreenshot', {
    format: 'png', captureBeyondViewport: true,
    clip: { x: 0, y: 0, width, height: capturedHeight, scale: 1 },
  });
  if (omitted) consoleMessages.push({ level: 'warning', text: omitted + ' more console messages were omitted.' });
  return { width, contentHeight, capturedHeight, consoleMessages, png };
}

module.exports = csp => {
  capture(csp).then(result => process.stdout.write(JSON.stringify(result), () => app.exit(0)))
    .catch(() => app.exit(1));
};
