// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/browser/previewRuntimeTabId.test.ts (MIT).
import { EnvironmentId, ThreadId } from "@t3tools/contracts";
import { describe, expect, it } from "vite-plus/test";

import { previewRuntimeTabId } from "../../../../../../../src/t3/base/web/browser/previewRuntimeTabId.ts";

describe("previewRuntimeTabId", () => {
  it("rejects a pinned operation target after the server epoch changes", () => {
    const ref = {
      environmentId: EnvironmentId.make("environment-a"),
      threadId: ThreadId.make("thread-a"),
    };
    const runtimeTabId = previewRuntimeTabId(ref, "epoch-a", "tab_1");

    expect(previewRuntimeTabId(ref, "epoch-a", "tab_1")).toBe(runtimeTabId);
    expect(previewRuntimeTabId(ref, "epoch-b", "tab_1")).not.toBe(runtimeTabId);
  });
});
