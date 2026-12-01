// Atelier integration coverage for height reports from the production HTML preview iframe.
import { expect, it, vi } from "vite-plus/test";
import { render } from "../../render";
import { HtmlRenderDocument } from "~/components/files/BrowserDocumentFrame";
import "../chat/timeline-fixture.css";

const heightChanged = (height: unknown) => ({
  jsonrpc: "2.0",
  method: "ui/notifications/size-changed",
  params: { height },
});

it.each([0, -1, "not-a-number", null, {}, []])(
  "ignores an invalid report height before a valid height: %s",
  async (height) => {
    const validHeight = 321;
    // Load raw HTML so the only height messages are this ordered pair.
    const html = `<script>
      parent.postMessage(${JSON.stringify(heightChanged(height))}, "*");
      parent.postMessage(${JSON.stringify(heightChanged(validHeight))}, "*");
    </script>`;
    const url = URL.createObjectURL(new Blob([html], { type: "text/html" }));
    using _url = { [Symbol.dispose]: () => URL.revokeObjectURL(url) };

    const onContentHeight = vi.fn();
    await using _screen = await render(
      <HtmlRenderDocument src={url} title="Height report" onContentHeight={onContentHeight} />,
    );
    await vi.waitFor(() => expect(onContentHeight).toHaveBeenCalledWith(validHeight));
    expect(onContentHeight.mock.calls).toEqual([[validHeight]]);
  },
);

it("keeps live height reports scoped to each mounted HTML attachment document", async () => {
  using resources = new DisposableStack();
  function attachment(initial: number, resized: number) {
    const html = `<script>
      parent.postMessage(${JSON.stringify(heightChanged(initial))}, "*");
      window.addEventListener("message", ({ data }) => {
        if (data === "resize-fixture")
          parent.postMessage(${JSON.stringify(heightChanged(resized))}, "*");
      });
    </script>`;
    const url = URL.createObjectURL(new Blob([html], { type: "text/html" }));
    resources.defer(() => URL.revokeObjectURL(url));
    return url;
  }
  const first = vi.fn();
  const second = vi.fn();
  await using screen = await render(
    <>
      <HtmlRenderDocument src={attachment(300, 505)} title="First report" onContentHeight={first} />
      <HtmlRenderDocument src={attachment(420, 610)} title="Second report" onContentHeight={second} />
    </>,
  );
  await vi.waitFor(() => {
    expect(first.mock.calls).toEqual([[300]]);
    expect(second.mock.calls).toEqual([[420]]);
  });

  const frame = screen.getByTitle("Second report").element() as HTMLIFrameElement;
  frame.contentWindow!.postMessage("resize-fixture", "*");
  await vi.waitFor(() => expect(second.mock.calls).toEqual([[420], [610]]));
  expect(first.mock.calls).toEqual([[300]]);

  const peer = screen.getByTitle("First report").element() as HTMLIFrameElement;
  peer.contentWindow!.postMessage("resize-fixture", "*");
  await vi.waitFor(() => expect(first.mock.calls).toEqual([[300], [505]]));
  expect(second.mock.calls).toEqual([[420], [610]]);
});
