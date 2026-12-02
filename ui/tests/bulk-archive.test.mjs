import assert from 'node:assert/strict';
import { test } from 'node:test';
import { reconcileDoneArchiveSelection } from '../src/t3-entry/hoh-screens/bulk-archive.logic.mjs';

test('bulk archive rechecks selected chat revisions after the confirmation is open', () => {
  const selected = [
    { id: 'still-done', turnOrdinal: 4, projectId: 'project-a' },
    { id: 'new-turn', turnOrdinal: 2, projectId: 'project-a' },
    { id: 'moved-project', turnOrdinal: 9, projectId: 'project-a' },
  ];
  // The dialog stays open while a new turn starts and another chat moves to a different project.
  const currentDone = [
    { id: 'still-done', turnOrdinal: 4, projectId: 'project-a' },
    { id: 'new-turn', turnOrdinal: 3, projectId: 'project-a' },
    { id: 'moved-project', turnOrdinal: 9, projectId: 'project-b' },
  ];
  assert.deepEqual(reconcileDoneArchiveSelection(selected, currentDone), {
    unchanged: [selected[0]], changed: 2,
  });
  assert.deepEqual(reconcileDoneArchiveSelection(selected, []), { unchanged: [], changed: 3 },
    'a selection that all changed still produces an explicit skipped count');
});
