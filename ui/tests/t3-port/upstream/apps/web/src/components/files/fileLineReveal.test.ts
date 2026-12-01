// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/files/fileLineReveal.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { resolveCenteredFileLineScrollTop } from "../../../../../../../../src/t3/base/web/components/files/fileLineReveal.ts";

describe("resolveCenteredFileLineScrollTop", () => {
  it("corrects a stale estimate from the rendered line geometry", () => {
    expect(
      resolveCenteredFileLineScrollTop({
        scrollTop: 830,
        scrollHeight: 2_000,
        viewportTop: 100,
        viewportHeight: 400,
        fileTop: 20,
        estimatedLine: { top: 1_000, height: 20 },
        renderedLine: { top: 620, height: 20 },
      }),
    ).toBe(1_160);
  });
});
