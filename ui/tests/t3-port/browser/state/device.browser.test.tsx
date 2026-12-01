import { EnvironmentId, ThreadId, type DeviceServiceState, type ScopedThreadRef } from "@t3tools/contracts";
import { scopedThreadKey } from "@t3tools/client-runtime/environment";
import { expect, it, vi } from "vite-plus/test";

import {
  applyDeviceSnapshot,
  resetDeviceSessionBaselinesForTests,
} from "~/components/preview/agentOpenedPreviews";
import { usePreviewMiniPlayerStore } from "~/previewMiniPlayerStore";
import { useRightPanelStore } from "~/rightPanelStore";
import { deviceEnvironment, useDeviceState } from "~/state/device";
import { render } from "../render";

const threadId = ThreadId.make("device-thread");
const phone = {
  hostId: "local",
  id: "phone",
  platform: "ios",
  name: "Phone",
  version: "26",
  booted: true,
  physical: false,
} as const;
const tablet = { ...phone, id: "tablet", name: "Tablet" };
const session = (device: typeof phone | typeof tablet) => ({
  threadId,
  hostId: device.hostId,
  deviceId: device.id,
  platform: device.platform,
  openedAt: "2026-10-01T00:00:00Z",
});
const baseline: DeviceServiceState = {
  hosts: [],
  hostStatus: "ready",
  hostStatuses: {},
  devices: [phone],
  sessions: [session(phone)],
  onboardingCompleted: true,
  agentAccessEnabled: true,
  hubBasePath: "/api/device-hub",
  revision: 1,
};

function cleanUp(...threads: ScopedThreadRef[]) {
  resetDeviceSessionBaselinesForTests();
  for (const ref of threads) {
    usePreviewMiniPlayerStore.getState().removeThread(ref);
    useRightPanelStore.getState().removeThread(ref);
  }
}

it.each([
  { label: "a floating preview", sheetLayout: false, autoShowFloatingPreview: true },
  { label: "an inline panel", sheetLayout: false, autoShowFloatingPreview: false },
  { label: "a sheet where devices do not open automatically", sheetLayout: true, autoShowFloatingPreview: true },
])("ignores existing sessions and waits for device metadata in $label", (options) => {
  const ref = { environmentId: EnvironmentId.make("device-snapshot"), threadId };
  const key = scopedThreadKey(ref);
  cleanUp(ref);
  using _cleanup = { [Symbol.dispose]: () => cleanUp(ref) };
  const floating = () => usePreviewMiniPlayerStore.getState().byThreadKey[key]?.source;
  const panels = () => useRightPanelStore.getState().byThreadKey[key]?.surfaces ?? [];
  const update = (state: DeviceServiceState) => applyDeviceSnapshot(ref.environmentId, state, options);

  update(baseline);
  expect(floating()).toBeUndefined();
  expect(panels()).toEqual([]);

  const sessions = [...baseline.sessions, session(tablet)];
  update({ ...baseline, sessions, revision: 2 });
  expect(floating()).toBeUndefined();
  expect(panels()).toEqual([]);

  const next = { ...baseline, devices: [phone, tablet], sessions, revision: 3 };
  update(next);
  update(next);
  const target = { hostId: tablet.hostId, deviceId: tablet.id, platform: tablet.platform, name: tablet.name };
  if (options.sheetLayout) {
    expect(floating()).toBeUndefined();
    expect(panels()).toEqual([]);
  } else if (options.autoShowFloatingPreview) {
    expect(floating()).toEqual({ kind: "device", ...target });
    expect(panels()).toEqual([]);
    update({ ...next, sessions: baseline.sessions, revision: 4 });
    expect(floating()).toBeUndefined();
  } else {
    expect(floating()).toBeUndefined();
    expect(panels()).toEqual([expect.objectContaining({ kind: "device", target })]);
  }
});

it("does not close a floating device with the same IDs in another environment", () => {
  const left = { environmentId: EnvironmentId.make("device-local"), threadId };
  const right = { environmentId: EnvironmentId.make("device-remote"), threadId };
  cleanUp(left, right);
  using _cleanup = { [Symbol.dispose]: () => cleanUp(left, right) };
  const options = { sheetLayout: false, autoShowFloatingPreview: true };
  for (const ref of [left, right]) {
    applyDeviceSnapshot(ref.environmentId, { ...baseline, sessions: [] }, options);
    applyDeviceSnapshot(ref.environmentId, baseline, options);
    expect(usePreviewMiniPlayerStore.getState().byThreadKey[scopedThreadKey(ref)]?.source).toMatchObject({
      kind: "device",
      deviceId: phone.id,
    });
  }

  applyDeviceSnapshot(left.environmentId, { ...baseline, sessions: [], revision: 2 }, options);
  const state = usePreviewMiniPlayerStore.getState().byThreadKey;
  expect(state[scopedThreadKey(left)]).toBeUndefined();
  expect(state[scopedThreadKey(right)]?.source).toMatchObject({
    kind: "device",
    deviceId: phone.id,
  });
});

it("reports the unavailable device service immediately without opening a subscription", async () => {
  using state = vi.spyOn(deviceEnvironment, "state");
  const environmentId = EnvironmentId.make("device-service-unavailable");
  function Probe() {
    const device = useDeviceState(environmentId);
    return (
      <button onClick={device.refresh}>
        {device.loaded ? device.state.hostStatus : "loading"} {device.error} {device.state.devices.length} devices
      </button>
    );
  }
  await using screen = await render(<Probe />, { router: false });
  const status = screen.getByRole("button", { name: "disabled 0 devices" });
  await expect.element(status).toBeVisible();
  await status.click();
  await expect.element(status).toBeVisible();
  expect(state).not.toHaveBeenCalled();
});
