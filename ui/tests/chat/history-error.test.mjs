import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  clearThreadSyncErrorAfterSuccess,
  registerThreadSyncRetry,
  resolveThreadSyncView,
  retryThreadSync,
} from '../../src/t3-entry/thread-sync-state.mjs';

test('history failure shows one retry, preserves the feed, and clears after a successful retry', () => {
  const projection = { messages: [{ id: 'm1', text: 'already loaded' }] };
  const failed = {
    data: projection,
    status: 'cached',
    error: 'Could not read conversation history: record sequence is invalid.',
  };
  const view = resolveThreadSyncView({
    shellExists: true,
    detailExists: true,
    status: failed.status,
    error: failed.error,
  });

  assert.equal(view.phase, null, 'a completed read failure is not presented as ongoing synchronization');
  assert.equal(view.error, failed.error, 'the reason reaches the visible error line');
  assert.equal(view.retryVisible, true, 'the error line offers Retry');
  assert.equal(failed.data, projection, 'messages already loaded remain available');

  let attempts = 0;
  const release = registerThreadSyncRetry('env\u0000thread', () => { attempts += 1; });
  assert.equal(retryThreadSync('env\u0000thread'), true);
  assert.equal(attempts, 1, 'one click starts one retry');

  const recovered = clearThreadSyncErrorAfterSuccess(failed, true, null);
  assert.equal(recovered.data, projection, 'the retry keeps the existing projection');
  assert.equal(recovered.error, null);
  assert.equal(recovered.status, 'live');
  assert.deepEqual(
    resolveThreadSyncView({
      shellExists: true,
      detailExists: true,
      status: recovered.status,
      error: recovered.error,
    }),
    { phase: null, error: null, retryVisible: false },
    'a successful repeat returns to the normal feed without a stale error or retry',
  );

  release();
  assert.equal(retryThreadSync('env\u0000thread'), false, 'unmounted threads release their retry callback');
});
