import type {
  EnvironmentThreadState,
  EnvironmentThreadStatus,
} from "../t3/base/client-runtime/state/threadState.ts";

export declare function registerThreadSyncRetry(key: string, retry: () => void): () => void;
export declare function retryThreadSync(key: string): boolean;
export declare function resolveThreadSyncView(input: {
  readonly detailExists: boolean;
  readonly shellExists: boolean;
  readonly status: EnvironmentThreadStatus;
  readonly error?: string | null;
}): {
  readonly phase: "loading" | "syncing" | null;
  readonly error: string | null;
  readonly retryVisible: boolean;
};
export declare function clearThreadSyncErrorAfterSuccess(
  current: EnvironmentThreadState,
  hasData: boolean,
  noError: EnvironmentThreadState["error"],
): EnvironmentThreadState;
