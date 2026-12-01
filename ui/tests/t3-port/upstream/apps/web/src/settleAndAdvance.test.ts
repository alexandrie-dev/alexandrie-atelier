// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/settleAndAdvance.test.ts (MIT).
import { scopeThreadRef } from "@t3tools/client-runtime/environment";
import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { describe, expect, it } from "vite-plus/test";

import { registerSettleAndAdvance, settleAndAdvance } from "../../../../../../src/t3/base/web/settleAndAdvance.ts";

const threadRef = scopeThreadRef(
  EnvironmentId.make("environment-local"),
  ThreadId.make("thread-1"),
);

describe("settleAndAdvance", () => {
  it("keeps a remounted sidebar's handler when the old one unmounts late", () => {
    const settledBy: string[] = [];
    const unregisterOld = registerSettleAndAdvance(() => settledBy.push("old"));
    const unregisterNew = registerSettleAndAdvance(() => settledBy.push("new"));
    unregisterOld();

    expect(settleAndAdvance(threadRef)).toBe(true);
    expect(settledBy).toEqual(["new"]);
    unregisterNew();
    expect(settleAndAdvance(threadRef)).toBe(false);
  });
});
