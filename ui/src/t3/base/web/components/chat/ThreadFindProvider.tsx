import { createContext, use, useRef, useState, type ReactNode, type ComponentProps } from "react";
import { useThreadFind } from "./useThreadFind";
import { ThreadFindBar } from "./ThreadFindBar";
import { ChatCanvas } from "./ChatCanvas";

type Find = ReturnType<typeof useThreadFind>;
type NavigationFindContext = {
  readonly navigationError: string | null;
  readonly setNavigationError: (message: string | null) => void;
  readonly registerNavigationRetry: (retry: (() => void) | null) => void;
  readonly navigationReady: boolean;
  readonly setNavigationReady: (ready: boolean) => void;
  readonly registerReturnToLatest: (action: (() => void) | null) => void;
  readonly historyWindowEntryId: string | null;
  readonly setHistoryWindowEntryId: (entryId: string | null) => void;
  readonly returnToLatest: () => void;
  readonly onRetryNavigation: () => void;
  readonly onReturnToLatest: () => void;
};
export type ThreadFindTimelineContextValue = Find["timelineProps"] & NavigationFindContext;
export const ThreadFindTimelineContext = createContext<ThreadFindTimelineContextValue | null>(null);
const ThreadFindBarContext = createContext<(Find["barProps"] & NavigationFindContext) | null>(null);

export function ThreadFindCanvas({
  findOptions,
  ...canvasProps
}: ComponentProps<typeof ChatCanvas> & {
  findOptions: Parameters<typeof useThreadFind>[0];
}) {
  return (
    <ThreadFindProvider {...findOptions}>
      <ChatCanvas {...canvasProps} />
    </ThreadFindProvider>
  );
}

/** Owns search updates below the chat view so cycling does not rerender the composer and panels. */
function ThreadFindProvider({
  children,
  ...options
}: Parameters<typeof useThreadFind>[0] & { children: ReactNode }) {
  const find = useThreadFind(options);
  const [navigationError, setNavigationError] = useState<string | null>(null);
  const [navigationReady, setNavigationReady] = useState(false);
  const [historyWindowEntryId, setHistoryWindowEntryId] = useState<string | null>(null);
  const retryNavigation = useRef<(() => void) | null>(null);
  const returnToLatest = useRef<(() => void) | null>(null);
  const navigationContext: NavigationFindContext = {
    navigationError,
    setNavigationError,
    registerNavigationRetry: (retry) => { retryNavigation.current = retry; },
    navigationReady,
    setNavigationReady,
    registerReturnToLatest: (action) => { returnToLatest.current = action; },
    historyWindowEntryId,
    setHistoryWindowEntryId,
    returnToLatest: () => {
      setHistoryWindowEntryId(null);
      setNavigationReady(false);
      returnToLatest.current?.();
    },
    onRetryNavigation: () => retryNavigation.current?.(),
    onReturnToLatest: () => {
      setHistoryWindowEntryId(null);
      setNavigationReady(false);
      returnToLatest.current?.();
    },
  };
  return (
    <ThreadFindBarContext value={{
      ...find.barProps,
      ...navigationContext,
    }}>
      <ThreadFindTimelineContext value={{ ...find.timelineProps, ...navigationContext }}>
        {children}
      </ThreadFindTimelineContext>
    </ThreadFindBarContext>
  );
}

export function ThreadFind({ onClose }: { onClose: () => void }) {
  const bar = use(ThreadFindBarContext);
  if (!bar) return null;
  return (
    <ThreadFindBar
      {...bar}
      onClose={() => {
        bar.onClose();
        onClose();
      }}
    />
  );
}
