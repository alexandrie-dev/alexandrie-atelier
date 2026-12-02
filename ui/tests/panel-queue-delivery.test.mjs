import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createPanelQueueDelivery } from '../src/t3-entry/hoh-screens/panel-queue-delivery.mjs';

const delay = milliseconds => new Promise(resolve => setTimeout(resolve, milliseconds));

test('panel queue delivery retries the last snapshot and stops sending it after success', async () => {
  const calls = [];
  const errors = [];
  let failures = 1;
  const delivery = createPanelQueueDelivery(async (revision, queue) => {
    calls.push({ revision, queue });
    if (failures-- > 0) throw new Error('Temporary panel delivery failure');
  }, error => errors.push(error), 5);
  const snapshot = [{ threadId: 'synthetic-chat', state: 'review' }];

  delivery.publish(snapshot);
  await delay(20);
  assert.equal(errors.length, 1);
  assert.equal(calls.length, 2);
  assert.deepEqual(calls.map(call => call.queue), [snapshot, snapshot]);

  delivery.publish(snapshot);
  await delay(10);
  assert.equal(calls.length, 2);
  delivery.dispose();
});

test('panel queue delivery retries the newest snapshot after an in-flight failure', async () => {
  const calls = [];
  let rejectFirst;
  const first = new Promise((_, reject) => { rejectFirst = reject; });
  const delivery = createPanelQueueDelivery((revision, queue) => {
    calls.push({ revision, queue });
    return calls.length === 1 ? first : Promise.resolve();
  }, () => {}, 5);
  const older = [{ threadId: 'old', state: 'review' }];
  const latest = [{ threadId: 'latest', state: 'approval' }];

  delivery.publish(older);
  delivery.publish(latest);
  rejectFirst(new Error('Temporary failure'));
  await delay(20);
  assert.deepEqual(calls.map(call => call.queue), [older, latest]);
  delivery.dispose();
});
