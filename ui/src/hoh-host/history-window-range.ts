type HistoryRow = {
  readonly sourceThreadId: string;
  readonly item: { readonly runId?: unknown };
};

/** Include a bounded remainder of the matched turn below the selected row. */
export function addressedTurnEnd(rows: ReadonlyArray<HistoryRow>, target: number): number {
  const found = rows[target];
  let end = target + 1;
  if (!found?.item.runId) return end;
  const limit = Math.min(rows.length, end + 32);
  while (end < limit) {
    const next = rows[end];
    if (!next || next.sourceThreadId !== found.sourceThreadId || next.item.runId !== found.item.runId) break;
    end++;
  }
  return end;
}
