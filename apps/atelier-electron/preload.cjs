'use strict';
const { contextBridge, ipcRenderer, webUtils } = require('electron');
if (process.isMainFrame && location.protocol === 'atelier:' && location.host === 'localhost') {
  // A deliberately narrow facade. No general IPC, filesystem, or network API.
  contextBridge.exposeInMainWorld('atelierHost', {
    request: (command, args) => ipcRenderer.invoke('atelier:request', command, args),
    subscribe: handler => {
      const receive = (_, message) => handler(message);
      ipcRenderer.on('atelier:event', receive);
      return () => ipcRenderer.removeListener('atelier:event', receive);
    },
  });
  window.addEventListener('drop', event => {
    const paths = Array.from(event.dataTransfer?.files ?? [], file => webUtils.getPathForFile(file)).filter(Boolean);
    if (event.isTrusted && paths.length) ipcRenderer.send('atelier:drop', { paths, x: event.clientX, y: event.clientY });
  }, true);
}

// The panel header belongs to the trusted page. The plugin cannot cover its
// Close button or send commands to this page.
if (process.isMainFrame) {
  let header;
  let previousWidth;
  ipcRenderer.on('atelier:panel-header', (_event, data) => {
    if (!data) {
      if (header) document.documentElement.style.width = previousWidth;
      header?.remove();
      header = undefined;
      return;
    }
    if (!header) {
      previousWidth = document.documentElement.style.width;
      header = document.createElement('div');
      header.style.cssText = 'position:fixed;top:0;right:0;height:40px;padding:6px 10px;display:flex;align-items:center;gap:6px;background:var(--background);color:var(--foreground);z-index:2147483647;box-sizing:border-box;-webkit-app-region:no-drag';
      const label = document.createElement('span');
      label.style.cssText = 'flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap';
      const close = document.createElement('button');
      close.type = 'button';
      close.textContent = 'Close plugin';
      close.addEventListener('click', () => ipcRenderer.send('atelier:close-panel'));
      header.append(label, close);
      document.body.append(header);
    }
    header.firstChild.textContent = data.title;
    header.style.width = data.width + 'px';
    document.documentElement.style.width = 'calc(100% - ' + data.width + 'px)';
  });
}
