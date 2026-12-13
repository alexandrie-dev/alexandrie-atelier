// Runs in the isolated world of one ephemeral plugin or report. No generic
// invoke, channel handles, filesystem, or reference to the parent is exposed.
const { contextBridge, ipcRenderer } = require('electron');

if (process.isMainFrame && location.protocol === 'atelier-plugin:') {
  const block = event => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  for (const name of ['drop', 'dragover', 'contextmenu']) window.addEventListener(name, block, true);
  window.addEventListener('click', event => {
    if (event.composedPath().some(node => node instanceof HTMLInputElement && node.type === 'file')) block(event);
  }, true);
  contextBridge.executeInMainWorld({
    func: () => {
      // Neither a report nor a plugin needs direct file pickers or peer connections.
      for (const key of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'showOpenFilePicker',
        'showSaveFilePicker', 'showDirectoryPicker']) {
        Object.defineProperty(window, key, { value: undefined, configurable: false, writable: false });
      }
      const { showPicker } = HTMLInputElement.prototype;
      const type = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'type').get;
      const invoke = Reflect.apply;
      Object.defineProperty(HTMLInputElement.prototype, 'showPicker', {
        configurable: false, writable: false,
        value() {
          if (invoke(type, this, []) !== 'file') invoke(showPicker, this, []);
        },
      });
    },
  });

  // Preserve the installed SDK's message handlers. A report has no handlers.
  const allowed = process.argv.find(arg => arg.startsWith('--atelier-handlers='))
    ?.slice('--atelier-handlers='.length).split(',').filter(Boolean) ?? [];
  if (allowed.length) {
    const handlers = {};
    for (const name of allowed) {
      handlers[name] = { postMessage(wire) {
        if (typeof wire === 'string') ipcRenderer.send('atelier:plugin-request', name, wire);
      } };
    }
    contextBridge.exposeInMainWorld('webkit', { messageHandlers: handlers });
    const activate = event => {
      if (!event.isTrusted || !document.hasFocus()) return;
      if (event.type === 'mousedown' ? event.button === 0 : ['Enter', ' '].includes(event.key)) {
        ipcRenderer.send('atelier:plugin-activation');
      }
    };
    window.addEventListener('mousedown', activate, true);
    window.addEventListener('keydown', activate, true);
    ipcRenderer.on('atelier:plugin-event', (_event, name, detail) => {
      contextBridge.executeInMainWorld({
        func: (type, data) => { window.dispatchEvent(new CustomEvent(type, { detail: data })); },
        args: [name, detail],
      });
    });
  }
}
