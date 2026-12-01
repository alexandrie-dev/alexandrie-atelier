// Ported from T3 Code apps/web/src/components/chat/composerMenuHighlight.test.ts at 803f21f6 (MIT).
import { describe, expect, it } from "vite-plus/test";

import { resolveComposerMenuActiveItemId } from "../../../src/t3/base/web/components/chat/composerMenuHighlight";

describe("resolveComposerMenuActiveItemId", () => {
  it("clears the active result while async results are empty and resolves against restored results", () => {
    const search = {
      highlightedItemId: "second",
      currentSearchKey: "path:src",
      highlightedSearchKey: "path:src",
    };
    const cleared = resolveComposerMenuActiveItemId({ ...search, items: [] });
    expect(cleared).toBeNull();
    expect(
      resolveComposerMenuActiveItemId({
        ...search,
        highlightedItemId: cleared,
        items: [{ id: "new-result" }, { id: "second" }],
      }),
    ).toBe("new-result");
  });
});
