import {
  EnvironmentId,
  ProviderDriverKind,
  ProviderInstanceId,
  type ServerProvider,
} from "@t3tools/contracts";
import { Atom } from "effect/reactivity";
import { useState } from "react";
import { page, userEvent } from "vite-plus/test/browser";
import { describe, expect, it, vi } from "vite-plus/test";

import { act, render } from "../../render";
import { AppAtomRegistryProvider, appAtomRegistry as registry } from "~/rpc/atomRegistry";

type AccountUpdate = (request: {
  environmentId: EnvironmentId;
  input: { patch: { providerInstances: Readonly<Record<string, unknown>> } };
}) => Promise<{ _tag: "Success" } | { _tag: "Failure" }>;

const setup = vi.hoisted(() => ({
  update: vi.fn<AccountUpdate>(async () => ({ _tag: "Success" })),
}));

const providersAtom = vi.hoisted(() => ({ current: null as unknown }));

vi.mock(import("~/state/server"), async (original) => {
  const actual = await original();
  return {
    ...actual,
    serverEnvironment: {
      ...actual.serverEnvironment,
      providersValueAtom: (() => providersAtom.current) as never,
      updateSettings: setup.update as never,
    },
  };
});
vi.mock(import("~/state/use-atom-command"), async (original) => ({
  ...(await original()),
  useAtomCommand: ((command: unknown) => command) as never,
}));
vi.mock(import("~/state/session"), async (original) => ({
  ...(await original()),
  useEnvironmentScope: () => true,
  readEnvironmentScope: () => true,
}));
vi.mock(import("~/hooks/useSettings"), async (original) => ({
  ...(await original()),
  useEnvironmentSettings: (() => ({ providerInstances: {} })) as never,
}));

import { AddCodexAccountDialog } from "~/components/settings/AddCodexAccountDialog";

const environmentId = EnvironmentId.make("local");

function codexProvider(
  instanceId: ProviderInstanceId,
  auth: ServerProvider["auth"],
): ServerProvider {
  return {
    instanceId,
    driver: ProviderDriverKind.make("codex"),
    installed: true,
    enabled: true,
    version: "test-version",
    status: "ready",
    auth,
    checkedAt: "2026-09-02T00:00:00.000Z",
    models: [],
    skills: [],
    slashCommands: [],
    setup: { canAuthenticate: true, canInstall: false },
  };
}

function createdInstanceId(index = 0): ProviderInstanceId {
  const [request] = setup.update.mock.calls[index]!;
  return ProviderInstanceId.make(Object.keys(request.input.patch.providerInstances)[0]!);
}

function Owner({
  onClose,
  onAccountCreated,
}: {
  readonly onClose: () => void;
  readonly onAccountCreated: (instanceId: ProviderInstanceId) => void;
}) {
  const [shown, setShown] = useState(true);
  return shown ? (
    <AddCodexAccountDialog
      environmentId={environmentId}
      onClose={() => {
        onClose();
        setShown(false);
      }}
      onAccountCreated={onAccountCreated}
      renderSetup={() => <p>Sign in to ChatGPT</p>}
    />
  ) : null;
}

describe("AddCodexAccountDialog", () => {
  it("plays its close animation before the owner unmounts it once the account connects", async () => {
    const atom = Atom.make<ReadonlyArray<ServerProvider> | null>([]).pipe(Atom.keepAlive);
    providersAtom.current = atom;
    const onClose = vi.fn();
    const onAccountCreated = vi.fn();
    // A long exit transition that the test finishes by hand, so the close is
    // observable mid-animation without waiting on real time.
    const style = document.createElement("style");
    style.textContent = `[data-slot="dialog-popup"] { transition: opacity 600s; }
      [data-slot="dialog-popup"][data-ending-style] { opacity: 0; }`;
    document.head.append(style);
    using _style = { [Symbol.dispose]: () => style.remove() };
    await using _screen = await render(
      <AppAtomRegistryProvider>
        <Owner onClose={onClose} onAccountCreated={onAccountCreated} />
      </AppAtomRegistryProvider>,
    );

    await userEvent.click(page.getByRole("button", { name: "Continue" }));
    const instanceId = createdInstanceId();
    await act(() => registry.set(atom, [codexProvider(instanceId, { status: "unauthenticated" })]));
    // Telling the owner about the account does not skip the dialog's own sign-in.
    await expect.element(page.getByText("Sign in to ChatGPT")).toBeVisible();

    await act(() =>
      registry.set(atom, [
        codexProvider(instanceId, { status: "authenticated", subscriptionSharing: true }),
      ]),
    );
    // Closing the dialog starts its exit animation; unmounting now would cut it off.
    await vi.waitFor(() => expect(document.getAnimations()).not.toHaveLength(0));
    expect(onClose).not.toHaveBeenCalled();

    await act(() => {
      for (const animation of document.getAnimations()) animation.finish();
    });
    await vi.waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    // onClose runs before the owner's unmount commits, so wait for the dialog to leave the DOM.
    await expect.element(page.getByRole("dialog")).not.toBeInTheDocument();
  });
});

it("retains the entered account name after a rejected write and permits one retry", async () => {
  const atom = Atom.make<ReadonlyArray<ServerProvider> | null>([]).pipe(Atom.keepAlive);
  providersAtom.current = atom;
  setup.update.mockClear();
  let rejectWrite!: (result: { _tag: "Failure" }) => void;
  setup.update.mockReturnValueOnce(new Promise((resolve) => { rejectWrite = resolve; }));
  const onClose = vi.fn();
  const onAccountCreated = vi.fn();
  await using _screen = await render(
    <AppAtomRegistryProvider>
      <Owner onClose={onClose} onAccountCreated={onAccountCreated} />
    </AppAtomRegistryProvider>,
  );
  const name = page.getByRole("textbox", { name: "Account name" });
  const next = page.getByRole("button", { name: "Continue" });
  await name.fill("   ");
  await expect.element(next).toBeDisabled();
  await name.fill("  Work fixtures  ");
  await next.click();
  await expect.element(name).toBeDisabled();
  await expect.element(page.getByRole("button", { name: "Adding account…" })).toBeDisabled();
  await act(() => (name.element() as HTMLInputElement).form!.requestSubmit());
  expect(setup.update).toHaveBeenCalledOnce();

  await act(() => rejectWrite({ _tag: "Failure" }));
  await expect.element(name).toHaveValue("  Work fixtures  ");
  await expect.element(next).toBeEnabled();
  expect(onClose).not.toHaveBeenCalled();
  expect(onAccountCreated).not.toHaveBeenCalled();

  await next.click();
  expect(setup.update).toHaveBeenCalledTimes(2);
  expect(onAccountCreated).toHaveBeenCalledExactlyOnceWith(createdInstanceId(1), "ChatGPT - Work fixtures");
  expect(createdInstanceId(0)).not.toBe(createdInstanceId(1));
});

it("stays in sign-in when a different account connects first", async () => {
  const atom = Atom.make<ReadonlyArray<ServerProvider> | null>([]).pipe(Atom.keepAlive);
  providersAtom.current = atom;
  setup.update.mockClear();
  const onClose = vi.fn();
  await using _screen = await render(
    <AppAtomRegistryProvider>
      <Owner onClose={onClose} onAccountCreated={() => {}} />
    </AppAtomRegistryProvider>,
  );
  await page.getByRole("button", { name: "Continue" }).click();
  const instanceId = createdInstanceId();
  const otherId = ProviderInstanceId.make("codex_other");
  await act(() => registry.set(atom, [
    codexProvider(instanceId, { status: "unauthenticated" }),
    codexProvider(otherId, { status: "authenticated", subscriptionSharing: true }),
  ]));
  await expect.element(page.getByText("Sign in to ChatGPT")).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Finish later" })).toBeEnabled();
  expect(onClose).not.toHaveBeenCalled();

  await page.getByRole("button", { name: "Finish later" }).click();
  expect(onClose).toHaveBeenCalledOnce();
  await expect.element(page.getByRole("dialog")).not.toBeInTheDocument();
});
