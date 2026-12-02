import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './screens-a/component-harness.mjs';
import { addressedCitationTarget, addressedWindowCursor, addressedWindowEnd, addressedWindowGapIds, isCurrentHistoryNavigation, preserveAddressedWindow } from '../src/t3-entry/history-window.logic.mjs';

const bar = resolve(import.meta.dirname, '../src/t3/base/web/components/chat/ThreadFindBar.tsx');

test('addressed Find failure shows a retry beside the count and repeats the selected target', async () => {
  const calls = [];
  const h = componentHarness(bar, 'ThreadFindBar', {
    'gt-react': { T: ({ children }) => children, useGT: () => value => value },
    'lucide-react': { ChevronDownIcon: 'icon', ChevronUpIcon: 'icon', XIcon: 'icon' },
    '../ui/button': { Button: 'button' },
    '../ui/input-group': { InputGroup: 'div', InputGroupAddon: 'div', InputGroupInput: 'input' },
    '~/lib/utils': { cn: (...values) => values.filter(Boolean).join(' ') },
    './threadFind': {
      formatThreadFindCount: () => '1/8',
      nextThreadFindAnnouncement: (previous, input) => previous?.text === input.text ? previous : ({ text: input.text }),
    },
    './threadDetailsCardLayout': { THREAD_DETAILS_CARD_GAP: 0 },
  }, {
    open: true,
    query: 'synthetic needle',
    matchCount: 8,
    status: null,
    onRetry: () => assert.fail('search itself did not fail'),
    navigationError: 'Could not load this result.',
    onRetryNavigation: () => calls.push({ target: 'message-17', query: 'synthetic needle' }),
    activeIndex: 1,
    navigationId: 3,
    settled: true,
    focusRequestId: 1,
    onQueryChange() {},
    onNext() {},
    onPrevious() {},
    onClose() {},
  });

  assert.match(h.text(), /1\/8/);
  assert.match(h.text(), /Could not load this result/);
  await h.click('Retry');
  assert.deepEqual(calls, [{ target: 'message-17', query: 'synthetic needle' }]);
  assert.equal(h.nodes().filter(node => node.type === 'button' && node.props.children === 'Return to latest').length, 0);
  h.unmount();
});

test('the fragment transition shows only the selected old range and ignores a different target response', async () => {
  const source = resolve(import.meta.dirname, '../src/t3/base/web/components/chat/ThreadTimeline.tsx');
  const { readFile } = await import('node:fs/promises');
  const code = await readFile(source, 'utf8');
  const citation = await readFile(resolve(import.meta.dirname, '../src/t3/base/web/components/chat/citationProcedure.ts'), 'utf8');
  const rows = Array.from({ length: 480 }, (_, index) => ({
    id: `entry-${index + 1}`,
    sourceItemId: `item-${index + 1}`,
    item: { id: `item-${index + 1}`, messageId: `entry-${index + 1}` },
  }));
  const targetIndex = addressedWindowEnd(rows, 'entry-23');
  const visible = rows.slice(0, targetIndex + 1);
  assert.equal(targetIndex, 22);
  assert.equal(visible.length, 23);
  assert.equal(visible.at(-1).item.messageId, 'entry-23');
  assert.equal(isCurrentHistoryNavigation('query:target-23', 'query:target-22'), false);
  assert.equal(isCurrentHistoryNavigation('query:target-23', 'query:target-23'), true);
  assert.equal(addressedWindowCursor({ historyCursor: 'live-450', windowTarget: 'entry-23', windowCursor: 'window-98' }, 'entry-23'), 'window-98');
  assert.equal(addressedWindowCursor({ historyCursor: 'live-450', windowTarget: 'entry-23', windowCursor: 'window-98' }, 'entry-24'), 'live-450');
  assert.equal(addressedCitationTarget('assistant-message-23'), 'assistant-message-23');
  const preserved = preserveAddressedWindow(
    { historyCursor: '450', windowTarget: 'entry-23', windowCursor: '98', windowHasMore: true, windowLoading: false, windowError: null, windowItems: [{sourceItemId:'item-23'}] },
    { historyCursor: 'live-449', hasMoreHistory: true },
  );
  assert.equal(preserved.historyCursor, 'live-449');
  assert.equal(preserved.windowCursor, '98');
  const gaps = addressedWindowGapIds([
    { sourceItemId: 'target-50', item: { ordinal: 50 } },
    { sourceItemId: 'overlap-120', item: { ordinal: 120 } },
  ], '100');
  assert.deepEqual([...gaps], ['target-50']);
  assert.match(code, /Showing an earlier chat fragment/);
  assert.match(code, /Return to latest/);
  assert.equal((code.match(/<T>Return to latest<\/T>/g) ?? []).length, 1);
  assert.match(code, /citationHistory\?\._tag === "found"/);
  assert.match(citation, /throughEntryId: addressedCitationTarget\(messageId\)/);
});
