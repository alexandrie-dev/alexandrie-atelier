import type { RepositoryIdentity, ScopedThreadRef } from '@t3tools/contracts';
import { useEffect, useState } from 'react';
import { HOH_ENVIRONMENT_ID } from '../hoh-host/config';
import type { HohHost } from '../hoh-host/host';

export function useLocalPullRequestRepository({ environmentId, threadId }: ScopedThreadRef) {
  const [lookup, setLookup] = useState<{ threadId: string; identity: RepositoryIdentity | null } | null>(null);
  useEffect(() => {
    if (environmentId !== HOH_ENVIRONMENT_ID) return;
    const home = (globalThis as typeof globalThis & { __HOH_HOME__?: HohHost['home'] }).__HOH_HOME__;
    if (!home) return;
    let active = true;
    void home.pullRequestRepository(threadId).then(identity => {
      if (active) setLookup({ threadId, identity });
    }, () => {
      if (active) setLookup({ threadId, identity: null });
    });
    return () => { active = false; };
  }, [environmentId, threadId]);
  return environmentId === HOH_ENVIRONMENT_ID && lookup?.threadId === threadId ? lookup.identity : null;
}
