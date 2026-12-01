// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/lib/triageTarget.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { pickTriageEnvironment } from "../../../../../../../src/t3/base/web/lib/triageTarget.ts";

describe("pickTriageEnvironment", () => {
  it("skips a primary machine whose server lacks triage", () => {
    expect(
      pickTriageEnvironment({
        onScreen: null,
        primary: "old-primary",
        connected: ["old-primary", "new-remote"],
        supportsTriage: (environmentId) => environmentId === "new-remote",
      }),
    ).toBe("new-remote");
  });

  it("prefers a capable primary over other capable machines", () => {
    expect(
      pickTriageEnvironment({
        onScreen: null,
        primary: "primary",
        connected: ["remote", "primary"],
        supportsTriage: () => true,
      }),
    ).toBe("primary");
  });
});
