import type { EnvironmentThreadStatus } from "@t3tools/client-runtime/state/threads";
import { msg } from "gt-react";

import { m, type MessageResolver } from "./i18n/messages";
import { resolveThreadSyncView } from "../../../t3-entry/thread-sync-state.mjs";

export { resolveThreadSyncView } from "../../../t3-entry/thread-sync-state.mjs";

export type ThreadSyncPhase = "loading" | "syncing";

export function resolveThreadSyncPhase(input: {
  readonly detailExists: boolean;
  readonly shellExists: boolean;
  readonly status: EnvironmentThreadStatus;
  readonly error?: string | null;
}): ThreadSyncPhase | null {
  return resolveThreadSyncView(input).phase;
}

export function threadSyncLabel(phase: ThreadSyncPhase, resolve: MessageResolver = m): string {
  return phase === "loading"
    ? resolve(msg("Loading messages..."))
    : resolve(msg("Syncing messages..."));
}
