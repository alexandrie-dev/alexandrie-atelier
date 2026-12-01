// Partial upstream suite; full source is in the pending-browser-wave6 scratch archive.
// Pending case: imports a VS Code JSONC theme from paste
// Pending case: imports a VS Code JSONC theme from file
// Pending case: imports each VS Code JSONC theme in a file batch
// Blocked: VS Code JSONC paste and file imports produce no installed themes.
import { StrictMode } from "react";
import { describe, expect, it, vi } from "vite-plus/test";
import { page, userEvent } from "vite-plus/test/browser";

import { act, render } from "../../render";
import {
  CUSTOM_THEMES_STORAGE_KEY,
  getCustomThemes,
  installCustomTheme,
  invalidateCustomThemes,
  parseThemeFile,
  themeColorToHex,
  THEME_FILE_VERSION,
} from "~/themePalette";
import { importOpenVsxThemeExtension, type OpenVsxThemeExtension } from "~/openVsxThemes";
import { ThemeImportDialog } from "~/components/settings/ThemeImportDialog";

const searchOpenVsxThemes = vi.hoisted(() => vi.fn());

vi.mock("~/openVsxThemes", () => ({
  searchOpenVsxThemes,
  importOpenVsxThemeExtension: vi.fn(),
}));

const extension: OpenVsxThemeExtension = {
  id: "acme.nightfall",
  collectionId: "acme.nightfall",
  name: "Nightfall",
  publisher: "acme",
  description: "A dark theme",
  downloadCount: 10,
  iconUrl: null,
  sourceUrl: null,
  manifestUrl: "https://example.test/manifest",
  sha256Url: "https://example.test/sha256",
  vsixUrl: "https://example.test/vsix",
  version: "1.0.0",
  license: "MIT",
};

describe("ThemeImportDialog", () => {
  // StrictMode replays ref attach/detach on mount, which must not end the session.
  it("searches Open VSX under StrictMode", async () => {
    searchOpenVsxThemes.mockReset();
    searchOpenVsxThemes.mockResolvedValue([extension]);
    await using _screen = await render(
      <StrictMode>
        <ThemeImportDialog
          open
          onOpenChange={() => {}}
          onImported={() => true}
          onImportedMany={() => {}}
        />
      </StrictMode>,
    );

    // One input event: keystrokes more than the search debounce apart would search a prefix first.
    await userEvent.fill(page.getByLabelText("Search Open VSX themes"), "night");

    await expect.element(page.getByRole("heading", { name: "Nightfall" })).toBeVisible();
    expect(searchOpenVsxThemes).toHaveBeenCalledWith(
      "night",
      expect.objectContaining({ sortBy: "downloadCount" }),
    );
  });
});

const theme = (name: string, accent = "#3b82f6", css?: string) => ({
  version: THEME_FILE_VERSION,
  name,
  appearance: "dark",
  colors: { accent },
  ...(css ? { css } : {}),
});

const themeFile = (name: string, accent?: string, css?: string) =>
  new File([JSON.stringify(theme(name, accent, css))], `${name}.json`, {
    type: "application/json",
  });

const DUSK_CSS = ".chat-header { height: 3rem; }";

it.each(["Update existing", "Keep both"])(
  "keeps batch failures visible after %s",
  async (choice) => {
    using _themes = {
      [Symbol.dispose]() {
        window.localStorage.removeItem(CUSTOM_THEMES_STORAGE_KEY);
        invalidateCustomThemes();
      },
    };
    installCustomTheme(parseThemeFile(theme("Dusk")));
    const onOpenChange = vi.fn();
    await using _screen = await render(
      <ThemeImportDialog
        open
        onOpenChange={onOpenChange}
        onImported={() => true}
        onImportedMany={() => {}}
      />,
    );
    const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
    await userEvent.upload(input, [
      themeFile("Dawn"),
      themeFile("Dusk", "#f97316", DUSK_CSS),
      new File(["{"], "broken.json", { type: "application/json" }),
    ]);

    await expect.element(page.getByText("Already installed")).toBeVisible();
    await expect.element(page.getByText(/^broken\.json:/)).toBeVisible();
    expect(getCustomThemes().map((theme) => theme.label)).toContain("Dawn");
    await page.getByRole("button", { name: choice }).click();
    invalidateCustomThemes();
    const label = choice === "Update existing" ? "Dusk" : "Dusk (1)";
    expect(getCustomThemes().find((theme) => theme.label === label)).toMatchObject({
      colors: parseThemeFile(theme("Dusk", "#f97316")).colors,
      css: DUSK_CSS,
    });
    await expect.element(page.getByText(/^broken\.json:/)).toBeVisible();
    expect(onOpenChange).not.toHaveBeenCalledWith(false);
  },
);

function isolateThemes() {
  const previous = localStorage.getItem(CUSTOM_THEMES_STORAGE_KEY);
  localStorage.removeItem(CUSTOM_THEMES_STORAGE_KEY);
  invalidateCustomThemes();
  return {
    [Symbol.dispose]() {
      if (previous === null) localStorage.removeItem(CUSTOM_THEMES_STORAGE_KEY);
      else localStorage.setItem(CUSTOM_THEMES_STORAGE_KEY, previous);
      invalidateCustomThemes();
    },
  };
}

it("sizes an oversized theme file just under 1 MB as 1.00 MB", async () => {
  using _themes = isolateThemes();
  await using _screen = await render(
    <ThemeImportDialog
      open
      onOpenChange={() => {}}
      onImported={() => true}
      onImportedMany={() => {}}
    />,
  );
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  await userEvent.upload(
    input,
    new File(["x".repeat(1_048_100)], "huge.json", { type: "application/json" }),
  );

  await expect
    .element(page.getByText(/^That file is/))
    .toHaveTextContent(
      "That file is 1.00 MB. Theme files are only a few KB, so this one was not read (limit 256 KB).",
    );
});

function themeJsonc(name: string, background: string) {
  return `{
    // VS Code themes use JSONC even with a .json extension.
    "name": "${name}",
    "colors": {
      "editor.background": "${background}",
    },
    "tokenColors": [],
  }`;
}


it("does not install a pending community theme after leaving Appearance", async () => {
  using _themes = isolateThemes();
  searchOpenVsxThemes.mockReset();
  searchOpenVsxThemes.mockResolvedValue([extension]);
  const download = Promise.withResolvers<ReturnType<typeof parseThemeFile>[]>();
  vi.mocked(importOpenVsxThemeExtension).mockReset();
  vi.mocked(importOpenVsxThemeExtension).mockReturnValue(download.promise);
  await using screen = await render(
    <ThemeImportDialog
      open
      onOpenChange={() => {}}
      onImported={() => true}
      onImportedMany={() => {}}
    />,
  );
  await userEvent.fill(page.getByLabelText("Search Open VSX themes"), "night");
  await page.getByRole("button", { name: "Install Nightfall" }).click();
  await screen.unmount();
  await act(async () => {
    download.resolve([
      {
        ...parseThemeFile(theme("Nightfall")),
        collection: { id: extension.collectionId, label: extension.name },
      },
    ]);
    await download.promise;
  });
  expect(
    getCustomThemes(),
    "expect leaving Appearance to cancel its pending theme installation",
  ).toEqual([]);
});

it("uses the last dropped theme even when an earlier file read completes late", async () => {
  using _themes = isolateThemes();
  const pending = Promise.withResolvers<string>();
  const fileText = File.prototype.text;
  using reads = vi.spyOn(File.prototype, "text").mockImplementation(function (this: File) {
    return this.name === "delayed.json" ? pending.promise : fileText.call(this);
  });
  const onImported = vi.fn(() => true);
  await using screen = await render(
    <ThemeImportDialog open onOpenChange={() => {}} onImported={onImported} onImportedMany={() => {}} />,
  );
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  await userEvent.upload(input, new File([""], "delayed.json", { type: "application/json" }));
  await expect.element(screen.getByRole("button", { name: "Reading…" })).toBeDisabled();
  const files = new DataTransfer();
  files.items.add(themeFile("Current"));
  const dropZone = screen.getByText("Theme file", { exact: true }).element().parentElement!.parentElement!;
  await act(() => dropZone.dispatchEvent(new DragEvent("drop", { dataTransfer: files, bubbles: true })));
  const editor = screen.getByRole("textbox", { name: "Theme JSON" });
  const expected = JSON.stringify(theme("Current"));
  await expect.element(editor).toHaveValue(expected);
  await act(() => pending.resolve(JSON.stringify(theme("Obsolete"))));
  expect(reads).toHaveBeenCalledTimes(2);
  await expect.element(editor).toHaveValue(expected);

  await screen.getByRole("button", { name: "Add theme", exact: true }).click();
  expect(getCustomThemes().map(({ label }) => label)).toEqual(["Current"]);
  expect(onImported).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ label: "Current" }));
});

it("rolls back only the rejected theme selection and can import the same theme again", async () => {
  using _themes = isolateThemes();
  installCustomTheme(parseThemeFile(theme("Kept")));
  const onImported = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
  const onOpenChange = vi.fn();
  await using screen = await render(
    <ThemeImportDialog open onOpenChange={onOpenChange} onImported={onImported} onImportedMany={() => {}} />,
  );
  const editor = screen.getByRole("textbox", { name: "Theme JSON" });
  const json = JSON.stringify(theme("Retry"));
  await editor.fill(json);
  const submit = screen.getByRole("button", { name: "Add theme", exact: true });
  await submit.click();
  await expect.element(screen.getByText("Theme added, but it could not be selected. Try again.")).toBeVisible();
  expect(getCustomThemes().map(({ label }) => label)).toEqual(["Kept"]);
  expect(onOpenChange).not.toHaveBeenCalled();
  await expect.element(editor).toHaveValue(json);

  await submit.click();
  expect(onImported).toHaveBeenCalledTimes(2);
  expect(getCustomThemes().map(({ label }) => label)).toEqual(["Kept", "Retry"]);
  expect(onOpenChange).toHaveBeenCalledExactlyOnceWith(false);
});
