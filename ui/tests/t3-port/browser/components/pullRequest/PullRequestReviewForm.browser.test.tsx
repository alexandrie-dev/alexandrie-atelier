import { createRef, useRef, useState } from "react";
import { AsyncResult } from "effect/reactivity";
import { EnvironmentId, ProjectId } from "@t3tools/contracts";
import { expect, it, vi } from "vite-plus/test";
import { act, render } from "../../render";
import { PullRequestReviewForm } from "~/components/pullRequest/PullRequestReviewForm";
import { pullRequestReviewKey, usePullRequestReviewStore } from "~/components/pullRequest/pullRequestReviewStore";

const mocks = vi.hoisted(() => ({
  submit: vi.fn().mockResolvedValue({ _tag: "Success" }),
  queue: vi.fn<(submit: (text: string) => void) => void>(),
}));
vi.mock("~/speech/useTextFieldSpeech", () => ({
  TextFieldSpeechControls: () => null,
  useTextFieldSpeech: () => ({ blocksSubmission: true, submitAfterDictation: mocks.queue }),
}));
vi.mock("~/state/use-atom-command", () => ({ useAtomCommand: () => mocks.submit }));
vi.mock(import("~/state/pullRequests"), async (original) => ({
  ...(await original()),
  pullRequestEnvironment: { submitReview: {} } as never,
}));

it("submits only the line comments still in the draft when dictation finishes", async () => {
  mocks.submit.mockClear();
  mocks.queue.mockClear();
  const reference = { projectId: ProjectId.make("test"), repository: "test/repo", number: 1 };
  const key = pullRequestReviewKey(reference);
  const store = usePullRequestReviewStore.getState();
  store.clear(key);
  store.addComment(key, {
    id: "removed",
    body: "Do not post",
    path: "a.ts",
    position: { kind: "added", newLine: 1 },
  });
  await using screen = await render(
    <PullRequestReviewForm
      active
      environmentId={EnvironmentId.make("test")}
      reference={reference}
      completionScope={null}
      term="pr"
      verdicts={["comment"]}
      requestChangesSummaryRequired={false}
      textareaRef={createRef()}
      pending={false}
      onPendingChange={vi.fn()}
      onSubmitted={vi.fn()}
    />,
  );
  await screen.getByRole("button", { name: "Submit review" }).click();
  await act(() => store.clear(key));
  await act(() => mocks.queue.mock.calls[0]![0]("Dictated summary"));
  expect(mocks.submit).toHaveBeenCalledWith(
    expect.objectContaining({
      input: expect.objectContaining({ body: "Dictated summary", comments: [] }),
    }),
  );
});

it.each(["accepted", "refused"] as const)(
  "keeps edits made during an in-flight review when the server has %s it",
  async (outcome) => {
    mocks.submit.mockReset().mockResolvedValue({ _tag: "Success" });
    mocks.queue.mockClear();
    let settle!: (result: unknown) => void;
    mocks.submit.mockReturnValueOnce(new Promise((resolve) => { settle = resolve; }));
    const reference = { projectId: ProjectId.make("fixture"), repository: "test/review", number: 2 };
    const key = pullRequestReviewKey(reference);
    const store = usePullRequestReviewStore.getState();
    store.clear(key);
    using _draft = { [Symbol.dispose]: () => store.clear(key) };
    const initialComment = {
      id: "first", body: "First observation", path: "test.ts",
      position: { kind: "added", newLine: 3 } as const,
    };
    const nextComment = {
      ...initialComment, id: "later", body: "Later observation",
      position: { kind: "added", newLine: 5 } as const,
    };
    store.addComment(key, initialComment);
    store.setSummary(key, "Original summary");
    const onSubmitted = vi.fn();
    const environmentId = EnvironmentId.make("fixture");
    function Review() {
      const textarea = useRef<HTMLTextAreaElement>(null);
      const [pending, setPending] = useState(false);
      return (
        <PullRequestReviewForm
          active
          environmentId={environmentId}
          reference={reference}
          completionScope={null}
          term="pr"
          verdicts={["comment"]}
          requestChangesSummaryRequired={false}
          textareaRef={textarea}
          pending={pending}
          onPendingChange={setPending}
          onSubmitted={onSubmitted}
        />
      );
    }
    await using screen = await render(<Review />);
    const submit = screen.getByRole("button", { name: "Submit review" });
    await submit.click();
    await act(() => mocks.queue.mock.calls[0]![0]("Original summary"));
    await expect.element(screen.getByRole("button", { name: "Submitting..." })).toBeDisabled();
    expect(mocks.submit).toHaveBeenCalledExactlyOnceWith({
      environmentId,
      input: { ...reference, verdict: "comment", body: "Original summary", comments: [initialComment] },
    });

    await act(() => {
      store.addComment(key, nextComment);
      store.setSummary(key, "Revised summary");
      settle(outcome === "refused"
        ? AsyncResult.fail(new Error("Review temporarily unavailable"))
        : AsyncResult.success(undefined));
    });
    await expect.element(submit).toBeEnabled();
    await expect.element(screen.getByRole("textbox", { name: "Review summary" })).toHaveValue("Revised summary");
    const currentDraft = usePullRequestReviewStore.getState().drafts[key];
    expect(currentDraft).toEqual(outcome === "accepted" ? [nextComment] : [initialComment, nextComment]);
    expect(onSubmitted).toHaveBeenCalledTimes(outcome === "accepted" ? 1 : 0);
  },
);
