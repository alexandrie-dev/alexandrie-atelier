// Adapt the existing UI's public invoke/listen/Channel calls. Loaded in the
// trusted main document before app bootstrap. Only plain JSON crosses IPC.
(() => {
  const callbacks = new Map(), subscriptions = new Map(), indexes = new Map();
  let sequence = 0, engineChannel;
  function channel(key, message) {
    const id = Number(key.split(':')[1]);
    const index = indexes.get(id) ?? 0;
    indexes.set(id, index + 1);
    callbacks.get(id)?.({ index, message });
  }
  const remove = id => {
    subscriptions.delete(id);
    callbacks.delete(id);
    indexes.delete(id);
  };
  const dispose = window.atelierHost.subscribe(({ event, payload, channel: key }) => {
    if (key) return channel(key, payload);
    if (event === 'engine-notification' && engineChannel) return channel(engineChannel, payload);
    for (const [id, name] of subscriptions) {
      if (event === name) callbacks.get(id)?.({ event, id, payload });
    }
  });
  window.addEventListener('pagehide', dispose, { once: true });
  window.isTauri = true;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_, id) => remove(id) };
  window.__TAURI_INTERNALS__ = {
    transformCallback(fn, once) {
      const id = ++sequence;
      callbacks.set(id, once ? arg => { remove(id); fn(arg); } : fn);
      return id;
    },
    unregisterCallback: remove,
    async invoke(command, args = {}) {
      if (command === 'plugin:event|listen') {
        subscriptions.set(args.handler, args.event);
        return args.handler;
      }
      if (command === 'plugin:event|unlisten') return remove(args.eventId);
      if (command === 'subscribe_engine_notifications') {
        engineChannel = args.onMessage.toJSON();
        return;
      }
      const result = await window.atelierHost.request(command, JSON.parse(JSON.stringify(args)));
      if ('error' in result) throw result.error;
      if (command === 'read_video_asset') {
        return Uint8Array.fromBase64(result.value.dataBase64).buffer;
      }
      return result.value;
    },
  };
})();
