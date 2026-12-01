// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/shared/src/String.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { truncate } from "../../../../../../src/t3/base/shared/String.ts";

describe("truncate", () => {
  it("cuts by Unicode code point so emoji stay whole", () => {
    expect(truncate("👍👍👍", 5)).toBe("👍👍👍");
    expect(truncate("👍👍👍👍", 3)).toBe("👍👍👍...");
  });

  it("trims before measuring", () => {
    expect(truncate("  hello  ", 5)).toBe("hello");
  });
});
