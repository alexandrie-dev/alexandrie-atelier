const activeRetries = new Map();

export function registerThreadSyncRetry(key, retry) {
  activeRetries.set(key, retry);
  return () => {
    if (activeRetries.get(key) === retry) activeRetries.delete(key);
  };
}

export function retryThreadSync(key) {
  const retry = activeRetries.get(key);
  if (!retry) return false;
  retry();
  return true;
}

export function resolveThreadSyncView(input) {
  if (!input.shellExists) return { phase: null, error: null, retryVisible: false };
  if (input.error) return { phase: null, error: input.error, retryVisible: true };
  switch (input.status) {
    case "empty":
    case "cached":
    case "synchronizing":
      return {
        phase: input.detailExists ? "syncing" : "loading",
        error: null,
        retryVisible: false,
      };
    case "deleted":
    case "live":
      return { phase: null, error: null, retryVisible: false };
  }
}

export function clearThreadSyncErrorAfterSuccess(current, hasData, noError) {
  if (!hasData || current.status === "deleted") return current;
  return { ...current, status: "live", error: noError };
}
