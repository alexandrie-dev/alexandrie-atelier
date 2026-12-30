'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const { readFileSync } = require('node:fs');

// Keep the desktop and filesystem out of this lifecycle test.
function controller() {
  const files = new Map();
  const fs = {
    existsSync: key => files.has(key),
    writeFileSync(key, value) { assert.ok(!files.has(key)); files.set(key, value); },
    rmSync: key => files.delete(key),
    renameSync(from, to) { files.set(to, files.get(from)); files.delete(from); },
  };
  const module = {};
  let serial = 0;
  const deps = {
    'node:crypto': { randomUUID: () => 'mock-' + (++serial) },
    'node:fs': fs, 'node:path': require('node:path').posix,
    'node:util': require('node:util'), 'node:child_process': { execFile: assert.fail, spawn: assert.fail },
  };
  vm.runInNewContext(readFileSync(require.resolve('../hands.cjs'), 'utf8'), {
    process: {pid: 123}, module, require: name => deps[name],
  });
  return { hands: module.exports('/mock'), files };
}

test('a late correction or completion cannot restore old input or cancel a newer task', () => {
  const { hands, files } = controller();
  const first = hands.request({action:'begin', speed:'fast'});
  const next = hands.request({action:'steer', id:first, speed:'deliberate'});
  assert.notEqual(first, next);
  assert.equal(hands.request({action:'steer', id:first}), null);
  hands.request({action:'end', id:first});
  assert.deepEqual([...files.values()], ['123', 'deliberate']);
  assert.equal(hands.request({action:'quick', id:next, text:'Open'}), null);
  hands.clear();
  assert.equal(hands.request({action:'steer', id:next}), null);
  assert.equal(files.size, 0);
});

test('emergency stop takes precedence over a steering request', () => {
  const { hands, files } = controller();
  const id = hands.request({action:'begin', speed:'fast'});
  files.set('/mock/niri-hands.stopped', '');
  assert.equal(hands.request({action:'steer', id}), null);
  assert.deepEqual([...files.keys()], ['/mock/niri-hands.stopped']);
});
