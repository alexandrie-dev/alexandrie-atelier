// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
import "./timeline-fixture.css";
import type { PreparedConnection } from "@t3tools/client-runtime/connection";
import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { describe, expect, it, vi } from "vite-plus/test";

import { userEvent } from "vite-plus/test/browser";
import { render, type Screen } from "../../render";
import { ChatMarkdownAssetImage, ChatMarkdownImage, markdownImageCopy } from "~/components/chat/ChatMarkdownMedia";

// Every evaluation of the URL query is one mint: the first read, then one per refresh.
const assetQuery = vi.hoisted(() => ({ mints: 0 }));
vi.mock(import("~/state/assets"), async (original) => {
  const { AsyncResult, Atom } = await import("effect/reactivity");
  const createUrl = Atom.family((_key: string) =>
    Atom.make(() => {
      assetQuery.mints += 1;
      return AsyncResult.success({
        relativeUrl:
          "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7",
        expiresAt: Number.MAX_SAFE_INTEGER,
      });
    }).pipe(Atom.keepAlive),
  );
  const actual = await original();
  return {
    ...actual,
    assetEnvironment: {
      ...actual.assetEnvironment,
      createUrl: (target: { readonly input: unknown }) => createUrl(JSON.stringify(target.input)),
    },
  };
});
vi.mock(import("~/state/session"), async (original) => {
  const { Option } = await import("effect");
  const { PrimaryConnectionTarget } = await import("@t3tools/client-runtime/connection");
  const { EnvironmentId } = await import("@t3tools/contracts");
  const target = new PrimaryConnectionTarget({
    environmentId: EnvironmentId.make("environment-1"),
    label: "Local",
    httpBaseUrl: "http://localhost:1",
    wsBaseUrl: "ws://localhost:1",
  });
  const prepared: PreparedConnection = {
    environmentId: target.environmentId,
    label: target.label,
    httpBaseUrl: target.httpBaseUrl,
    socketUrl: target.wsBaseUrl,
    httpAuthorization: null,
    target,
  };
  return {
    ...(await original()),
    usePreparedConnection: () => Option.some(prepared),
  };
});
vi.mock(import("~/state/filesystem"), async (original) => ({
  ...(await original()),
  useFilesystemReadAccess: () => ({ canReadFiles: true, isPending: false, error: null }),
}));

describe("ChatMarkdownAssetImage", () => {
  it("does not re-mint an unchanged workspace image's URL on remount", async () => {
    assetQuery.mints = 0;
    const image = (
      <ChatMarkdownAssetImage
        environmentId={EnvironmentId.make("environment-1")}
        resource={{
          _tag: "workspace-file",
          threadId: ThreadId.make("thread-1"),
          path: "docs/diagram.png",
        }}
        alt="diagram"
        workspaceMutationId="mutation-1"
      />
    );

    {
      await using screen = await render(image);
      await expect.element(screen.getByRole("img", { name: "diagram" })).toBeInTheDocument();
    }
    // The first mount at a known revision re-mints the cached URL once.
    expect(assetQuery.mints).toBe(2);

    await using screen = await render(<ChatMarkdownAssetImage {...image.props} />);
    await expect.element(screen.getByRole("img", { name: "diagram" })).toBeInTheDocument();
    expect(assetQuery.mints).toBe(2);
  });
});

describe("markdownImageCopy", () => {
  it("copies an image whose path has a space as Markdown that is still that image", () => {
    // Raw HTML <img> and <picture> sources reach the copy with the space unencoded.
    const copied = markdownImageCopy("Shot", "/work/my shot.png", undefined);
    const [block] = unified().use(remarkParse).parse(copied).children;
    const images =
      block?.type === "paragraph" ? block.children.filter((node) => node.type === "image") : [];
    expect(images.map((image) => decodeURI(image.url))).toEqual(["/work/my shot.png"]);
  });
});

const svgImage = (width: number, height: number) => "data:image/svg+xml," + encodeURIComponent(
  `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"><rect width="100%" height="100%" fill="blue"/></svg>`,
);
const original = svgImage(48, 36);
const revised = svgImage(96, 72);
const failedImage = "data:image/png;base64,invalid";

function displayedImage(screen: Screen) {
  return screen.container.querySelector<HTMLImageElement>('img[alt="Preview diagram"]');
}

function imageView(
  src: string | null,
  options: { standalone?: boolean; sourceFailed?: boolean; onExpand?: ReturnType<typeof vi.fn> } = {},
) {
  return (
    <ChatMarkdownImage
      alt="Preview diagram"
      src={src}
      standalone={options.standalone ?? true}
      sourceFailed={options.sourceFailed}
      copyMarkdown="![Preview diagram](diagram.svg)"
      actionsSource={{ kind: "image", name: "Preview diagram", src }}
      onImageExpand={options.onExpand}
    />
  );
}

function waitForImage(screen: Screen, width: number) {
  return vi.waitFor(() => {
    expect(displayedImage(screen)?.naturalWidth).toBe(width);
    expect(screen.container.querySelector('[aria-label="Loading image"]')).toBeNull();
  });
}

it.each([true, false])(
  "keeps the decoded image and its expand action when a renewed URL fails (standalone: %s)",
  async (standalone) => {
    const onExpand = vi.fn();
    const options = { standalone, onExpand };
    await using screen = await render(imageView(original, options));
    await waitForImage(screen, 48);
    const first = displayedImage(screen);

    await screen.rerender(imageView(failedImage, options));
    await vi.waitFor(() => {
      expect(screen.container.querySelector('img[alt=""]')).toBeNull();
      expect(displayedImage(screen)?.naturalWidth).toBe(48);
    });
    expect(displayedImage(screen)).toBe(first);
    expect(screen.container.textContent).not.toContain("Image unavailable");

    await userEvent.click(screen.getByRole("button", { name: "Preview Preview diagram" }));
    expect(onExpand).toHaveBeenLastCalledWith({
      index: 0,
      images: [expect.objectContaining({
        src: original,
        actionsSource: expect.objectContaining({ src: original }),
      })],
    });

    await screen.rerender(imageView(revised, options));
    await waitForImage(screen, 96);
    await userEvent.click(screen.getByRole("button", { name: "Preview Preview diagram" }));
    expect(onExpand).toHaveBeenLastCalledWith({
      index: 0,
      images: [expect.objectContaining({
        src: revised,
        actionsSource: expect.objectContaining({ src: revised }),
      })],
    });
  },
);

it("preserves the displayed image while a workspace URL is being resolved again", async () => {
  await using screen = await render(imageView(original));
  await waitForImage(screen, 48);
  const first = displayedImage(screen);
  await screen.rerender(imageView(null));

  expect(displayedImage(screen)).toBe(first);
  expect(displayedImage(screen)?.naturalWidth).toBe(48);
  expect(screen.container.querySelector('[aria-label="Loading image"]')).toBeNull();
});

it("removes retained image pixels when its source becomes explicitly unavailable", async () => {
  const view = (src: string | null, sourceFailed = false) => imageView(src, { sourceFailed });
  await using screen = await render(view(original));
  await waitForImage(screen, 48);

  await screen.rerender(view(null, true));
  expect(displayedImage(screen)).toBeNull();
  expect(screen.container.querySelector('[role="alert"]')?.textContent).toContain("Image unavailable");

  await screen.rerender(view(null));
  expect(displayedImage(screen)).toBeNull();
  expect(screen.container.querySelector('[aria-label="Loading image"]')).not.toBeNull();

  await screen.rerender(view(failedImage));
  await expect.element(screen.getByText("Image unavailable · Preview diagram", { exact: true })).toBeVisible();
  expect(displayedImage(screen)).toBeNull();

  await screen.rerender(view(revised));
  await waitForImage(screen, 96);
  expect(screen.container.querySelector('[role="alert"]')).toBeNull();
});

it.each(["Enter", " "])("opens the selected equal-URL gallery item with the %j key", async (key) => {
  const onExpand = vi.fn();
  const view = (alt: string) => (
    <ChatMarkdownImage
      alt={alt}
      src={original}
      standalone={false}
      copyMarkdown={undefined}
      actionsSource={{ kind: "image", name: alt, src: original }}
      onImageExpand={onExpand}
    />
  );
  await using screen = await render(
    <div data-image-gallery>{view("First diagram")}{view("Second diagram")}</div>,
  );
  const target = screen.getByRole("button", { name: "Preview Second diagram" }).element() as HTMLElement;
  target.focus();
  await userEvent.keyboard(key === " " ? " " : "{Enter}");

  expect(onExpand).toHaveBeenCalledOnce();
  const gallery = onExpand.mock.lastCall?.[0];
  expect(gallery.index).toBe(1);
  expect(gallery.images.map((item: { name: string }) => item.name)).toEqual([
    "First diagram", "Second diagram",
  ]);
});

it.each([true, false])(
  "shows a fallback for an initial broken image and accepts a fresh source (standalone: %s)",
  async (standalone) => {
    await using screen = await render(imageView(failedImage, { standalone }));
    await expect.element(screen.getByText("Image unavailable · Preview diagram", { exact: true })).toBeVisible();
    expect(displayedImage(screen)).toBeNull();

    await screen.rerender(imageView(revised, { standalone }));
    await waitForImage(screen, 96);
    expect(screen.container.textContent).not.toContain("Image unavailable");
  },
);

it("round-trips an image destination, alt and title containing Markdown delimiters", () => {
  const alt = "diagram [v2] \\notes";
  const path = "/work/figures/version (2) <crop>.svg";
  const title = 'Review "quoted" \\source';
  const [block] = unified().use(remarkParse).parse(markdownImageCopy(alt, path, title)).children;
  expect(block?.type).toBe("paragraph");
  if (block?.type !== "paragraph") throw new Error("Expected one paragraph");
  expect(block.children).toEqual([
    expect.objectContaining({ type: "image", alt, url: path, title }),
  ]);
});

it.each([true, false])(
  "opens the decoded responsive image with a broken default source (standalone: %s)",
  async (standalone) => {
    const onExpand = vi.fn();
    await using screen = await render(
      <ChatMarkdownImage
        alt="Preview diagram"
        src={failedImage}
        standalone={standalone}
        copyMarkdown={undefined}
        imageProps={{ srcSet: revised, referrerPolicy: "no-referrer" }}
        actionsSource={{ kind: "image", name: "Preview diagram", src: failedImage }}
        onImageExpand={onExpand}
      />,
    );

    await waitForImage(screen, 96);
    await userEvent.click(screen.getByRole("button", { name: "Preview Preview diagram" }));
    expect(onExpand).toHaveBeenLastCalledWith({
      index: 0,
      images: [expect.objectContaining({
        src: revised,
        actionsSource: expect.objectContaining({ src: revised }),
      })],
    });
  },
);
