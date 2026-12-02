/** Keep only the selected chat revisions that are still Done after confirmation. */
export function reconcileDoneArchiveSelection(selected, currentDone) {
  const currentById = new Map(currentDone.map((entry) => [entry.id, entry]));
  const unchanged = selected.filter((entry) => {
    const current = currentById.get(entry.id);
    return current?.turnOrdinal === entry.turnOrdinal && current.projectId === entry.projectId;
  });
  return { unchanged, changed: selected.length - unchanged.length };
}
