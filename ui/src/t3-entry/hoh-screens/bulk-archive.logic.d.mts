export function reconcileDoneArchiveSelection<T extends { id: string; turnOrdinal: number; projectId: string }>(
  selected: readonly T[],
  currentDone: readonly T[],
): { unchanged: T[]; changed: number };
