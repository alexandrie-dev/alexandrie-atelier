import { describe, expect, it, vi } from "vite-plus/test";
import { page, userEvent } from "vite-plus/test/browser";

import { act, render } from "../../render";
import type { EnvironmentId, ServerSettingsPatch } from "@t3tools/contracts";
import "~/index.css";

const ENVIRONMENT_ID = vi.hoisted(() => "workstation" as EnvironmentId);
const STUDIO_ID = vi.hoisted(() => "studio" as EnvironmentId);
const updateSettings = vi.hoisted(() => vi.fn<(request: {
  environmentId: EnvironmentId;
  input: { patch: ServerSettingsPatch };
}) => Promise<{ _tag: "Success" | "Failure" }>>());

vi.mock(import("~/state/presentation"), async (original) => {
  const { Atom } = await import("effect/reactivity");
  const actual = await original();
  const presentation = (label: string) => ({
    entry: { target: { label } },
    connection: { phase: "connected" },
    serverConfig: {
      environment: { capabilities: { usagePriceOverrides: true, usageModelAliases: true } },
    },
  });
  return {
    ...actual,
    environmentPresentations: {
      ...actual.environmentPresentations,
      presentationsAtom: Atom.make(new Map([
        [ENVIRONMENT_ID, presentation(ENVIRONMENT_ID)],
        [STUDIO_ID, presentation(STUDIO_ID)],
      ])) as never,
    },
  };
});
vi.mock(import("~/state/server"), async (original) => {
  const { Atom } = await import("effect/reactivity");
  const actual = await original();
  const settings = Atom.make({ usagePriceOverrides: {}, usageModelAliases: {} });
  return {
    ...actual,
    serverEnvironment: {
      ...actual.serverEnvironment,
      settingsValueAtom: (() => settings) as never,
    },
  };
});
vi.mock(import("~/state/session"), async (original) => {
  const { AsyncResult, Atom } = await import("effect/reactivity");
  const actual = await original();
  const session = Atom.make(
    AsyncResult.success({ authenticated: true, scopes: ["settings:write"] }),
  );
  return {
    ...actual,
    readEnvironmentScope: () => true,
    environmentSession: {
      ...actual.environmentSession,
      sessionStateAtom: (() => session) as never,
    },
  };
});
vi.mock(import("~/state/use-atom-command"), async (original) => ({
  ...(await original()),
  useAtomCommand: (() => updateSettings) as never,
}));

import { UsagePriceOverrides } from "~/components/usage/UsagePriceOverrides";

const renderPrices = (
  initialModel: string,
  selected: ReadonlySet<EnvironmentId> | null = new Set([ENVIRONMENT_ID]),
) => render(
    <UsagePriceOverrides
      usage={[]}
      initialSelectedEnvironmentIds={selected}
      initialModel={initialModel}
      onOpenChange={() => {}}
    />,
  );

describe("UsagePriceOverrides", () => {
  it("waits for a price before flagging an unpriced model's new row", async () => {
    await using _screen = await renderPrices("glm-5.3");
    const modelId = page.getByLabelText("New model ID");
    await expect.element(modelId).toHaveValue("glm-5.3");

    expect(page.getByRole("alert").elements()).toEqual([]);
    await expect.element(modelId).not.toHaveAttribute("aria-invalid");
    await expect.element(page.getByRole("button", { name: "Save changes" })).toBeDisabled();

    await userEvent.type(page.getByLabelText("Input price for glm-5.3"), "2");
    await expect
      .element(page.getByRole("alert"))
      .toHaveTextContent("Output is required on workstation.");
    await expect.element(page.getByRole("button", { name: "Save changes" })).toBeDisabled();
  });
});

it.each(["rejected-result", "thrown-error"] as const)(
  "keeps a successful price save and retries only the destination with a %s",
  async (failure) => {
    const pending = Promise.withResolvers<{ _tag: "Success" | "Failure" }>();
    let studioAttempts = 0;
    updateSettings.mockReset();
    updateSettings.mockImplementation(async ({ environmentId }) => {
      if (environmentId === STUDIO_ID && studioAttempts++ === 0) return pending.promise;
      return { _tag: "Success" };
    });
    await using _screen = await renderPrices("fixture-model", null);
    const input = page.getByLabelText("Input price for fixture-model");
    const output = page.getByLabelText("Output price for fixture-model");
    await userEvent.fill(input, "2.5");
    await userEvent.fill(output, "0");
    const request = (environmentId: EnvironmentId) => ({
      environmentId,
      input: { patch: { usagePriceOverrides: {
        "fixture-model": { inputCostPerMillionTokens: 2.5, outputCostPerMillionTokens: 0 },
      } } },
    });
    await expect.element(input).toHaveValue("2.5");
    await expect.element(output).toHaveValue("0");
    const save = page.getByRole("button", { name: "Save changes" });
    await expect.element(save).toBeEnabled();
    await userEvent.click(save);
    await expect.element(page.getByRole("status").getByText("Saved", { exact: true })).toBeVisible();
    await expect.element(page.getByRole("button", { name: "Saving…" })).toBeDisabled();
    await expect.element(input).toBeDisabled();
    expect(updateSettings.mock.calls.map(([payload]) => payload)).toEqual([
      request(ENVIRONMENT_ID), request(STUDIO_ID),
    ]);

    await act(async () => {
      if (failure === "thrown-error") pending.reject(new Error("Fixture destination failed"));
      else pending.resolve({ _tag: "Failure" });
      await pending.promise.catch(() => {});
    });
    await expect.element(page.getByRole("status").getByText(/Not saved/)).toBeVisible();
    await expect.element(input).toHaveValue("2.5");
    await userEvent.click(page.getByRole("button", { name: "Retry failed saves" }));

    await expect.element(page.getByRole("status").getByText("Saved", { exact: true })).toHaveLength(2);
    expect(updateSettings.mock.calls.map(([payload]) => payload)).toEqual([
      request(ENVIRONMENT_ID), request(STUDIO_ID), request(STUDIO_ID),
    ]);
  },
);
