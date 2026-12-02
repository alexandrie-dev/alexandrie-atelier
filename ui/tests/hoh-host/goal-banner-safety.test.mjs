import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const root = new URL('../../src/t3/base/', import.meta.url);
const [banner, lifecycle] = await Promise.all([
  readFile(new URL('web/components/chat/ThreadActivityBanners.tsx', root), 'utf8'),
  readFile(new URL('web/components/chat/useThreadLifecycle.tsx', root), 'utf8'),
]);

test('goal controls are disabled with a visible provider or dispatch reason', () => {
  assert.equal((banner.match(/disabled=\{input\.actionDisabled\}/g) ?? []).length, 3);
  assert.match(banner, /input\.blockedReason \? <span role="status"/);
  assert.match(lifecycle, /!goalCommandProviderAvailable[\s\S]{0,80}No available provider/);
  assert.match(lifecycle, /if \(!context\?\.providerAvailable\) return/);
  assert.match(lifecycle, /A message is already being sent/);
  assert.match(lifecycle, /Checking provider availability/);
});

test('rapid goal actions share the synchronous in-flight guard', () => {
  const start = lifecycle.indexOf('const sendStandaloneCommand = async');
  const end = lifecycle.indexOf('const sendStandaloneCommandStable', start);
  const sender = lifecycle.slice(start, end);
  assert.match(sender, /sendInFlightRef\.current\) return/);
  assert.match(sender, /sendInFlightRef\.current = true/);
  assert(sender.indexOf('sendInFlightRef.current = true') < sender.indexOf('startThreadTurn('));
});
