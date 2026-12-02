import { scopedThreadKey, scopeThreadRef } from "@t3tools/client-runtime/environment";
import { findForMessageMatch, openThreadFindOnQuery } from "./chat/threadFindStore";
import {
  claimThreadOpen,
  nextShownOrder,
  type EnvironmentThreadSearchMatch,
  type ShownOrder,
} from "@t3tools/client-runtime/state/thread-search";
import {
  foldSearchQuery,
  PALETTE_MESSAGE_LIMIT,
  pickedQuery,
  rankMessageMatches,
} from "@t3tools/shared/paletteSearch";
import type { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { useAtomValue } from "@effect/atom-react";
import { useNavigate } from "@tanstack/react-router";
import { MessageSquareIcon, SearchIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { useGT, useMessages } from "gt-react";

import {
  applyProviderInstanceSettings,
  deriveProviderInstanceEntries,
  type ProviderInstanceEntry,
} from "../providerInstances";
import { useDelegatedUnderParent, useVisibleThreadShells } from "../state/entities";
import {
  useEnvironmentProviders,
  useEnvironments,
  usePrimaryEnvironmentId,
} from "../state/environments";
import { useThreadSearch } from "../state/queries";
import { primaryServerProvidersAtom } from "../state/server";
import { threadEnvironment } from "../state/threads";
import { useAtomCommand } from "../state/use-atom-command";
import { buildThreadRouteParams } from "../threadRoutes";
import { formatRelativeTimeLabel } from "../timestampFormat";
import { buildThreadActionItems, ITEM_ICON_CLASS, type CommandPaletteActionItem } from "./CommandPalette.logic";
import { useEnvironmentLookups, useProjectLookups } from "./CommandPaletteLookups";
import { ThreadCommandSubtitle } from "./ThreadCommandSubtitle";
import {
  ThreadRowLeadingStatus,
  ThreadRowTrailingStatus,
  ThreadSearchPullRequestNumber,
} from "./ThreadStatusIndicators";

function useProviderEntryByEnvironmentAndInstanceId() {
  const { environments } = useEnvironments();
  const primaryEnvironmentId = usePrimaryEnvironmentId();
  const providers = useAtomValue(primaryServerProvidersAtom);
  const providersByEnvironment = useEnvironmentProviders();
  return new Map<string, ProviderInstanceEntry>(
    environments.flatMap((environment) => {
      const serverConfig = environment.serverConfig;
      const derived = deriveProviderInstanceEntries(
        providersByEnvironment.get(environment.environmentId) ??
          (environment.environmentId === primaryEnvironmentId ? providers : []),
      );
      const entries = serverConfig
        ? applyProviderInstanceSettings(derived, serverConfig.settings, null)
        : derived;
      return entries.map(
        (entry) => [`${environment.environmentId}:${entry.instanceId}`, entry] as const,
      );
    }),
  );
}

function useConnectedThreadSearch(query: string) {
  const { environments } = useEnvironments();
  const { projectEnvironmentLocationById } = useEnvironmentLookups();
  const environmentIds: ReadonlyArray<EnvironmentId> = environments
    .filter((environment) => environment.connection.phase === "connected")
    .map((environment) => environment.environmentId);
  // The palette matches environment names when there are several; older rows must match the same.
  const environmentLabels =
    environments.length > 1
      ? Object.fromEntries(
          environmentIds.flatMap((environmentId) => {
            const label = projectEnvironmentLocationById.get(environmentId)?.label;
            return label === undefined || label === null ? [] : [[environmentId, label]];
          }),
        )
      : undefined;
  const normalizedQuery = query.trim().slice(0, 200).trim();
  const [continuation, setContinuation] = useState<{
    readonly query: string;
    readonly cursors: Readonly<Record<string, string | null>>;
    readonly matches: ReadonlyArray<EnvironmentThreadSearchMatch>;
    readonly coverage: ReadonlyArray<{ environmentId: EnvironmentId; scannedMessages: number; scannedChars: number; cursor: string | null }>;
  }>({ query: "", cursors: {}, matches: [], coverage: [] });
  const searchCursors = continuation.query === normalizedQuery ? continuation.cursors : {};
  const searchCursorsKey = JSON.stringify(searchCursors);
  const search = useThreadSearch(
    environmentIds,
    query,
    {
      ...(environmentLabels === undefined ? {} : { environmentLabels }),
      ...(Object.keys(searchCursors).length === 0 ? {} : { searchCursors }),
    },
  );
  useEffect(() => {
    if (search.isPending || search.query !== normalizedQuery) return;
    setContinuation((previous) => {
      const sameQuery = previous.query === normalizedQuery;
      const combined = new Map((sameQuery ? previous.matches : []).map((match) => [`${match.environmentId}:${match.threadId}`, match]));
      for (const match of search.matches) {
        const key = `${match.environmentId}:${match.threadId}`;
        const old = combined.get(key);
        if (!old || (match.quality ?? 0) > (old.quality ?? 0)) combined.set(key, match);
        else if ((match.quality ?? 0) === (old.quality ?? 0) && match.messageId !== old.messageId) combined.set(key, { ...old, hits: (old.hits ?? 1) + (match.hits ?? 1) });
      }
      const oldCoverage = new Map((sameQuery ? previous.coverage : []).map((entry) => [entry.environmentId, entry]));
      const coverage = search.coverage.map((entry) => {
        const old = oldCoverage.get(entry.environmentId);
        const continued = Object.hasOwn(searchCursors, entry.environmentId);
        return {
          ...entry,
          scannedMessages: entry.scannedMessages + (continued ? old?.scannedMessages ?? 0 : 0),
          scannedChars: entry.scannedChars + (continued ? old?.scannedChars ?? 0 : 0),
        };
      });
      return {
        query: normalizedQuery,
        cursors: sameQuery ? previous.cursors : {},
        matches: [...combined.values()],
        coverage,
      };
    });
  }, [normalizedQuery, search.query, search.isPending, search.matches, search.coverage, searchCursorsKey]);
  const deepen = () => setContinuation((previous) => previous.query === normalizedQuery && previous.coverage.some((entry) => entry.cursor !== null)
    ? { ...previous, cursors: Object.fromEntries(previous.coverage.map(({ environmentId, cursor }) => [environmentId, cursor])) }
    : previous);
  return {
    ...search,
    matches: continuation.query === normalizedQuery ? continuation.matches : search.matches,
    coverage: continuation.query === normalizedQuery ? continuation.coverage : search.coverage,
    searchDeeper: deepen,
  };
}

/**
 * Every visible thread as a palette item, plus, for a non-empty
 * `threadSearchQuery`, the threads whose messages match, best first.
 */
export function useCommandPaletteThreadItems(input: {
  readonly activeThread: { readonly environmentId: EnvironmentId; readonly id: ThreadId } | null;
  readonly threadSearchQuery: string;
}) {
  const { activeThread, threadSearchQuery } = input;
  const messages = useMessages();
  const gt = useGT();
  const navigate = useNavigate();
  const threads = useVisibleThreadShells();
  const delegatedUnderParent = useDelegatedUnderParent();
  const { projectEnvironmentLocationById } = useEnvironmentLookups();
  const providerEntryByEnvironmentAndInstanceId = useProviderEntryByEnvironmentAndInstanceId();
  const messageSearch = useConnectedThreadSearch(threadSearchQuery);
  const { projectByKey } = useProjectLookups();
  const visitThread = useAtomCommand(threadEnvironment.visit, { reportFailure: false });
  // Ranking is relative to when the palette opened, so rows do not reorder as time passes.
  const [now] = useState(() => Date.now());

  const { environments } = useEnvironments();
  const threadItems = buildThreadActionItems(
    {
      threads,
      delegatedUnderParent,
      ...(environments.length > 1
        ? {
            environmentLabelOf: (thread: (typeof threads)[number]) =>
              projectEnvironmentLocationById.get(thread.environmentId)?.label ?? null,
          }
        : {}),
      ...(activeThread ? { activeThread } : {}),
      projectByKey,
      icon: <MessageSquareIcon className={ITEM_ICON_CLASS} />,
      renderLeadingContent: (thread) => <ThreadRowLeadingStatus thread={thread} />,
      renderTrailingContent: (thread) => (
        <>
          <ThreadSearchPullRequestNumber
            thread={thread}
            query={threadSearchQuery}
            settled={thread.settledOverride === "settled"}
          />
          <ThreadRowTrailingStatus thread={thread} />
        </>
      ),
      renderDescription: (thread, { projectTitle }) => {
        const modelInstanceId =
          thread.runtime?.providerInstanceId ?? thread.modelSelection.instanceId;
        const providerEntry =
          providerEntryByEnvironmentAndInstanceId.get(
            `${thread.environmentId}:${modelInstanceId}`,
          ) ?? null;
        return (
          <ThreadCommandSubtitle
            project={projectByKey.get(`${thread.environmentId}:${thread.projectId}`) ?? null}
            projectTitle={projectTitle ?? null}
            environmentLabel={
              projectEnvironmentLocationById.get(thread.environmentId)?.label ??
              gt("Remote", { $context: "machine location" })
            }
            branch={thread.branch}
            worktreePath={thread.worktreePath}
            isCurrent={
              thread.id === activeThread?.id && thread.environmentId === activeThread.environmentId
            }
            driverKind={providerEntry?.driverKind ?? null}
            providerDisplayName={
              thread.runtime?.providerName ?? providerEntry?.displayName ?? modelInstanceId
            }
            acpRegistryAgentId={providerEntry?.acpRegistryAgentId}
            acpRegistryIconUrl={providerEntry?.acpRegistryIconUrl}
          />
        );
      },
      runThread: async (thread) => {
        // A pick sends its open with the query, always, so the server records
        // it; the thread view then skips its own open. The open thread is no pick.
        const isOpen =
          activeThread?.environmentId === thread.environmentId && activeThread.id === thread.id;
        if (threadSearchQuery.trim().length > 0 && !threadSearchQuery.startsWith(">") && !isOpen) {
          // oxlint-disable-next-line react/purity -- runs in an event handler (oxc#27309)
          claimThreadOpen(thread.environmentId, thread.id, Date.now());
        }
        if (
          threadSearchQuery.trim().length > 0 &&
          !threadSearchQuery.startsWith(">") &&
          thread.lastVisitedAt !== undefined &&
          !isOpen
        ) {
          void visitThread({
            environmentId: thread.environmentId,
            input: {
              threadId: thread.id,
              visitedAt: thread.updatedAt,
              opened: true,
              searchQuery: pickedQuery(threadSearchQuery),
            },
          });
        }
        await navigate({
          to: "/$environmentId/$threadId",
          params: buildThreadRouteParams(scopeThreadRef(thread.environmentId, thread.id)),
        });
      },
    },
    messages,
  );

  const itemByValue = new Map(threadItems.map((item) => [item.value, item]));
  const itemForMatch = (match: EnvironmentThreadSearchMatch) =>
    itemByValue.get(`thread:${match.environmentId}:${match.threadId}`);
  const rankedMessageItems = rankMessageMatches(
    messageSearch.matches,
    (match) => itemForMatch(match)?.threadSearch,
    foldSearchQuery(threadSearchQuery),
    now,
    { withoutTitleMatches: true },
  ).flatMap((match) => {
    const item = itemForMatch(match);
    if (!item) return [];
    // The snippet replaces the project line, so a message row is as tall as a title row.
    const { description: _description, ...rest } = item;
    return [
      {
        ...rest,
        // When the matching message was written, not when the thread last moved.
        ...(match.messageCreatedAt
          ? { timestamp: formatRelativeTimeLabel(match.messageCreatedAt, undefined, messages) }
          : {}),
        threadContentMatch: {
          source: match.source,
          snippet: match.snippet,
          query: messageSearch.query,
        },
        // Opens the thread with find on the word at the matched message, so it is in view.
        run: async () => {
          await item.run();
          openThreadFindOnQuery(
            scopedThreadKey(scopeThreadRef(match.environmentId, match.threadId)),
            findForMessageMatch(match, messageSearch.query),
          );
        },
      },
    ];
  });

  // Rows already shown keep their places when a slower environment answers.
  const [shownOrder, setShownOrder] = useState<ShownOrder | null>(null);
  const order = nextShownOrder(
    shownOrder,
    messageSearch.query,
    rankedMessageItems.map((item) => item.value),
    PALETTE_MESSAGE_LIMIT,
  );
  if (order !== shownOrder) setShownOrder(order);
  const messageItemByValue = new Map(rankedMessageItems.map((item) => [item.value, item]));
  const threadMessageItems: CommandPaletteActionItem[] = order.keys
    .slice(0, order.shown)
    .flatMap((value) => messageItemByValue.get(value) ?? []);
  const scannedMessages = messageSearch.coverage.reduce((total, entry) => total + entry.scannedMessages, 0);
  const scannedChars = messageSearch.coverage.reduce((total, entry) => total + entry.scannedChars, 0);
  if (messageSearch.coverage.some((entry) => entry.cursor !== null)) {
    threadMessageItems.push({
      kind: "action",
      value: `search-deeper:${threadSearchQuery}`,
      searchTerms: [threadSearchQuery, "search deeper", "older messages", "искать глубже"],
      title: gt("Искать глубже"),
      description: `${scannedMessages.toLocaleString()} messages · ${(scannedChars / (1024 * 1024)).toFixed(1)} MiB checked`,
      icon: <SearchIcon className={ITEM_ICON_CLASS} />,
      keepOpen: true,
      run: async () => { messageSearch.searchDeeper(); },
    });
  }

  return {
    threadItems,
    threadMessageItems,
    now,
    isSearchPending: messageSearch.isPending,
    isSearchFailed: messageSearch.failed,
  };
}
