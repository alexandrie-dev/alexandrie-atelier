import { describe, expect, it, vi } from "vite-plus/test";

import { act, fakeTimers, render } from "../render";
import { LIVE_REFRESH_MIN_INTERVAL_MS, useLiveRefresh } from "~/hooks/useLiveRefresh";

function Probe(props: {
  readonly refresh: () => void;
  readonly viewKey: string;
  readonly enabled?: boolean;
  readonly intervalMs?: number | null;
  readonly refreshOnShow?: boolean;
}) {
  useLiveRefresh(props.refresh, {
    key: props.viewKey,
    enabled: props.enabled ?? true,
    ...(props.intervalMs !== undefined ? { intervalMs: props.intervalMs } : {}),
    ...(props.refreshOnShow !== undefined ? { refreshOnShow: props.refreshOnShow } : {}),
  });
  return null;
}

describe("useLiveRefresh", () => {
  it("with refreshOnShow, reads on every show unless it read within the floor", async () => {
    const refresh = vi.fn();
    // The first enable reads the clock.
    using _timers = fakeTimers({ now: 1_000_000 });
    const probe = (enabled: boolean) => (
      <Probe refresh={refresh} viewKey="show" enabled={enabled} refreshOnShow intervalMs={null} />
    );
    // A bare hook probe; nothing here navigates.
    await using screen = await render(probe(true), { router: false });
    expect(refresh).toHaveBeenCalledTimes(1);

    await screen.rerender(probe(false));
    await act(() => vi.advanceTimersByTime(LIVE_REFRESH_MIN_INTERVAL_MS - 1));
    await screen.rerender(probe(true));
    expect(refresh).toHaveBeenCalledTimes(1);

    await screen.rerender(probe(false));
    await act(() => vi.advanceTimersByTime(1));
    await screen.rerender(probe(true));
    expect(refresh).toHaveBeenCalledTimes(2);
  });

  it("with intervalMs null, never refreshes on a timer", async () => {
    const periodic = vi.fn();
    const untimed = vi.fn();
    // The interaction clock starts when the first view mounts.
    using _timers = fakeTimers({ now: 1_000_000 });
    await using _screen = await render(
      <>
        <Probe refresh={periodic} viewKey="periodic" intervalMs={60_000} />
        <Probe refresh={untimed} viewKey="untimed" intervalMs={null} />
      </>,
      // A bare hook probe; nothing here navigates.
      { router: false },
    );

    // Past the default 5 minute interval, but inside the 6 minute idle cutoff.
    await act(() => vi.advanceTimersByTime(5.5 * 60_000));

    expect(periodic).toHaveBeenCalledTimes(5);
    expect(untimed).not.toHaveBeenCalled();
  });
});

it.each(["focus", "visibilitychange"] as const)(
  "keeps refresh cooldowns separate by view on %s and discards disabled listeners",
  async (eventName) => {
    using _timers = fakeTimers({ now: 1_000_000 });
    const refreshLeft = vi.fn();
    const refreshRight = vi.fn();
    const view = (showRight: boolean, leftEnabled = true) => (
      <>
        <Probe
          viewKey={`cooldown-left-${eventName}`}
          refresh={refreshLeft}
          enabled={leftEnabled}
          intervalMs={null}
        />
        {showRight && (
          <Probe viewKey={`cooldown-right-${eventName}`} refresh={refreshRight} intervalMs={null} />
        )}
      </>
    );
    using visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const signal = () =>
      act(() => {
        const target = eventName === "focus" ? window : document;
        target.dispatchEvent(new Event(eventName));
      });
    await using screen = await render(view(false), { router: false });
    await act(() => vi.advanceTimersByTime(LIVE_REFRESH_MIN_INTERVAL_MS));
    await screen.rerender(view(true));
    expect(refreshLeft).not.toHaveBeenCalled();
    expect(refreshRight).not.toHaveBeenCalled();

    visibility.mockReturnValue("hidden");
    await signal();
    expect(refreshLeft).not.toHaveBeenCalled();
    expect(refreshRight).not.toHaveBeenCalled();
    visibility.mockReturnValue("visible");
    await signal();
    expect(refreshLeft).toHaveBeenCalledOnce();
    expect(refreshRight).not.toHaveBeenCalled();

    await screen.rerender(view(true, false));
    await act(() => vi.advanceTimersByTime(LIVE_REFRESH_MIN_INTERVAL_MS));
    await signal();
    expect(refreshLeft).toHaveBeenCalledOnce();
    expect(refreshRight).toHaveBeenCalledOnce();
  },
);
