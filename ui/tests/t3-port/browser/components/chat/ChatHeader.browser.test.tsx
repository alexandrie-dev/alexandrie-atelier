// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/chat/ChatHeader.browser.test.tsx (MIT).
import "./timeline-fixture.css";
import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { expect, it, vi } from "vite-plus/test";
import { userEvent } from "vite-plus/test/browser";

const persisted = vi.hoisted(() => ({ title: "", writes: vi.fn() }));
const openMenu = vi.hoisted(() => vi.fn());
vi.mock(import("~/state/session"), async (importOriginal) => ({
  ...(await importOriginal()),
  useEnvironmentScope: () => true,
  readEnvironmentScope: () => true,
}));
vi.mock(import("~/state/use-orchestration-command"), async (importOriginal) => ({
  ...(await importOriginal()),
  useOrchestrationCommand: (() =>
    async (request: { environmentId: string; input: { threadId: string; title: string } }) => {
      persisted.writes(request);
      persisted.title = request.input.title;
      return { _tag: "Success" };
    }) as never,
}));
vi.mock(import("~/hooks/useThreadActionMenu"), () => ({
  useThreadActionMenu: () => ({ openMenu, closeMenu: () => {} }),
}));

import { render, stubGlobal } from "../../render";
import { ChatHeader } from "~/components/chat/ChatHeader";

function header(title: string, environmentId = "environment", threadId = "thread") {
  return (
    <>
      <ChatHeader
        activeThreadEnvironmentId={EnvironmentId.make(environmentId)}
        activeThreadId={ThreadId.make(threadId)}
        activeThreadTitle={title}
        isServerThread
        activeProject={null}
        parentThreadLink={null}
        onOpenThread={() => {}}
        rightPanelOpen={false}
        onNewThreadInProject={() => {}}
      />
      <div tabIndex={0}>Outside rename</div>
    </>
  );
}

it.each(["blur", "Enter"] as const)(
  "preserves a concurrent title update when an untouched rename ends with %s",
  async (finish) => {
    persisted.title = "New thread";
    await using screen = await render(header(persisted.title));
    await screen.getByRole("button", { name: "Chat actions for New thread" }).dblClick();
    const input = screen.getByRole("textbox", { name: "Chat title" });
    await expect.element(input).toHaveValue("New thread");

    persisted.title = "Fix login redirect";
    await screen.rerender(header(persisted.title));
    if (finish === "Enter") await userEvent.keyboard("{Enter}");
    else await screen.getByText("Outside rename").click();

    await expect.element(input).not.toBeInTheDocument();
    expect(persisted.title).toBe("Fix login redirect");

    await screen.rerender(header(persisted.title));
    await screen.getByRole("button", { name: "Chat actions for Fix login redirect" }).dblClick();
    await screen.getByRole("textbox", { name: "Chat title" }).fill("My edited title");
    persisted.title = "Another concurrent title";
    await screen.rerender(header(persisted.title));
    await userEvent.keyboard("{Enter}");
    await expect
      .element(screen.getByRole("textbox", { name: "Chat title" }))
      .not.toBeInTheDocument();
    expect(persisted.title).toBe("My edited title");
  },
);

it("opens the thread menu on a desktop title click without waiting", async () => {
  openMenu.mockClear();
  using _bridge = stubGlobal("desktopBridge", {});
  await using screen = await render(header("New thread"));
  await screen.getByRole("button", { name: "Chat actions for New thread" }).click();
  expect(openMenu).toHaveBeenCalledOnce();
});

it("keeps the Escape that cancels a rename from also reaching window shortcuts", async () => {
  persisted.title = "New thread";
  await using screen = await render(header(persisted.title));
  await screen.getByRole("button", { name: "Chat actions for New thread" }).dblClick();
  const input = screen.getByRole("textbox", { name: "Chat title" });
  await input.fill("Unsaved title");

  // The thread find bar closes from a window keydown listener that skips handled events.
  const windowEscapes: boolean[] = [];
  const recordEscape = (event: KeyboardEvent) => {
    if (event.key === "Escape") windowEscapes.push(event.defaultPrevented);
  };
  window.addEventListener("keydown", recordEscape);
  using _listener = {
    [Symbol.dispose]: () => window.removeEventListener("keydown", recordEscape),
  };
  await userEvent.keyboard("{Escape}");

  await expect.element(input).not.toBeInTheDocument();
  expect(persisted.title).toBe("New thread");
  expect(windowEscapes).toEqual([true]);
});

it.each([
  { target: "another chat", environmentId: "environment", threadId: "second" },
  { target: "the same chat ID on another environment", environmentId: "remote", threadId: "thread" },
])("discards an unfinished rename when switching to $target", async ({ environmentId, threadId }) => {
  persisted.title = "First chat";
  persisted.writes.mockClear();
  await using screen = await render(header(persisted.title));
  const rename = () => screen.getByRole("textbox", { name: "Chat title" });
  await screen.getByRole("button", { name: "Chat actions for First chat" }).dblClick();
  await rename().fill("Unfinished draft");

  await screen.rerender(header("Second chat", environmentId, threadId));
  await expect.element(rename()).not.toBeInTheDocument();
  expect(persisted.writes).not.toHaveBeenCalled();
  await screen.getByRole("button", { name: "Chat actions for Second chat" }).dblClick();
  await expect.element(rename()).toHaveValue("Second chat");
  await rename().fill("Committed on second chat");
  await userEvent.keyboard("{Enter}");

  await expect.element(rename()).not.toBeInTheDocument();
  expect(persisted.writes).toHaveBeenCalledExactlyOnceWith({
    environmentId,
    input: { threadId, title: "Committed on second chat" },
  });
});
