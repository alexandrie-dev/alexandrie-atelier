import type { DesktopSshPasswordPromptRequest } from "@t3tools/contracts";
import { expect, it, vi } from "vite-plus/test";
import { userEvent } from "vite-plus/test/browser";

import { act, fakeTimers, render, stubGlobal } from "../../render";
import { SshPasswordPromptDialog, startSshPasswordPromptQueue } from "~/components/desktop/SshPasswordPromptDialog";

function stubPromptBridge(
  resolvePrompt: (id: string, value: string | null) => Promise<void> = async () => {},
) {
  const listeners: Array<(request: DesktopSshPasswordPromptRequest) => void> = [];
  const settledListeners: Array<(requestId: string) => void> = [];
  const bridge = stubGlobal("desktopBridge", {
    onSshPasswordPrompt: (listener: (request: DesktopSshPasswordPromptRequest) => void) => {
      listeners.push(listener);
      return () => listeners.splice(listeners.indexOf(listener), 1);
    },
    onSshPasswordPromptSettled: (listener: (requestId: string) => void) => {
      settledListeners.push(listener);
      return () => settledListeners.splice(settledListeners.indexOf(listener), 1);
    },
    resolveSshPasswordPrompt: resolvePrompt,
  });
  return {
    prompt: (requestId: string, destination: string, expiresAt = "2999-01-01T00:00:00.000Z") => {
      for (const listener of listeners) {
        listener({
          requestId,
          destination,
          username: "julius",
          prompt: `julius@${destination}'s password:`,
          expiresAt,
        });
      }
    },
    settle: (requestId: string) => {
      for (const listener of settledListeners) listener(requestId);
    },
    [Symbol.dispose]: () => bridge[Symbol.dispose](),
  };
}

it("drops a prompt the desktop ended, whether it is on screen or still waiting", async () => {
  using bridge = stubPromptBridge();
  const stopQueue = startSshPasswordPromptQueue();
  using _queue = { [Symbol.dispose]: stopQueue };
  await using screen = await render(<SshPasswordPromptDialog />);

  bridge.prompt("ssh-1", "first-host");
  bridge.prompt("ssh-1", "first-host");
  bridge.prompt("ssh-2", "second-host");
  bridge.prompt("ssh-3", "third-host");
  await expect.element(screen.getByText("julius@first-host")).toBeVisible();

  // ssh-2 ended while it waited behind ssh-1, and ssh-1 ended on screen.
  bridge.settle("ssh-2");
  bridge.settle("ssh-1");
  await expect.element(screen.getByText("julius@third-host")).toBeVisible();

  bridge.settle("ssh-3");
  await expect.element(screen.getByText("SSH verification required")).not.toBeInTheDocument();
});

it("shows a prompt that arrived before the dialog mounted", async () => {
  using bridge = stubPromptBridge();
  const stopQueue = startSshPasswordPromptQueue();
  using _queue = { [Symbol.dispose]: stopQueue };

  // The desktop asks while the app is still on a page without the dialog (pairing, sign-in).
  bridge.prompt("ssh-1", "devbox");
  using _settled = { [Symbol.dispose]: () => bridge.settle("ssh-1") };

  await using screen = await render(<SshPasswordPromptDialog />);
  await expect.element(screen.getByText("SSH verification required")).toBeVisible();
});

it("keeps the next prompt empty and scoped when an earlier submission finishes late", async () => {
  const pending = Promise.withResolvers<void>();
  const resolvePrompt = vi.fn<(id: string, value: string | null) => Promise<void>>()
    .mockReturnValueOnce(pending.promise)
    .mockResolvedValue(undefined);
  using bridge = stubPromptBridge(resolvePrompt);
  using _queue = { [Symbol.dispose]: startSshPasswordPromptQueue() };
  using _settled = {
    [Symbol.dispose]: () => {
      bridge.settle("pending-first");
      bridge.settle("pending-second");
    },
  };
  await using screen = await render(<SshPasswordPromptDialog />);
  await act(() => {
    bridge.prompt("pending-first", "first.example.test");
    bridge.prompt("pending-second", "second.example.test");
  });
  const field = () => screen.getByRole("dialog").element().querySelector<HTMLInputElement>('input[type="password"]')!;
  await expect.element(screen.getByText("julius@first.example.test")).toBeVisible();
  await userEvent.fill(field(), "test fixture input");
  const next = screen.getByRole("button", { name: "Continue" });
  // The dialog backdrop can intercept Playwright pointers in the runner iframe.
  await act(() => (next.element() as HTMLButtonElement).click());
  await expect.element(next).toBeDisabled();
  await act(() => field().form!.requestSubmit());
  expect(resolvePrompt.mock.calls).toEqual([["pending-first", "test fixture input"]]);

  await act(() => bridge.settle("pending-first"));
  await expect.element(screen.getByText("julius@second.example.test")).toBeVisible();
  expect(field().value).toBe("");
  await act(() => pending.resolve());
  await expect.element(screen.getByText("julius@second.example.test")).toBeVisible();
  await act(() => (screen.getByRole("button", { name: "Cancel" }).element() as HTMLButtonElement).click());
  expect(resolvePrompt.mock.calls).toEqual([
    ["pending-first", "test fixture input"],
    ["pending-second", null],
  ]);
  await expect.element(screen.getByRole("dialog")).not.toBeInTheDocument();
});

it("expires the active prompt without submitting its typed value or affecting the next prompt", async () => {
  const now = Date.parse("2026-11-30T12:00:00.000Z");
  using _clock = fakeTimers({ now });
  const resolvePrompt = vi.fn(async (_id: string, _value: string | null) => {});
  using bridge = stubPromptBridge(resolvePrompt);
  using _queue = { [Symbol.dispose]: startSshPasswordPromptQueue() };
  using _settled = {
    [Symbol.dispose]: () => {
      bridge.settle("expired-first");
      bridge.settle("expired-second");
    },
  };
  await using screen = await render(<SshPasswordPromptDialog />);
  await act(() => {
    bridge.prompt("expired-first", "expiring.example.test", new Date(now + 2000).toISOString());
    bridge.prompt("expired-second", "later.example.test");
  });
  const field = () => screen.getByRole("dialog").element().querySelector<HTMLInputElement>('input[type="password"]')!;
  await userEvent.fill(field(), "never submitted fixture input");
  const next = screen.getByRole("button", { name: "Continue" });
  await act(() => vi.advanceTimersByTime(1999));
  await expect.element(next).toBeEnabled();
  await act(() => vi.advanceTimersByTime(1));
  await expect.element(next).toBeDisabled();
  await act(() => field().form!.requestSubmit());
  expect(resolvePrompt).not.toHaveBeenCalled();

  await act(() => (screen.getByRole("button", { name: "Dismiss" }).element() as HTMLButtonElement).click());
  await expect.element(screen.getByText("julius@later.example.test")).toBeVisible();
  expect(field().value).toBe("");
  expect(resolvePrompt).not.toHaveBeenCalled();
});
