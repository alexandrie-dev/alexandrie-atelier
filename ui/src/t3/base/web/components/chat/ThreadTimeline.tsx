import type { ScopedThreadRef } from "@t3tools/contracts";
import { type ComponentProps, use, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { T } from "gt-react";
import { useRouter } from "@tanstack/react-router";
import { withoutAssistantCitationHash } from "../../lib/assistantCitationNavigation";
import { useIncrementalTimelineEntries } from "../../hooks/useIncrementalTimelineEntries";
import type { TimelineEntriesInput, TimelineEntry } from "../../session-logic";
import { useTimelineVisibleTurnItems } from "../../state/entities";
import {
  peekRememberedThreadTimeline,
  rememberReadyThreadTimeline,
  resolveThreadSwitchTimeline,
  timelineHasEphemeralPreviewUrls,
} from "../ChatView.logic";
import { MessagesTimeline } from "./MessagesTimeline";
import { ThreadFindTimelineContext } from "./ThreadFindProvider";
import { Button } from "../ui/button";
import { addressedCitationTarget, addressedWindowEnd } from "../../../../../t3-entry/history-window.logic.mjs";
import { addressedTurnEnd } from "../../../../../hoh-host/history-window-range";
import { readTimelinePosition, rememberTimelinePosition } from "./timelineScrollAnchoring";

/**
 * The timeline with the streamed text. ChatView reads the thread through its quiet
 * atoms, which hold through text deltas; this reads the live turn items, so a
 * reasoning delta re-renders the timeline without re-rendering ChatView. Streamed
 * assistant text reaches only its own row, through useAssistantMessageText.
 */
export function ThreadTimeline({
  threadDetailRef,
  entriesInput,
  draftEntries,
  activeThreadKey,
  syncing,
  detailLoading,
  ...timelineProps
}: Omit<ComponentProps<typeof MessagesTimeline>, "timelineEntries"> & {
  /** Null until the thread's detail may load; see resolveThreadDetailRef. */
  threadDetailRef: ScopedThreadRef | null;
  entriesInput: Omit<TimelineEntriesInput, "visibleTurnItems">;
  /** A local draft's optimistic rows; null for a server thread. */
  draftEntries: ReadonlyArray<TimelineEntry> | null;
  activeThreadKey: string | null;
  syncing: boolean;
  detailLoading: boolean;
}) {
  const visibleTurnItems = useTimelineVisibleTurnItems(threadDetailRef);
  const find = use(ThreadFindTimelineContext);
  const [liveWindowBoundary, setLiveWindowBoundary] = useState<{ readonly threadKey: string; readonly ordinal: number } | null>(null);
  const liveBoundaryOrdinal = liveWindowBoundary?.threadKey === activeThreadKey
    ? liveWindowBoundary.ordinal
    : null;
  const router = useRouter();
  const [dismissedRestoreKey, setDismissedRestoreKey] = useState<string | null>(null);
  const [dismissedCitationKey, setDismissedCitationKey] = useState<string | null>(null);
  const citationRequest = timelineProps.citationRequest?.key === dismissedCitationKey
    ? null
    : timelineProps.citationRequest;
  const citationMessageId = citationRequest?.citation.messageId;
  const returnToLatest = () => {
    if (activeThreadKey && rememberedPosition && rememberedMessageId !== null) {
      rememberTimelinePosition(activeThreadKey, { ...rememberedPosition, atEnd: true }, true);
      setDismissedRestoreKey(`${activeThreadKey}:${rememberedMessageId}`);
    }
    if (citationRequest) {
      setDismissedCitationKey(citationRequest.key);
      const current = router.state.location.href;
      const href = withoutAssistantCitationHash(current);
      if (href !== current) void router.navigate({ href, replace: true, resetScroll: false });
    }
    find?.returnToLatest();
  };
  const citedEntryId = timelineProps.citationHistory?._tag === "found" && citationMessageId
    ? addressedCitationTarget(citationMessageId)
    : null;
  const requestedCitationEntryId = citationMessageId
    ? addressedCitationTarget(citationMessageId)
    : null;
  // Restore only the position saved when entering this chat. Scrolling updates
  // position memory too, but must never start a new addressed navigation.
  const rememberedPosition = useMemo(
    () => activeThreadKey ? readTimelinePosition(activeThreadKey) : undefined,
    [activeThreadKey],
  );
  // A folded work log is a local row. Its parent prompt can locate an older
  // turn, while the list still restores the exact disclosure and pixel offset.
  const rememberedMessageId = rememberedPosition?.atEnd !== false
    ? null
    : rememberedPosition.rowId.startsWith("turn-fold:")
      ? rememberedPosition.fallbackRowId ?? null
      : rememberedPosition.rowId;
  const attemptedPositionRestore = useRef(new Set<string>());
  const rememberedMessageIsVisible = rememberedMessageId !== null && visibleTurnItems.some(({ item }) =>
    item.id === rememberedMessageId || item.messageId === rememberedMessageId || item.sourceItemId === rememberedMessageId,
  );
  const rememberedAddressSettled = rememberedMessageId !== null &&
    timelineProps.historyControls?.windowTarget === rememberedMessageId &&
    timelineProps.historyControls.windowLoading !== true &&
    (timelineProps.historyControls.windowError != null || timelineProps.historyControls.windowHasMore === false);
  useEffect(() => {
    const restoreKey = activeThreadKey && rememberedMessageId !== null
      ? `${activeThreadKey}:${rememberedMessageId}`
      : null;
    if (
      // The provisional tail can paint while the ordered journal is still being restored.
      // An addressed request at that point can time out waiting for the same replay.
      syncing || !find || rememberedMessageId === null || rememberedMessageIsVisible ||
      visibleTurnItems.length === 0 || find.historyWindowEntryId !== null || !timelineProps.historyControls ||
      restoreKey === null || attemptedPositionRestore.current.has(restoreKey)
    ) return;
    attemptedPositionRestore.current.add(restoreKey);
    find.setHistoryWindowEntryId(rememberedMessageId);
    void timelineProps.historyControls.onLoadEarlier(rememberedMessageId);
  }, [activeThreadKey, find, rememberedMessageId, rememberedMessageIsVisible, syncing, visibleTurnItems.length, timelineProps.historyControls]);
  useEffect(() => {
    if (!find || rememberedMessageId === null || find.historyWindowEntryId !== rememberedMessageId || !rememberedMessageIsVisible) return;
    find.setNavigationReady(true);
    find.registerReturnToLatest(() => timelineProps.listRef?.current?.scrollToEnd({ animated: true }));
  }, [find, rememberedMessageId, rememberedMessageIsVisible, timelineProps.listRef]);
  useEffect(() => {
    if (!find || requestedCitationEntryId === null) return;
    const index = addressedWindowEnd(visibleTurnItems, requestedCitationEntryId);
    const rowOrdinal = index >= 0 ? visibleTurnItems[index]?.item.ordinal : undefined;
    const isInLiveWindow = rowOrdinal !== undefined &&
      (liveBoundaryOrdinal === null || rowOrdinal >= liveBoundaryOrdinal);
    if (!isInLiveWindow) find.setHistoryWindowEntryId(requestedCitationEntryId);
  }, [find, requestedCitationEntryId, visibleTurnItems, liveBoundaryOrdinal]);
  useEffect(() => {
    if (!find) return;
    if (citedEntryId !== null && find.historyWindowEntryId === citedEntryId) {
      find.setNavigationReady(true);
      find.registerReturnToLatest(() => timelineProps.listRef?.current?.scrollToEnd({ animated: true }));
    }
  }, [citedEntryId, find, timelineProps.listRef]);
  // A stale saved row must not replace the live history controls with an empty window.
  const windowEntryId = rememberedAddressSettled && !rememberedMessageIsVisible &&
    find?.historyWindowEntryId === rememberedMessageId ? null : find?.historyWindowEntryId ?? null;
  const liveCursorOrdinal = /^\d+$/.test(timelineProps.historyControls?.historyCursor ?? "")
    ? Number(timelineProps.historyControls?.historyCursor)
    : null;
  useEffect(() => {
    if (
      windowEntryId !== null &&
      activeThreadKey !== null &&
      liveBoundaryOrdinal === null &&
      visibleTurnItems.length > 0
    )
      setLiveWindowBoundary({ threadKey: activeThreadKey, ordinal: visibleTurnItems[0]!.item.ordinal });
  }, [windowEntryId, activeThreadKey, liveBoundaryOrdinal, visibleTurnItems]);
  useEffect(() => {
    if (
      windowEntryId === null &&
      liveWindowBoundary?.threadKey === activeThreadKey &&
      liveBoundaryOrdinal !== null &&
      liveCursorOrdinal !== null &&
      liveCursorOrdinal < liveBoundaryOrdinal
    )
      setLiveWindowBoundary({ threadKey: activeThreadKey!, ordinal: liveCursorOrdinal });
  }, [windowEntryId, activeThreadKey, liveWindowBoundary, liveBoundaryOrdinal, liveCursorOrdinal]);
  const windowEnd = windowEntryId === null ? -1 : addressedWindowEnd(visibleTurnItems, windowEntryId);
  // The incremental projection uses array identity to detect new history during render.
  const timelineItems = useMemo(() => {
    if (windowEnd >= 0) return visibleTurnItems.slice(0, addressedTurnEnd(visibleTurnItems, windowEnd));
    if (liveBoundaryOrdinal === null) return visibleTurnItems;
    return visibleTurnItems.filter(({ item }) => item.ordinal >= liveBoundaryOrdinal);
  }, [visibleTurnItems, windowEnd, liveBoundaryOrdinal]);
  const liveHistoryControls = timelineProps.historyControls;
  const windowHistoryControls = windowEntryId !== null && liveHistoryControls
    ? {
        ...liveHistoryControls,
        hasMoreHistory: windowEnd >= 0 && liveHistoryControls.windowTarget === windowEntryId && liveHistoryControls.windowHasMore === true,
        loading: windowEnd >= 0 && liveHistoryControls.windowTarget === windowEntryId && liveHistoryControls.windowLoading === true,
        error: windowEnd >= 0 && liveHistoryControls.windowTarget === windowEntryId ? liveHistoryControls.windowError ?? null : null,
        onLoadEarlier: () => liveHistoryControls.onLoadEarlier(windowEntryId),
      }
    : liveHistoryControls;
  const serverEntries = useIncrementalTimelineEntries(
    windowEntryId !== null
      ? `${activeThreadKey}:history-window:${windowEntryId}`
      : liveBoundaryOrdinal === null
        ? activeThreadKey
        : `${activeThreadKey}:live-window:${liveBoundaryOrdinal}`,
    {
    ...entriesInput,
    visibleTurnItems: timelineItems,
  });
  const entries = draftEntries ?? serverEntries;
  const displayedEntries = resolveThreadSwitchTimeline({
    loading: entries.length === 0 && syncing,
    activeThreadKey,
    nextEntries: entries,
    rememberedForActive: peekRememberedThreadTimeline<typeof entries>(activeThreadKey),
  });
  // oxlint-disable-next-line t3code/no-unreasoned-state-sync -- stores the committed ready timeline in the module-level cache used during thread switches
  useLayoutEffect(() => {
    if (detailLoading || entries.length === 0 || timelineHasEphemeralPreviewUrls(entries)) {
      return;
    }
    rememberReadyThreadTimeline({ threadKey: activeThreadKey, entries });
  }, [activeThreadKey, detailLoading, entries]);
  return (
    <>
      {windowEnd >= 0 ? (
        <div role="status" className="flex shrink-0 items-center justify-center gap-2 border-b border-border/60 bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground">
          <span><T>Showing an earlier chat fragment.</T></span>
          <Button size="xs" variant="ghost" onClick={returnToLatest}>
            <T>Return to latest</T>
          </Button>
        </div>
      ) : null}
      <MessagesTimeline
        {...timelineProps}
        citationRequest={citationRequest}
        {...(windowHistoryControls ? { historyControls: windowHistoryControls } : {})}
        deferPositionRestore={rememberedMessageId !== null && !rememberedMessageIsVisible && !rememberedAddressSettled &&
          dismissedRestoreKey !== `${activeThreadKey}:${rememberedMessageId}`}
        syncing={syncing}
        timelineEntries={displayedEntries}
      />
    </>
  );
}
