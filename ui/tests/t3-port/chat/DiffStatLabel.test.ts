// Ported from T3 Code apps/web/src/components/chat/DiffStatLabel.test.ts at 803f21f6 (MIT).
import { describe, expect, it } from "vite-plus/test";

import { formatCompactDiffCount } from "../../../src/t3/base/web/components/chat/DiffStatLabel";

describe("formatCompactDiffCount", () => {
  it("promotes counts when rounding reaches the next suffix", () => {
    expect(formatCompactDiffCount(999_499)).toBe("999k");
    expect(formatCompactDiffCount(999_500)).toBe("1m");
    expect(formatCompactDiffCount(999_499_999)).toBe("999m");
    expect(formatCompactDiffCount(999_500_000)).toBe("1b");
  });
});
