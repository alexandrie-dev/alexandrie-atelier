'use strict';
const fs = require('node:fs');
const path = require('node:path');

// WebKit stores localStorage strings as UTF-16LE blobs. Open its live database
// read-only (including committed WAL pages), never copy it into Chromium.
function readWebKitStorage(file) {
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    return db.prepare('SELECT key, value FROM ItemTable').all().map(({ key, value }) => {
      if (typeof value === 'string') return [key, value];
      if (!(value instanceof Uint8Array) || value.byteLength % 2) throw Error('Invalid WebKit string');
      return [key, Buffer.from(value).toString('utf16le')];
    });
  } finally { db.close(); }
}

async function importWebKitStorage(session, origin, dataDir) {
  const file = path.join(dataDir, 'localstorage/tauri_localhost_0.localstorage');
  if (!fs.existsSync(file)) return;
  // No UI script, preload bridge, plugin or LAN client runs in this document.
  // The desktop lock is held and the normal protocol handler is not installed yet.
  const { WebContentsView } = require('electron');
  const view = new WebContentsView({ webPreferences: { session, sandbox: true, nodeIntegration: false } });
  const page = view.webContents;
  session.protocol.handle('atelier', () => new Response('<!doctype html>', {
    headers: { 'Content-Type': 'text/html', 'Content-Security-Policy': "default-src 'none'" },
  }));
  try {
    await page.loadURL(origin + '/');
    if (await page.executeJavaScript("localStorage.getItem('hoh.webkit-import.v1') === 'done'")) return;
    const entries = readWebKitStorage(file);
    await page.executeJavaScript(`(() => {
      for (const [key, value] of ${JSON.stringify(entries)}) {
        if (localStorage.getItem(key) === null) localStorage.setItem(key, value);
      }
      localStorage.setItem('hoh.webkit-import.v1', 'done');
    })()`);
    session.flushStorageData();
  } catch {
    throw Error('Could not import Atelier settings and drafts. The original WebKit profile has been preserved.');
  } finally {
    page.close();
    session.protocol.unhandle('atelier');
  }
}

function readZoom(dataDir) {
  try {
    const level = Number(fs.readFileSync(path.join(dataDir, 'zoom-level'), 'utf8'));
    if (Number.isFinite(level)) return Math.max(0.25, Math.min(5, 1.2 ** level));
  } catch { /* No saved zoom. */ }
  return 1;
}

module.exports = { importWebKitStorage, readWebKitStorage, readZoom };
