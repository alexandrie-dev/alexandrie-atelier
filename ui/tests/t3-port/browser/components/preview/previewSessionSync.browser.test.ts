import {
  EnvironmentId,
  ThreadId,
  type PreviewEvent,
  type PreviewListResult,
  type PreviewSessionSnapshot,
  type ScopedThreadRef,
} from "@t3tools/contracts";
import { AsyncResult, Atom } from "effect/reactivity";
import { createElement } from "react";
import { describe, expect, it, vi } from "vite-plus/test";

import { act, fakeTimers, render } from "../../render";

// Only the transport is substituted. The hook, atom registry and preview
// store run unchanged, including idle-TTL node removal.
type ListResult = AsyncResult.AsyncResult<PreviewListResult, never>;
type EventResult = AsyncResult.AsyncResult<PreviewEvent, never>;
const listKey = (environmentId: string, threadId: string) => JSON.stringify([environmentId, threadId]);
const harness = vi.hoisted(() => ({
  lists: new Map<string, { requests: number; atom: Atom.Writable<ListResult> }>(),
  events: new Map<string, Atom.Writable<EventResult>>(),
}));

vi.mock("~/env", () => ({ isElectron: true }));

vi.mock("~/state/preview", async () => {
  const { AsyncResult, Atom } = await import("effect/reactivity");
  return {
    previewEnvironment: {
      list: (target: { environmentId: string; input: { threadId: string } }) => {
        const key = listKey(target.environmentId, target.input.threadId);
        let entry = harness.lists.get(key);
        if (!entry) {
          let current: ListResult = AsyncResult.initial();
          const created = {
            requests: 0,
            atom: Atom.writable(
              () => {
                created.requests += 1;
                return AsyncResult.waiting(current);
              },
              (ctx, value: ListResult) => {
                current = value;
                ctx.setSelf(value);
              },
            ),
          };
          entry = created;
          harness.lists.set(key, entry);
        }
        return entry.atom;
      },
      events: (target: { environmentId: string }) => {
        let atom = harness.events.get(target.environmentId);
        if (!atom) {
          atom = Atom.make<EventResult>(AsyncResult.initial());
          harness.events.set(target.environmentId, atom);
        }
        return atom;
      },
    },
  };
});

import { readThreadPreviewState, resetPreviewStateForTests } from "~/previewStateStore";
import { AppAtomRegistryProvider, appAtomRegistry } from "~/rpc/atomRegistry";
import { previewEnvironment } from "~/state/preview";
import { useDesktopHostedPreviewSessions } from "~/components/preview/usePreviewSession";

describe("desktop-hosted preview session sync", () => {
  it("stops syncing a thread once its last tab closes and resumes when a tab opens again", async () => {
    resetPreviewStateForTests();
    const ref = {
      environmentId: EnvironmentId.make("preview-sync-release"),
      threadId: ThreadId.make("thread-sync-release"),
    };
    previewEnvironment.events({ environmentId: ref.environmentId, input: {} });
    previewEnvironment.list({
      environmentId: ref.environmentId,
      input: { threadId: ref.threadId },
    });
    const events = harness.events.get(ref.environmentId)!;
    const listAtom = harness.lists.get(listKey(ref.environmentId, ref.threadId))!.atom;
    const listRequests = () => harness.lists.get(listKey(ref.environmentId, ref.threadId))!.requests;
    const isListMounted = () => appAtomRegistry.getNodes().has(listAtom);
    const snapshot = (tabId: string): PreviewSessionSnapshot => ({
      threadId: ref.threadId,
      tabId,
      navStatus: { _tag: "Idle" },
      canGoBack: false,
      canGoForward: false,
      updatedAt: "2026-10-02T00:00:00.000Z",
    });
    let revision = 0;
    const emit = (type: "opened" | "closed", tabId: string) =>
      act(async () => {
        revision += 1;
        const base = {
          threadId: ref.threadId,
          tabId,
          serverEpoch: "epoch-1",
          revision,
          createdAt: "2026-10-02T00:00:00.000Z",
        };
        appAtomRegistry.set(
          events,
          AsyncResult.success(
            type === "opened" ? { ...base, type, snapshot: snapshot(tabId) } : { ...base, type },
          ),
        );
      });

    function DesktopSessionSync() {
      useDesktopHostedPreviewSessions(ref.environmentId);
      return null;
    }
    // The hook renders nothing and never reads or changes the route.
    await using _screen = await render(
      createElement(AppAtomRegistryProvider, null, createElement(DesktopSessionSync)),
      { router: false },
    );
    using _timers = fakeTimers();

    await emit("opened", "first");
    await emit("opened", "second");
    appAtomRegistry.set(
      listAtom,
      AsyncResult.success({
        serverEpoch: "epoch-1",
        revision,
        sessions: [snapshot("first"), snapshot("second")],
      }),
    );
    expect(listRequests()).toBe(1);

    // One tab is still open, so the thread keeps syncing.
    await emit("closed", "first");
    await act(async () => vi.advanceTimersByTime(5_000));
    expect(isListMounted()).toBe(true);

    await emit("closed", "second");
    await act(async () => vi.advanceTimersByTime(5_000));
    expect(readThreadPreviewState(ref).sessions).toEqual({});
    expect(isListMounted()).toBe(false);

    await emit("opened", "third");
    expect(listRequests()).toBe(2);
    expect(Object.keys(readThreadPreviewState(ref).sessions)).toEqual(["third"]);
    await emit("closed", "third");
    expect(readThreadPreviewState(ref).sessions).toEqual({});
    resetPreviewStateForTests();
  });

  it.each([
    { label: "identical threads in separate environments", sharedThread: true },
    { label: "separate threads in the same environment", sharedThread: false },
  ])("isolates late preview lists and tab closure for $label", async ({ sharedThread }) => {
    resetPreviewStateForTests();
    using _reset = { [Symbol.dispose]: resetPreviewStateForTests };
    const left = {
      environmentId: EnvironmentId.make(`preview-isolation-${sharedThread}`),
      threadId: ThreadId.make("thread-left"),
    };
    const right = {
      environmentId: sharedThread ? EnvironmentId.make("preview-isolation-remote") : left.environmentId,
      threadId: sharedThread ? left.threadId : ThreadId.make("thread-right"),
    };
    function DesktopSessionSync() {
      useDesktopHostedPreviewSessions(left.environmentId);
      useDesktopHostedPreviewSessions(sharedThread ? right.environmentId : null);
      return null;
    }
    await using _screen = await render(
      createElement(AppAtomRegistryProvider, null, createElement(DesktopSessionSync)),
      { router: false },
    );
    using _timers = fakeTimers();

    const tabId = "shared-tab-id";
    const instant = "2026-10-02T00:00:00.000Z";
    const snapshot = (ref: ScopedThreadRef, canGoBack: boolean): PreviewSessionSnapshot => ({
      threadId: ref.threadId,
      tabId,
      navStatus: { _tag: "Idle" },
      canGoBack,
      canGoForward: false,
      updatedAt: instant,
    });
    const emit = (
      ref: ScopedThreadRef,
      revision: number,
      event: { type: "closed" } | { type: "opened" | "navigated"; snapshot: PreviewSessionSnapshot },
    ) =>
      act(async () => {
        appAtomRegistry.set(
          harness.events.get(ref.environmentId)!,
          AsyncResult.success({
            ...event, threadId: ref.threadId, tabId, revision, createdAt: instant, serverEpoch: "epoch-1",
          }),
        );
      });
    const listFor = (ref: ScopedThreadRef) =>
      harness.lists.get(listKey(ref.environmentId, ref.threadId))!;
    const receive = (ref: ScopedThreadRef, revision: number, entry: PreviewSessionSnapshot) =>
      act(async () => {
        appAtomRegistry.set(listFor(ref).atom, AsyncResult.success({
          serverEpoch: "epoch-1", revision, sessions: [entry],
        }));
      });

    const leftTab = snapshot(left, false);
    const rightTab = snapshot(right, true);
    await emit(left, 1, { type: "opened", snapshot: leftTab });
    await emit(right, 2, { type: "opened", snapshot: rightTab });
    await receive(left, 1, leftTab);
    await receive(right, 2, rightTab);
    expect(readThreadPreviewState(left).sessions[tabId]).toEqual(leftTab);
    expect(readThreadPreviewState(right).sessions[tabId]).toEqual(rightTab);

    await emit(left, 3, { type: "closed" });
    await receive(left, 2, leftTab);
    expect(readThreadPreviewState(left).sessions).toEqual({});
    expect(readThreadPreviewState(right).sessions[tabId]).toEqual(rightTab);
    const leftRequests = listFor(left).requests;
    await act(async () => vi.advanceTimersByTime(5_000));

    const navigated = { ...rightTab, canGoForward: true };
    await emit(right, 4, { type: "navigated", snapshot: navigated });
    expect(readThreadPreviewState(right).sessions[tabId]).toEqual(navigated);
    expect(readThreadPreviewState(left).sessions).toEqual({});
    expect(listFor(left).requests).toBe(leftRequests);
    await emit(right, 5, { type: "closed" });
  });
});
