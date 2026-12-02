export const STORAGE_KEY = 'hoh-host.projects.v1';
export const STORAGE_CORRUPT_BACKUP_KEY = 'hoh-host.projects.corrupt.v1';
export const THREAD_METADATA_KEY = 'hoh-host.thread-metadata.v1';
export const THREAD_METADATA_CORRUPT_BACKUP_KEY = 'hoh-host.thread-metadata.corrupt.v1';
export const TRANSFER_PENDING_KEY = 'hoh-host.transfer-pending.v1';
export const STORAGE_WARNING_EVENT = 'hoh-host.storage-warning';
export const WINDOW_DATA_KEYS = [STORAGE_KEY, THREAD_METADATA_KEY, STORAGE_CORRUPT_BACKUP_KEY, THREAD_METADATA_CORRUPT_BACKUP_KEY] as const;

export interface TransferStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export const WINDOW_TRANSFER_FORMAT = 'alexandrie-atelier-window-data';
export const WINDOW_TRANSFER_VERSION = 1;

/** Merge project records from another window without letting an old snapshot win. */
export function mergeProjectSnapshots<T extends { id?: unknown; updatedAt?: unknown }>(latest: unknown, local: readonly T[]): T[] {
  const merged = new Map<string, T>();
  const add = (value: unknown) => {
    if (!value || typeof value !== 'object' || typeof (value as T).id !== 'string') return;
    const record = value as T;
    const id = record.id as string;
    const previous = merged.get(id);
    const at = Number(record.updatedAt) || 0;
    const previousAt = Number(previous?.updatedAt) || 0;
    if (!previous || at >= previousAt) merged.set(id, record);
  };
  if (Array.isArray(latest)) for (const value of latest) add(value);
  for (const value of local) add(value);
  return [...merged.values()];
}

/** Commits one marker first; recovery can finish a partially applied import after a crash. */
export function commitWindowTransfer(storage: TransferStorage, entries: readonly (readonly [string, string])[]) {
  const keys = new Set<string>();
  if (!entries.length || entries.some(([key]) => !WINDOW_DATA_KEYS.includes(key as typeof WINDOW_DATA_KEYS[number]) || keys.has(key) || !keys.add(key))) {
    throw new Error('The selected file contains unsupported window data.');
  }
  if (storage.getItem(TRANSFER_PENDING_KEY) !== null) throw new Error('A previous import is still waiting to finish. Restart Atelier before importing again.');
  for (const [key] of entries) if (storage.getItem(key) !== null) {
    throw new Error('Import stopped because this profile already has window data. Existing data was not changed.');
  }
  storage.setItem(TRANSFER_PENDING_KEY, JSON.stringify({ format: WINDOW_TRANSFER_FORMAT, version: WINDOW_TRANSFER_VERSION, entries }));
  applyPendingWindowTransfer(storage);
}

/** Idempotent boot-time completion. A conflicting value is never replaced. */
export function applyPendingWindowTransfer(storage: TransferStorage): boolean {
  const pending = storage.getItem(TRANSFER_PENDING_KEY);
  if (pending === null) return false;
  const data = JSON.parse(pending) as { format?: unknown; version?: unknown; entries?: unknown };
  if (data?.format !== WINDOW_TRANSFER_FORMAT || data.version !== WINDOW_TRANSFER_VERSION || !Array.isArray(data.entries) || !data.entries.length
    || data.entries.length > WINDOW_DATA_KEYS.length) throw new Error('The pending data transfer is invalid.');
  const entries = data.entries as unknown[];
  const seen = new Set<string>();
  for (const value of entries) {
    if (!Array.isArray(value) || value.length !== 2 || typeof value[0] !== 'string' || typeof value[1] !== 'string'
      || !WINDOW_DATA_KEYS.includes(value[0] as typeof WINDOW_DATA_KEYS[number]) || seen.has(value[0])) {
      throw new Error('The pending data transfer is invalid.');
    }
    seen.add(value[0]);
  }
  for (const [key, value] of entries as [string, string][]) {
    const current = storage.getItem(key);
    if (current !== null && current !== value) throw new Error('The pending data transfer found existing profile data and did not replace it.');
  }
  for (const [key, value] of entries as [string, string][]) if (storage.getItem(key) === null) storage.setItem(key, value);
  storage.removeItem(TRANSFER_PENDING_KEY);
  return true;
}
