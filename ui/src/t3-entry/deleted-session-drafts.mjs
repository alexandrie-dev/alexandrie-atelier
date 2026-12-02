/** IDs whose session deletion was confirmed; lineage alone is not deletion evidence. */
export function confirmedDeletedSessionIds(targetId, selectedIds) {
  return new Set(selectedIds?.size ? selectedIds : [targetId]);
}
