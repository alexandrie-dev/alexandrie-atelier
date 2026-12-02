import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { rm } from 'node:fs/promises';
import { buildHost } from './build.mjs';

let build;
let WorkspaceGit;
before(async () => {
  build = await buildHost({ 'workspace-git': 'src/hoh-host/workspace-git.ts' });
  ({ WorkspaceGit } = await build.load('workspace-git'));
});
after(async () => { if (build) await rm(build.dir, { recursive: true, force: true }); });

test('a later Git poll failure ends branch and diff subscriptions instead of preserving stale snapshots', async () => {
  const nativeTimeout = globalThis.setTimeout;
  const failures = [];
  const emitted = [];
  let queuedPoll;
  let reads = 0;
  const git = new WorkspaceGit(async () => {
    reads++;
    if (reads > 1) throw new Error('synthetic checkout read failure');
    return {
      isRepo: true, hasPrimaryRemote: false, isDefaultRef: false, refName: 'main',
      hasWorkingTreeChanges: true,
      workingTree: { files: [{ path: 'old.txt' }], insertions: 1, deletions: 0 },
      hasUpstream: false, aheadCount: 0, behindCount: 0, pr: null,
    };
  });
  globalThis.setTimeout = (callback, delay, ...args) => delay === 5000
    ? (queuedPoll = () => callback(...args), 1)
    : nativeTimeout(callback, delay, ...args);
  try {
    const sink = { emit: value => emitted.push(value), end() {}, fail: error => failures.push(error) };
    git.subscribe({ cwd: '/synthetic/checkout' }, sink, true);
    git.subscribe({ cwd: '/synthetic/checkout' }, sink, false);
    for (let i = 0; i < 50 && !queuedPoll; i++) await new Promise(resolve => nativeTimeout(resolve, 1));
    assert.ok(queuedPoll, 'the successful status schedules its next poll');
    assert.ok(emitted.some(value => value.refName === 'main'));
    queuedPoll();
    for (let i = 0; i < 50 && failures.length < 2; i++) await new Promise(resolve => nativeTimeout(resolve, 1));
    assert.equal(failures.length, 2, 'both observers receive the read failure');
    assert.equal(emitted.filter(value => value.refName === 'main').length, 1, 'no stale branch is replayed as current');
  } finally {
    globalThis.setTimeout = nativeTimeout;
    git.stop();
  }
});
