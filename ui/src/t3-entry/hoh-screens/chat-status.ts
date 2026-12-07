import type { OrchestrationV2RunStatus } from '@t3tools/contracts';
import type { HomeEntry } from '../../hoh-host/threads';
import { localized } from './locale.ts';

/** Display order for project summaries, with actionable requests first. */
export const CHAT_STATUSES = ['waiting', 'working', 'review', 'failed', 'interrupted', 'stopped', 'done', 'inactive'] as const;
export type ChatStatus = typeof CHAT_STATUSES[number];
export type HomeChatStatusEntry = Pick<HomeEntry, 'state' | 'request' | 'canComplete' | 'failed' | 'interrupted' | 'stopped'>;

const STATUS_LABELS = {
  waiting: ['Waiting for your answer', 'Ожидает вашего ответа'],
  working: ['Working', 'Работает'],
  review: ['Ready for review', 'Готов к проверке'],
  failed: ['Failed', 'Ошибка'],
  interrupted: ['Interrupted', 'Прерван'],
  stopped: ['Stopped', 'Остановлен'],
  done: ['Done', 'Завершён'],
  inactive: ['Inactive', 'Неактивен'],
} as const satisfies Record<ChatStatus, readonly [string, string]>;

export function chatStatusLabel(status: ChatStatus, locale: string, entry?: Pick<HomeEntry, 'request'> | null): string {
  if (status === 'waiting' && entry?.request?.kind === 'approval') {
    return localized(locale, 'Waiting for approval', 'Ожидает подтверждения');
  }
  const [english, russian] = STATUS_LABELS[status];
  return localized(locale, english, russian);
}

/** Home has the user's review decision and the outcome of the turn displayed on its card. */
export function homeChatStatus(entry: HomeChatStatusEntry): ChatStatus {
  if (entry.request) return 'waiting';
  switch (entry.state) {
    case 'working':
    case 'done':
      return entry.state;
    case 'waiting':
    case 'ended':
      if (entry.failed) return 'failed';
      if (entry.stopped) return 'stopped';
      if (entry.interrupted) return 'interrupted';
      if (entry.state === 'ended') return 'inactive';
      return entry.canComplete ? 'review' : 'waiting';
  }
}

type RuntimeStatus = OrchestrationV2RunStatus | 'idle';
const RUNTIME_CHAT_STATUS = {
  idle: 'inactive',
  preparing: 'working',
  queued: 'working',
  starting: 'working',
  running: 'working',
  waiting: 'working',
  completed: 'done',
  interrupted: 'interrupted',
  failed: 'failed',
  cancelled: 'stopped',
  rolled_back: 'inactive',
} as const satisfies Record<RuntimeStatus, ChatStatus>;

interface ChatStatusShell {
  readonly hasPendingApprovals: boolean;
  readonly hasPendingUserInput: boolean;
  readonly pendingSubagentRequest?: 'approval' | 'user_input' | null;
  readonly runtime: { readonly status: RuntimeStatus } | null;
}

/** Quick View also opens chats outside Home. Use their runtime when there is no Home entry. */
export function quickViewChatStatus(entry: HomeChatStatusEntry | null | undefined, thread: ChatStatusShell | null): ChatStatus {
  if (entry) return homeChatStatus(entry);
  if (thread?.hasPendingApprovals || thread?.hasPendingUserInput || thread?.pendingSubagentRequest) return 'waiting';
  return RUNTIME_CHAT_STATUS[thread?.runtime?.status ?? 'idle'];
}

export function canMarkChatDone(entry: HomeChatStatusEntry): boolean {
  if (entry.state !== 'waiting' || !entry.canComplete) return false;
  const status = homeChatStatus(entry);
  return status === 'review' || status === 'stopped' || status === 'interrupted';
}
