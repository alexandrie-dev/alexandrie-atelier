import assert from 'node:assert/strict';
import { test } from 'node:test';
import { confirmedDeletedSessionIds } from '../src/t3-entry/deleted-session-drafts.mjs';

test('a parent deletion does not imply that live side-chat drafts were deleted', () => {
  const removed = confirmedDeletedSessionIds('parent');
  assert.deepEqual([...removed], ['parent']);
  assert.equal(removed.has('side-chat'), false);
});

test('explicitly selected and successfully removed sessions can clear their own drafts', () => {
  const removed = confirmedDeletedSessionIds('parent', new Set(['parent', 'side-chat']));
  assert.deepEqual([...removed], ['parent', 'side-chat']);
});
