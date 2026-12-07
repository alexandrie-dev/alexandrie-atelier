import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import { canMarkChatDone, chatStatusLabel, homeChatStatus, quickViewChatStatus } from '../src/t3-entry/hoh-screens/chat-status.ts';

const source = await readFile(new URL('../src/t3-entry/hoh-screens/quick-view-store.ts', import.meta.url), 'utf8');
const sequenceSource = await readFile(new URL('../src/t3-entry/hoh-screens/review-sequence.ts', import.meta.url), 'utf8');
const dialogSource = await readFile(new URL('../src/t3-entry/hoh-screens/QuickViewDialog.tsx', import.meta.url), 'utf8');
const styles = await readFile(new URL('../src/t3-entry/hoh-screens/quick-view.css', import.meta.url), 'utf8');

function loadStore() {
  const output = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  let activeElement = null;
  const microtasks = [];
  const document = { get activeElement() { return activeElement; } };
  const exports = {};
  Function('exports', 'document', 'queueMicrotask', output)(exports, document, (task) => microtasks.push(task));
  return {
    ...exports,
    setActiveElement(value) { activeElement = value; },
    flushMicrotasks() { while (microtasks.length) microtasks.shift()(); },
  };
}

test('quick view is opened by thread id, publishes immutable snapshots, and restores its trigger after close', () => {
  const store = loadStore();
  let changes = 0;
  const unsubscribe = store.quickViewStore.subscribe(() => { changes += 1; });
  const trigger = { isConnected: true, focusCalls: 0, focus() { this.focusCalls += 1; } };
  store.setActiveElement(trigger);

  store.openQuickView('thread-17');
  const open = store.quickViewStore.getSnapshot();
  assert.equal(open.threadId, 'thread-17');
  assert.equal(open.returnFocus, trigger);
  assert(Object.isFrozen(open));
  assert.equal(store.quickViewStore.getSnapshot(), open, 'unchanged reads keep the same snapshot');
  assert.equal(changes, 1);

  store.closeQuickView();
  assert.equal(store.quickViewStore.getSnapshot().threadId, null);
  assert.equal(trigger.focusCalls, 0, 'focus waits until the dialog has closed');
  store.flushMicrotasks();
  assert.equal(trigger.focusCalls, 1);
  assert.equal(changes, 2);
  unsubscribe();
});

test('full navigation can close without refocusing, and detached triggers are never focused', () => {
  const store = loadStore();
  const trigger = { isConnected: true, focusCalls: 0, focus() { this.focusCalls += 1; } };
  store.setActiveElement(trigger);
  store.openQuickView('thread-full');
  store.closeQuickView(false);
  store.flushMicrotasks();
  assert.equal(trigger.focusCalls, 0);

  trigger.isConnected = false;
  store.openQuickView('thread-detached');
  store.closeQuickView();
  store.flushMicrotasks();
  assert.equal(trigger.focusCalls, 0);
});

test('empty ids do not open quick view or notify subscribers', () => {
  const store = loadStore();
  let changes = 0;
  store.quickViewStore.subscribe(() => { changes += 1; });
  store.openQuickView('');
  assert.equal(store.quickViewStore.getSnapshot().threadId, null);
  assert.equal(changes, 0);
});

test('opening the full conversation closes quick view before routing to the selected thread', () => {
  const store = loadStore();
  store.openQuickView('thread-full');
  const routes = [];
  store.openFullFromQuickView(id => routes.push([id, store.quickViewStore.getSnapshot().threadId]));
  assert.deepEqual(routes, [['thread-full', null]]);
  store.openFullFromQuickView(id => routes.push([id, null]));
  assert.equal(routes.length, 1);
});

test('the review sequence starts at the selected chat and returns focus to its opener after advancing', () => {
  const store = loadStore();
  const opener = { focusCalls: 0, focus() { this.focusCalls += 1; } };
  const dialogButton = { focusCalls: 0, focus() { this.focusCalls += 1; } };
  const queue = [{ threadId: 'first', key: 'first-1' }, { threadId: 'next', key: 'next-1' }];
  const imports = {
    './quick-view-store': store,
    './home-review-queue': { currentReviewQueue: () => queue, subscribeReviewQueue: () => () => {} },
    react: {},
  };
  const output = ts.transpileModule(sequenceSource, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const sequence = {};
  Function('exports', 'require', output)(sequence, (name) => imports[name]);

  sequence.startReviewSequence(opener, 'next');
  assert.equal(store.quickViewStore.getSnapshot().threadId, 'next');
  store.setActiveElement(dialogButton);
  sequence.skipReviewSequence();
  assert.equal(store.quickViewStore.getSnapshot().threadId, 'first');
  sequence.skipReviewSequence();
  assert.equal(store.quickViewStore.getSnapshot().threadId, null);
  store.flushMicrotasks();
  assert.equal(opener.focusCalls, 1);
  assert.equal(dialogButton.focusCalls, 0);

  sequence.startReviewSequence(opener);
  assert.equal(store.quickViewStore.getSnapshot().threadId, 'first');
  sequence.skipReviewSequence();
  assert.equal(store.quickViewStore.getSnapshot().threadId, 'next');
});

test('Quick View and Home agree on the status and completion action of each Home card', () => {
  const cases = [
    [{ state: 'working' }, 'working', false],
    [{ state: 'waiting', request: { kind: 'question' } }, 'waiting', false],
    [{ state: 'waiting', request: { kind: 'approval' }, canComplete: true, failed: true }, 'waiting', false],
    [{ state: 'waiting', canComplete: true }, 'review', true],
    [{ state: 'waiting', canComplete: true, stopped: true }, 'stopped', true],
    [{ state: 'waiting', canComplete: true, interrupted: true }, 'interrupted', true],
    [{ state: 'ended', failed: true }, 'failed', false],
    [{ state: 'ended' }, 'inactive', false],
    [{ state: 'done', stopped: true }, 'done', false],
  ];
  for (const [entry, expected, canComplete] of cases) {
    assert.equal(homeChatStatus(entry), expected);
    assert.equal(quickViewChatStatus(entry, null), expected);
    const shell = { hasPendingApprovals: false, hasPendingUserInput: false, runtime: { status: 'completed' } };
    assert.equal(quickViewChatStatus(entry, shell), expected);
    assert.equal(canMarkChatDone(entry), canComplete);
  }
  assert.equal(chatStatusLabel('waiting', 'en', cases[2][0]), 'Waiting for approval');
});

test('Quick View uses execution status when the chat has no Home card', () => {
  const thread = status => ({ hasPendingApprovals: false, hasPendingUserInput: false, runtime: { status } });
  assert.equal(quickViewChatStatus(null, null), 'inactive');
  assert.equal(quickViewChatStatus(null, thread('failed')), 'failed');
  assert.equal(quickViewChatStatus(null, thread('interrupted')), 'interrupted');
  assert.equal(quickViewChatStatus(null, thread('idle')), 'inactive');
  assert.equal(quickViewChatStatus(null, thread('completed')), 'done');
  assert.equal(quickViewChatStatus(null, thread('running')), 'working');
  assert.equal(quickViewChatStatus(null, { ...thread('running'), hasPendingUserInput: true }), 'waiting');
});

test('quick view keeps T3 DialogPopup and ChatView while exposing state and frame variants', () => {
  assert.match(dialogSource, /<DialogPopup/);
  assert.match(dialogSource, /<ChatView/);
  assert.match(dialogSource, /data-frame-state=\{frameState\}/);
  assert.match(dialogSource, /data-frame-variant=\{frameVariant\}/);
  assert.match(dialogSource, /FRAME_VARIANT_KEY = 'hoh\.quick-view-frame'/);
  assert.match(dialogSource, /=== '2' \? '2' : '1'/, 'variant 1 remains the default');
  assert.match(dialogSource, /role="status">\{frameStatus\}/);
  assert.doesNotMatch(dialogSource, /\[data-slot="sidebar-gap"\]/);
  assert.doesNotMatch(dialogSource, /--quick-view-content-inset/);
});

test('quick view restores upstream T3 lane width and gutters inside a bounded modal viewport', () => {
  assert.match(styles, /var\(--chat-content-max-width\) \+ 6rem/);
  assert.match(styles, /\.hoh-quick-view \.chat-composer-lane/);
  assert.match(styles, /\.hoh-quick-view \[data-chat-canvas\] \.messages-timeline-scroll/);
  assert.match(styles, /env\(safe-area-inset-left\) \+ 3rem/);
  assert.doesNotMatch(styles, /inset-inline-start/);
  assert.match(styles, /padding: 24px/);
  assert.match(styles, /padding: 8px/);
  assert.match(styles, /width: calc\(100% \+ 18px\); margin-inline: -9px/);
  assert.match(styles, /data-frame-variant="1"/);
  assert.match(styles, /data-frame-variant="2"/);
  assert.match(styles, /data-frame-state="working"/);
  assert.match(styles, /data-frame-state="waiting"/);
  assert.match(styles, /\.hoh-quick-view\[data-frame-state="waiting"\] \{ --quick-view-glow: var\(--warning\); \}/);
  assert.match(styles, /hoh-quick-view__actions \{[^}]*flex-wrap: wrap/);
});
