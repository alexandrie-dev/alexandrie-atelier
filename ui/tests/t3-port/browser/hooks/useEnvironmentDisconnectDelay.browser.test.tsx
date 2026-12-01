import { EnvironmentId } from "@t3tools/contracts";
import { describe, expect, it, vi } from "vite-plus/test";

import { act, fakeTimers, render } from "../render";
import { useEnvironmentStateHeldFor } from "~/hooks/useEnvironmentDisconnectDelay";

const first = EnvironmentId.make("env-first");
const second = EnvironmentId.make("env-second");

function Probe(props: { environmentId: EnvironmentId | null }) {
  const held = useEnvironmentStateHeldFor(props.environmentId, 1_000);
  return <output>{held ? "held" : "waiting"}</output>;
}

describe("useEnvironmentStateHeldFor", () => {
  it("restarts the delay whenever the environment changes", async () => {
    await using screen = await render(<Probe environmentId={first} />, {
      // A bare hook probe; nothing here navigates.
      router: false,
    });
    using _timers = fakeTimers();
    await screen.rerender(<Probe environmentId={second} />);
    await expect.element(screen.getByText("waiting")).toBeInTheDocument();

    await act(() => vi.advanceTimersByTime(999));
    await expect.element(screen.getByText("waiting")).toBeInTheDocument();

    await act(() => vi.advanceTimersByTime(1));
    await expect.element(screen.getByText("held")).toBeInTheDocument();

    await screen.rerender(<Probe environmentId={null} />);
    await expect.element(screen.getByText("waiting")).toBeInTheDocument();
    await screen.rerender(<Probe environmentId={second} />);
    await expect.element(screen.getByText("waiting")).toBeInTheDocument();
    await act(() => vi.advanceTimersByTime(1_000));
    await expect.element(screen.getByText("held")).toBeInTheDocument();
  });
});

it.each([second, null])("does not reuse the original disconnect deadline after a brief switch to %s", async (between) => {
  using _timers = fakeTimers({ now: 1_000_000 });
  await using screen = await render(<Probe environmentId={first} />, { router: false });
  const status = screen.getByRole("status");
  await act(() => vi.advanceTimersByTime(700));
  await screen.rerender(<Probe environmentId={between} />);
  await act(() => vi.advanceTimersByTime(100));
  await screen.rerender(<Probe environmentId={first} />);

  await act(() => vi.advanceTimersByTime(200));
  await expect.element(status).toHaveTextContent("waiting");
  await act(() => vi.advanceTimersByTime(799));
  await expect.element(status).toHaveTextContent("waiting");
  await act(() => vi.advanceTimersByTime(1));
  await expect.element(status).toHaveTextContent("held");
});
