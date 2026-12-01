import { describe, expect, it, vi } from "vite-plus/test";

import { act, fakeTimers, render } from "../render";
import { RESIZABLE_WIDTH_PROPERTY, useResizableWidth } from "~/hooks/useResizableWidth";

const STORAGE_KEY = "test:responsive-panel-width";

function Panel({
  defaultWidth,
  edge = "left",
  maxWidth = 560,
}: {
  defaultWidth: number;
  edge?: "left" | "right";
  maxWidth?: number;
}) {
  const { width, setWidth, handlers } = useResizableWidth({
    storageKey: STORAGE_KEY,
    defaultWidth,
    minWidth: 160,
    maxWidth,
    edge,
  });
  return (
    <>
      <button onClick={() => setWidth(350)}>{width}</button>
      <div role="separator" style={{ width: 8, height: 40 }} {...handlers} />
    </>
  );
}

describe("useResizableWidth", () => {
  it("follows a responsive default until the user saves a width", async () => {
    const previous = localStorage.getItem(STORAGE_KEY);
    localStorage.removeItem(STORAGE_KEY);
    try {
      // This hook only needs browser storage and React; no navigation is involved.
      await using screen = await render(<Panel defaultWidth={320} />, { router: false });
      expect(screen.container.textContent).toBe("320");
      await screen.rerender(<Panel defaultWidth={200} />);
      expect(screen.container.textContent).toBe("200");

      await act(() => screen.container.querySelector("button")!.click());
      await screen.rerender(<Panel defaultWidth={180} />);
      expect(screen.container.textContent).toBe("350");

      await screen.unmount();
      await using restored = await render(<Panel defaultWidth={200} />, { router: false });
      expect(restored.container.textContent).toBe("350");
    } finally {
      if (previous === null) localStorage.removeItem(STORAGE_KEY);
      else localStorage.setItem(STORAGE_KEY, previous);
    }
  });

  it("keeps the default responsive after a stationary click and persists an actual drag", async () => {
    const previous = localStorage.getItem(STORAGE_KEY);
    localStorage.removeItem(STORAGE_KEY);
    try {
      // This hook only needs browser storage and React; no navigation is involved.
      await using screen = await render(<Panel defaultWidth={240} />, { router: false });
      await screen.getByRole("separator").click();
      expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
      await screen.rerender(<Panel defaultWidth={256} />);
      expect(screen.container.textContent).toBe("256");

      const handle = screen.container.querySelector<HTMLElement>('[role="separator"]')!;
      // Synthetic drag events have no active browser pointer to capture.
      using _capture = vi.spyOn(handle, "setPointerCapture").mockImplementation(() => {});
      const pointer = { bubbles: true, pointerId: 1, button: 0 };
      await act(() => {
        handle.dispatchEvent(new PointerEvent("pointerdown", { ...pointer, clientX: 500 }));
      });
      await screen.rerender(<Panel defaultWidth={280} />);
      await act(() => {
        handle.dispatchEvent(new PointerEvent("pointerup", { ...pointer, clientX: 500 }));
      });
      expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
      expect(screen.container.style.getPropertyValue(RESIZABLE_WIDTH_PROPERTY)).toBe("280px");

      await act(() => {
        handle.dispatchEvent(new PointerEvent("pointerdown", { ...pointer, clientX: 500 }));
        handle.dispatchEvent(new PointerEvent("pointerup", { ...pointer, clientX: 450 }));
      });
      expect(localStorage.getItem(STORAGE_KEY)).toBe("330");
      await screen.rerender(<Panel defaultWidth={200} />);
      expect(screen.container.textContent).toBe("330");
    } finally {
      if (previous === null) localStorage.removeItem(STORAGE_KEY);
      else localStorage.setItem(STORAGE_KEY, previous);
    }
  });

  it.each(["left", "right"] as const)(
    "clamps a live %s drag to new bounds and ignores a different pointer's release",
    async (edge) => {
      const previous = localStorage.getItem(STORAGE_KEY);
      localStorage.removeItem(STORAGE_KEY);
      try {
        await using screen = await render(<Panel defaultWidth={240} edge={edge} />, { router: false });
        const handle = screen.getByRole("separator").element() as HTMLElement;
        using _capture = vi.spyOn(handle, "setPointerCapture").mockImplementation(() => {});
        using _frames = fakeTimers();
        const dispatch = (type: string, clientX: number, pointerId = 1) =>
          handle.dispatchEvent(new PointerEvent(type, { bubbles: true, clientX, pointerId, button: 0 }));
        const width = () => screen.container.style.getPropertyValue(RESIZABLE_WIDTH_PROPERTY);
        const dragEnd = edge === "left" ? 280 : 720;
        await act(() => {
          dispatch("pointerdown", 500);
          dispatch("pointermove", dragEnd);
          vi.advanceTimersToNextFrame();
        });
        expect(width()).toBe("460px");
        expect(localStorage.getItem(STORAGE_KEY)).toBeNull();

        await screen.rerender(<Panel defaultWidth={240} edge={edge} maxWidth={340} />);
        expect(width()).toBe("340px");
        await act(() => dispatch("pointerup", dragEnd, 2));
        expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
        expect(width()).toBe("340px");

        await act(() => dispatch("pointerup", dragEnd));
        expect(localStorage.getItem(STORAGE_KEY)).toBe("340");
        expect(screen.container.textContent).toBe("340");
        expect(screen.container.style.getPropertyValue("transition-property")).toBe("");
      } finally {
        if (previous === null) localStorage.removeItem(STORAGE_KEY);
        else localStorage.setItem(STORAGE_KEY, previous);
      }
    },
  );
});
