import { ProviderDriverKind, ProviderInstanceId } from "@t3tools/contracts";
import { expect, it } from "vite-plus/test";

import { render } from "../../render";
import { deriveProviderInstanceEntries } from "~/providerInstances";
import { ProviderModelPicker } from "~/components/chat/ProviderModelPicker";

const first = ProviderInstanceId.make("retention-first");
const second = ProviderInstanceId.make("retention-second");
const entries = deriveProviderInstanceEntries([first, second].map((instanceId) => ({
  instanceId,
  driver: ProviderDriverKind.make("codex"),
  enabled: true,
  installed: true,
  version: null,
  status: "ready" as const,
  auth: { status: "authenticated" as const },
  checkedAt: "2026-01-01T00:00:00.000Z",
  models: [],
  slashCommands: [],
  skills: [],
})));

function picker(instanceId: ProviderInstanceId, model: string) {
  const options = model === "default"
    ? [{ slug: "default", name: "Codex" }]
    : [{ slug: model, name: instanceId === first ? "First real model" : "Second real model" }];
  return (
    <ProviderModelPicker
      environmentId={null}
      activeInstanceId={instanceId}
      model={model}
      lockedProvider={null}
      instanceEntries={entries}
      modelOptionsByInstance={new Map([[instanceId, options]])}
      isComposerOwned
      triggerAriaLabel="Choose model"
      onInstanceModelChange={() => {}}
    />
  );
}

it("retains a discovered model through the default placeholder without leaking to another instance", async () => {
  await using screen = await render(picker(first, "model-first"));
  const label = screen.container.querySelector('[data-chat-provider-model-picker-label]')!;
  expect(label.textContent).toBe("First real model");

  await screen.rerender(picker(first, "default"));
  expect(label.textContent).toBe("First real model");

  await screen.rerender(picker(second, "default"));
  expect(label.textContent).toBe("Loading model…");

  await screen.rerender(picker(second, "model-second"));
  expect(label.textContent).toBe("Second real model");
  await screen.rerender(picker(second, "default"));
  expect(label.textContent).toBe("Second real model");
  await screen.rerender(picker(first, "default"));
  expect(label.textContent).toBe("Loading model…");
});
