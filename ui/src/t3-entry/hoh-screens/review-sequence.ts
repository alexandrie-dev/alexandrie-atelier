import { useSyncExternalStore } from 'react';
import { currentReviewQueue, subscribeReviewQueue, type ReviewQueueItem } from './home-review-queue';
import {
  closeQuickView, openQuickView, quickViewStore, type QuickViewFocusTarget,
} from './quick-view-store';

interface ReviewSequenceState {
  readonly threadId: string | null;
}

interface Run {
  current: ReviewQueueItem;
  opened: Set<string>;
  skipped: Set<string>;
  returnFocus: QuickViewFocusTarget;
  opening: boolean;
  unsubscribe: () => void;
}

const INACTIVE: ReviewSequenceState = Object.freeze({ threadId: null });
const listeners = new Set<() => void>();
let state = INACTIVE;
let active: Run | undefined;

const getState = () => state;
const getServerState = () => INACTIVE;

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function publish(next: ReviewSequenceState): void {
  if (state.threadId === next.threadId) return;
  state = next;
  for (const listener of listeners) listener();
}

function stop(run: Run): void {
  if (active !== run) return;
  active = undefined;
  run.unsubscribe();
  publish(INACTIVE);
}

function openItem(run: Run, item: ReviewQueueItem): void {
  run.current = item;
  run.opened.add(item.key);
  run.opening = true;
  try {
    openQuickView(item.threadId, run.returnFocus);
  } finally {
    run.opening = false;
  }
  if (active !== run) return;
  if (quickViewStore.getSnapshot().threadId !== item.threadId) {
    stop(run);
    return;
  }
  publish(Object.freeze({ threadId: item.threadId }));
  refresh(run);
}

function advance(run: Run): void {
  const next = currentReviewQueue().find(item =>
    !run.opened.has(item.key) && !run.skipped.has(item.threadId));
  if (next) {
    openItem(run, next);
  } else {
    const dialog = quickViewStore.getSnapshot();
    stop(run);
    if (quickViewStore.getSnapshot() === dialog) closeQuickView();
  }
}

function refresh(run: Run): void {
  if (active !== run || run.opening) return;
  if (!currentReviewQueue().some(item => item.key === run.current.key)) advance(run);
}

export function startReviewSequence(returnFocus: QuickViewFocusTarget, threadId?: string): void {
  const queue = currentReviewQueue();
  const first = threadId === undefined ? queue[0] : queue.find(item => item.threadId === threadId);
  if (!first) {
    // The chosen card may have left the live queue before its click was handled.
    if (threadId !== undefined) openQuickView(threadId, returnFocus);
    return;
  }
  if (active) stop(active);
  const run: Run = {
    current: first, opened: new Set(), skipped: new Set(), returnFocus, opening: true,
    unsubscribe: () => {},
  };
  active = run;
  const stopWatchingQueue = subscribeReviewQueue(() => refresh(run));
  const stopWatchingQuickView = quickViewStore.subscribe(() => {
    // The shared dialog broadcasts manual openings as well as dismissals and full navigation.
    if (!run.opening) stop(run);
  });
  run.unsubscribe = () => {
    stopWatchingQueue();
    stopWatchingQuickView();
  };
  openItem(run, first);
}

export function skipReviewSequence(): void {
  const run = active;
  if (!run || run.opening) return;
  // Skips affect this review pass only. The host keeps all work for this chat pending.
  run.skipped.add(run.current.threadId);
  advance(run);
}

export function useReviewSequence(): ReviewSequenceState {
  return useSyncExternalStore(subscribe, getState, getServerState);
}
