export type CodexAuthRetryState = 'cancelled' | 'expired' | 'failed' | null;

export function claimCodexAuthOpen(opened: Set<string>, key: string): boolean {
  if (opened.has(key)) return false;
  opened.add(key);
  return true;
}

/** Derive terminal auth states without treating an expired waiting flow as still busy. */
export function codexAuthRetryState(
  state: { phase?: string; expiresAt?: string | null; message?: string | null } | null | undefined,
  now = Date.now(),
): CodexAuthRetryState {
  if (!state) return null;
  const expiry = state.expiresAt ? Date.parse(state.expiresAt) : Number.NaN;
  if (state.phase === 'cancelled') return 'cancelled';
  if (state.phase === 'failed' && /expir/i.test(state.message ?? '')) return 'expired';
  if ((state.phase === 'waiting' || state.phase === 'failed') && Number.isFinite(expiry) && expiry <= now)
    return 'expired';
  return state.phase === 'failed' ? 'failed' : null;
}

export function codexAuthExpired(
  state: { phase?: string; expiresAt?: string | null; message?: string | null } | null | undefined,
  now = Date.now(),
): boolean {
  return codexAuthRetryState(state, now) === 'expired';
}

/** Local Vite overlay for Codex auth lifecycle and Atelier wording. */
export function codexSetupSectionOverlay(source: string, helperPath: string): string {
  const patch = (needle: string, replacement: string) => {
    if (!source.includes(needle)) throw new Error(`CodexSetupSection.tsx changed: missing ${needle.trim()}`);
    source = source.replace(needle, replacement);
  };

  patch(`        setAwaitingProvider("sign-in");
        const startedFlowId = started.flowId;
        // A remote browser cannot receive the callback, so the user opens the page from the card.
        if (remoteWeb || startedFlowId === null) return;`, `        const startedFlowId = started.flowId;
        // A flow without an id cannot be tracked or cancelled on any client.
        if (startedFlowId === null) {
          setAwaitingProvider(null);
          setError(gt("Codex did not start a sign-in flow. Try again."));
          return;
        }
        setAwaitingProvider("sign-in");
        // Remote sign-in is completed manually; a local browser callback is received by this window.
        if (remoteWeb) return;`);
  patch(`  const authenticated = provider?.auth.status === "authenticated";
`, `  const authenticated = provider?.auth.status === "authenticated";
  const [authNow, setAuthNow] = useState(() => Date.now());
  const authRetryState = codexAuthRetryState(auth, authNow);
  const authExpired = authRetryState === "expired";
  useEffect(() => {
    if (auth?.phase !== "waiting" || !auth.expiresAt) return;
    const expiresAt = Date.parse(auth.expiresAt);
    if (!Number.isFinite(expiresAt)) return;
    const timer = window.setTimeout(() => setAuthNow(Date.now()), Math.max(0, expiresAt - Date.now()));
    return () => window.clearTimeout(timer);
  }, [auth?.phase, auth?.flowId, auth?.expiresAt]);
`);
  patch(`    auth?.phase === "waiting" ||
    auth?.phase === "verifying";`, `    (auth?.phase === "waiting" && !authExpired) ||
    auth?.phase === "verifying";`);
  patch(`  const receivingCallback = useRef<string | null>(null);
`, `  const receivingCallback = useRef<string | null>(null);
  const openedAuthFlows = useRef(new Set<string>());
`);
  patch(`  ) => {
    try {
      const receive = window.desktopBridge?.receiveProviderAuthCallback;`, `  ) => {
    const flowKey = flowId ?? authorizationUrl;
    if (!claimCodexAuthOpen(openedAuthFlows.current, flowKey)) {
      setError(gt("Sign-in is already waiting in your browser."));
      return;
    }
    try {
      const receive = window.desktopBridge?.receiveProviderAuthCallback;`);
  patch(`        if (receivingCallback.current === authorizationUrl) {
          await ensureLocalApi().shell.openExternal(authorizationUrl);
          return;
        }`, `        if (receivingCallback.current === authorizationUrl) {
          setError(gt("Sign-in is already waiting in your browser."));
          return;
        }`);
  patch(`        await run(() =>
          completeAuth({ environmentId, input: { instanceId, flowId, callbackUrl } }),
        );`, `        const completed = await run(() =>
          completeAuth({ environmentId, input: { instanceId, flowId, callbackUrl } }),
        );
        if (!completed) openedAuthFlows.current.delete(flowKey);`);
  patch(`    } catch {
      setError(gt("Could not finish sign-in on this computer. Try again."));
    }
  };`, `    } catch {
      openedAuthFlows.current.delete(flowKey);
      setError(gt("Could not finish sign-in on this computer. Try again."));
    }
  };`);
  patch(`          : !url || auth?.phase !== "waiting"`, `          : !url || auth?.phase !== "waiting" || authExpired`);
  patch(`    !handoff && auth?.phase === "waiting" && url ? (`, `    !handoff && auth?.phase === "waiting" && !authExpired && url ? (`);
  patch(`  ) : authActive || auth?.phase === "failed" || auth?.phase === "cancelled" ? (`, `  ) : authRetryState === "expired" ? (
    gt("Sign-in expired. Try again.")
  ) : authRetryState === "cancelled" ? (
    gt("Sign-in cancelled. Try again.")
  ) : authActive || authRetryState === "failed" ? (`);
  patch(`            ) : authActive || auth?.phase === "failed" || auth?.phase === "cancelled" ? (`, `            ) : authActive || authRetryState !== null ? (`);
  patch(`                  : hasSavedAccount
                    ? gt("Reconnect account")
                    : gt("Continue with ChatGPT")}`, `                  : authRetryState !== null
                    ? gt("Retry sign-in")
                    : hasSavedAccount
                      ? gt("Reconnect account")
                      : gt("Continue with ChatGPT")}`);

  source = source
    .replaceAll('Managed by T3 Code', 'Managed by Atelier')
    .replaceAll('T3 Code downloads and manages Codex for you.', 'Atelier downloads and manages Codex for you.')
    .replaceAll("doesn't return to T3 Code", "doesn't return to Atelier")
    .replaceAll('Selected by T3 Code.', 'Selected by Atelier.');
  return `import { claimCodexAuthOpen, codexAuthRetryState } from ${JSON.stringify(helperPath)};\n${source}`;
}

export function codexSetupLogicOverlay(source: string, helperPath: string): string {
  const anchor = '  if (state === null || state.flowId === null) return undefined;';
  if (!source.includes(anchor)) throw new Error('CodexSetupSection.logic.ts changed: auth settlement anchor is missing');
  return `import { codexAuthExpired } from ${JSON.stringify(helperPath)};\n${source.replace(anchor, `${anchor}\n  if (codexAuthExpired(state)) return null;`)}`;
}
