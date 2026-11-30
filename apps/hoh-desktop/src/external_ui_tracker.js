(() => {
  const encoder = new TextEncoder();
  const pending = new Map();
  const maxData = 8 * 1024 * 1024;
  const maxHtml = 2 * 1024 * 1024;
  let nextId = 0;
  let artwork;
  let tint;

  window.addEventListener('hoh-workspace-backdrop', ({ detail }) => {
    const root = document.documentElement;
    root.style.backgroundColor = detail.color;
    root.style.setProperty('--hoh-workspace-foreground', detail.foreground);

    if (!artwork) {
      const layer = document.createElement('div');
      layer.setAttribute('aria-hidden', 'true');
      Object.assign(layer.style, {
        position: 'fixed', inset: '0', zIndex: '-1', overflow: 'hidden', pointerEvents: 'none',
      });
      artwork = document.createElement('img');
      artwork.alt = '';
      artwork.style.position = 'absolute';
      tint = document.createElement('div');
      Object.assign(tint.style, { position: 'absolute', inset: '0' });
      layer.append(artwork, tint);
      document.body.prepend(layer);
    }
    tint.style.backgroundColor = detail.tint;
    const art = detail.art;
    artwork.hidden = !art;
    if (art) {
      Object.assign(artwork.style, {
        left: `${art.x}px`, top: `${art.y}px`, width: `${art.width}px`, height: `${art.height}px`,
        objectFit: art.fit === 'cover' ? 'cover' : 'fill',
      });
      if (artwork.getAttribute('src') !== art.source) artwork.src = art.source;
    }
  });

  window.addEventListener('hoh-workspace-tracker-reply', ({ detail }) => {
    const request = pending.get(detail?.requestId);
    if (!request) return;
    pending.delete(detail.requestId);
    window.clearTimeout(request.timeout);
    if (typeof detail.error === 'string') {
      request.reject(Object.assign(new Error(detail.error), { code: detail.code }));
    } else {
      request.resolve(detail.value);
    }
  });

  function post(message) {
    window.webkit.messageHandlers.hohWorkspaceTracker.postMessage(JSON.stringify(message));
  }

  function call(action, options = {}) {
    const requestId = nextId = (nextId % 0xffffffff) + 1;
    return new Promise((resolve, reject) => {
      const timeout = window.setTimeout(() => {
        pending.delete(requestId);
        reject(new Error('The Workspace request timed out.'));
      }, 16000);
      pending.set(requestId, { timeout, resolve, reject });
      try {
        post({ action, requestId, ...options });
      } catch (error) {
        pending.delete(requestId);
        window.clearTimeout(timeout);
        reject(error);
      }
    });
  }

  return {
    appearance: Object.freeze({
      async useHostBackground() { await call('useHostBackground'); },
    }),
    storage: Object.freeze({
      load() { return call('storageLoad'); },
      save({ revision, data }) {
        if ((revision !== null && (typeof revision !== 'string' || !/^[a-f0-9]{32}$/.test(revision))) ||
            typeof data !== 'string' || encoder.encode(data).length > maxData) {
          return Promise.reject(new Error('The workspace data or revision is invalid.'));
        }
        return call('storageSave', { revision, data });
      },
    }),
    reportPreview: Object.freeze({
      async open({ html, bounds }) {
        if (typeof html !== 'string' || !html.trim() || encoder.encode(html).length > maxHtml) {
          throw new Error('The report must contain HTML within 2 MiB.');
        }
        await call('reportOpen', { html, bounds });
      },
      resize(bounds) { post({ action: 'reportResize', bounds }); },
      close() { post({ action: 'reportClose' }); },
    }),
  };
})
