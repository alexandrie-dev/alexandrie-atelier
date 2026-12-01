import {
  EnvironmentId,
  ProviderDriverKind,
  ProviderInstanceId,
  type ServerProvider,
} from "@t3tools/contracts";
import { CHATGPT_USAGE_URL } from "@t3tools/shared/usageLimits";
import { describe, expect, it } from "vite-plus/test";
import { page, userEvent } from "vite-plus/test/browser";
import "~/index.css";

import { render } from "../../render";
import { UsageLimitsPooled } from "~/components/usage/UsageLimitsPooled";

const checkedAt = "2026-10-25T16:00:00.000Z";

function managedChatGpt(instanceId: string, displayName: string): ServerProvider {
  return {
    instanceId: ProviderInstanceId.make(instanceId),
    driver: ProviderDriverKind.make("codex"),
    displayName,
    enabled: true,
    installed: true,
    version: "0.164.0",
    status: "ready",
    auth: { status: "authenticated" },
    checkedAt,
    models: [],
    slashCommands: [],
    skills: [],
    usageLimits: {
      checkedAt,
      windows: [],
      unavailable: { reason: "unsupported", message: "Track usage in ChatGPT." },
      externalUsage: { label: "ChatGPT usage", url: CHATGPT_USAGE_URL },
    },
  };
}

describe("UsageLimitsPooled ChatGPT usage card", () => {
  it("names the managed connections it covers", async () => {
    const presentations = new Map([
      [
        EnvironmentId.make("desk"),
        {
          entry: { target: { label: "Desk" } },
          serverConfig: {
            providers: [
              managedChatGpt("chatgpt_work", "ChatGPT Work"),
              managedChatGpt("chatgpt_personal", "ChatGPT Personal"),
            ],
          },
        },
      ],
    ]);
    await using screen = await render(
      <UsageLimitsPooled presentations={presentations} now={Date.parse(checkedAt)} />,
    );

    await expect
      .element(screen.getByText("ChatGPT Work on Desk, ChatGPT Personal on Desk"))
      .toBeVisible();
    await expect
      .element(screen.getByText("View usage in ChatGPT with your connected account."))
      .toBeVisible();
  });
});

it.each(["hover", "keyboard"] as const)(
  "keeps one limit popup scoped to the current account after %s activation and removal",
  async (input) => {
    const provider = (label: string, instanceId: string, usedPercent: number) => ({
      ...managedChatGpt(instanceId, label),
      usageLimits: {
        checkedAt,
        credentialFingerprint: instanceId,
        windows: [{ id: "weekly", kind: "weekly" as const, label: "Weekly", usedPercent }],
      },
    });
    const personal = provider("Personal CLI", "fixture-personal", 75);
    const work = provider("Work CLI", "fixture-work", 20);
    const show = (includeWork: boolean) => (
      <UsageLimitsPooled
        presentations={new Map([
          [EnvironmentId.make("home-desk"), {
            entry: { target: { label: "Home desk" } },
            serverConfig: { providers: [personal] },
          }],
          ...(includeWork ? [[EnvironmentId.make("work-desk"), {
            entry: { target: { label: "Work desk" } },
            serverConfig: { providers: [work] },
          }]] as const : []),
        ])}
        now={Date.parse(checkedAt)}
      />
    );
    const container = document.createElement("div");
    container.style.width = "700px";
    container.dataset.limitPopoverFixture = "";
    const style = document.head.appendChild(document.createElement("style"));
    // These iconless controls have no intrinsic size in the isolated browser fixture.
    style.textContent = "[data-limit-popover-fixture] [data-slot=popover-trigger] { min-width: 90px; min-height: 28px }";
    using _style = { [Symbol.dispose]: () => style.remove() };
    await using screen = await render(show(true), { container });
    const personalBar = screen.getByRole("button", { name: /Personal CLI: 25% left/ });
    const workBar = screen.getByRole("button", { name: /Work CLI: 80% left/ });
    const popup = page.getByRole("dialog");
    const activate = async (target: typeof personalBar) => {
      if (input === "hover") await userEvent.hover(target);
      else {
        (target.element() as HTMLElement).focus();
        await userEvent.keyboard("{Enter}");
      }
    };
    await expect.element(personalBar).toBeVisible();
    await activate(personalBar);
    await expect.element(popup.getByText("25%", { exact: true })).toBeVisible();
    await expect.element(popup.getByText("Home desk", { exact: true })).toBeVisible();
    await activate(workBar);
    await expect.element(popup.getByText("80%", { exact: true })).toBeVisible();
    await expect.element(popup.getByText("Work desk", { exact: true })).toBeVisible();
    await expect.element(popup.getByText("25%", { exact: true })).not.toBeInTheDocument();
    await expect.element(popup).toHaveLength(1);

    await screen.rerender(show(false));
    await expect.element(workBar).not.toBeInTheDocument();
    await expect.element(popup).not.toBeInTheDocument();
    if (input === "hover") await userEvent.hover(screen.getByRole("heading", { name: "Codex" }));
    await screen.rerender(show(true));
    await expect.element(workBar).toBeVisible();
    await activate(workBar);
    await expect.element(popup.getByText("80%", { exact: true })).toBeVisible();
  },
);
