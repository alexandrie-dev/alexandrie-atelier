import type { OrchestrationV2ProjectedTurnItem } from "@t3tools/contracts";

export function addressedWindowEnd(
  rows: ReadonlyArray<OrchestrationV2ProjectedTurnItem>,
  entryId: string,
): number;

export function isCurrentHistoryNavigation(
  currentKey: string | null,
  requestKey: string,
): boolean;

export function addressedWindowCursor(
  history: { readonly historyCursor: string | null; readonly windowTarget: string | null; readonly windowCursor: string | null },
  entryId: string,
): string | null;

export function addressedCitationTarget(messageId: string): string;

export function preserveAddressedWindow<Previous extends object, Next extends object>(
  previousHistory: Previous & { readonly windowTarget: string | null; readonly windowCursor: string | null; readonly windowHasMore: boolean; readonly windowLoading: boolean; readonly windowError: string | null; readonly windowItems: ReadonlyArray<OrchestrationV2ProjectedTurnItem> },
  nextHistory: Next,
): Next & { readonly windowTarget: string | null; readonly windowCursor: string | null; readonly windowHasMore: boolean; readonly windowLoading: boolean; readonly windowError: string | null; readonly windowItems: ReadonlyArray<OrchestrationV2ProjectedTurnItem> };

export function addressedWindowGapIds(
  windowItems: ReadonlyArray<OrchestrationV2ProjectedTurnItem>,
  liveCursor: string | null,
): ReadonlySet<string>;
