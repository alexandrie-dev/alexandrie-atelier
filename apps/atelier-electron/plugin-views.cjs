'use strict';

const { BrowserWindow, WebContentsView, session } = require('electron');
const { randomUUID } = require('node:crypto');
const { join } = require('node:path');
const { isDeepStrictEqual } = require('node:util');

const SCHEME = 'atelier-plugin';
const CHAT_REPLY = 'hoh-secretary-chat-reply';
const TRACKER_REPLY = 'hoh-workspace-tracker-reply';
const MODEL_REPLY = 'hoh-secretary-result';

// Match the installed SDK and the native Linux bridge.
const GESTURE_MS = 750;
const CHAT_REPLY_MS = 15000;
const MAX_TRACKER_WIRE = 2 * 8 * 1024 * 1024 + 4096;
const MAX_SECRETARY_WIRE = 128 * 1024;

function handlersFor(document) {
  if (document.placement === 'panel') return ['hohOpenChat'];
  if (document.placement !== 'workspace') return [];
  const handlers = ['hohMountFailure'];
  if (document.secretary === 'chat') handlers.push('hohSecretaryChat');
  if (document.secretary === 'model') handlers.push('hohSecretaryPropose');
  if (document.tracker) handlers.push('hohWorkspaceTracker');
  return handlers;
}

// Each view gets one document, one in-memory session and an independent
// origin. The protocol is never installed in the application's session.
function isolatedView(parent, document) {
  const { placement, html, csp } = document;
  if (!html || !csp) throw new Error('The isolated document is unavailable.');
  const nonce = randomUUID();
  const url = SCHEME + '://' + nonce + '.localhost/page';
  const isolated = session.fromPartition(SCHEME + '-' + nonce, { cache: false });
  if (isolated.isPersistent()) throw new Error('Plugin isolation is unavailable.');
  const deny = event => event.preventDefault();
  isolated.setPermissionCheckHandler(() => false);
  isolated.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
  isolated.setDevicePermissionHandler(() => false);
  isolated.on('will-download', deny);
  isolated.webRequest.onBeforeRequest((request, done) => {
    const local = request.resourceType === 'mainFrame' && request.url === url;
    const embedded = ['image', 'media', 'font'].includes(request.resourceType)
      && /^(data|blob):/.test(request.url);
    done({ cancel: !local && !embedded });
  });
  let served = false;
  isolated.protocol.handle(SCHEME, request => {
    if (served || request.url !== url || request.method !== 'GET') {
      return new Response(null, { status: 403 });
    }
    served = true;
    return new Response(html, { headers: {
      'Content-Type': 'text/html; charset=utf-8',
      'Content-Security-Policy': csp,
      'Permissions-Policy': 'clipboard-read=(), clipboard-write=(), camera=(), microphone=(), geolocation=(), fullscreen=(), display-capture=()',
      'Referrer-Policy': 'no-referrer',
      'X-Content-Type-Options': 'nosniff',
      'X-DNS-Prefetch-Control': 'off',
    } });
  });

  const handlers = handlersFor(document);
  const webPreferences = {
    session: isolated,
    preload: join(__dirname, 'plugin-preload.cjs'),
    additionalArguments: ['--atelier-handlers=' + handlers.join(',')],
    sandbox: true,
    contextIsolation: true,
    webSecurity: true,
    nodeIntegration: false,
    webviewTag: false,
    devTools: false,
    disableDialogs: true,
    spellcheck: false,
  };
  const page = placement === 'page';
  const surface = page ? new BrowserWindow({
    parent, webPreferences, width: 900, height: 650, show: false,
    title: 'Atelier — Plugin ' + document.name + ' (' + document.id + ')',
  }) : new WebContentsView({ webPreferences });
  if (page) surface.setMenu(null);
  else {
    surface.setVisible(false);
    parent.contentView.addChildView(surface);
  }
  const contents = surface.webContents;
  contents.setWindowOpenHandler(() => ({ action: 'deny' }));
  contents.setWebRTCIPHandlingPolicy('disable_non_proxied_udp');
  for (const event of ['will-navigate', 'will-frame-navigate', 'will-redirect',
    'will-attach-webview', 'page-title-updated', 'context-menu']) {
    contents.on(event, deny);
  }
  return {
    surface, contents, url, handlers, page,
    release() {
      if (!page && !parent.isDestroyed()) parent.contentView.removeChildView(surface);
      if (page && !surface.isDestroyed()) surface.destroy();
      if (!page && !contents.isDestroyed()) contents.close({ waitForBeforeUnload: false });
      isolated.protocol.unhandle(SCHEME);
      isolated.removeListener('will-download', deny);
    },
  };
}

function clipReport(page, region) {
  if (!page || !region) return null;
  const x = Math.max(0, region.x);
  const y = Math.max(0, region.y);
  const width = Math.min(page.width, region.x + region.width) - x;
  const height = Math.min(page.height, region.y + region.height) - y;
  return width > 0 && height > 0 ? { x: page.x + x, y: page.y + y, width, height } : null;
}

function createPluginViews(mainWindow, sendChannel, invoke) {
  const host = mainWindow.webContents;
  const views = new Set();
  let workspace;
  let panel;
  let sequence = 0;
  let disposed = false;

  function live(view) {
    return views.has(view) && !view.contents.isDestroyed() && !view.failed;
  }

  function publish(view, event, detail) {
    if (live(view)) view.contents.send('atelier:plugin-event', event, detail);
  }

  function deliver(view, event) {
    if (!disposed && !host.isDestroyed() && view.args.onEvent) {
      sendChannel(view.args.onEvent, event);
    }
  }

  function close(view) {
    if (!views.delete(view)) return;
    if (view === panel) {
      panel = undefined;
      if (!host.isDestroyed()) host.send('atelier:panel-header', null);
      deliver(view, { type: 'closed' });
    }
    if (view === workspace) {
      workspace = undefined;
      close(view.openingReport);
      close(view.report);
    }
    if (workspace?.report === view) workspace.report = undefined;
    view.release();
  }

  function fail(view, reason) {
    if (!views.has(view) || view.failed) return;
    view.failed = true;
    if (view === workspace) {
      const message = Array.from(reason.replace(/\p{Cc}/gu, '')).slice(0, 512).join('');
      deliver(view, { type: 'mountFailed', message: message || 'The plugin page failed while starting.' });
    }
    close(view);
  }

  function paint(view) {
    if (!view.background) return;
    const { bounds, backdrop } = view;
    const detail = backdrop ? { ...backdrop } : {
      color: '#111111ff', tint: '#00000000', foreground: '#f2f1eeff',
    };
    if (detail.art) {
      const art = detail.art;
      detail.art = bounds ? { ...art, x: art.x - bounds.x, y: art.y - bounds.y } : null;
    }
    publish(view, 'hoh-workspace-backdrop', detail);
  }

  function reflow() {
    if (disposed || mainWindow.isDestroyed() || host.isDestroyed()) return;
    const [width, height] = mainWindow.getContentSize();
    const zoom = host.getZoomFactor();
    function position(view, rect) {
      if (!live(view)) return;
      const x = rect ? Math.round(rect.x * zoom) : 0;
      const y = rect ? Math.round(rect.y * zoom) : 0;
      const w = rect ? Math.min(width, Math.round((rect.x + rect.width) * zoom)) - x : 0;
      const h = rect ? Math.min(height, Math.round((rect.y + rect.height) * zoom)) - y : 0;
      view.visible = w > 0 && h > 0;
      if (view.visible) {
        view.contents.setZoomFactor(zoom);
        view.surface.setBounds({ x, y, width: w, height: h });
      } else {
        view.activation = undefined;
      }
      view.surface.setVisible(view.visible);
    }
    if (workspace) {
      position(workspace, workspace.bounds);
      if (workspace.report) position(workspace.report, clipReport(workspace.bounds, workspace.report.bounds));
    }
    if (panel) {
      const panelWidth = Math.min(width, Math.min(380, Math.max(180, Math.floor(width / 3)))) / zoom;
      host.send('atelier:panel-header', { title: panel.title, width: panelWidth });
      position(panel, { x: width / zoom - panelWidth, y: 40, width: panelWidth, height: height / zoom - 40 });
    }
  }

  function active(view) {
    return view.visible && mainWindow.isFocused() && view.contents.isFocused();
  }

  function consumeGesture(view) {
    const at = view.activation;
    view.activation = undefined;
    return at !== undefined && performance.now() - at < GESTURE_MS && active(view);
  }

  function create(document, args = {}) {
    const view = {
      ...isolatedView(mainWindow, document),
      id: document.id, args, title: document.name + ' · ' + document.id,
      revision: 0, queue: [],
    };
    views.add(view);
    const { contents, url } = view;
    const sender = event => live(view) && event.senderFrame === contents.mainFrame
      && event.senderFrame?.url === url;
    contents.ipc.on('atelier:plugin-activation', event => {
      if (sender(event) && active(view)) view.activation = performance.now();
    });
    contents.ipc.on('atelier:plugin-request', (event, handler, wire) => {
      if (!sender(event) || !view.handlers.includes(handler) || typeof wire !== 'string') return;
      if (view === panel) {
        if (view.queue.some(item => item.threadId === wire) && consumeGesture(view)) {
          deliver(view, { type: 'openChat', threadId: wire });
        }
      } else if (view === workspace) {
        if (handler === 'hohMountFailure') fail(view, wire);
        else if (handler === 'hohWorkspaceTracker') tracker(view, wire);
        else secretary(view, handler, wire);
      }
    });
    contents.on('blur', () => { view.activation = undefined; });
    contents.once('destroyed', () => close(view));
    contents.once('render-process-gone', () => fail(view, 'The plugin process stopped.'));
    contents.once('preload-error', () => fail(view, 'The plugin sandbox could not start.'));
    contents.once('did-finish-load', () => {
      if (!live(view)) return;
      if (view === panel) publish(view, 'hoh-review-queue', view.queue);
      if (view.page) view.surface.show();
      else reflow();
    });
    view.loaded = contents.loadURL(url);
    view.loaded.catch(() => fail(view, 'The plugin document could not be loaded.'));
    return view;
  }

  function request(view, handler, wire) {
    // Use the reviewed manifest bound to this view. The SDK cannot nominate
    // a package, another workspace, a channel, or an arbitrary Rust command.
    return invoke('plugin_workspace_request', { package: view.args.package, handler, wire });
  }

  async function secretary(view, handler, wire) {
    if (Buffer.byteLength(wire) > MAX_SECRETARY_WIRE) return;
    let message;
    try { message = JSON.parse(wire); } catch { return; }
    const model = handler === 'hohSecretaryPropose';
    const id = model ? message?.id : message?.requestId;
    if (!Number.isInteger(id) || id < 0 || id > 0xffffffff) return;
    if (!consumeGesture(view)) {
      if (model) {
        publish(view, MODEL_REPLY, { id, error: {
          code: 'activation_required', message: 'Отправьте запрос кнопкой или клавишей Enter.',
        } });
      } else {
        publish(view, CHAT_REPLY, { requestId: id, error: 'Click the Cabinet chat action to continue.' });
      }
      return;
    }
    if (model) {
      try {
        publish(view, MODEL_REPLY, await request(view, handler, wire));
      } catch {
        publish(view, MODEL_REPLY, { id, error: { code: 'unavailable', message: 'Секретарь недоступен.' } });
      }
      return;
    }
    if (view.pending && performance.now() - view.pending.started < CHAT_REPLY_MS) {
      publish(view, CHAT_REPLY, { requestId: id, error: 'A Cabinet chat action is already in progress.' });
      return;
    }
    if (sequence === 0xffffffff) {
      publish(view, CHAT_REPLY, { requestId: id, error: 'Reopen the Cabinet to continue.' });
      return;
    }
    const pending = { id, started: performance.now(), nativeId: ++sequence };
    view.pending = pending;
    try {
      const result = await request(view, handler, wire);
      if (!live(view) || view.pending !== pending || performance.now() - pending.started >= CHAT_REPLY_MS) return;
      pending.action = result.action;
      deliver(view, { ...result, requestId: pending.nativeId });
    } catch {
      if (view.pending !== pending) return;
      view.pending = undefined;
      publish(view, CHAT_REPLY, { requestId: id, error: 'The HoH chat could not be reached.' });
    }
  }

  function reply({ workspaceId, requestId, value, error }) {
    const pending = workspace?.pending;
    if (!pending?.action || workspace.args.workspaceId !== workspaceId || requestId !== pending.nativeId
        || performance.now() - pending.started >= CHAT_REPLY_MS
        || (pending.action === 'openChat' && value != null)) return false;
    workspace.pending = undefined;
    publish(workspace, CHAT_REPLY, { requestId: pending.id, value, error });
    return true;
  }

  function tracker(view, wire) {
    if (Buffer.byteLength(wire) > MAX_TRACKER_WIRE) return;
    let message;
    try { message = JSON.parse(wire); } catch { return; }
    if (!message || typeof message !== 'object') return;
    const { action, requestId } = message;
    const error = (code, error) => {
      if (Number.isInteger(requestId)) publish(view, TRACKER_REPLY, { requestId, code, error });
    };
    if (action === 'reportOpen' && !consumeGesture(view)) {
      error('activation_required', 'Open the report from the Workspace page.');
      return;
    }
    const storage = action === 'storageLoad' || action === 'storageSave';
    if (storage && view.storing) {
      error('busy', 'A Workspace storage operation is already in progress.');
      return;
    }
    async function run() {
      if (!live(view)) return;
      if (storage) view.storing = true;
      try {
        const result = await request(view, 'hohWorkspaceTracker', wire);
        if (!live(view)) return;
        switch (action) {
          case 'storageLoad':
          case 'storageSave':
            publish(view, TRACKER_REPLY, result);
            return;
          case 'useHostBackground':
            view.background = true;
            paint(view);
            break;
          case 'reportOpen': {
            const report = create({ placement: 'report', html: message.html, csp: result.csp });
            view.openingReport = report;
            try { await report.loaded; } finally { view.openingReport = undefined; }
            if (!live(view) || !live(report)) {
              close(report);
              return;
            }
            close(view.report);
            report.bounds = message.bounds;
            view.report = report;
            reflow();
            break;
          }
          case 'reportResize':
            if (view.report) {
              view.report.bounds = message.bounds;
              reflow();
            }
            return;
          case 'reportClose':
            close(view.report);
            return;
          default:
            return;
        }
        publish(view, TRACKER_REPLY, { requestId, value: null });
      } catch {
        if (storage) error('storage_error', 'The Workspace storage operation failed.');
        else error('report_error', 'The Workspace request failed.');
      } finally {
        if (storage) view.storing = false;
      }
    }
    // Preserve the SDK's open/resize/close ordering across asynchronous host
    // calls. A storage operation can run independently, as on Linux WebKit.
    if (['reportOpen', 'reportResize', 'reportClose'].includes(action)) {
      view.reports = (view.reports ?? Promise.resolve()).then(run);
    } else {
      run();
    }
  }

  function open(args, document) {
    switch (document.placement) {
      case 'workspace':
        if (workspace && isDeepStrictEqual(workspace.args.package, args.package)) {
          workspace.activation = undefined;
          if (workspace.pending) {
            publish(workspace, CHAT_REPLY, {
              requestId: workspace.pending.id, error: 'The Cabinet page was reopened.',
            });
            workspace.pending = undefined;
          }
          workspace.args = args;
        } else {
          const next = create(document, args);
          close(workspace);
          workspace = next;
        }
        break;
      case 'panel': {
        const next = create(document, args);
        close(panel);
        panel = next;
        reflow();
        break;
      }
      case 'page':
        create(document, args);
        break;
      default:
        throw new Error('Invalid plugin placement.');
    }
  }

  function handle(command, args, response) {
    if (disposed || host.isDestroyed()) throw new Error('The main window is closed.');
    switch (command) {
      case 'open_external_ui_plugin':
        open(args, response);
        break;
      case 'layout_external_ui_workspace':
        if (workspace && workspace.id === response.id) {
          workspace.bounds = response.bounds;
          if (response.backdrop) workspace.backdrop = response.backdrop;
          if (response.bounds) close(panel);
          reflow();
          if (response.bounds) paint(workspace);
        }
        break;
      case 'update_external_ui_panel':
        if (panel && panel.args.panelId === response.panelId && response.revision > panel.revision) {
          panel.revision = response.revision;
          panel.queue = response.queue;
          publish(panel, 'hoh-review-queue', panel.queue);
        }
        break;
      case 'reply_external_ui_secretary':
        return reply(response);
      default:
        throw new Error('Unknown plugin command.');
    }
    return null;
  }

  function closePanel(event) {
    if (event.senderFrame === host.mainFrame) close(panel);
  }
  function clear() {
    for (const view of views) close(view);
  }
  host.ipc.on('atelier:close-panel', closePanel);
  host.on('zoom-changed', reflow);
  host.on('did-navigate', clear);
  host.on('render-process-gone', clear);
  mainWindow.on('resize', reflow);

  return {
    handle,
    closePlugin(id) {
      for (const view of views) if (view.id === id) close(view);
      return true;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      if (!host.isDestroyed()) host.ipc.removeListener('atelier:close-panel', closePanel);
      host.removeListener('zoom-changed', reflow);
      host.removeListener('did-navigate', clear);
      host.removeListener('render-process-gone', clear);
      mainWindow.removeListener('resize', reflow);
      clear();
    },
  };
}

module.exports = { createPluginViews };
