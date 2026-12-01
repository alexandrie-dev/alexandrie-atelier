// Exercises the matching T3 Code scenario at 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
// Upstream: apps/web/src/components/chat/timelineViewport.browser.test.tsx
import { attachTimelineViewport } from "../../../src/t3/base/web/components/chat/timelineViewport.ts";

const timeline = document.querySelector<HTMLElement>("#timeline")!;
const tail = document.querySelector<HTMLElement>("#tail")!;
const frame = document.querySelector<HTMLIFrameElement>("iframe")!;

function scrolling(change: () => void) {
  return new Promise<void>((resolve) => {
    timeline.addEventListener("scroll", () => resolve(), { once: true });
    change();
  });
}

function assertSources(sources: string[], expected: string[]) {
  if (JSON.stringify(sources) !== JSON.stringify(expected)) {
    throw new Error(`expected navigation ${JSON.stringify(expected)}, got ${JSON.stringify(sources)}`);
  }
}

// The driver positions a trusted system pointer outside the scroller before this
// phase and in the opaque frame's content before invoking the returned check.
Object.assign(window, {
  async prepareTimeline() {
    await scrolling(() => { timeline.scrollTop = 1500; });
    const viewport = attachTimelineViewport(timeline);
    const sources: string[] = [];
    viewport.subscribe(navigation => sources.push(navigation.source));

    await scrolling(() => { timeline.scrollTop -= 100; });
    await scrolling(() => { timeline.scrollTop = timeline.scrollHeight; });
    await scrolling(() => {
      tail.style.height = "400px";
      void timeline.scrollTop;
      tail.style.height = "1200px";
    });
    assertSources(sources, []);
    // Show an interior point that stays inside the iframe after the upward scroll.
    await scrolling(() => { timeline.scrollTop = 1150; });
    assertSources(sources, []);
    const bounds = frame.getBoundingClientRect();

    Object.assign(window, {
      async checkTimelineHover() {
        // X11 pointer motion is delivered to the separate WebKit web process.
        for (let frameCount = 0; frameCount < 60 && !frame.matches(":hover"); frameCount++) {
          await new Promise(requestAnimationFrame);
        }
        if (!frame.matches(":hover") || document.activeElement === frame) {
          throw new Error("expected native hover on the unfocused opaque frame");
        }
        await scrolling(() => { timeline.scrollTop -= 60; });
        assertSources(sources, ["scroll"]);

        const resize = (height: number, source: Window | null = frame.contentWindow) =>
          window.dispatchEvent(new MessageEvent("message", {
            source,
            data: { jsonrpc: "2.0", method: "ui/notifications/size-changed", params: { height } },
          }));
        sources.length = 0;
        resize(200);
        resize(400);
        assertSources(sources, []);
        frame.focus();
        resize(400, window);
        resize(400);
        assertSources(sources, []);
        resize(600);
        resize(200);
        assertSources(sources, ["command", "command"]);
        viewport.dispose();
        resize(800);
        assertSources(sources, ["command", "command"]);
        return { opaque: !frame.contentDocument, nativeHover: true, navigation: "scroll", resize: sources };
      },
    });
    return { x: bounds.left + bounds.width / 2, y: bounds.top + 140 };
  },
});
