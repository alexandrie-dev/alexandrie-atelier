import { SecretProviderId, SecretProviderKind } from "@t3tools/contracts";
import { describe, expect, it, vi } from "vite-plus/test";
import { userEvent } from "vite-plus/test/browser";

import { render, type Screen } from "../../render";
import { SecretSourceInput } from "~/components/settings/SecretSourceInput";

const personal = SecretProviderId.make("personal");
const work = SecretProviderId.make("work");
const sources = [
  { id: personal, kind: SecretProviderKind.make("one_password"), label: "Personal" },
  { id: work, kind: SecretProviderKind.make("one_password"), label: "Work" },
];

const reference = (screen: Screen) => screen.getByRole("textbox", { name: "API key reference" });

async function commitReference(screen: Screen, value: string) {
  await userEvent.clear(reference(screen));
  await userEvent.type(reference(screen), value);
  await userEvent.keyboard("{Enter}");
}

describe("SecretSourceInput", () => {
  it("moves a reference to another provider only once one is committed for it", async () => {
    const onSecretChange = vi.fn();
    const onValidityChange = vi.fn();
    await using screen = await render(
      <SecretSourceInput
        aria-label="API key"
        value={{ provider: personal, reference: "op://Private/OpenAI/credential" }}
        sources={sources}
        onCommit={() => {}}
        onSecretChange={onSecretChange}
        onValidityChange={onValidityChange}
      />,
    );

    await userEvent.click(screen.getByRole("combobox", { name: "API key source" }));
    await userEvent.click(screen.getByRole("option", { name: "Work" }));
    expect(onSecretChange).not.toHaveBeenCalled();
    expect(onValidityChange).toHaveBeenLastCalledWith(false);
    await expect.element(reference(screen)).toHaveValue("");

    await commitReference(screen, "op://Shared/OpenAI/credential");
    expect(onSecretChange).toHaveBeenCalledExactlyOnceWith({
      provider: work,
      reference: "op://Shared/OpenAI/credential",
    });
    expect(onValidityChange).toHaveBeenLastCalledWith(true);
  });

  it("removes the reference when its field is cleared", async () => {
    const onSecretChange = vi.fn();
    await using screen = await render(
      <SecretSourceInput
        aria-label="API key"
        value={{ provider: personal, reference: "op://Private/OpenAI/credential" }}
        sources={sources}
        onCommit={() => {}}
        onSecretChange={onSecretChange}
      />,
    );

    await commitReference(screen, "invalid-reference");
    await expect.element(reference(screen)).toHaveAttribute("aria-invalid", "true");
    await userEvent.clear(reference(screen));
    await userEvent.keyboard("{Enter}");
    expect(onSecretChange).toHaveBeenCalledExactlyOnceWith(undefined);
  });

  it("rejects a reference 1Password cannot read", async () => {
    const onSecretChange = vi.fn();
    const onValidityChange = vi.fn();
    await using screen = await render(
      <SecretSourceInput
        aria-label="API key"
        value={{ provider: personal, reference: "op://Private/OpenAI/credential" }}
        sources={sources}
        onCommit={() => {}}
        onSecretChange={onSecretChange}
        onValidityChange={onValidityChange}
      />,
    );

    await commitReference(screen, "Private/OpenAI/credential");
    expect(onSecretChange).not.toHaveBeenCalled();
    expect(onValidityChange).toHaveBeenLastCalledWith(false);
    await expect.element(reference(screen)).toHaveAttribute("aria-invalid", "true");
    await expect.element(reference(screen)).toHaveValue("Private/OpenAI/credential");
    await commitReference(screen, "op://Private/OpenAI/replacement");
    expect(onValidityChange).toHaveBeenLastCalledWith(true);
    expect(onSecretChange).toHaveBeenCalledExactlyOnceWith({
      provider: personal,
      reference: "op://Private/OpenAI/replacement",
    });
  });
});

it("discards a rejected draft when returning to the committed provider", async () => {
  const onSecretChange = vi.fn();
  const onValidityChange = vi.fn();
  const savedReference = { provider: personal, reference: "op://Fixture/Service/credential" };
  await using screen = await render(
    <SecretSourceInput
      aria-label="API key"
      value={savedReference}
      sources={sources}
      onCommit={() => {}}
      onSecretChange={onSecretChange}
      onValidityChange={onValidityChange}
    />,
  );
  const choose = async (label: string) => {
    await userEvent.click(screen.getByRole("combobox", { name: "API key source" }));
    await userEvent.click(screen.getByRole("option", { name: label }));
  };

  await choose("Work");
  await commitReference(screen, "invalid draft");
  await expect.element(reference(screen)).toHaveAttribute("aria-invalid", "true");
  expect(onValidityChange).toHaveBeenLastCalledWith(false);
  expect(onSecretChange).not.toHaveBeenCalled();

  await choose("Personal");
  await expect.element(reference(screen)).toHaveValue(savedReference.reference);
  await expect.element(reference(screen)).toHaveAttribute("aria-invalid", "false");
  expect(onValidityChange).toHaveBeenLastCalledWith(true);
  expect(onSecretChange).not.toHaveBeenCalled();

  await choose("Work");
  await expect.element(reference(screen)).toHaveValue("");
  expect(onValidityChange).toHaveBeenLastCalledWith(false);
});

it("keeps a missing configured source selectable and clears the reference on choosing a value", async () => {
  const onSecretChange = vi.fn();
  const onValidityChange = vi.fn();
  const savedReference = { provider: work, reference: "op://Fixture/Service/credential" };
  await using screen = await render(
    <SecretSourceInput
      aria-label="API key"
      value={savedReference}
      sources={[sources[0]!]}
      onCommit={() => {}}
      onSecretChange={onSecretChange}
      onValidityChange={onValidityChange}
    />,
  );
  const select = screen.getByRole("combobox", { name: "API key source" });
  await expect.element(select).toHaveAttribute("title", "work");
  await expect.element(reference(screen)).toHaveValue(savedReference.reference);
  expect(onSecretChange).not.toHaveBeenCalled();

  await userEvent.click(select);
  await expect.element(screen.getByRole("option", { name: "work" })).toBeVisible();
  await userEvent.click(screen.getByRole("option", { name: "Value" }));
  expect(onSecretChange).toHaveBeenCalledExactlyOnceWith(undefined);
  expect(onValidityChange).toHaveBeenLastCalledWith(true);
});
