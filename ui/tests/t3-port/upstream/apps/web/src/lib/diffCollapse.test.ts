// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/lib/diffCollapse.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { toggleAllDiffFiles } from "../../../../../../../src/t3/base/web/lib/diffCollapse.ts";

describe("toggleAllDiffFiles", () => {
  it.each([
    { action: "expanding", collapsed: ["a", "b", "hidden"], expected: ["hidden"] },
    { action: "collapsing", collapsed: ["a", "hidden"], expected: ["a", "b", "hidden"] },
  ])(
    "keeps a folded file outside the given ones folded when $action",
    ({ collapsed, expected }) => {
      expect([...toggleAllDiffFiles(["a", "b"], new Set(collapsed))].toSorted()).toEqual(expected);
    },
  );
});
