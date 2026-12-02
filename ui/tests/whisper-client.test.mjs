import assert from 'node:assert/strict';
import { test } from 'node:test';

test('slow and out-of-order engine settings replies keep the newest result', async () => {
  const { installWhisperClient, retryWhisperSettings, getWhisperSettingsSnapshot } =
    await import('../src/t3-entry/whisper/client.ts');
  const pending = [];
  installWhisperClient({
    request() { return new Promise((resolve, reject) => pending.push({ resolve, reject })); },
  });
  assert.equal(getWhisperSettingsSnapshot().status, 'loading');
  const retry = retryWhisperSettings();
  assert.equal(pending.length, 2);
  pending[1].resolve({ kind: 'settings', serverUrl: 'http://127.0.0.1:8766/' });
  await retry;
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(getWhisperSettingsSnapshot(), {
    serverUrl: 'http://127.0.0.1:8766/', status: 'ready',
  });
  pending[0].resolve({ kind: 'settings', serverUrl: 'http://127.0.0.1:8765/' });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(getWhisperSettingsSnapshot().serverUrl, 'http://127.0.0.1:8766/');
});

test('non-unavailable settings RPC errors stay visible and can be retried', async () => {
  const { installWhisperClient, retryWhisperSettings, getWhisperSettingsSnapshot } =
    await import('../src/t3-entry/whisper/client.ts');
  let attempts = 0;
  installWhisperClient({
    async request() {
      attempts++;
      if (attempts === 1) throw new Error('transport failed');
      return { kind: 'settings', serverUrl: null };
    },
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(getWhisperSettingsSnapshot().status, 'error');
  await retryWhisperSettings();
  assert.deepEqual(getWhisperSettingsSnapshot(), { serverUrl: null, status: 'ready' });
});
