'use strict';
const { writeFileSync, rmSync, existsSync, renameSync } = require('node:fs');
const { randomUUID } = require('node:crypto');
const path = require('node:path');
// Only the trusted main window may create a grant. A live file is required for
// each action, so a replayed agent prompt cannot reactivate a completed turn.
module.exports = function hands(runtime) {
  let active;
  function setSpeed(id, speed) {
    if (!active || active.id !== id || !['balanced','deliberate','fast'].includes(speed)) return false;
    const file = active.file + '.speed';
    const tmp = file + '.tmp';
    writeFileSync(tmp, speed, {flag:'wx', mode:0o600});
    try { renameSync(tmp, file); } finally { rmSync(tmp, {force:true}); }
    return true;
  }
  function revoke(id) {
    if (active && active.id === id) {
      rmSync(active.file, { force: true });
      rmSync(active.file + '.speed', { force: true });
      active = undefined;
    }
  }
  return {
    clear() { revoke(active?.id); },
    request({ action, id, speed }) {
      if (!runtime || !path.isAbsolute(runtime)) throw new Error('No local runtime');
      if (action === 'speed') return setSpeed(id, speed);
      if (action === 'end') return revoke(id);
      const stop = path.join(runtime, 'niri-hands.stopped');
      if (action === 'stop') {
        if (!existsSync(stop)) writeFileSync(stop, '', { flag: 'wx', mode: 0o600 });
        revoke(active?.id);
        return true;
      }
      // Interrupt an in-flight Dexter batch before the planner sees the
      // correction. A late steering request must not undo the Stop button.
      if (action === 'steer') {
        if (!active || active.id !== id) return null;
        revoke(id);
      } else if (action !== 'begin') return null;
      if (active || existsSync(stop)) return null;
      const grant = randomUUID();
      const file = path.join(runtime, 'niri-hands.' + grant);
      writeFileSync(file, String(process.pid), { flag: 'wx', mode: 0o600 });
      active = { id: grant, file };
      if (speed) {
        try { setSpeed(grant, speed); } catch (error) { revoke(grant); throw error; }
      }
      return grant;
    },
  };
};
