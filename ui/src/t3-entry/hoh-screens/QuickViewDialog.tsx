import { scopeThreadRef } from '@t3tools/client-runtime/environment';
import { useNavigate } from '@tanstack/react-router';
import { ArrowRightIcon, ArrowUpRightIcon, CheckIcon } from 'lucide-react';
import { useCallback, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import ChatView from '~/components/ChatView';
import { BackgroundThreadContext } from '~/components/chat/backgroundThread';
import { Button } from '~/components/ui/button';
import {
  Dialog,
  DialogDescription,
  DialogHeader,
  DialogPopup,
  DialogTitle,
} from '~/components/ui/dialog';
import { ComposerHandleContext } from '~/composerHandleContext';
import { useQuietThreadShell } from '~/state/entities';
import { supportsHarnessTitle } from '../../hoh-host/chat-title';
import type { HomeEntry } from '../../hoh-host/threads';
import { useLocale } from 'gt-react';
import { localized } from './locale';
import { RenameChatTitleButton } from './ChatTitles';
import { actionErrorMessage, createActionFlight } from './home-action-flight';
import { closeQuickView, continueFromQuickViewFileLink, openFullFromQuickView, openQuickView, quickViewStore } from './quick-view-store';
import { skipReviewSequence, useReviewSequence } from './review-sequence';
import './quick-view.css';

const ENVIRONMENT_ID = 'hoh-local';
const FRAME_VARIANT_KEY = 'hoh.quick-view-frame';
const EMPTY_SUBSCRIBE = () => () => {};
const EMPTY_VERSION = () => 0;

const FRAME_STATUS_LABELS = {
  working: ['Working', 'Работает'],
  waiting: ['Waiting for you', 'Ждёт вас'],
  ready: ['Ready', 'Готово'],
  failed: ['Failed', 'Ошибка'],
  inactive: ['Inactive', 'Неактивен'],
} as const;
type QuickViewFrameState = keyof typeof FRAME_STATUS_LABELS;
interface QuickViewHome {
  version(): number;
  subscribe(listener: () => void): () => void;
  entry(threadId: string): HomeEntry | null;
  complete(threadId: string, turnOrdinal: number): Promise<boolean>;
}

function quickViewHome(): QuickViewHome | undefined {
  return (globalThis as { __HOH_HOME__?: QuickViewHome }).__HOH_HOME__;
}

/** Temporary design-review switch: `localStorage[hoh.quick-view-frame] = "2"`; variant 1 is canonical. */
export function quickViewFrameVariant(): '1' | '2' {
  try {
    return globalThis.localStorage?.getItem(FRAME_VARIANT_KEY) === '2' ? '2' : '1';
  } catch {
    return '1';
  }
}

export function quickViewFrameState(
  entry: Pick<HomeEntry, 'state' | 'failed'> | null | undefined,
  thread: {
    readonly hasPendingApprovals: boolean;
    readonly hasPendingUserInput: boolean;
    readonly pendingSubagentRequest?: 'approval' | 'user_input' | null;
    readonly runtime: { readonly status: string } | null;
  } | null,
): QuickViewFrameState {
  if (entry?.state === 'waiting') return 'waiting';
  if (entry?.state === 'working') return 'working';
  if (
    thread?.hasPendingApprovals ||
    thread?.hasPendingUserInput ||
    thread?.pendingSubagentRequest === 'approval' ||
    thread?.pendingSubagentRequest === 'user_input'
  ) return 'waiting';
  const runtimeStatus = thread?.runtime?.status;
  if (runtimeStatus && ['preparing', 'queued', 'starting', 'running'].includes(runtimeStatus)) return 'working';
  if (entry?.failed || runtimeStatus === 'failed') return 'failed';
  if (entry?.state === 'ended') return 'inactive';
  return entry?.state === 'done' || runtimeStatus === 'completed' ? 'ready' : 'inactive';
}

export { openQuickView };

export function MarkReviewDone({ entry, complete, className }: {
  entry: HomeEntry;
  complete: QuickViewHome['complete'];
  className?: string;
}) {
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const flight = useRef(createActionFlight());
  const markDone = async () => {
    if (flight.current.active) return;
    setFailure(null);
    setPending(true);
    try {
      const result = await flight.current.run(() => complete(entry.id, entry.turnOrdinal));
      if (result.started && result.value === false) {
        setFailure('This chat changed before Home could confirm completion. Review the chat and retry.');
      }
    } catch (error) {
      setFailure(actionErrorMessage(error, 'Could not mark the chat done. Try again.'));
    } finally {
      setPending(false);
    }
  };
  return <span className="hoh-review__complete-action">
    <Button type="button" variant="ghost" size="sm" className={className} disabled={pending} onClick={() => void markDone()}>
      <CheckIcon aria-hidden /> {pending ? 'Marking done…' : 'Mark done'}
    </Button>
    {failure ? <span className="hoh-review__complete-error" role="alert">
      <span>{failure}</span>
      <Button type="button" variant="outline" size="sm" disabled={pending} onClick={() => void markDone()}>Retry Mark done</Button>
    </span> : null}
  </span>;
}

/** One modal host for every Home card; the conversation itself remains T3's ChatView. */
export function QuickViewDialog({ reviewActions }: { reviewActions: boolean }) {
  const { threadId } = useSyncExternalStore(quickViewStore.subscribe, quickViewStore.getSnapshot);
  const threadRef = threadId === null ? null : scopeThreadRef(ENVIRONMENT_ID, threadId);
  const thread = useQuietThreadShell(threadRef);
  const home = quickViewHome();
  useSyncExternalStore(home?.subscribe ?? EMPTY_SUBSCRIBE, home?.version ?? EMPTY_VERSION);
  const entry = threadId !== null ? home?.entry(threadId) : null;
  const frameState = quickViewFrameState(entry, thread);
  const frameStatus = localized(useLocale(), ...FRAME_STATUS_LABELS[frameState]);
  const sequence = useReviewSequence();
  const frameVariant = quickViewFrameVariant();
  const navigate = useNavigate();
  const title = thread?.title?.trim() || 'Conversation';
  const openFullConversation = useCallback(() => {
    openFullFromQuickView((threadId) => { void navigate({
      to: '/$environmentId/$threadId',
      params: { environmentId: ENVIRONMENT_ID, threadId },
    }); });
  }, [navigate]);
  // Embedded ChatView has no workspace chrome. If a timeline action needs it, continue in the full conversation.
  const parentPanel = useMemo(() => ({
    openToolDiff: () => { void openFullConversation(); },
    runShellCommand: () => { void openFullConversation(); },
  }), [openFullConversation]);

  return (
    <Dialog open={threadId !== null} onOpenChange={(open) => { if (!open) closeQuickView(); }}>
      <DialogPopup
        className="hoh-quick-view"
        data-frame-state={frameState}
        data-frame-variant={frameVariant}
        bottomStickOnMobile={false}
        finalFocus={false}
      >
        {threadId === null ? null : (
          <>
            <DialogHeader className="hoh-quick-view__header">
              <span className="hoh-quick-view__heading">
                <DialogTitle className="hoh-quick-view__title">{title}</DialogTitle>
                <DialogDescription className="sr-only">
                  Quick view of this conversation. Reply here or open the full conversation.
                </DialogDescription>
                <span className="hoh-quick-view__state" data-frame-state={frameState} role="status">{frameStatus}</span>
              </span>
              <div className="hoh-quick-view__actions">
                {reviewActions && home && entry?.state === 'waiting' && entry.canComplete && !entry.request ? (
                  <MarkReviewDone key={`${entry.id}:${entry.turnOrdinal}`} entry={entry} complete={home.complete} />
                ) : null}
                {reviewActions && sequence.threadId === threadId ? (
                  <Button type="button" variant="ghost" size="sm" onClick={skipReviewSequence}>
                    <ArrowRightIcon aria-hidden /> Next
                  </Button>
                ) : null}
                <Button
                  variant="ghost"
                  size="sm"
                  className="hoh-quick-view__full"
                  aria-label={`Open ${title} in full conversation`}
                  onClick={() => { void openFullConversation(); }}
                >
                  <ArrowUpRightIcon aria-hidden />
                  <span>Open full conversation</span>
                </Button>
                {thread && supportsHarnessTitle(thread.providerInstanceId) ? <RenameChatTitleButton key={threadId} threadId={threadId} title={title} /> : null}
              </div>
            </DialogHeader>
            <div
              className="hoh-quick-view__chat"
              data-side-chat-pane={threadId}
              onClickCapture={(event) => {
                // Let the file link update the shared panel selection, then reveal that result in the full chat.
                continueFromQuickViewFileLink(event.target, openFullConversation);
              }}
            >
              <BackgroundThreadContext value>
                <ComposerHandleContext value={null}>
                  <ChatView
                    key={threadId}
                    environmentId={ENVIRONMENT_ID}
                    threadId={threadId}
                    routeKind="server"
                    embedded={parentPanel}
                  />
                </ComposerHandleContext>
              </BackgroundThreadContext>
            </div>
          </>
        )}
      </DialogPopup>
    </Dialog>
  );
}
