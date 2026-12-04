import type { MessageId, RunId } from "@t3tools/contracts";

export interface TimelineRunObservation {
  readonly threadKey: string | null;
  readonly hydrated: boolean;
  readonly runId: RunId | null;
}

export function observeTimelineRun(
  previous: TimelineRunObservation | null,
  input: TimelineRunObservation & {
    readonly queued: boolean;
    readonly messageId: MessageId | null;
  },
): { observation: TimelineRunObservation; anchorMessageId: MessageId | null } {
  const observation = {
    threadKey: input.threadKey,
    hydrated: input.hydrated,
    runId: input.queued ? null : input.runId,
  };
  if (previous?.threadKey !== input.threadKey || !previous.hydrated) {
    return { observation, anchorMessageId: null };
  }
  if (
    !input.hydrated ||
    input.runId === null ||
    input.queued ||
    previous.runId === input.runId ||
    input.messageId === null
  ) {
    return { observation: previous, anchorMessageId: null };
  }
  return { observation, anchorMessageId: input.messageId };
}
import type { RunAttemptId } from "@t3tools/contracts";

// Match the titlebar fade inset so draft promotion preserves the first row's position.
export const CHAT_TIMELINE_ANCHOR_OFFSET = 24;

export type TimelineScrollMode = "following-end" | "anchoring-new-turn" | "free-scrolling";

interface TimelineListMeasurementState {
  readonly data: readonly unknown[];
  readonly scroll: number;
  readonly scrollLength: number;
  readonly positionAtIndex: (index: number) => number | undefined;
  readonly sizeAtIndex: (index: number) => number | undefined;
}

function getRowBottom(state: TimelineListMeasurementState, index: number): number | null {
  const top = state.positionAtIndex(index);
  const height = state.sizeAtIndex(index);
  if (
    typeof top !== "number" ||
    typeof height !== "number" ||
    !Number.isFinite(top) ||
    !Number.isFinite(height)
  ) {
    return null;
  }

  return top + Math.max(1, height);
}

/**
 * The list's own content length includes the composer inset spacer, so this
 * measures from the last row instead. Unknown row positions or an unmeasured
 * viewport counts as fitting.
 */
export function timelineContentOverflowsViewport(
  state: TimelineListMeasurementState | undefined,
  input: { readonly composerInset: number; readonly anchorOffset: number },
): boolean {
  if (!state || !state.data || state.data.length === 0) {
    return false;
  }
  const scrollLength = state.scrollLength;
  if (typeof scrollLength !== "number" || !Number.isFinite(scrollLength) || scrollLength <= 0) {
    return false;
  }
  const lastIndex = state.data.length - 1;
  // Overflow can use an unmeasured tail's lower bound.
  const lastTop = state.positionAtIndex(lastIndex);
  const lastBottom =
    getRowBottom(state, lastIndex) ??
    (typeof lastTop === "number" && Number.isFinite(lastTop) ? lastTop + 1 : null);
  if (lastBottom === null) {
    return false;
  }
  const visibleScrollLength = Math.max(0, scrollLength - input.composerInset - input.anchorOffset);
  return lastBottom > visibleScrollLength;
}

export function resolveDisclosureRevealScrollDelta({
  rowTop,
  rowBottom,
  viewportTop,
  viewportBottom,
  composerOverlayHeight,
  anchorOffset,
}: {
  readonly rowTop: number;
  readonly rowBottom: number;
  readonly viewportTop: number;
  readonly viewportBottom: number;
  readonly composerOverlayHeight: number;
  readonly anchorOffset: number;
}): number {
  const hiddenBelow = rowBottom - (viewportBottom - composerOverlayHeight);
  if (!(hiddenBelow > 0)) return 0;
  const roomAbove = rowTop - (viewportTop + anchorOffset);
  return Math.max(0, Math.min(hiddenBelow, roomAbove));
}

export interface RememberedTimelinePosition {
  readonly rowId: string;
  readonly fallbackRowId?: string;
  readonly offsetWithinRow: number;
  readonly atEnd: boolean;
  readonly disclosures?: {
    readonly runs: ReadonlySet<RunId>;
    readonly workGroups: ReadonlySet<string>;
    readonly attempts: ReadonlySet<RunAttemptId>;
    readonly workGroupState: {
      scrollPositions: Map<string, { readonly entryId: string; readonly offset: number }>;
      expandedEntries: Set<string>;
    };
  };
}

const rememberedTimelinePositions = new Map<string, RememberedTimelinePosition>();

const POSITION_STORAGE_PREFIX = "hoh.timeline-position.v1:";
const MAX_PERSISTED_POSITIONS = 100;
const POSITION_WRITE_INTERVAL_MS = 250;
const pendingPositions = new Map<string, RememberedTimelinePosition>();
let writeTimer: ReturnType<typeof setTimeout> | undefined;

type StoredTimelinePosition = {
  rowId: string;
  fallbackRowId?: string;
  offsetWithinRow: number;
  atEnd: boolean;
  disclosures?: {
    runs: string[];
    workGroups: string[];
    attempts: string[];
    workGroupState: {
      scrollPositions: [string, { entryId: string; offset: number }][];
      expandedEntries: string[];
    };
  };
};

function timelinePositionStorageKey(threadKey: string) {
  return `${POSITION_STORAGE_PREFIX}${encodeURIComponent(threadKey)}`;
}

function parseStoredTimelinePosition(value: string | null): RememberedTimelinePosition | undefined {
  if (!value) return undefined;
  try {
    const stored = JSON.parse(value) as Partial<StoredTimelinePosition>;
    if (
      typeof stored.rowId !== "string" ||
      !Number.isFinite(stored.offsetWithinRow) ||
      typeof stored.atEnd !== "boolean"
    ) return undefined;
    const disclosure = stored.disclosures;
    return {
      rowId: stored.rowId,
      ...(typeof stored.fallbackRowId === "string" ? { fallbackRowId: stored.fallbackRowId } : {}),
      offsetWithinRow: stored.offsetWithinRow!,
      atEnd: stored.atEnd,
      ...(disclosure && Array.isArray(disclosure.runs) && Array.isArray(disclosure.workGroups) &&
        Array.isArray(disclosure.attempts) && disclosure.workGroupState &&
        Array.isArray(disclosure.workGroupState.scrollPositions) && Array.isArray(disclosure.workGroupState.expandedEntries)
        ? { disclosures: {
            runs: new Set(disclosure.runs),
            workGroups: new Set(disclosure.workGroups),
            attempts: new Set(disclosure.attempts),
            workGroupState: {
              scrollPositions: new Map(disclosure.workGroupState.scrollPositions),
              expandedEntries: new Set(disclosure.workGroupState.expandedEntries),
            },
          } }
        : {}),
    };
  } catch {
    return undefined;
  }
}

function persistTimelinePosition(threadKey: string, position: RememberedTimelinePosition) {
  try {
    const storage = globalThis.localStorage;
    const key = timelinePositionStorageKey(threadKey);
    const disclosures = position.disclosures;
    const stored: StoredTimelinePosition = {
      rowId: position.rowId,
      ...(position.fallbackRowId === undefined ? {} : { fallbackRowId: position.fallbackRowId }),
      offsetWithinRow: position.offsetWithinRow,
      atEnd: position.atEnd,
      ...(disclosures ? { disclosures: {
          runs: [...disclosures.runs],
          workGroups: [...disclosures.workGroups],
          attempts: [...disclosures.attempts],
          workGroupState: {
            scrollPositions: [...disclosures.workGroupState.scrollPositions],
            expandedEntries: [...disclosures.workGroupState.expandedEntries],
          },
        } } : {}),
    };
    const text = JSON.stringify(stored);
    const previous = storage.getItem(key);
    if (previous === text) return;
    storage.setItem(key, text);
    if (previous !== null || storage.length <= MAX_PERSISTED_POSITIONS) return;
    const otherPositions: string[] = [];
    for (let index = 0; index < storage.length; index += 1) {
      const candidate = storage.key(index);
      if (candidate !== key && candidate?.startsWith(POSITION_STORAGE_PREFIX)) otherPositions.push(candidate);
    }
    for (const expired of otherPositions.slice(0, Math.max(0, otherPositions.length + 1 - MAX_PERSISTED_POSITIONS))) {
      storage.removeItem(expired);
    }
  } catch {
    // Position memory is best-effort; private mode and quota limits must not break scrolling.
  }
}

function flushTimelinePositions() {
  clearTimeout(writeTimer);
  writeTimer = undefined;
  for (const [threadKey, position] of pendingPositions) persistTimelinePosition(threadKey, position);
  pendingPositions.clear();
}

if (typeof window !== "undefined") {
  window.addEventListener("pagehide", flushTimelinePositions);
  window.document.addEventListener("visibilitychange", () => {
    if (window.document.visibilityState === "hidden") flushTimelinePositions();
  });
}

export function readTimelinePosition(threadKey: string) {
  const inMemory = rememberedTimelinePositions.get(threadKey);
  if (inMemory) return inMemory;
  try {
    const stored = parseStoredTimelinePosition(globalThis.localStorage?.getItem(timelinePositionStorageKey(threadKey)) ?? null);
    if (stored) rememberedTimelinePositions.set(threadKey, stored);
    return stored;
  } catch {
    return undefined;
  }
}

export function rememberTimelinePosition(
  threadKey: string,
  position: RememberedTimelinePosition,
  liveFollowEnabled: boolean,
) {
  const remembered = { ...position, atEnd: liveFollowEnabled || position.atEnd };
  const previous = rememberedTimelinePositions.get(threadKey);
  rememberedTimelinePositions.delete(threadKey);
  rememberedTimelinePositions.set(threadKey, remembered);
  if (previous?.atEnd && remembered.atEnd) {
    // Streaming can adjust the live tail several times per frame.
    pendingPositions.set(threadKey, remembered);
    writeTimer ??= setTimeout(flushTimelinePositions, POSITION_WRITE_INTERVAL_MS);
  } else {
    // A user reading an older fragment can navigate or reload at once. Its exact row and
    // offset take precedence over any queued checkpoint from when they were following.
    pendingPositions.delete(threadKey);
    persistTimelinePosition(threadKey, remembered);
  }
  if (rememberedTimelinePositions.size > MAX_PERSISTED_POSITIONS) {
    const oldest = rememberedTimelinePositions.keys().next().value;
    if (oldest !== undefined) rememberedTimelinePositions.delete(oldest);
  }
}
