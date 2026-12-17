'use strict';
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');

// The only caller is the main process. Do not retry commands on disconnect:
// e.g. a submitted prompt might already be running.
function startServer(executable, { notify, dialog, disconnected }, env = process.env) {
  const child = spawn(executable, [], { stdio: ['pipe', 'pipe', 'inherit'], env });
  const pending = new Map();
  let stopped = false, socket, failure, sequence = 0;
  let ready, startupFailed;
  const connected = new Promise((resolve, reject) => { ready = resolve; startupFailed = reject; });
  const exited = new Promise(resolve => child.once('close', resolve));
  const stop = () => {
    stopped = true;
    if (socket?.readyState === WebSocket.OPEN) socket.close();
    child.stdin.end();
    return exited;
  };
  function fail(reason) {
    if (failure) return;
    failure = reason === 'desktopBusy'
      ? new Error('Close the running Atelier window before starting Atelier on Electron.')
      : new Error('Atelier lost its local connection. Pending operations were not repeated.');
    startupFailed(failure);
    for (const { reject } of pending.values()) reject(failure);
    pending.clear();
    if (!stopped) {
      stop();
      if (socket) disconnected(failure);
    }
  }
  child.once('error', fail);
  child.once('close', fail);
  child.stdin.on('error', fail);
  const lines = createInterface({ input: child.stdout });
  lines.once('line', line => {
    try {
      const { token, port, error } = JSON.parse(line);
      if (error === 'desktopBusy') return fail(error);
      if (!Number.isInteger(port) || !/^[a-f0-9]{64}$/.test(token)) return fail();
      socket = new WebSocket('ws://127.0.0.1:' + port + '/desktop', token);
      socket.addEventListener('open', () => stopped ? socket.close() : ready());
      socket.addEventListener('error', fail);
      socket.addEventListener('close', fail);
      socket.addEventListener('message', ({ data }) => {
        let msg;
        try { msg = JSON.parse(data); } catch { return fail(); }
        if (msg.dialog) {
          Promise.resolve().then(() => dialog(msg.kind, msg.data)).catch(() => null).then(value => {
            if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ dialog: msg.dialog, value }));
          });
        } else if (msg.event || msg.channel) {
          notify(msg);
        } else {
          const call = pending.get(msg.id);
          pending.delete(msg.id);
          if (call) 'error' in msg ? call.reject(msg.error) : call.resolve(msg.value);
        }
      });
    } catch { fail(); }
  });
  async function invoke(cmd, args = {}) {
    await connected;
    if (failure || stopped) throw failure ?? new Error('Atelier is closing.');
    const id = ++sequence;
    const body = JSON.stringify({ id, cmd, args });
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      try { socket.send(body); } catch { fail(); }
    });
  }
  return { connected, invoke, stop };
}
module.exports = { startServer };
