import { act, fakeTimers, render } from "../../render";
import { expect, it, vi } from "vite-plus/test";
import { userEvent } from "vite-plus/test/browser";

import { useInlineActionConfirm } from "~/components/pullRequest/useInlineActionConfirm";

function MergeButton({ scopeKey, onConfirm }: { scopeKey: string; onConfirm: () => void }) {
  const confirm = useInlineActionConfirm(scopeKey);
  return (
    <button type="button" {...confirm.props("merge", onConfirm)}>
      {confirm.isArmed("merge") ? "Confirm merge?" : "Merge"}
    </button>
  );
}

function pressEscape(): KeyboardEvent {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  window.dispatchEvent(event);
  return event;
}

it("confirms on the second click and disarms on Escape", async () => {
  const onConfirm = vi.fn();
  await using screen = await render(<MergeButton scopeKey="a" onConfirm={onConfirm} />);
  // An armed action disarms after 3s, and a slow runner can take longer between two clicks.
  using _timers = fakeTimers();
  const button = screen.getByRole("button");

  await userEvent.click(button);
  await expect.element(button).toHaveTextContent("Confirm merge?");
  expect(pressEscape().defaultPrevented).toBe(true);
  await expect.element(button).toHaveTextContent("Merge");

  await userEvent.click(button);
  await userEvent.click(button);
  expect(onConfirm).toHaveBeenCalledTimes(1);
  await expect.element(button).toHaveTextContent("Merge");
});

it("stops swallowing Escape once the scope changes", async () => {
  const onConfirm = vi.fn();
  await using screen = await render(<MergeButton scopeKey="a" onConfirm={onConfirm} />);
  const button = screen.getByRole("button");

  await userEvent.click(button);
  await expect.element(button).toHaveTextContent("Confirm merge?");
  await screen.rerender(<MergeButton scopeKey="b" onConfirm={onConfirm} />);
  await expect.element(button).toHaveTextContent("Merge");
  expect(pressEscape().defaultPrevented).toBe(false);

  await screen.rerender(<MergeButton scopeKey="a" onConfirm={onConfirm} />);
  await expect.element(button).toHaveTextContent("Merge");
});

// The hook's owner stays mounted while the armed button goes away, as when the primary
// action changes under an armed merge button.
function ToolbarWithMergeButton({ shown }: { shown: boolean }) {
  const confirm = useInlineActionConfirm("a");
  return shown ? (
    <button type="button" {...confirm.props("merge", () => undefined)}>
      {confirm.isArmed("merge") ? "Confirm merge?" : "Merge"}
    </button>
  ) : (
    <span>gone</span>
  );
}

it("stops swallowing Escape once the armed button unmounts", async () => {
  await using screen = await render(<ToolbarWithMergeButton shown />);
  const button = screen.getByRole("button");

  await userEvent.click(button);
  await expect.element(button).toHaveTextContent("Confirm merge?");
  await screen.rerender(<ToolbarWithMergeButton shown={false} />);
  await expect.element(screen.getByText("gone")).toBeVisible();
  expect(pressEscape().defaultPrevented).toBe(false);

  await screen.rerender(<ToolbarWithMergeButton shown />);
  await expect.element(screen.getByRole("button")).toHaveTextContent("Merge");
});

it.each(["merge", "enable-auto-merge"] as const)(
  "keeps a blocked %s action reachable without arming or performing it",
  async (primaryAction) => {
    const perform = vi.fn(async () => true);
    const { PullRequestPrimaryAction } = await import("~/components/pullRequest/PullRequestDetailActions");
    const control = (mergeBlockedReason: string | null) => (
      <PullRequestPrimaryAction
        pullRequestKey="owner/repo/7"
        primaryAction={primaryAction}
        mergeBlockedReason={mergeBlockedReason}
        autoMergeArmed={false}
        armedAutoMergeLabel="Auto-merge enabled"
        pendingAutoMergeLabel="Auto-merge (squash)"
        selectedMergeMethod="squash"
        selectedMergeMethodLabel="Squash and merge"
        statePresentation={null}
        pendingAction={null}
        perform={perform}
        resolveConflicts={null}
      />
    );
    await using screen = await render(control("Checking stack membership…"));
    using _timers = fakeTimers();
    const button = screen.getByRole("button");
    await userEvent.tab();
    await expect.element(button).toHaveFocus();
    await expect.element(button).toHaveAccessibleDescription("Checking stack membership…");
    await userEvent.keyboard("{Enter}{Enter} ");
    expect(perform).not.toHaveBeenCalled();
    await screen.rerender(control(null));
    await userEvent.click(button);
    expect(perform).not.toHaveBeenCalled();
    await userEvent.click(button);
    expect(perform).toHaveBeenCalledExactlyOnceWith(primaryAction, "squash");
  },
);

it.each(["deadline", "outside pointer", "lost focus", "window blur"] as const)(
  "disarms the confirmation on %s and requires a fresh confirmation",
  async (event) => {
    const onConfirm = vi.fn();
    using _timers = fakeTimers();
    await using screen = await render(
      <>
        <MergeButton scopeKey="scope" onConfirm={onConfirm} />
        <button type="button">Another control</button>
      </>,
    );
    const button = screen.getByRole("button", { name: /Merge|Confirm merge/ });
    const clickMerge = () => act(() => (button.element() as HTMLElement).click());
    await clickMerge();
    await expect.element(button).toHaveTextContent("Confirm merge?");

    if (event === "deadline") {
      await act(() => vi.advanceTimersByTime(2999));
      await expect.element(button).toHaveTextContent("Confirm merge?");
      await act(() => vi.advanceTimersByTime(1));
    } else if (event === "outside pointer") {
      await act(() => screen.getByRole("button", { name: "Another control" }).element().dispatchEvent(
        new PointerEvent("pointerdown", { bubbles: true }),
      ));
    } else if (event === "lost focus") {
      await act(() => button.element().dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
    } else {
      await act(() => window.dispatchEvent(new Event("blur")));
    }

    expect(onConfirm).not.toHaveBeenCalled();
    await expect.element(button).toHaveTextContent("Merge");
    expect(pressEscape().defaultPrevented).toBe(false);
    await clickMerge();
    expect(onConfirm).not.toHaveBeenCalled();
    await clickMerge();
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith();
  },
);

it("does not let the first action's timeout disarm a different confirmation", async () => {
  const merge = vi.fn();
  const close = vi.fn();
  using _timers = fakeTimers();
  function Toolbar() {
    const confirm = useInlineActionConfirm("scope");
    return (
      <>
        <button type="button" {...confirm.props("merge", merge)}>
          {confirm.isArmed("merge") ? "Confirm merge?" : "Merge"}
        </button>
        <button type="button" {...confirm.props("close", close)}>
          {confirm.isArmed("close") ? "Confirm close?" : "Close"}
        </button>
      </>
    );
  }
  await using screen = await render(<Toolbar />);
  const mergeButton = screen.getByRole("button", { name: /Merge|Confirm merge/ });
  const closeButton = screen.getByRole("button", { name: /Close|Confirm close/ });
  await act(() => (mergeButton.element() as HTMLElement).click());
  await act(() => vi.advanceTimersByTime(2000));
  await act(() => (closeButton.element() as HTMLElement).click());
  await expect.element(closeButton).toHaveTextContent("Confirm close?");
  await expect.element(mergeButton).toHaveTextContent("Merge");

  await act(() => vi.advanceTimersByTime(1000));
  await expect.element(closeButton).toHaveTextContent("Confirm close?");
  await act(() => (closeButton.element() as HTMLElement).click());
  expect(merge).not.toHaveBeenCalled();
  expect(close).toHaveBeenCalledExactlyOnceWith();
});
