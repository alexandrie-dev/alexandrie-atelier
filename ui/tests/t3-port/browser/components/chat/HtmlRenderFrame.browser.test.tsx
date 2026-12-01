// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
import { HTML_RENDER_DEFAULT_FONTS, htmlRenderTheme } from "@t3tools/shared/htmlRender";
import { T3_CODE_DARK_THEME_COLORS } from "@t3tools/shared/themePalettes";
import { EnvironmentId } from "@t3tools/contracts";
import { describe, expect, it, vi } from "vite-plus/test";
import { page, userEvent } from "vite-plus/test/browser";

import "./timeline-fixture.css";
import { render, type Screen } from "../../render";

const { assetUrl, refresh } = vi.hoisted(() => ({
  assetUrl: { current: "", expiresAt: 0 },
  refresh: vi.fn<() => Promise<string | null>>(),
}));
const blankAsset = "data:text/html,%3Ctitle%3EPreview%3C%2Ftitle%3E";
const renewedAsset = "data:text/html,%3Ctitle%3ERenewed%3C%2Ftitle%3E";

vi.mock(import("~/assets/longLivedAssetUrls"), () => ({
  useLongLivedAssetUrl: () => ({
    _tag: "Success",
    url: assetUrl.current,
    expiresAt: assetUrl.expiresAt,
  }),
}));
vi.mock(import("~/assets/assetUrls"), async (importOriginal) => ({
  ...(await importOriginal()),
  useAssetUrlRefresh: () => refresh,
}));

vi.mock(import("~/hooks/useHtmlRenderTheme"), async (original) => ({
  ...(await original()),
  useHtmlRenderTheme: () =>
    htmlRenderTheme(T3_CODE_DARK_THEME_COLORS, "dark", HTML_RENDER_DEFAULT_FONTS),
}));

import { HtmlRenderFrame } from "~/components/chat/HtmlRenderFrame";
import { toastManager } from "~/components/ui/toast";

function setup() {
  assetUrl.current = blankAsset;
  assetUrl.expiresAt = Date.now() + 60 * 60_000;
  refresh.mockReset().mockResolvedValue(renewedAsset);
}

const sizeChanged = (height: number) => ({
  jsonrpc: "2.0",
  method: "ui/notifications/size-changed",
  params: { height },
});

describe("HtmlRenderFrame", () => {
  it("reports leaving full screen when it unmounts while expanded", async () => {
    setup();
    const onFullscreenChange = vi.fn();
    await using screen = await render(
      <HtmlRenderFrame
        environmentId={EnvironmentId.make("environment")}
        htmlRender={{ attachmentId: "attachment", title: "Report", height: 200 }}
        threadRef={undefined}
        onFullscreenChange={onFullscreenChange}
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Open full screen" }));
    await expect.element(page.getByRole("dialog")).toBeVisible();
    expect(onFullscreenChange).toHaveBeenLastCalledWith(true);

    await screen.unmount();
    expect(onFullscreenChange).toHaveBeenLastCalledWith(false);
  });

  it("reopens at the page height it last measured", async () => {
    setup();
    using measuredAsset = assetReportingHeight(1500);
    const frame = () => (
      <HtmlRenderFrame
        environmentId={EnvironmentId.make("environment")}
        htmlRender={{ attachmentId: "measured", title: "Mockup", height: 200 }}
        threadRef={undefined}
      />
    );
    const frameHeight = (screen: Screen) =>
      screen.getByTitle("Mockup").element().parentElement?.style.height;

    assetUrl.current = measuredAsset.url;
    {
      await using first = await render(frame());
      await vi.waitFor(() => expect(frameHeight(first)).toBe("1500px"));
    }

    // A page that never reports its height, so only the remembered measurement can size the frame.
    assetUrl.current = blankAsset;
    await using second = await render(frame());
    expect(frameHeight(second)).toBe("1500px");
  });
});

const inline = (attachmentId: string, environmentId = "environment") => (
  <HtmlRenderFrame
    environmentId={EnvironmentId.make(environmentId)}
    htmlRender={{ attachmentId, title: "Inline report", height: 200 }}
    threadRef={undefined}
  />
);

function assetReportingHeight(height: number) {
  const html = `<script>parent.postMessage(${JSON.stringify(sizeChanged(height))}, "*");</script>`;
  const url = URL.createObjectURL(new Blob([html], { type: "text/html" }));
  return { url, [Symbol.dispose]: () => URL.revokeObjectURL(url) };
}

it("keeps the mounted iframe when the signed URL is refreshed", async () => {
  setup();
  await using screen = await render(inline("stable-url"));
  const frame = screen.getByTitle("Inline report").element() as HTMLIFrameElement;
  expect(frame.src).toContain(blankAsset);
  assetUrl.current = renewedAsset;
  await screen.rerender(inline("stable-url"));
  expect(screen.getByTitle("Inline report").element()).toBe(frame);
  expect(frame.src).toContain(blankAsset);
});

it("opens fullscreen with a renewed grant and leaves the inline frame in place", async () => {
  setup();
  assetUrl.expiresAt = Date.now() + 60_000;
  await using screen = await render(inline("expiring-url"));
  const original = screen.getByTitle("Inline report").element() as HTMLIFrameElement;
  await userEvent.click(screen.getByRole("button", { name: "Open full screen" }));
  await expect.element(page.getByRole("dialog")).toBeVisible();

  const fullscreen = document.querySelector<HTMLIFrameElement>('[role="dialog"] iframe');
  expect(fullscreen?.src).toContain(renewedAsset);
  expect(original.src).toContain(blankAsset);
  expect(screen.container.querySelector("iframe")).toBe(original);
  expect(refresh).toHaveBeenCalledOnce();
});

it("keeps the inline preview visible if a fullscreen refresh is unavailable", async () => {
  setup();
  assetUrl.expiresAt = Date.now() + 60_000;
  refresh.mockResolvedValue(null);
  using toast = vi.spyOn(toastManager, "add");
  await using screen = await render(inline("refresh-unavailable"));
  const original = screen.getByTitle("Inline report").element();
  await userEvent.click(screen.getByRole("button", { name: "Open full screen" }));

  await vi.waitFor(() => expect(toast).toHaveBeenCalledWith(
    expect.objectContaining({ type: "error", title: "Page unavailable" }),
  ));
  expect(screen.getByTitle("Inline report").element()).toBe(original);
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(refresh).toHaveBeenCalledOnce();
});

it("keeps separately measured heights for identical attachment IDs on different environments", async () => {
  setup();
  using tall = assetReportingHeight(1400);
  using short = assetReportingHeight(850);
  const height = (screen: Screen) =>
    screen.getByTitle("Inline report").element().parentElement?.style.height;

  assetUrl.current = tall.url;
  {
    await using screen = await render(inline("shared-id", "east"));
    await vi.waitFor(() => expect(height(screen)).toBe("1400px"));
  }
  assetUrl.current = short.url;
  {
    await using screen = await render(inline("shared-id", "west"));
    await vi.waitFor(() => expect(height(screen)).toBe("850px"));
  }
  assetUrl.current = blankAsset;
  {
    await using screen = await render(inline("shared-id", "east"));
    expect(height(screen)).toBe("1400px");
  }
  await using screen = await render(inline("shared-id", "west"));
  expect(height(screen)).toBe("850px");
});
