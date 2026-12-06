// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee (MIT).
import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { describe, expect, it, vi } from "vite-plus/test";
import { page } from "vite-plus/test/browser";
import OfficePreviewWorker from "../../../../../src/t3/base/web/components/files/officePreview.worker?worker";
import BinaryPreviewWorker from "../../../../../src/t3/base/web/components/files/binaryPreview.worker?worker";
import "../chat/timeline-fixture.css";
import fontUrl from "../../../../../src/assets/fonts/Cormorant-latin.woff2?url";
import { AttachmentFilePreview } from "~/components/files/AttachmentFilePreview";
import { officeImageBitmap } from "~/components/files/office/image-bitmap";
import LargeTextViewer from "~/components/files/LargeTextViewer";
import { MermaidFilePreview } from "~/components/files/MermaidFilePreview";
import VirtualTablePreview from "~/components/files/VirtualTablePreview";
import BinaryViewer from "~/components/files/BinaryViewer";
import type { BinaryWorkerResult } from "~/components/files/binaryPreviewProtocol";
import NotebookPreview from "~/components/files/NotebookPreview";
import type { OfficeWorkerRequest, OfficeWorkerResult } from "~/components/files/officePreviewProtocol";
import type { TextPreviewResult } from "~/components/files/largeTextProtocol";
import { act, render, stubGlobal } from "../../render";

const { refresh, assetUrlState } = vi.hoisted(() => ({
  refresh: vi.fn<() => Promise<string | null>>(),
  assetUrlState: vi.fn<() => import("~/assets/assetUrls").AssetUrlState>(),
}));

vi.mock(import("~/assets/assetUrls"), async (original) => ({
  ...(await original()),
  useAssetUrlRefresh: () => refresh,
  useAssetUrlState: assetUrlState,
}));

vi.mock(import("~/components/files/ReadOnlySourcePreview"), () => ({
  default: ({ text }: { text: string }) => <pre>{text}</pre>,
}));

const encode = (value: string) => new TextEncoder().encode(value);
function tarEntry(
  name: string,
  content: Uint8Array,
  type = "0",
  size = content.length,
  linkname = "",
) {
  const bytes = new Uint8Array(512 + Math.ceil(content.length / 512) * 512);
  const write = (offset: number, value: string) => bytes.set(encode(value), offset);
  write(0, name);
  write(124, size.toString(8).padStart(11, "0") + "\0");
  bytes.fill(32, 148, 156);
  write(156, type);
  write(157, linkname);
  write(
    148,
    bytes
      .subarray(0, 512)
      .reduce((sum, byte) => sum + byte, 0)
      .toString(8)
      .padStart(6, "0") + "\0 ",
  );
  bytes.set(content, 512);
  return bytes;
}

function tarArchive(...chunks: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(chunks.reduce((size, chunk) => size + chunk.length, 0));
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  return bytes;
}

describe("bounded binary previews", () => {
  it("preserves length-delimited local and global PAX attributes", async () => {
    const attributes = (values: Record<string, string>) =>
      encode(
        Object.entries(values)
          .map(([key, value]) => {
            const payload = ` ${key}=${value}\n`;
            let record = `${encode(payload).length + 1}${payload}`;
            while (encode(record).length !== Number.parseInt(record, 10))
              record = `${encode(record).length}${payload}`;
            return record;
          })
          .join(""),
      );
    const chunks = [
      tarEntry("Global", attributes({ size: "5", mtime: "-86400" }), "g"),
      tarEntry("Local", attributes({ path: "café\n9 size=1\nname.txt" }), "x"),
      tarEntry("first.txt", encode("hello"), "0", 0),
      tarEntry("world.txt", encode("world"), "0", 0),
      tarEntry("Local", attributes({ size: "3", mtime: "-172800" }), "x"),
      tarEntry("short.txt", encode("bye"), "0", 0),
      tarEntry("again.txt", encode("again"), "0", 0),
      tarEntry("Global", attributes({ size: "", mtime: "" }), "g"),
      tarEntry("original.txt", encode("hello world")),
      tarEntry("alias.txt", encode(""), "1", 0, "original.txt"),
      tarEntry("chain.txt", encode(""), "1", 0, "alias.txt"),
      tarEntry("Local", attributes({ linkpath: "original.txt" }), "x"),
      tarEntry("pax-link.txt", encode(""), "1", 0, "wrong-target"),
      tarEntry("LongLink", encode("original.txt\0"), "K"),
      tarEntry("gnu-link.txt", encode(""), "1", 0, "wrong-target"),
      tarEntry("original.txt", encode("replacement")),
      new Uint8Array(1024),
    ];
    const bytes = tarArchive(...chunks);
    const worker = new BinaryPreviewWorker();
    const request = (input: object) =>
      new Promise<BinaryWorkerResult>((resolve, reject) => {
        worker.addEventListener("message", (event) => resolve(event.data), { once: true });
        worker.addEventListener("error", reject, { once: true });
        worker.postMessage(input, []);
      });
    try {
      const result = await request({
        type: "open",
        kind: "archive",
        name: "pax.tar",
        bytes: bytes.buffer,
      });
      expect(result.type).toBe("archive");
      if (result.type !== "archive") throw new Error("Expected archive");
      expect(result.entries.map((entry) => [entry.path, entry.size, entry.modified])).toEqual([
        ["café\n9 size=1\nname.txt", 5, "1969-12-31T00:00:00.000Z"],
        ["world.txt", 5, "1969-12-31T00:00:00.000Z"],
        ["short.txt", 3, "1969-12-30T00:00:00.000Z"],
        ["again.txt", 5, "1969-12-31T00:00:00.000Z"],
        ...[
          "original.txt",
          "alias.txt",
          "chain.txt",
          "pax-link.txt",
          "gnu-link.txt",
          "original.txt",
        ].map((path) => [path, 11, "1970-01-01T00:00:00.000Z"]),
      ]);
      const entry = await request({ type: "entry", path: "café\n9 size=1\nname.txt" });
      if (entry.type !== "entry") throw new Error("Expected entry");
      expect(new TextDecoder().decode(entry.bytes)).toBe("hello");
      expect(entry.bytes.buffer.byteLength).toBe(5);
      entry.bytes[0] = 0;
      const reopened = await request({ type: "entry", path: entry.path });
      if (reopened.type !== "entry") throw new Error("Expected entry");
      expect(new TextDecoder().decode(reopened.bytes)).toBe("hello");
      expect(reopened.bytes.buffer.byteLength).toBe(5);
      for (const path of ["alias.txt", "chain.txt", "pax-link.txt", "gnu-link.txt"]) {
        const linked = await request({ type: "entry", path });
        if (linked.type !== "entry") throw new Error("Expected hard link entry");
        expect(new TextDecoder().decode(linked.bytes)).toBe("hello world");
      }
      const unresolved = new Uint8Array(
        await new Blob([
          tarEntry("missing.txt", encode(""), "1", 0, "nowhere.txt"),
          tarEntry("early.txt", encode(""), "1", 0, "later.txt"),
          tarEntry("later.txt", encode("hello")),
          tarEntry("folder/", encode(""), "5"),
          tarEntry("to-folder.txt", encode(""), "1", 0, "folder/"),
          tarEntry("replaced.txt", encode("stale")),
          tarEntry("replaced.txt", encode(""), "2", 0, "elsewhere.txt"),
          tarEntry("to-replaced.txt", encode(""), "1", 0, "replaced.txt"),
          tarEntry("Local", attributes({ linkpath: "" }), "x"),
          tarEntry("emptied.txt", encode(""), "1", 0, "later.txt"),
          new Uint8Array(1024),
        ]).arrayBuffer(),
      );
      const skipped = await request({
        type: "open",
        kind: "archive",
        name: "links.tar",
        bytes: unresolved.buffer,
      });
      if (skipped.type !== "archive") throw new Error("Expected archive");
      expect(skipped.entries.map((entry) => entry.path)).toEqual([
        "later.txt",
        "folder/",
        "replaced.txt",
      ]);
      expect(await request({ type: "entry", path: "replaced.txt" })).toEqual({
        type: "error",
        code: "archive-entry-unavailable",
        message: "archive-entry-unavailable",
      });
    } finally {
      worker.terminate();
    }
  });

  it("can leave an archive folder with a repeated separator", async () => {
    const bytes = tarArchive(
      tarEntry("a//hello.txt", encode("nested hello")),
      new Uint8Array(1024),
    );
    const src = URL.createObjectURL(new Blob([bytes]));
    try {
      await using screen = await render(<BinaryViewer src={src} name="paths.tar" kind="archive" />);
      const child = () => screen.container.querySelector<HTMLButtonElement>("tbody button");
      await vi.waitFor(() => expect(child()?.textContent).toBe("a"), 10_000);
      await act(() => child()!.click());
      await act(() => child()!.click());
      await vi.waitFor(() => expect(child()?.textContent).toBe("hello.txt"));
      const parent = () =>
        screen.container.querySelector<HTMLButtonElement>('[aria-label="Parent folder"]')!;
      await act(() => parent().click());
      await act(() => parent().click());
      expect(parent().disabled).toBe(true);
      expect(child()?.textContent).toBe("a");
    } finally {
      URL.revokeObjectURL(src);
    }
  });

  it("uses a PAX size override for the following TAR payload and bounds it", async () => {
    const archive = (size: string) => {
      const payload = ` size=${size}\n`;
      let record = `${payload.length + 1}${payload}`;
      while (record.length !== Number.parseInt(record, 10)) record = `${record.length}${payload}`;
      return tarArchive(
        tarEntry("PaxHeader", encode(record), "x"),
        tarEntry("hello.txt", encode("hello"), "0", 0),
        new Uint8Array(1024),
      );
    };
    for (const size of ["5", "999999999999999999999"]) {
      const src = URL.createObjectURL(new Blob([archive(size)]));
      try {
        await using screen = await render(<BinaryViewer src={src} name="pax.tar" kind="archive" />);
        if (size === "5") {
          await vi.waitFor(
            () =>
              expect(screen.container.querySelector("tbody button")?.textContent).toBe("hello.txt"),
            10_000,
          );
          await act(() =>
            screen.container.querySelector<HTMLButtonElement>("tbody button")!.click(),
          );
          await vi.waitFor(
            () => expect(screen.container.querySelector("pre")?.textContent).toBe("hello"),
            10_000,
          );
        } else {
          await vi.waitFor(
            () =>
              expect(screen.container.querySelector('[role="alert"]')?.textContent).toContain(
                "too large or damaged",
              ),
            10_000,
          );
        }
      } finally {
        URL.revokeObjectURL(src);
      }
    }
  });

  it("keeps a file and directory with the same basename accessible", async () => {
    const bytes = tarArchive(
      tarEntry("foo.txt", encode("root file")),
      tarEntry("foo.txt/bar.txt", encode("child")),
      new Uint8Array(1024),
    );
    const src = URL.createObjectURL(new Blob([bytes]));
    try {
      await using screen = await render(<BinaryViewer src={src} name="names.tar" kind="archive" />);
      await vi.waitFor(
        () => expect(screen.container.querySelectorAll("tbody button")).toHaveLength(2),
        10_000,
      );
      const buttons = [...screen.container.querySelectorAll<HTMLButtonElement>("tbody button")];
      expect(buttons.map((button) => button.textContent)).toEqual(["foo.txt", "foo.txt"]);
      await act(() => buttons[1]!.click());
      await vi.waitFor(() => expect(screen.container.textContent).toContain("root file"), 10_000);
    } finally {
      URL.revokeObjectURL(src);
    }
  });
});

describe("image attachment preview recovery", () => {
  it("reauthorizes a failed image when retry is clicked", async () => {
    const image =
      'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/>';
    refresh
      .mockReset()
      .mockResolvedValueOnce("data:image/png;base64,broken")
      .mockResolvedValue(image);
    await using screen = await render(
      <AttachmentFilePreview
        name="photo.png"
        mimeType="image/png"
        sizeBytes={100}
        asset={{ environmentId: EnvironmentId.make("test-environment"), attachmentId: "image" }}
      />,
    );
    await vi.waitFor(() =>
      expect(screen.container.querySelector('[role="alert"]')?.textContent).toContain(
        "Unable to load image.",
      ),
    );
    await act(() =>
      screen.container.querySelector<HTMLButtonElement>('[role="alert"] button')!.click(),
    );
    await vi.waitFor(() =>
      expect(screen.container.querySelector("img")?.getAttribute("src")).toBe(image),
    );
    expect(refresh).toHaveBeenCalledTimes(2);
  });


});

describe("large text preview recovery", () => {
  it("retains the workspace viewer across URL renewals and reloads revisions and manual refreshes", async () => {
    const { WorkspaceLargeTextPreview } = await import("~/components/files/FilePreviewPanel");
    const original = URL.createObjectURL(new Blob(["original\n".repeat(1000)]));
    const changed = URL.createObjectURL(new Blob(["changed\n".repeat(1000)]));
    const workers: Worker[] = [];
    const indexed: Promise<void>[] = [];
    using _worker = stubGlobal(
      "Worker",
      class extends Worker {
        constructor(...args: ConstructorParameters<typeof Worker>) {
          super(...args);
          workers.push(this);
          indexed.push(
            new Promise((resolve) =>
              this.addEventListener("message", (event: MessageEvent<TextPreviewResult>) => {
                if (event.data.type === "meta" && event.data.complete) resolve();
              }),
            ),
          );
        }
      },
    );
    const preview = (mutation: string, key = 0) => (
      <div style={{ display: "flex", flexDirection: "column", height: 400, width: 600 }}>
        <WorkspaceLargeTextPreview
          key={key}
          environmentId={EnvironmentId.make("test")}
          threadRef={{ environmentId: EnvironmentId.make("test"), threadId: ThreadId.make("test") }}
          absolutePath="/repo/large.txt"
          name="large.txt"
          delimiter={null}
          workspaceMutationId={mutation}
          revealLine={null}
          revealRequestId={0}
          wordWrap
        />
      </div>
    );
    const state = (url: string, fileRevision?: string) =>
      assetUrlState.mockReturnValue({
        _tag: "Success",
        url,
        expiresAt: Date.now() + 3_600_000,
        ...(fileRevision === undefined ? {} : { fileRevision }),
      });
    refresh.mockResolvedValue(`${original}#renewed`);
    try {
      state(`${original}#initial`, "one");
      await using screen = await render(preview("first"));
      await vi.waitFor(() => expect(workers).toHaveLength(1));
      await vi.waitFor(() => expect(screen.container.textContent).toContain("original"));
      // A cold worker can take longer than waitFor allows to load and index on CI.
      await indexed[0];
      await vi.waitFor(() => expect(screen.container.textContent).toContain("1,000 lines"));
      const viewport = screen.container.querySelector<HTMLElement>('[tabindex="0"]')!;
      await act(() =>
        viewport.dispatchEvent(
          new WheelEvent("wheel", { deltaY: 250, bubbles: true, cancelable: true }),
        ),
      );
      await vi.waitFor(() => expect(viewport.scrollTop).toBeGreaterThan(0));
      const scrollTop = viewport.scrollTop;
      state(`${original}#renewed`, "one");
      await screen.rerender(preview("unrelated-command"));
      expect(screen.container.querySelector('[tabindex="0"]')).toBe(viewport);
      expect(viewport.scrollTop).toBe(scrollTop);
      expect(workers).toHaveLength(1);
      state(`${changed}#updated`, "two");
      await screen.rerender(preview("file-edit"));
      // The prefetched first screen paints before the worker starts, so wait for the worker itself.
      await vi.waitFor(() => expect(workers).toHaveLength(2));
      await vi.waitFor(() => expect(screen.container.textContent).toContain("changed"));
      await screen.rerender(preview("file-edit", 1));
      await vi.waitFor(() => expect(workers).toHaveLength(3));
      await vi.waitFor(() => expect(screen.container.textContent).toContain("changed"));
      state(`${original}#legacy`);
      await screen.rerender(preview("legacy-edit", 1));
      await vi.waitFor(() => expect(workers).toHaveLength(4));
      await vi.waitFor(() => expect(screen.container.textContent).toContain("original"));
      assetUrlState.mockReturnValue({ _tag: "Failure" });
      await screen.rerender(preview("legacy-edit", 1));
      expect(screen.container.textContent).toContain("Unable to load file preview.");
      refresh.mockClear();
      refresh.mockImplementation(async () => {
        state(`${changed}#retried`);
        return changed;
      });
      await screen.getByRole("button", { name: "Try again" }).click();
      expect(refresh).toHaveBeenCalledOnce();
      await screen.rerender(preview("legacy-edit", 1));
      await vi.waitFor(() => expect(screen.container.textContent).toContain("changed"));
      expect(screen.container.querySelector('[role="alert"]')).toBeNull();
    } finally {
      URL.revokeObjectURL(original);
      URL.revokeObjectURL(changed);
    }
  });

  it("scrolls within a wrapped row when the row-count track is shorter than the viewport", async () => {
    await using screen = await render(
      <div style={{ display: "flex", height: 400, width: 600 }}>
        <VirtualTablePreview
          name="one.txt"
          count={1}
          columns={1}
          source
          wrap
          getRows={() => [["wrapped source text ".repeat(500)]]}
        />
      </div>,
    );
    const row = () => screen.container.querySelector<HTMLElement>('[data-preview-row="0"]')!;
    const viewport = () => screen.container.querySelector<HTMLElement>('[tabindex="0"]')!;
    await vi.waitFor(() => expect(row()?.offsetHeight).toBeGreaterThan(1000));
    await act(() =>
      viewport().dispatchEvent(
        new WheelEvent("wheel", { deltaY: 150, bubbles: true, cancelable: true }),
      ),
    );
    await vi.waitFor(() => {
      const offset = viewport().getBoundingClientRect().top - row().getBoundingClientRect().top;
      expect(offset).toBeGreaterThan(50);
      expect(offset).toBeLessThan(300);
    });
    await act(() =>
      viewport().dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })),
    );
    await vi.waitFor(() =>
      expect(
        Math.abs(row().getBoundingClientRect().bottom - viewport().getBoundingClientRect().bottom),
      ).toBeLessThan(2),
    );
    await act(() =>
      viewport().dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true })),
    );
    await vi.waitFor(() =>
      expect(row().getBoundingClientRect().top).toBe(viewport().getBoundingClientRect().top),
    );
  });

  it("scrolls every tall row in the final virtual viewport", async () => {
    const view = (loaded: boolean) => (
      <div style={{ display: "flex", height: 400, width: 600 }}>
        <VirtualTablePreview
          name="tail.txt"
          count={100}
          columns={1}
          source
          wrap
          getRows={(page) =>
            !loaded && page > 0
              ? undefined
              : Array.from({ length: 32 }, (_, i) => [
                  "line-" + (page * 32 + i + 1) + " wrapped source text".repeat(500),
                ])
          }
        />
      </div>
    );
    await using screen = await render(view(false));
    const viewport = () => screen.container.querySelector<HTMLElement>('[tabindex="0"]')!;
    const row = (index: number) =>
      screen.container.querySelector<HTMLElement>('[data-preview-row="' + index + '"]')!;
    await vi.waitFor(() => expect(row(0)?.offsetHeight).toBeGreaterThan(1000));
    await act(() =>
      viewport().dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })),
    );
    await vi.waitFor(() => expect(row(99)).not.toBeNull());
    await screen.rerender(view(true));
    await vi.waitFor(() =>
      expect(
        Math.abs(
          row(99).getBoundingClientRect().bottom - viewport().getBoundingClientRect().bottom,
        ),
      ).toBeLessThan(2),
    );
    await act(() =>
      viewport().dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true })),
    );
    await vi.waitFor(() => expect(row(0)).not.toBeNull());
    await act(() => {
      viewport().scrollTop = 100 * 29 - viewport().clientHeight;
      viewport().dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    const checkTop = (index: number) =>
      expect(
        Math.abs(row(index).getBoundingClientRect().top - viewport().getBoundingClientRect().top),
      ).toBeLessThan(2);
    await vi.waitFor(() => checkTop(87));
    for (let index = 88; index < 100; index++) {
      await act(() =>
        viewport().dispatchEvent(
          new WheelEvent("wheel", {
            deltaY: row(index - 1).offsetHeight,
            bubbles: true,
            cancelable: true,
          }),
        ),
      );
      if (index < 99) await vi.waitFor(() => checkTop(index));
    }
    await act(() =>
      viewport().dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })),
    );
    await vi.waitFor(() =>
      expect(
        Math.abs(
          row(99).getBoundingClientRect().bottom - viewport().getBoundingClientRect().bottom,
        ),
      ).toBeLessThan(2),
    );
  });

  it("rejects malformed UTF-8 bytes through the real text worker", async () => {
    const src = URL.createObjectURL(new Blob([new Uint8Array([0xe9, 10])]));
    try {
      await using screen = await render(
        <LargeTextViewer src={src} name="latin.txt" delimiter={null} />,
      );
      await vi.waitFor(
        () => expect(screen.container.querySelector('[role="alert"]')).not.toBeNull(),
        10_000,
      );
    } finally {
      URL.revokeObjectURL(src);
    }
  });

  it("replaces both prefetched pages with the worker's current file version", async () => {
    const old = Array.from({ length: 64 }, (_, i) => "old-" + i).join("\n") + "\n";
    const current = Array.from({ length: 100 }, (_, i) => "current-" + i).join("\n");
    const src = URL.createObjectURL(new Blob([current]));
    using _fetch = stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(old, {
          status: 206,
          headers: {
            "content-length": String(old.length),
            "content-range": "bytes 0-" + (old.length - 1) + "/100000",
          },
        }),
      ),
    );
    try {
      await using screen = await render(
        <div style={{ display: "flex", height: 2000, width: 600 }}>
          <LargeTextViewer src={src} name="log.txt" delimiter={null} />
        </div>,
      );
      await vi.waitFor(() => expect(screen.container.textContent).toContain("current-40"), 10_000);
      expect(screen.container.textContent).not.toContain("old-");
    } finally {
      URL.revokeObjectURL(src);
    }
  });

  it("fills the horizontal viewport using measured column widths", async () => {
    const header = Array.from({ length: 20 }, (_, i) => "C" + i);
    await using screen = await render(
      <div style={{ display: "flex", height: 400, width: 400 }}>
        <VirtualTablePreview
          name="wide.csv"
          count={2}
          columns={20}
          header={header}
          getRows={() => [header, header]}
        />
      </div>,
    );
    const outer = () => screen.container.querySelector('[role="table"]')!.parentElement!;
    const check = () => {
      const cells = screen.container.querySelectorAll('[role="columnheader"]');
      expect(cells.length).toBeGreaterThan(0);
      expect(cells[cells.length - 1]!.getBoundingClientRect().right).toBeGreaterThanOrEqual(
        outer().getBoundingClientRect().right - 1,
      );
    };
    await vi.waitFor(check);
    await act(() => {
      outer().scrollLeft = outer().scrollWidth;
      outer().dispatchEvent(new Event("scroll", { bubbles: true }));
    });
    await vi.waitFor(check);
    expect(screen.container.textContent).toContain("C19");
  });

  it("reveals and highlights requested source lines again for a new request", async () => {
    const view = (line: number, request: number, loaded = true) => (
      <div style={{ display: "flex", height: 400, width: 600 }}>
        <VirtualTablePreview
          name="log.txt"
          count={1000}
          columns={1}
          source
          wrap
          revealLine={line}
          revealRequestId={request}
          getRows={(page) =>
            loaded || page === 0
              ? Array.from({ length: 32 }, (_, i) => [
                  "line-" + (page * 32 + i + 1) + " wrapped source text".repeat(20),
                ])
              : undefined
          }
        />
      </div>
    );
    await using screen = await render(view(500, 1, false));
    await vi.waitFor(() =>
      expect(screen.container.querySelector('[data-preview-reveal="true"]')?.textContent).toBe(
        "500",
      ),
    );
    await screen.rerender(view(500, 1));
    await vi.waitFor(() =>
      expect(screen.container.querySelector('[data-preview-reveal="true"]')?.textContent).toContain(
        "line-500",
      ),
    );
    const checkVisible = () => {
      const row = screen.container.querySelector<HTMLElement>('[data-preview-reveal="true"]')!;
      const viewport = screen.container.querySelector<HTMLElement>('[tabindex="0"]')!;
      expect(row.getBoundingClientRect().top).toBeGreaterThanOrEqual(
        viewport.getBoundingClientRect().top - 1,
      );
      expect(row.getBoundingClientRect().bottom).toBeLessThanOrEqual(
        viewport.getBoundingClientRect().bottom + 1,
      );
    };
    await vi.waitFor(checkVisible);
    await screen.rerender(view(900, 2));
    await vi.waitFor(() =>
      expect(screen.container.querySelector('[data-preview-reveal="true"]')?.textContent).toContain(
        "line-900",
      ),
    );
    await vi.waitFor(checkVisible);
    await screen.rerender(view(999, 3));
    await vi.waitFor(() =>
      expect(screen.container.querySelector('[data-preview-reveal="true"]')?.textContent).toContain(
        "line-999",
      ),
    );
    await vi.waitFor(checkVisible);
  });

  it.each(
    [5, 100, 10_000].flatMap((count) => [false, true].map((mixed) => [count, mixed] as const)),
  )(
    "preserves the source row when indexing grows beyond %i lines (mixed heights: %s)",
    async (count, mixed) => {
      const view = (count: number) => (
        <div style={{ display: "flex", height: 400, width: 600 }}>
          <VirtualTablePreview
            name="growing.txt"
            count={count}
            columns={1}
            source
            wrap
            getRows={(page) =>
              Array.from({ length: 32 }, (_, i) => [
                `line-${page * 32 + i + 1} ` +
                  "wrapped source text ".repeat(mixed ? 5 + (i % 4) * 20 : 20),
              ])
            }
          />
        </div>
      );
      await using screen = await render(view(count));
      const viewport = () => screen.container.querySelector<HTMLElement>('[tabindex="0"]')!;
      await vi.waitFor(() => expect(viewport()?.scrollHeight).toBeGreaterThan(400));
      await act(() => {
        viewport().scrollTop = count === 100 ? 100 * 29 - 400 + 1200 : 1200;
        viewport().dispatchEvent(new Event("scroll", { bubbles: true }));
      });
      const visibleRow = () =>
        [...screen.container.querySelectorAll<HTMLElement>("[data-preview-row]")].find(
          (row) => row.getBoundingClientRect().bottom > viewport().getBoundingClientRect().top + 1,
        )!;
      await vi.waitFor(() => expect(visibleRow()).toBeDefined());
      const before = visibleRow().dataset.previewRow;
      const offset =
        visibleRow().getBoundingClientRect().top - viewport().getBoundingClientRect().top;
      await screen.rerender(view(1_000_000));
      await vi.waitFor(() => {
        expect(visibleRow().dataset.previewRow).toBe(before);
        expect(
          Math.abs(
            visibleRow().getBoundingClientRect().top -
              viewport().getBoundingClientRect().top -
              offset,
          ),
        ).toBeLessThan(Math.max(5, visibleRow().offsetHeight / 29 + 1));
      });
    },
  );

  it("recovers from a failed worker load when its source changes", async () => {
    await using screen = await render(
      <LargeTextViewer name="log.txt" text={"bad\0text"} delimiter={null} />,
    );
    await vi.waitFor(
      () => expect(screen.container.textContent).toContain("This file contains binary data."),
      10_000,
    );
    await screen.rerender(<LargeTextViewer name="log.txt" text="" delimiter={null} />);
    await vi.waitFor(
      () => expect(screen.container.textContent).toContain("This file is empty."),
      10_000,
    );
    expect(screen.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("reloads a partial page when the indexed row count grows", async () => {
    const load = vi.fn();
    const rows = [["first"]];
    const view = (count: number) => (
      <div style={{ display: "flex", height: 400, width: 600 }}>
        <VirtualTablePreview
          name="log.txt"
          count={count}
          columns={1}
          source
          getRows={() => rows}
          loadPage={load}
        />
      </div>
    );
    await using screen = await render(view(1));
    await vi.waitFor(() => expect(screen.container.textContent).toContain("first"));
    expect(load).not.toHaveBeenCalled();
    await screen.rerender(view(2));
    await vi.waitFor(() => expect(load).toHaveBeenCalledWith(0));
  });

});

describe("standalone Mermaid resource handling", () => {
  it.each([
    'A@{ "img": "//attacker.invalid/pixel.png" }',
    'A@{ "im\\u0067": "/pixel.png" }',
    "A@{ label: &key img, *key: '/pixel.png' }",
    'A["<img src=//attacker.invalid/pixel.png>"]',
  ])("rejects resource syntax before Mermaid lays out %s", async (node) => {
    using imageSource = vi
      .spyOn(HTMLImageElement.prototype, "src", "set")
      .mockImplementation(() => {});
    await using screen = await render(<MermaidFilePreview text={`flowchart LR\n${node}`} />);
    // The first case loads the Mermaid viewer chunk, which can take over a second on a slow runner.
    await vi.waitFor(
      () =>
        expect(screen.container.querySelector('[role="alert"]')?.textContent).toContain(
          "Show Mermaid source",
        ),
      { timeout: 10_000 },
    );
    expect(imageSource).not.toHaveBeenCalled();
    expect(screen.container.querySelector("svg")).toBeNull();
  });
});

it("loads a font attachment through the lazy preview", async () => {
  const file = await (await fetch(fontUrl)).blob();
  await using screen = await render(
    <AttachmentFilePreview
      name="Cormorant.woff2"
      mimeType="font/woff2"
      sizeBytes={file.size}
      file={file}
    />,
  );
  await vi.waitFor(
    () => {
      const frame = screen.container.querySelector("iframe");
      expect(frame?.title).toBe("Cormorant.woff2");
      expect(frame?.srcdoc).toContain("@font-face");
      expect(frame?.srcdoc).toContain("The quick brown fox");
    },
    { timeout: 10_000 },
  );
  expect(screen.container.querySelector('[role="alert"]')).toBeNull();
});

it("toggles a Mermaid attachment between diagram and source through the lazy preview", async () => {
  const text = "flowchart LR\nA --> B";
  const file = new Blob([text], { type: "text/vnd.mermaid" });
  await using screen = await render(
    <AttachmentFilePreview
      name="diagram.mmd"
      mimeType={file.type}
      sizeBytes={file.size}
      file={file}
    />,
  );
  await vi.waitFor(
    () => expect(screen.container.querySelector("[data-markdown-mermaid] svg path")).not.toBeNull(),
    { timeout: 10_000 },
  );
  await act(() =>
    screen.container.querySelector<HTMLButtonElement>('button[aria-label="Expand diagram"]')!.click(),
  );
  await vi.waitFor(() => {
    const image = document.querySelector<HTMLImageElement>('[role="dialog"] img');
    expect(image?.alt).toBe("Mermaid diagram");
    expect(image?.naturalWidth).toBeGreaterThan(0);
  });
  await page.getByRole("button", { name: "Back, close image preview" }).click();
  await vi.waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  await screen.getByRole("button", { name: "Show Mermaid source" }).click();
  await vi.waitFor(() => expect(screen.container.querySelector("pre")?.textContent).toBe(text));
  await screen.getByRole("button", { name: "Show rendered diagram" }).click();
  await vi.waitFor(() =>
    expect(screen.container.querySelector("[data-markdown-mermaid] svg path")).not.toBeNull(),
  );
  expect(screen.container.querySelector('[role="alert"]')).toBeNull();
});

it("loads an edited HTML file outside the workspace from a renewed URL", async () => {
  const { WorkspaceBrowserPreview } = await import("~/components/files/FilePreviewPanel");
  const preview = (mutation: string) => (
    <WorkspaceBrowserPreview
      environmentId={EnvironmentId.make("test")}
      threadRef={{ environmentId: EnvironmentId.make("test"), threadId: ThreadId.make("test") }}
      draft={false}
      workspaceRoot="/repo"
      absolutePath="/tmp/report.html"
      title="Report"
      workspaceMutationId={mutation}
      refreshRevision={0}
    />
  );
  assetUrlState.mockReturnValue({ _tag: "Success", url: "data:text/html,original", expiresAt: 0 });
  await using screen = await render(preview("first"));
  const opened = screen.container.querySelector("iframe");
  expect(opened?.getAttribute("src")).toMatch(/^data:text\/html,original/);

  assetUrlState.mockReturnValue({
    _tag: "Success",
    url: "data:text/html,original",
    expiresAt: 0,
    waiting: true,
  });
  await screen.rerender(preview("second"));
  expect(assetUrlState).toHaveBeenLastCalledWith(expect.anything(), expect.anything(), "second:0");
  expect(screen.container.querySelector("iframe")).toBe(opened);

  assetUrlState.mockReturnValue({ _tag: "Success", url: "data:text/html,edited", expiresAt: 0 });
  await screen.rerender(preview("second"));
  expect(screen.container.querySelector("iframe")?.getAttribute("src")).toMatch(
    /^data:text\/html,edited/,
  );
});


it("mounts a bounded set of saved notebook outputs as the reader scrolls", async () => {
  const notebook = {
    type: "notebook" as const,
    language: "python",
    cells: Array.from({ length: 20 }, (_, cell) => ({
      kind: "code" as const,
      source: "",
      outputs: Array.from({ length: 100 }, (_, output) => ({
        kind: "html" as const,
        text: `<p>saved ${cell}-${output}</p>`,
      })),
    })),
  };
  await using screen = await render(
    <div style={{ display: "flex", flexDirection: "column", height: 400, width: 600 }}>
      <NotebookPreview notebook={notebook} />
    </div>,
  );
  await vi.waitFor(
    () => {
      expect(screen.container.querySelector('[role="alert"]')?.textContent ?? "").toBe("");
      expect(screen.container.querySelector("[data-notebook-output]")).not.toBeNull();
      expect(screen.container.querySelectorAll("iframe").length).toBeGreaterThan(0);
    },
    { timeout: 10_000 },
  );
  expect(screen.container.querySelectorAll("iframe").length).toBeLessThanOrEqual(16);
  const first = screen.container.querySelector("iframe")!;
  expect(first.srcdoc).toContain("saved 0-0");
  const viewport = screen.container.querySelector<HTMLElement>(".scrollbar-gutter-both")!;
  await act(() => {
    viewport.scrollTop = viewport.scrollHeight;
  });
  await vi.waitFor(() => {
    expect(
      [...screen.container.querySelectorAll("iframe")].some((frame) =>
        frame.srcdoc.includes("saved 19-99"),
      ),
    ).toBe(true);
    expect(first.isConnected).toBe(false);
  });
  expect(screen.container.querySelectorAll("iframe").length).toBeLessThanOrEqual(16);
  await act(() => {
    viewport.scrollTop = 0;
  });
  await vi.waitFor(() =>
    expect(screen.container.querySelector("iframe")?.srcdoc).toContain("saved 0-0"),
  );
});

it.each([
  [String.raw`{\rtf1\uc1\u945{\b bold}Hello}`, "αboldHello"],
  [String.raw`{\rtf1\uc1{\u945}Hello}`, "αHello"],
  [
    String.raw`{\rtf1\ansi{\fonttbl{\f0\fcharset204 Cyrillic;}{\f1\fcharset0 Latin;}}\f0\'c0{\f1\'c0}\'c1}`,
    "АÀБ",
  ],
  [String.raw`{\rtf1\ansi\deff1{\fonttbl{\f1\fcharset204 Cyrillic;}}\'c0\plain\'c1}`, "АБ"],
])("retains RTF grouped Unicode and font text in %s", async (source, expected) => {
  const { openRtf } = await import("~/components/files/extendedDocumentPreview");
  const result = openRtf(new TextEncoder().encode(source).buffer);
  if (result.type !== "document") throw new Error("Expected rich text document");
  const html = result.pages.map((page) => page.html).join("");
  expect(new DOMParser().parseFromString(html, "text/html").body.textContent).toBe(expected);
});

it.each([
  ["standardFontDataUrl", "FoxitSerif.pfb", "standard_fonts"],
  ["cMapUrl", "78-EUC-H.bcmap", "cmaps"],
  ["wasmUrl", "openjpeg.wasm", "wasm"],
])("validates PDF %s assets before decoding", async (kind, filename, directory) => {
  const { BinaryDataFactory } = await import("~/components/files/pdfDocument");
  const factory = new BinaryDataFactory();
  const fetchAsset = vi.fn(
    async () =>
      new Response("<html>app</html>", {
        headers: { "content-type": "text/html; charset=utf-8" },
      }),
  );
  using _fetch = stubGlobal("fetch", fetchAsset);
  await expect(factory.fetch({ kind, filename })).rejects.toThrow(
    `PDF ${directory} asset unavailable.`,
  );
  fetchAsset.mockImplementation(async () => new Response(new Uint8Array([1, 2, 3])));
  await expect(factory.fetch({ kind, filename })).resolves.toEqual(new Uint8Array([1, 2, 3]));
  await expect(factory.fetch({ kind, filename: "missing" })).rejects.toThrow(
    `Unsupported PDF ${directory} asset.`,
  );
});

it("reauthorizes and retries a failed TAR attachment", async () => {
  const bytes = tarArchive(tarEntry("recovered.txt", encode("retry succeeded")), new Uint8Array(1024));
  const bad = URL.createObjectURL(new Blob([new Uint8Array(512).fill(1)]));
  const good = URL.createObjectURL(new Blob([bytes]));
  refresh.mockReset().mockResolvedValueOnce(bad).mockResolvedValue(good);
  try {
    await using screen = await render(
      <AttachmentFilePreview
        name="retry.tar"
        mimeType="application/x-tar"
        sizeBytes={bytes.length}
        asset={{ environmentId: EnvironmentId.make("test"), attachmentId: "retry-tar" }}
      />,
    );
    await vi.waitFor(
      () => expect(screen.container.querySelector('[role="alert"] button')).not.toBeNull(),
      { timeout: 10_000 },
    );
    await screen.getByRole("button", { name: "Try again" }).click();
    await vi.waitFor(
      () => expect(screen.container.textContent).toContain("recovered.txt"),
      { timeout: 10_000 },
    );
    await screen.getByRole("button", { name: "recovered.txt" }).click();
    await vi.waitFor(() => expect(screen.container.textContent).toContain("retry succeeded"));
    expect(refresh).toHaveBeenCalledTimes(2);
  } finally {
    URL.revokeObjectURL(bad);
    URL.revokeObjectURL(good);
  }
});

type OfficeKind = Extract<OfficeWorkerRequest, { type: "open" }>["kind"];

async function openOfficeFile(
  worker: Worker,
  kind: OfficeKind,
  file: Blob,
): Promise<OfficeWorkerResult> {
  const bytes = await file.arrayBuffer();
  const result = Promise.withResolvers<OfficeWorkerResult>();
  const receive = (event: MessageEvent<OfficeWorkerResult>) => result.resolve(event.data);
  const fail = (event: ErrorEvent) => result.reject(event.error ?? new Error(event.message));
  try {
    worker.addEventListener("message", receive, { once: true });
    worker.addEventListener("error", fail, { once: true });
    worker.postMessage({ type: "open", kind, bytes } satisfies OfficeWorkerRequest, [bytes]);
    return await result.promise;
  } finally {
    worker.removeEventListener("message", receive);
    worker.removeEventListener("error", fail);
  }
}

async function convertOfficeFile(kind: OfficeKind, file: Blob): Promise<OfficeWorkerResult> {
  const worker = new OfficePreviewWorker();
  try {
    return await openOfficeFile(worker, kind, file);
  } finally {
    worker.terminate();
  }
}

it.each([false, true])(
  "rejects excessive archive entries before JSZip (directories: %s)",
  async (directories) => {
    const count = 4_096;
    const names = Array.from({ length: count }, (_, index) =>
      encode(`entry-${index}${directories ? "/" : ".txt"}`),
    );
    const directorySize = names.reduce((total, name) => total + 46 + name.length, 0);
    // The preflight reads only the central directory and its end record.
    const bytes = new Uint8Array(directorySize + 22);
    const view = new DataView(bytes.buffer);
    let offset = 0;
    for (const name of names) {
      view.setUint32(offset, 0x02014b50, true);
      view.setUint16(offset + 28, name.length, true);
      view.setUint32(offset + 38, directories ? 0x10 : 0, true);
      bytes.set(name, offset + 46);
      offset += 46 + name.length;
    }
    view.setUint32(offset, 0x06054b50, true);
    view.setUint32(offset + 12, directorySize, true);
    const worker = new OfficePreviewWorker();
    try {
      for (const declaredCount of [count, 1]) {
        view.setUint16(offset + 8, declaredCount, true);
        view.setUint16(offset + 10, declaredCount, true);
        expect(await openOfficeFile(worker, "docx", new Blob([bytes]))).toMatchObject({
          type: "error",
          code: "archive-too-many-entries",
        });
      }
    } finally {
      worker.terminate();
    }
  },
);

it.each(["docx", "xlsx", "pptx"] as const)(
  "reports an archive rejection for %s and keeps the worker usable for RTF",
  async (kind) => {
    // An empty ZIP's end-of-central-directory record reaches the archive reader.
    const emptyZip = new Uint8Array(22);
    emptyZip.set([0x50, 0x4b, 0x05, 0x06]);
    const worker = new OfficePreviewWorker();
    try {
      expect(await openOfficeFile(worker, kind, new Blob([emptyZip]))).toEqual({
        type: "error",
        code: "office-invalid",
        message: "office-invalid",
      });
      const recovered = await openOfficeFile(
        worker,
        "rtf",
        new Blob([String.raw`{\rtf1\ansi Supported preview}`]),
      );
      expect(recovered).toMatchObject({
        type: "document",
        pages: [{ html: expect.stringContaining("Supported preview") }],
      });
    } finally {
      worker.terminate();
    }
  },
);

it("rejects oversized embedded images before decoding pixels and retains ordinary images", async () => {
  const canvas = new OffscreenCanvas(2, 3);
  canvas.getContext("2d");
  const image = await canvas.convertToBlob({ type: "image/png" });
  const bytes = await image.arrayBuffer();
  const header = new DataView(bytes);
  header.setUint32(16, 12_000);
  header.setUint32(20, 12_000);
  const oversized = new Blob([bytes]);
  const decodeBitmap = globalThis.createImageBitmap.bind(globalThis);
  using decode = vi.spyOn(globalThis, "createImageBitmap").mockImplementation(async (source) => {
    if (source !== image) throw new Error("Unexpected bitmap decode");
    return decodeBitmap(image);
  });

  await expect(officeImageBitmap(oversized)).rejects.toThrow("pixel limit");
  expect(decode).not.toHaveBeenCalled();
  const bitmap = await officeImageBitmap(image);
  try {
    expect([bitmap.width, bitmap.height]).toEqual([2, 3]);
    expect(decode).toHaveBeenCalledExactlyOnceWith(image);
  } finally {
    bitmap.close();
  }
});

it("preserves RTF document text through the worker and attachment viewer", async () => {
  const file = new Blob([
    String.raw`{\rtf1\ansi 10\endash 20 \emdash \bullet \lquote a\rquote \ldblquote b\rdblquote\par Name\cell Value\cell\row 12\cell 34\cell\row{\*\private hidden\endash\cell\row}Unicode:\u8211\endash end}`,
  ]);
  const result = await convertOfficeFile("rtf", file);
  expect(result.type).toBe("document");
  if (result.type !== "document") throw new Error("Expected document");
  const body = new DOMParser().parseFromString(result.pages[0]!.html, "text/html").body;
  expect(body.textContent).toContain("10–20 —•‘a’“b”");
  expect(body.textContent).toContain("Name\tValue\t12\t34\t");
  expect(body.textContent).toContain("Unicode:–end");
  expect(body.textContent).not.toContain("hidden");
  expect(body.querySelectorAll("br")).toHaveLength(3);

  await using screen = await render(
    <div style={{ display: "flex", height: 400, width: 600 }}>
      <AttachmentFilePreview
        name="report.rtf"
        mimeType="application/octet-stream"
        sizeBytes={file.size}
        file={file}
      />
    </div>,
  );
  await vi.waitFor(
    () => expect(screen.container.querySelector("iframe")?.srcdoc).toContain("10–20"),
    { timeout: 10_000 },
  );
  expect(screen.container.querySelector('[role="alert"]')).toBeNull();
});

it.each([
  { width: 2, height: 3, accepted: true },
  { width: 12000, height: 12000, accepted: false },
])("bounds notebook raster output with $width × $height pixels", async (dimensions) => {
  const canvas = new OffscreenCanvas(2, 3);
  canvas.getContext("2d");
  const image = await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer();
  const metadata = new DataView(image);
  metadata.setUint32(16, dimensions.width);
  metadata.setUint32(20, dimensions.height);
  const base64 = btoa(String.fromCharCode(...new Uint8Array(image)));
  const file = new Blob([JSON.stringify({
    nbformat: 4,
    cells: [{
      cell_type: "code",
      source: "plot()",
      outputs: [{ data: { "image/png": base64, "text/plain": "retained caption" } }],
    }],
  })]);

  const result = await convertOfficeFile("ipynb", file);
  expect(result.type).toBe("notebook");
  if (result.type !== "notebook") throw new Error("Expected notebook");
  expect(result.cells[0]!.outputs).toEqual([
    dimensions.accepted
      ? { kind: "image", text: `data:image/png;base64,${base64}` }
      : { kind: "text", text: "retained caption" },
  ]);
});
