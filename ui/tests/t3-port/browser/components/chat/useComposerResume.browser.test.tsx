import { EnvironmentId, ProviderInstanceId, RunId, ThreadId } from "@t3tools/contracts";
import type { AtomCommandResult } from "@t3tools/client-runtime/state/runtime";
import { AsyncResult } from "effect/reactivity";
import { expect, it, vi } from "vite-plus/test";

type Request = { readonly environmentId: EnvironmentId; readonly input: unknown };
const dispatch = vi.hoisted(() =>
  vi.fn<(request: Request) => Promise<AtomCommandResult<void, unknown>>>(),
);

vi.mock(import("~/state/use-orchestration-command"), async (importOriginal) => ({
  ...(await importOriginal()),
  useOrchestrationCommand: (() => dispatch) as never,
}));

import { act, render } from "../../render";
import type { ComposerHandleRef } from "~/composerHandleContext";
import { useComposerResume } from "~/components/chat/useComposerResume";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((complete) => {
    resolve = complete;
  });
  return { promise, resolve };
}

function setup() {
  const startedTurn = deferred<unknown>();
  dispatch.mockReset().mockImplementation(async (request) => {
    startedTurn.resolve(request.input);
    return AsyncResult.success(undefined);
  });
  return { startedTurn };
}

const environmentId = EnvironmentId.make("environment:test");
const routeThreadKey = "environment:test:thread:a";
const threadA = ThreadId.make("thread:a");
const threadAModel = { instanceId: ProviderInstanceId.make("codex"), model: "gpt-5.5" };
const threadBModel = { instanceId: ProviderInstanceId.make("claudeAgent"), model: "claude-opus" };

function composerShowing(selectedModelSelection: typeof threadAModel) {
  return { getSendContext: () => ({ selectedModelSelection }) } as never;
}

function ResumeButton(props: {
  readonly composerRef: ComposerHandleRef;
  readonly persistSettings: () => Promise<AtomCommandResult<void, unknown>>;
  readonly overrides?: Partial<Parameters<typeof useComposerResume>[0]>;
}) {
  const { onResume, isResuming } = useComposerResume({
    environmentId,
    routeThreadKey,
    currentRouteThreadKeyRef: { current: routeThreadKey },
    activeThread: { id: threadA } as never,
    resumableRunId: RunId.make("run:interrupted"),
    hasHeldQueuedRuns: false,
    canResume: true,
    isSendBusy: false,
    isRevertingCheckpoint: false,
    threadDetailLoading: false,
    activeEnvironmentUnavailable: false,
    runtimeMode: "full-access",
    localCheckoutBranchMismatch: null,
    composerRef: props.composerRef,
    persistThreadSettingsForNextTurn: props.persistSettings,
    clearUsageLimitsFor: () => undefined,
    scrollToEnd: () => undefined,
    setThreadError: () => undefined,
    ...props.overrides,
  });
  return (
    <>
      <button type="button" onClick={() => void onResume()}>
        Resume
      </button>
      <output>{isResuming ? "Resuming" : "Idle"}</output>
    </>
  );
}

it("continues on the resumed thread's model after the composer moves to another thread", async () => {
  const { startedTurn } = setup();
  const settingsPersisted = deferred<AtomCommandResult<void, unknown>>();
  // ChatView keeps one composer across thread routes, so its ref follows navigation.
  const composerRef: ComposerHandleRef = { current: composerShowing(threadAModel) };
  await using screen = await render(
    <ResumeButton composerRef={composerRef} persistSettings={() => settingsPersisted.promise} />,
  );

  await screen.getByRole("button", { name: "Resume" }).click();
  composerRef.current = composerShowing(threadBModel);
  settingsPersisted.resolve(AsyncResult.success(undefined));

  expect(await startedTurn.promise).toMatchObject({
    threadId: threadA,
    manualContinuationOfRunId: "run:interrupted",
    modelSelection: threadAModel,
  });
});

it.each(["settings", "continuation"] as const)(
  "keeps held runs queued after failed %s and permits an explicit retry",
  async (phase) => {
    setup();
    const refusal = AsyncResult.fail(new Error("Resume temporarily unavailable"));
    const persistSettings = vi.fn<() => Promise<AtomCommandResult<void, unknown>>>(
      async () => AsyncResult.success(undefined),
    );
    if (phase === "settings") persistSettings.mockResolvedValueOnce(refusal);
    else dispatch.mockResolvedValueOnce(refusal);

    const setThreadError = vi.fn();
    await using screen = await render(
      <ResumeButton
        composerRef={{ current: composerShowing(threadAModel) }}
        persistSettings={persistSettings}
        overrides={{ hasHeldQueuedRuns: true, setThreadError }}
      />,
    );
    const resume = screen.getByRole("button", { name: "Resume" });
    await resume.click();
    await vi.waitFor(() =>
      expect(setThreadError).toHaveBeenLastCalledWith(threadA, "Resume temporarily unavailable"),
    );
    const continuation = expect.objectContaining({
      threadId: threadA,
      manualContinuationOfRunId: "run:interrupted",
      modelSelection: threadAModel,
    });
    const firstAttempt = phase === "settings" ? [] : [[{ environmentId, input: continuation }]];
    expect(dispatch.mock.calls).toEqual(firstAttempt);
    await expect.element(screen.getByRole("status")).toHaveTextContent("Idle");

    await resume.click();
    await vi.waitFor(() =>
      expect(dispatch.mock.calls).toEqual([
        ...firstAttempt,
        [{ environmentId, input: continuation }],
        [{ environmentId, input: { threadId: threadA } }],
      ]),
    );
    expect(persistSettings).toHaveBeenCalledTimes(2);
    expect(setThreadError).toHaveBeenLastCalledWith(threadA, null);
  },
);

it("serializes repeated resume clicks and releases the queue after the continuation succeeds", async () => {
  setup();
  const settings = deferred<AtomCommandResult<void, unknown>>();
  const continuation = deferred<AtomCommandResult<void, unknown>>();
  const persistSettings = vi.fn(() => settings.promise);
  dispatch.mockReturnValueOnce(continuation.promise);
  const source = { current: routeThreadKey };
  const scrollToEnd = vi.fn();
  await using screen = await render(
    <ResumeButton
      composerRef={{ current: composerShowing(threadAModel) }}
      persistSettings={persistSettings}
      overrides={{ hasHeldQueuedRuns: true, currentRouteThreadKeyRef: source, scrollToEnd }}
    />,
  );
  const resume = screen.getByRole("button", { name: "Resume" });
  await resume.click();
  await resume.click();
  expect(persistSettings).toHaveBeenCalledOnce();
  expect(dispatch).not.toHaveBeenCalled();
  await act(() => settings.resolve(AsyncResult.success(undefined)));
  expect(dispatch).toHaveBeenCalledExactlyOnceWith({
    environmentId,
    input: expect.objectContaining({ manualContinuationOfRunId: "run:interrupted", threadId: threadA }),
  });

  await resume.click();
  expect(dispatch).toHaveBeenCalledOnce();
  source.current = "environment:test:thread:b";
  await act(() => continuation.resolve(AsyncResult.success(undefined)));
  await expect.element(screen.getByRole("status")).toHaveTextContent("Idle");
  expect(dispatch).toHaveBeenCalledTimes(2);
  expect(dispatch).toHaveBeenLastCalledWith({ environmentId, input: { threadId: threadA } });
  expect(scrollToEnd).not.toHaveBeenCalled();
});
