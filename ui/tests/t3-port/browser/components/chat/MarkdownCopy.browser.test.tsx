import { describe, expect, it, vi } from "vite-plus/test";
import { page, userEvent } from "vite-plus/test/browser";

import "~/index.css";
import { render } from "../../render";
import { MarkdownCodeBlock } from "~/components/chat/MarkdownCodeBlock";
import { MarkdownTable } from "~/components/chat/MarkdownTable";

// Insecure origins (a LAN or tailnet address over plain http) have no async clipboard.
function withoutAsyncClipboard() {
  const original = Object.getOwnPropertyDescriptor(Navigator.prototype, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined });
  const execCommand = vi.spyOn(document, "execCommand").mockReturnValue(true);
  return {
    execCommand,
    [Symbol.dispose]() {
      execCommand.mockRestore();
      Reflect.deleteProperty(navigator, "clipboard");
      if (original) Object.defineProperty(Navigator.prototype, "clipboard", original);
    },
  };
}

describe("markdown copy without the async clipboard", () => {
  it("copies a code block through the execCommand fallback", async () => {
    await using screen = await render(
      <MarkdownCodeBlock
        code="echo hi"
        language="sh"
        fenceTitle={null}
        theme="light"
        isStreaming={false}
      >
        <pre>
          <code>echo hi</code>
        </pre>
      </MarkdownCodeBlock>,
      // The block renders no links and reads no route.
      { router: false },
    );
    using clipboard = withoutAsyncClipboard();

    await userEvent.click(screen.getByRole("button", { name: "Copy code" }));
    await expect.element(screen.getByRole("button", { name: "Copied" })).toBeInTheDocument();
    expect(clipboard.execCommand).toHaveBeenCalledWith("copy");
  });

  it("copies a table through the execCommand fallback", async () => {
    await using screen = await render(
      <MarkdownTable>
        <thead>
          <tr>
            <th>Name</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td>Ada</td>
          </tr>
        </tbody>
      </MarkdownTable>,
      // The table renders no links and reads no route.
      { router: false },
    );
    using clipboard = withoutAsyncClipboard();

    await userEvent.click(screen.getByRole("button", { name: "Copy table" }));
    await userEvent.click(page.getByRole("menuitem", { name: "Copy as Markdown" }));
    await expect.element(screen.getByRole("button", { name: "Copied" })).toBeInTheDocument();
    expect(clipboard.execCommand).toHaveBeenCalledWith("copy");
  });
});

it.each([
  { format: "Markdown", payload: '| Name | Note |\n| --- | --- |\n| 紅葉 | Ready, "yes" |' },
  { format: "CSV", payload: 'Name,Note\n紅葉,"Ready, ""yes"""' },
])("copies exact $format table text through a temporary selection", async ({ format, payload }) => {
  await using screen = await render(
    <MarkdownTable>
      <thead>
        <tr>
          <th>Name</th>
          <th>Note</th>
        </tr>
      </thead>
      <tbody>
        <tr>
          <td>紅葉</td>
          <td>Ready, "yes"</td>
        </tr>
      </tbody>
    </MarkdownTable>,
    { router: false },
  );
  using clipboard = withoutAsyncClipboard();
  let input: HTMLTextAreaElement | undefined;
  let copied: string | undefined;
  clipboard.execCommand.mockImplementation(() => {
    if (!(document.activeElement instanceof HTMLTextAreaElement)) return false;
    input = document.activeElement;
    copied = input.value.slice(input.selectionStart, input.selectionEnd);
    return true;
  });

  await userEvent.click(screen.getByRole("button", { name: "Copy table" }));
  await userEvent.click(page.getByRole("menuitem", { name: `Copy as ${format}` }));
  await expect.element(screen.getByRole("button", { name: "Copied" })).toBeVisible();
  expect(clipboard.execCommand).toHaveBeenCalledExactlyOnceWith("copy");
  expect(copied).toBe(payload);
  expect(input?.isConnected).toBe(false);
});
