import type { HomeEntry } from '../../hoh-host/threads';
import { homeChatStatus, type HomeChatStatusEntry } from './chat-status.ts';

export function reviewStartedAt(entry: HomeEntry): number {
  return entry.request ? entry.requestStartedAt ?? entry.startedAt : entry.doneAt ?? entry.startedAt;
}

export function isHomeReviewEntry(entry: HomeChatStatusEntry): boolean {
  return entry.request !== undefined || homeChatStatus(entry) === 'review';
}

export function homeReviewEntries<T extends HomeEntry>(entries: readonly T[]): T[] {
  return entries.filter(entry => entry.pinnedAt == null && isHomeReviewEntry(entry))
    .sort((left, right) => reviewStartedAt(left) - reviewStartedAt(right) || left.id.localeCompare(right.id));
}

/** Keep the old queue slot when its selected item disappears; clamp to the previous neighbor at the end. */
export function reviewSelection<T extends { id: string }>(entries: readonly T[], selected: string | undefined, previousIndex: number) {
  if (!entries.length) return { index: 0, selectedId: undefined };
  const found = selected === undefined ? -1 : entries.findIndex(entry => entry.id === selected);
  const index = found >= 0 ? found : Math.min(Math.max(0, previousIndex), entries.length - 1);
  return { index, selectedId: entries[index].id };
}

interface QueueHost {
  projectEntries(): HomeEntry[];
  subscribe(listener: () => void): () => void;
}

function queueHost() {
  return (globalThis as { __HOH_HOME__?: QueueHost }).__HOH_HOME__;
}

export function currentReviewQueue() {
  return homeReviewEntries(queueHost()?.projectEntries() ?? []).map(entry => ({
    threadId: entry.id,
    key: JSON.stringify([entry.id, entry.turnOrdinal, entry.request?.id ?? null]),
  }));
}

export type ReviewQueueItem = ReturnType<typeof currentReviewQueue>[number];

export function subscribeReviewQueue(listener: () => void): () => void {
  return queueHost()?.subscribe(listener) ?? (() => {});
}
