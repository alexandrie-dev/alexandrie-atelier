// Durable window-owned thread metadata: the engine exposes no session mutation RPCs yet.
import type { HohStorage } from './host.ts';
import type { OrchestrationV2ThreadOpens, ThreadPullRequestLink } from '@t3tools/contracts';
import type { SessionListResult } from '../../../protocol/core.ts';
import type { WorktreeCheckout } from './engine.ts';
import { THREAD_METADATA_CORRUPT_BACKUP_KEY, STORAGE_WARNING_EVENT } from './local-transfer.ts';
type SessionSideChat = NonNullable<SessionListResult['sessions'][number]['sideChat']>;

export const THREAD_METADATA_KEY = 'hoh-host.thread-metadata.v1';

export interface ThreadOrganization {
  lastVisitedAt: number | null;
  opens: OrchestrationV2ThreadOpens | null;
  settledOverride: 'settled' | 'active' | null;
  settledAt: number | null;
  unsettledAt: number | null;
  snoozedUntil: number | null;
  snoozedAt: number | null;
  lastSnoozeWakeAt: number | null;
  autoSettleDisabledAt: number | null;
  activeOrderKey: string | null;
  tags: readonly string[];
}

export interface ThreadMetadata extends Partial<ThreadOrganization> {
  title?: string;
  titleBaseSeq?: number;
  sideChat?: SessionSideChat;
  pinnedAt?: number | null;
  pinOrderKey?: string | null;
  archivedAt?: number | null;
  promptTimes?: Record<string, number>;
  stopTimes?: Record<string, number>;
  appliedProjectTrust?: { cwd: string; executor: string } | null;
  worktree?: ThreadWorktree;
  pullRequests?: readonly ThreadPullRequestLink[];
  durabilityWarning?: { state: 'unsaved' | 'interrupted'; fromSeq: number; throughSeq: number } | null;
}

export interface ThreadWorktree extends WorktreeCheckout {
  readonly projectId: string;
  readonly projectRoot: string;
  readonly baseRef?: string;
  readonly removed?: true;
  readonly ownerThreadId?: string;
}

export function readThreadWorktree(value: unknown): ThreadWorktree | null {
  if (!value || typeof value !== 'object') return null;
  const entry = value as Partial<ThreadWorktree>;
  const absolute = (field: unknown) => typeof field === 'string' && field.startsWith('/') && field.length <= 4096;
  const identity = (field: unknown) => typeof field === 'string' && /^\d+:\d+$/.test(field);
  return typeof entry.projectId === 'string' && entry.projectId.length > 0
    && absolute(entry.path) && absolute(entry.projectRoot) && entry.path !== entry.projectRoot
    && identity(entry.repositoryId) && identity(entry.checkoutId)
    && (entry.branch === null || typeof entry.branch === 'string')
    && (entry.baseRef === undefined || typeof entry.baseRef === 'string')
    && (entry.removed === undefined || entry.removed === true)
    && (entry.ownerThreadId === undefined || (typeof entry.ownerThreadId === 'string' && entry.ownerThreadId.length > 0))
    ? entry as ThreadWorktree : null;
}

export function readDurabilityWarning(value: unknown): ThreadMetadata['durabilityWarning'] {
  if (!value || typeof value !== 'object') return null;
  const warning = value as Record<string, unknown>;
  return (warning.state === 'unsaved' || warning.state === 'interrupted')
    && Number.isSafeInteger(warning.fromSeq) && Number.isSafeInteger(warning.throughSeq)
    && (warning.fromSeq as number) >= 0 && (warning.throughSeq as number) >= (warning.fromSeq as number)
    ? { state: warning.state, fromSeq: warning.fromSeq as number, throughSeq: warning.throughSeq as number }
    : null;
}

export const threadTag = (value: unknown) => {
  const tag = typeof value === 'string' ? value.trim() : '';
  return tag && tag.length <= 64 && !/[\p{Cc}]/u.test(tag) ? tag : null;
};

export function readThreadOrganization(value: Partial<ThreadOrganization>): ThreadOrganization {
  const date = (field: unknown) => typeof field === 'number' && Math.abs(field) <= 8.64e15 ? field : null;
  const opens = value.opens;
  return {
    lastVisitedAt: date(value.lastVisitedAt),
    opens: opens && date(opens.openedAt) !== null && Number.isFinite(opens.score) && opens.score >= 0
      && Array.isArray(opens.picks) && opens.picks.length <= 3
      && opens.picks.every(pick => typeof pick?.query === 'string' && pick.query.length <= 32 && date(pick.at) !== null)
      ? opens : null,
    settledOverride: value.settledOverride === 'settled' || value.settledOverride === 'active' ? value.settledOverride : null,
    settledAt: date(value.settledAt),
    unsettledAt: date(value.unsettledAt),
    snoozedUntil: date(value.snoozedUntil),
    snoozedAt: date(value.snoozedAt),
    lastSnoozeWakeAt: date(value.lastSnoozeWakeAt),
    autoSettleDisabledAt: date(value.autoSettleDisabledAt),
    activeOrderKey: typeof value.activeOrderKey === 'string' ? value.activeOrderKey.trim() || null : null,
    tags: Array.isArray(value.tags) ? [...new Set(value.tags.map(threadTag).filter(tag => tag !== null))] : [],
  };
}

export class ThreadMetadataStore {
  private readonly pending = new Map<string, ThreadMetadata>();
  private cached?: { raw: string | null; entries: Readonly<Record<string, ThreadMetadata>> };
  constructor(private readonly storage: HohStorage | null) {}
  private warn(message: string) {
    const target = globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string };
    target.__HOH_STORAGE_WARNING__ = message;
    try { globalThis.dispatchEvent(new CustomEvent(STORAGE_WARNING_EVENT, { detail: { message } })); } catch { /* diagnostic page reads the current warning */ }
  }
  private preserveDamaged(raw: string): void {
    const saved = this.storage?.getItem(THREAD_METADATA_CORRUPT_BACKUP_KEY);
    if (saved === null) this.storage!.setItem(THREAD_METADATA_CORRUPT_BACKUP_KEY, raw);
    else if (saved !== raw) throw new Error('Damaged conversation settings were kept, but the backup slot already contains different data.');
    const message = 'Atelier found damaged conversation settings. The original bytes were kept in Settings → Storage; new changes can now be saved.';
    const target = globalThis as typeof globalThis & { __HOH_STORAGE_WARNING__?: string };
    target.__HOH_STORAGE_WARNING__ = message;
    try { globalThis.dispatchEvent(new CustomEvent(STORAGE_WARNING_EVENT, { detail: { message } })); } catch { /* the warning remains available on Home */ }
  }
  private read(): Readonly<Record<string, ThreadMetadata>> {
    if (!this.storage) throw new Error('Conversation settings cannot be saved on this device.');
    const raw = this.storage.getItem(THREAD_METADATA_KEY);
    if (this.cached && this.cached.raw === raw) return this.cached.entries;
    let value: unknown = {};
    if (raw !== null) {
      try { value = JSON.parse(raw); }
      catch {
        this.preserveDamaged(raw);
        return Object.create(null);
      }
      if (!value || typeof value !== 'object' || Array.isArray(value)) {
        this.preserveDamaged(raw);
        return Object.create(null);
      }
    }
    const entries = Object.assign(Object.create(null), value);
    this.cached = { raw, entries };
    return entries;
  }
  /** A failed read is distinct from a profile with no saved chat metadata. */
  readInventory(): Record<string, ThreadMetadata> | undefined {
    if (!this.storage) return Object.create(null);
    try { return this.read(); } catch { return undefined; }
  }
  get(id: string): ThreadMetadata {
    try { return structuredClone({ ...this.read()[id] }); } catch { return {}; }
  }
  hasOtherWorktree(path: string, ownerId: string): boolean {
    const matches = ([id, metadata]: [string, ThreadMetadata]) => {
      const worktree = readThreadWorktree(metadata.worktree);
      return id !== ownerId && worktree?.path === path && !worktree.removed;
    };
    return Object.entries(this.read()).some(matches) || [...this.pending].some(matches);
  }
  update(id: string, patch: ThreadMetadata): ThreadMetadata {
    this.pending.set(id, { ...this.pending.get(id), ...patch });
    try {
      const all = Object.assign(Object.create(null), this.read());
      const next = { ...structuredClone(all[id]), ...this.pending.get(id) };
      all[id] = next;
      this.storage!.setItem(THREAD_METADATA_KEY, JSON.stringify(all));
      this.pending.delete(id);
      return next;
    } catch {
      this.warn('Atelier could not save conversation settings. Retry saving window data before closing to keep the change.');
      throw new Error('Conversation settings could not be saved on this device.');
    }
  }
  retryPending(): string[] {
    if (!this.pending.size) return [];
    try {
      const all = Object.assign(Object.create(null), this.read());
      const changed: string[] = [];
      for (const [id, patch] of this.pending) { all[id] = { ...all[id], ...patch }; changed.push(id); }
      this.storage!.setItem(THREAD_METADATA_KEY, JSON.stringify(all));
      this.pending.clear();
      return changed;
    } catch {
      this.warn('Atelier could not save conversation settings. Retry saving window data before closing to keep the change.');
      throw new Error('Conversation settings could not be saved on this device.');
    }
  }
}
