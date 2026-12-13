'use strict';

const { BrowserWindow, session } = require('electron');
const { randomUUID } = require('node:crypto');
const path = require('node:path');
const { permissions } = require('../hoh-desktop/capabilities/lan-client.json');
const clientCommands = new Set(permissions.filter(x => x.startsWith('allow-'))
  .map(x => x.slice(6).replaceAll('-', '_')));

// LAN addresses and pairing credentials go to the existing Rust transport.
// Chromium only loads bundled assets, in a fresh non-persistent partition.
function clientWindow(origin, asset, address) {
  const isolated = session.fromPartition('lan-client-' + randomUUID(), { cache: false });
  if (isolated.isPersistent()) throw new Error('LAN window isolation is unavailable.');
  const deny = event => event.preventDefault();
  isolated.setPermissionCheckHandler(() => false);
  isolated.setPermissionRequestHandler((_contents, _permission, done) => done(false));
  isolated.setDevicePermissionHandler(() => false);
  isolated.on('will-download', deny);
  isolated.webRequest.onBeforeRequest((request, done) => {
    const local = request.url.startsWith(origin + '/');
    const embedded = /^(data|blob):/.test(request.url) && request.resourceType !== 'mainFrame';
    done({ cancel: !local && !embedded });
  });
  isolated.protocol.handle('atelier', asset);
  const remote = new BrowserWindow({
    title: 'Atelier — ' + address, width: 1200, height: 800, minWidth: 400, minHeight: 360,
    backgroundColor: '#171719', show: false,
    icon: path.join(__dirname, '../hoh-desktop/icons/icon.png'),
    webPreferences: {
      session: isolated, preload: path.join(__dirname, 'preload.cjs'),
      nodeIntegration: false, contextIsolation: true, sandbox: true,
      webSecurity: true, webviewTag: false, devTools: false, spellcheck: false,
    },
  });
  remote.setMenu(null);
  remote.on('page-title-updated', deny);
  const contents = remote.webContents;
  contents.setWindowOpenHandler(() => ({ action: 'deny' }));
  contents.setWebRTCIPHandlingPolicy('disable_non_proxied_udp');
  contents.on('will-navigate', event => { if (!event.url.startsWith(origin + '/')) deny(event); });
  contents.on('will-redirect', deny);
  contents.on('will-attach-webview', deny);
  contents.once('render-process-gone', () => { if (!remote.isDestroyed()) remote.destroy(); });
  remote.once('closed', () => {
    isolated.protocol.unhandle('atelier');
    isolated.removeListener('will-download', deny);
  });
  return remote;
}

function createLan({ win, server, asset, origin }) {
  let client;
  let closingKey;
  let disposed = false;
  let transition = Promise.resolve();

  // Keep the paired profile and its window in lockstep across close, forget,
  // pair and reconnect. Closing a window still permits a later reconnect.
  function serialize(operation) {
    const result = transition.then(operation);
    transition = result.catch(() => {});
    return result;
  }

  function destroy() {
    const previous = client;
    client = undefined;
    if (previous && !previous.remote.isDestroyed()) previous.remote.destroy();
  }

  function dispose() {
    disposed = true;
    destroy();
  }
  win.once('closed', dispose);

  async function settings(action) {
    if (disposed) throw new Error('Atelier is closing.');
    const { settings, windowKey, address } = await server.invoke('lan_settings', { action });
    if (action.type === 'forget') destroy();
    if (action.type !== 'connect' && action.type !== 'pair') return settings;
    if (!windowKey || !address || disposed) throw new Error('LAN connection unavailable.');
    // The window may have closed while its focus request was in flight.
    // Its queued disconnect owns that key; never give it to a new renderer.
    if (windowKey === closingKey) {
      throw new Error('The connected Atelier window closed.');
    }
    if (client?.windowKey === windowKey && !client.remote.isDestroyed()) {
      if (client.remote.isMinimized()) client.remote.restore();
      client.remote.focus();
      return settings;
    }
    destroy();
    try {
      const remote = clientWindow(origin, asset, address);
      const current = { remote, address, windowKey };
      client = current;
      remote.once('closed', () => {
        if (client !== current) return;
        client = undefined;
        closingKey = windowKey;
        void serialize(async () => {
          try { await server.invoke('lan_client_disconnect', { windowKey }); }
          finally { if (closingKey === windowKey) closingKey = undefined; }
        });
      });
      await remote.loadURL(origin + '/');
      if (client === current) remote.show();
      return settings;
    } catch (error) {
      destroy();
      await server.invoke('lan_client_disconnect', { windowKey }).catch(() => {});
      throw error;
    }
  }

  function mainCommand(name, args) {
    switch (name) {
      case 'lan_client_address': return null;
      case 'lan_settings': return serialize(() => settings(args.action));
      case 'lan_host_watch': return server.invoke(name, { events: args.events });
      case 'lan_host_pipe': return server.invoke(name, { connection: args.connection, action: args.action });
      default: throw new Error('Unavailable to this window.');
    }
  }

  function isClient(event) {
    if (disposed || !client || client.remote.isDestroyed()) return false;
    const contents = client.remote.webContents;
    return event.sender === contents && event.senderFrame === contents.mainFrame &&
      event.senderFrame.url.startsWith(origin + '/');
  }

  function clientCommand(event, name, args) {
    if (!isClient(event) || !clientCommands.has(name)) throw new Error('Unavailable to this window.');
    const { address, windowKey } = client;
    switch (name) {
      case 'lan_client_address': return address;
      case 'lan_client_watch': return server.invoke(name, { windowKey, events: args.events });
      case 'lan_client_pipe': return server.invoke(name, { windowKey, connection: args.connection, action: args.action });
      case 'lan_client_disconnect': return serialize(async () => {
        await server.invoke(name, { windowKey });
        if (client?.windowKey === windowKey) destroy();
      });
      default: throw new Error('Unavailable to this window.');
    }
  }

  function notify({ lanClient, channel, payload }) {
    if (client && client.windowKey === lanClient && !client.remote.isDestroyed()) {
      client.remote.webContents.send('atelier:event', { channel, payload });
    }
  }
  return { isClient, clientCommand, mainCommand, notify, dispose };
}

module.exports = { createLan };
