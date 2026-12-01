// Atelier integration coverage for height reports from the production HTML preview iframe.
import { expect, it, vi } from "vite-plus/test";
import { render } from "../../render";
import { HtmlRenderDocument } from "~/components/files/BrowserDocumentFrame";
import "../chat/timeline-fixture.css";

it.each([0, -1, "not-a-number", null, {}, []])(
  "ignores an invalid report height before a valid height: %s",
  async (height) => {
    const heightChanged = (value: unknown) => ({
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { height: value },
    });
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
