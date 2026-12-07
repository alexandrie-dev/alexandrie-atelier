import { useMemo, useState, useSyncExternalStore } from 'react';
import { T, useGT } from 'gt-react';
import { Button } from '~/components/ui/button';
import type { HohHost } from '../../hoh-host/host';
import { SESSION_WRITE_LEASE_UNAVAILABLE } from '../../hoh-host/errors';

const noSubscription = () => () => {};
const noVersion = () => 0;

export function UnconfirmedSendAction({ threadId }: { threadId: string }) {
  const gt = useGT();
  const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost['home'] }).__HOH_HOME__;
  const revision = useSyncExternalStore(home?.subscribe ?? noSubscription, home?.version ?? noVersion, noVersion);
  const [failedAttempt, setFailedAttempt] = useState<string | null>(null);
  const attempts = useMemo(() => home?.pendingSendAttempts(threadId) ?? [], [home, threadId, revision]);
  if (!home || !attempts.length) return null;
  return (
    <div className="shrink-0 space-y-2 border-b border-border/60 px-3 py-2 text-sm" role="group" aria-label={gt('Recover pending messages')}>
      {attempts.map(attempt => (
        <div key={attempt.messageId} className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <div className="min-w-0 flex-1">
            <p className="truncate text-muted-foreground" title={attempt.text}>{attempt.text || gt('Message with pictures')}</p>
            <p role="status">
              {attempt.pending ? <T>Confirming delivery…</T>
                : !attempt.canRetry ? <T>Pictures from the original message are unavailable. Add them again before sending.</T>
                : attempt.failureCode === SESSION_WRITE_LEASE_UNAVAILABLE ? <T>Retry after the other Atelier process closes this chat.</T>
                : failedAttempt === attempt.messageId ? <T>Atelier could not confirm delivery. Try again when the engine is ready.</T>
                : <T>Delivery unconfirmed. Retry checks the original message before sending.</T>}
            </p>
          </div>
          {attempt.canRetry && <Button type="button" size="xs" variant="outline" disabled={attempt.pending}
            onClick={() => {
              setFailedAttempt(null);
              void home.retrySend(threadId, attempt.messageId).catch(() => setFailedAttempt(attempt.messageId));
            }}>
            <T>Retry message</T>
          </Button>}
        </div>
      ))}
    </div>
  );
}
