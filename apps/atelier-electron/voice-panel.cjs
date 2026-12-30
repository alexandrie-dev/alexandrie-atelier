'use strict';
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const path = require('node:path');
const fs = require('node:fs');

// The overlay is not a browser or a network server. Its only interface to the
// trusted main process is a private pair of pipes. Never send it a grant.
module.exports = function voicePanel({ send, hands, win, root }) {
  let child, warmer, ready = false, pending = false;
  const event = payload => send({ event: 'voice-panel', payload });
  function notify(title, text) {
    if (!title) return;
    const proc = spawn('/usr/bin/notify-send', ['-a', 'Atelier', '-i', path.join(root,'apps/hoh-desktop/icons/icon.png'),
      '-h', 'boolean:transient:true', '-h', 'string:x-canonical-private-synchronous:atelier-voice',
      '-t', '2600', '--', title, String(text || '').replace(/[&<>]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;'}[c]))],
      { stdio: 'ignore' });
    proc.on('error', () => {});
  }
  function close() {
    warmer?.stdin.end();
    warmer = undefined;
    const old = child;
    child = undefined;
    if (old) { hands.clear(); old.stdin.end(); }
    const browser = win();
    const web = browser && !browser.isDestroyed() ? browser.webContents : undefined;
    if (web && !web.isDestroyed()) web.setBackgroundThrottling(true);
  }
  function panel(state) {
    if (!child) {
      const proc = spawn('/usr/bin/python3', ['-I', '-u', path.join(__dirname, 'voice-panel.py')],
        {stdio:['pipe','pipe','inherit']});
      child = proc;
      // Prepare inference only. No desktop grant, capture or input on panel open.
      const home = process.env.HOH_WINDOW_HOME || process.env.HOME;
      const env = {...process.env, HOME: home};
      delete env.NIRI_HANDS_GRANT;
      const warm = spawn(path.join(home, '.local/bin/niri-hands'), ['warmup'],
        {env, stdio:['pipe','ignore','inherit']});
      warmer = warm;
      const ended = () => { if (warmer === warm) warmer = undefined; };
      warm.stdin.on('error', ended);
      warm.on('error', ended);
      warm.on('exit', ended);
      win().webContents.setBackgroundThrottling(false);
      const lost = () => {
        if (child !== proc) return;
        close();
        event({action:'exit'});
        notify('Панель закрыта', 'Управление компьютером отключено.');
      };
      proc.once('error', lost);
      proc.once('exit', lost);
      proc.stdin.on('error', lost);
      createInterface({input: proc.stdout}).on('line', line => {
        if (child !== proc) return;
        let msg;
        try { msg = JSON.parse(line); } catch { return; }
        if (!['stop','exit','microphone','send','preferences','clear'].includes(msg?.action)) return;
        if (msg.action === 'stop' || msg.action === 'exit') hands.clear();
        event(msg);
      });
    }
    child.stdin.write(JSON.stringify(state) + '\n');
  }
  function toggle() {
    if (!ready) { pending = !pending; return; }
    if (child) hands.clear();
    event({action: child ? 'exit' : 'open'});
  }
  return {
    toggle, reset() { ready = false; close(); },
    request(args) {
      switch (args.action) {
        case 'ready': ready = true; if (pending) { pending = false; toggle(); } break;
        case 'notify': notify(args.title, args.text); break;
        case 'update': panel(args.state); break;
        case 'close': close(); break;
        case 'check': {
          const dir = process.env.XDG_RUNTIME_DIR;
          if (!dir || !process.env.NIRI_SOCKET || !process.env.WAYLAND_DISPLAY) return 'Нет соединения с Niri.';
          if (fs.existsSync(path.join(dir, 'niri-hands.stopped'))) return 'Включена аварийная блокировка niri-hands.';
          try { fs.accessSync(path.join(process.env.HOH_WINDOW_HOME || process.env.HOME, '.local/bin/niri-hands'), fs.constants.X_OK); }
          catch { return 'Не найден niri-hands.'; }
          break;
        }
        default: throw new Error('Unknown panel operation');
      }
      return true;
    },
  };
};
