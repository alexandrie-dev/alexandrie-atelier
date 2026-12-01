import { describe, expect, it, vi } from "vite-plus/test";

import { act, render, stubGlobal, type Screen } from "../../render";
import { MediaVideoPlayer } from "~/components/media/MediaVideoPlayer";

// The observer never reports the video as visible, so it keeps preload="none" and never
// requests these fake URLs; the test fires the media events itself.
class HiddenIntersectionObserver {
  observe() {}
  disconnect() {}
}

class VisibleIntersectionObserver {
  constructor(private readonly callback: IntersectionObserverCallback) {}
  observe(target: Element) {
    this.callback(
      [{ target, isIntersecting: true } as IntersectionObserverEntry],
      this as unknown as IntersectionObserver,
    );
  }
  unobserve() {}
  disconnect() {}
}

function expectVideoSrc(screen: Screen, src: string) {
  return expect.element(screen.getByLabelText("clip")).toHaveAttribute("src", src);
}

async function loadMetadata(screen: Screen) {
  await act(() => {
    screen.getByLabelText("clip").element().dispatchEvent(new Event("loadedmetadata"));
  });
}

describe("MediaVideoPlayer", () => {
  it("keeps a loaded paused video when only its URL is re-signed", async () => {
    using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
    await using screen = await render(
      <MediaVideoPlayer src="/asset/first/clip.mp4" label="clip" revision="file-1" />,
    );
    await loadMetadata(screen);

    await screen.rerender(
      <MediaVideoPlayer src="/asset/renewed/clip.mp4" label="clip" revision="file-1" />,
    );
    await expectVideoSrc(screen, "/asset/first/clip.mp4");

    await screen.rerender(
      <MediaVideoPlayer src="/asset/changed/clip.mp4" label="clip" revision="file-2" />,
    );
    await expectVideoSrc(screen, "/asset/changed/clip.mp4");

    // A second re-sign while the changed file is still loading must not restart that load.
    await screen.rerender(
      <MediaVideoPlayer src="/asset/changed-renewed/clip.mp4" label="clip" revision="file-2" />,
    );
    await expectVideoSrc(screen, "/asset/changed/clip.mp4");
  });

  it("keeps a loaded paused video while its URL is briefly unavailable", async () => {
    using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
    await using screen = await render(
      <MediaVideoPlayer src="/asset/first/clip.mp4" label="clip" revision="file-1" />,
    );
    await loadMetadata(screen);

    await screen.rerender(<MediaVideoPlayer src={null} label="clip" revision="mutation-2" />);
    await expectVideoSrc(screen, "/asset/first/clip.mp4");
  });

  it("starts loading metadata once the player scrolls near the viewport", async () => {
    using _observer = stubGlobal("IntersectionObserver", VisibleIntersectionObserver);
    await using screen = await render(<MediaVideoPlayer src="/asset/clip.mp4" label="clip" />);

    await expect.element(screen.getByLabelText("clip")).toHaveAttribute("preload", "metadata");
  });

  it("keeps a playing video playing when the player rerenders", async () => {
    using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
    await using screen = await render(
      <MediaVideoPlayer src="/asset/clip.mp4" label="clip" className="w-40" />,
    );
    const video = screen.getByLabelText("clip").element() as HTMLVideoElement;
    using pause = vi.spyOn(video, "pause");
    await act(() => {
      video.dispatchEvent(new Event("play"));
    });

    await screen.rerender(<MediaVideoPlayer src="/asset/clip.mp4" label="clip" className="w-48" />);

    expect(pause).not.toHaveBeenCalled();
  });
});

it.each(["pause", "ended"] as const)(
  "keeps a playing revision until %s and then adopts the latest file",
  async (eventName) => {
    using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
    const view = (src: string, revision: string) => (
      <MediaVideoPlayer src={src} label="clip" revision={revision} />
    );
    await using screen = await render(view("/asset/original.mp4", "old-file"));
    await loadMetadata(screen);
    const first = screen.getByLabelText("clip").element();
    await act(() => first.dispatchEvent(new Event("play")));

    await screen.rerender(view("/asset/new-file.mp4", "revised-file"));
    await screen.rerender(view("/asset/latest-grant.mp4", "revised-file"));
    await expectVideoSrc(screen, "/asset/original.mp4");
    expect(screen.getByLabelText("clip").element()).toBe(first);

    await act(() => first.dispatchEvent(new Event(eventName)));
    await expectVideoSrc(screen, "/asset/latest-grant.mp4");
  },
);

it("uses a renewed grant after an error on the retained URL", async () => {
  using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
  const view = (src: string) => <MediaVideoPlayer src={src} label="clip" revision="same-file" />;
  await using screen = await render(view("/asset/expired-grant.mp4"));
  await loadMetadata(screen);
  await screen.rerender(view("/asset/renewed-grant.mp4"));
  await expectVideoSrc(screen, "/asset/expired-grant.mp4");

  await act(() => screen.getByLabelText("clip").element().dispatchEvent(new Event("error")));
  await expectVideoSrc(screen, "/asset/renewed-grant.mp4");
  await expect.element(screen.getByRole("alert")).not.toBeInTheDocument();
});

it("keeps recovery available after a retry rejects and restores the video on a successful retry", async () => {
  using _observer = stubGlobal("IntersectionObserver", HiddenIntersectionObserver);
  const retry = vi
    .fn<() => Promise<void>>()
    .mockRejectedValueOnce(new Error("Preview is temporarily unavailable"))
    .mockResolvedValueOnce(undefined);
  await using screen = await render(
    <MediaVideoPlayer src="/asset/clip.mp4" label="clip" revision="file" onRetry={retry} />,
  );
  const first = screen.getByLabelText("clip").element();
  await act(() => first.dispatchEvent(new Event("error")));
  const retryButton = screen.getByRole("button", { name: "Retry video" });
  const alert = screen.getByRole("alert");
  await expect.element(alert).toBeVisible();
  expect(alert.element().textContent).toContain("Video unavailable");

  await retryButton.click();
  await expect.element(retryButton).toBeEnabled();
  expect(retry).toHaveBeenCalledOnce();
  await expect.element(alert).toBeVisible();

  await retryButton.click();
  await expectVideoSrc(screen, "/asset/clip.mp4");
  expect(screen.getByLabelText("clip").element()).not.toBe(first);
  expect(retry).toHaveBeenCalledTimes(2);
});
