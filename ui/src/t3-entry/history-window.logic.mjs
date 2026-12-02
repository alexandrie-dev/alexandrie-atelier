/** Locate the selected target row in projected history without exposing newer live rows. */
export function addressedWindowEnd(rows, entryId) {
  return rows.findIndex(({ item, sourceItemId }) =>
    String(item.id) === entryId ||
    ("messageId" in item && item.messageId === entryId) ||
    sourceItemId === entryId,
  );
}

/** Async page results belong only to the selection that started their request. */
export function isCurrentHistoryNavigation(currentKey, requestKey) {
  return currentKey === requestKey;
}

/** Use the addressed fragment's cursor only for that same target; preserve the live cursor. */
export function addressedWindowCursor(history, entryId) {
  return history.windowTarget === entryId ? history.windowCursor : history.historyCursor;
}

/** A citation window is keyed by the original assistant message id. */
export function addressedCitationTarget(messageId) {
  return messageId;
}

/** Live snapshots replace the main history cursor but must retain an open addressed window. */
export function preserveAddressedWindow(previousHistory, nextHistory) {
  return {
    ...nextHistory,
    windowTarget: previousHistory.windowTarget,
    windowCursor: previousHistory.windowCursor,
    windowHasMore: previousHistory.windowHasMore,
    windowLoading: previousHistory.windowLoading,
    windowError: previousHistory.windowError,
    windowItems: previousHistory.windowItems,
  };
}

/** A bounded live snapshot must not persist older target-only rows as a contiguous history. */
export function addressedWindowGapIds(windowItems, liveCursor) {
  if (!/^\d+$/.test(liveCursor ?? "")) return new Set();
  const boundary = Number(liveCursor);
  return new Set(windowItems.filter(({ item }) => item.ordinal < boundary).map(({ sourceItemId }) => String(sourceItemId)));
}
