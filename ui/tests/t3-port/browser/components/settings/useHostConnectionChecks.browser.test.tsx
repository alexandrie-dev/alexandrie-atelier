import { DeviceHostUnavailableError, EnvironmentId } from "@t3tools/contracts";
import * as Cause from "effect/Cause";
import { AsyncResult } from "effect/reactivity";
import { describe, expect, it, vi } from "vite-plus/test";

import { act, render } from "../../render";

const state = vi.hoisted(() => ({ test: vi.fn() }));
function setup() {
  state.test.mockReset();
}

vi.mock(import("~/state/use-atom-command"), async (original) => ({
  ...(await original()),
  useAtomCommand: (() => state.test) as never,
}));
vi.mock(import("~/state/session"), async (original) => ({
  ...(await original()),
  readEnvironmentScope: (() => true) as never,
}));

import { deviceHostConnectionKey } from "~/components/settings/deviceHostConnectionChecks";
import { useHostConnectionChecks } from "~/components/settings/useHostConnectionChecks";

const environmentId = EnvironmentId.make("environment-1");
const targets = [{ environmentId, label: "This Mac", connected: true }];

function Harness({
  onReady,
  checkTargets = targets,
}: {
  onReady: (run: ReturnType<typeof useHostConnectionChecks>) => void;
  checkTargets?: typeof targets;
}) {
  onReady(useHostConnectionChecks(checkTargets));
  return null;
}

describe("useHostConnectionChecks", () => {
  it("reports a failed check by its message, without a stack trace", async () => {
    setup();
    state.test.mockResolvedValue(
      AsyncResult.failure(
        Cause.fail(
          new DeviceHostUnavailableError({
            hostId: "mac",
            hostLabel: "Mac mini",
            reason: "SSH connection refused.",
          }),
        ),
      ),
    );
    let checks!: ReturnType<typeof useHostConnectionChecks>;
    await using _screen = await render(<Harness onReady={(next) => (checks = next)} />, {
      router: false, // the hook reads no route state
    });

    const results = await act(() =>
      checks.testConnection({ kind: "ssh", id: "mac", label: "Mac mini", target: "user@mac" }),
    );

    expect(results?.[environmentId]).toEqual({
      status: "failed",
      error: "Mac mini is unavailable: SSH connection refused.",
    });
  });
});

it("deduplicates a pending check and keeps results for two connection settings separate", async () => {
  setup();
  const disconnected = EnvironmentId.make("environment-disconnected");
  const checkTargets = [...targets, { environmentId: disconnected, label: "Offline", connected: false }];
  const left = { kind: "ssh", id: "mac", label: "Mac", target: "runner.invalid", port: 2201 } as const;
  const right = { ...left, port: 2202 };
  const leftKey = deviceHostConnectionKey(left);
  const rightKey = deviceHostConnectionKey(right);
  const connected = AsyncResult.success({ kind: "ssh", platforms: [] });
  let finishLeft!: (result: typeof connected) => void;
  state.test.mockReturnValueOnce(new Promise((resolve) => { finishLeft = resolve; }));
  state.test.mockResolvedValueOnce(AsyncResult.fail(new Error("Connection refused.")));
  let checks!: ReturnType<typeof useHostConnectionChecks>;
  await using _screen = await render(
    <Harness checkTargets={checkTargets} onReady={(next) => (checks = next)} />,
    { router: false },
  );
  let pending: ReturnType<typeof checks.testConnection>;
  await act(async () => {
    pending = checks.testConnection(left);
    expect(await checks.testConnection(left)).toBeUndefined();
  });
  expect(checks.checks[leftKey]?.[environmentId]).toEqual({ status: "pending" });
  const refused = await act(() => checks.testConnection(right));
  expect(refused?.[environmentId]).toEqual({ status: "failed", error: "Connection refused." });
  expect(checks.checks[leftKey]?.[environmentId]).toEqual({ status: "pending" });

  await act(async () => {
    finishLeft(connected);
    expect((await pending)?.[environmentId]).toEqual({ status: "connected", platforms: [] });
  });
  expect(state.test.mock.calls).toEqual([
    [{ environmentId, input: left }],
    [{ environmentId, input: right }],
  ]);
  expect(checks.checks[leftKey]?.[environmentId]).toEqual({ status: "connected", platforms: [] });
  expect(checks.checks[rightKey]?.[environmentId]).toEqual({ status: "failed", error: "Connection refused." });
  expect(checks.checks[leftKey]?.[disconnected]).toEqual({ status: "failed", error: "Environment disconnected" });
});
