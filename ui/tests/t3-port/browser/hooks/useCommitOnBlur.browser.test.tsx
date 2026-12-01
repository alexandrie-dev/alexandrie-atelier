import { describe, expect, it, vi } from "vite-plus/test";
import { userEvent } from "vite-plus/test/browser";

import { resolvePastedPath } from "@t3tools/shared/path";

import { act, render } from "../render";
import { DraftInput } from "~/components/ui/draft-input";

describe("settings draft commits", () => {
  it("preserves an external update when an untouched field loses focus", async () => {
    let saved = "~/";
    const commit = (next: string) => {
      saved = next;
    };
    await using screen = await render(<DraftInput value={saved} onCommit={commit} />);
    const input = screen.getByRole("textbox");
    await input.click();

    saved = "/projects";
    await screen.rerender(<DraftInput value={saved} onCommit={commit} />);
    await userEvent.tab();

    expect(saved).toBe("/projects");
  });

  it("preserves a saved edit when refocused before its server snapshot arrives", async () => {
    let saved = "~/";
    const commit = (next: string) => {
      saved = next;
    };
    await using screen = await render(<DraftInput value="~/" onCommit={commit} />);
    const input = screen.getByRole("textbox");
    await input.fill("/projects");
    await userEvent.tab();
    expect(saved).toBe("/projects");

    await input.click();
    await screen.rerender(<DraftInput value={saved} onCommit={commit} />);
    await userEvent.tab();

    expect(saved).toBe("/projects");
  });

  it("normalizes each change against the draft before it", async () => {
    let saved = "/mnt/old/";
    const commit = (next: string) => {
      saved = next;
    };
    await using screen = await render(
      <DraftInput value={saved} onCommit={commit} normalizeDraft={resolvePastedPath} />,
    );
    const input = screen.getByRole("textbox");
    await input.fill("/mnt/old//mnt/new");
    await userEvent.tab();
    expect(saved).toBe("/mnt/new");

    await input.fill("");
    await userEvent.type(input, "/tmp/a\\ b");
    await userEvent.tab();
    expect(saved).toBe("/tmp/a\\ b");
  });

  it.each([
    { label: "an active composition", isComposing: true, keyCode: 13 },
    { label: "the legacy composing key code", isComposing: false, keyCode: 229 },
  ])("keeps a settings draft focused on Enter during $label", async (composition) => {
    const commit = vi.fn();
    await using screen = await render(<DraftInput value="old directory" onCommit={commit} />);
    const input = screen.getByRole("textbox");
    await input.fill("日本語のディレクトリ");
    const composingEnter = new KeyboardEvent("keydown", {
      key: "Enter",
      isComposing: composition.isComposing,
      keyCode: composition.keyCode,
      bubbles: true,
      cancelable: true,
    });
    await act(() => input.element().dispatchEvent(composingEnter));
    expect(composingEnter.defaultPrevented).toBe(false);
    await expect.element(input).toHaveFocus();
    await expect.element(input).toHaveValue("日本語のディレクトリ");
    expect(commit).not.toHaveBeenCalled();

    await userEvent.keyboard("{Enter}");
    await expect.element(input).not.toHaveFocus();
    expect(commit).toHaveBeenCalledExactlyOnceWith("日本語のディレクトリ");
  });

  it.each([
    { incoming: "applied elsewhere", commits: ["my draft"] },
    { incoming: "my draft", commits: [] },
  ])("keeps a focused edit through a server snapshot of $incoming", async ({ incoming, commits }) => {
    const commit = vi.fn();
    await using screen = await render(<DraftInput value="before edit" onCommit={commit} />);
    const input = screen.getByRole("textbox");
    await input.fill("my draft");
    await screen.rerender(<DraftInput value={incoming} onCommit={commit} />);
    await expect.element(input).toHaveValue("my draft");
    expect(commit).not.toHaveBeenCalled();

    await userEvent.tab();
    expect(commit.mock.calls.flat()).toEqual(commits);
  });
});
