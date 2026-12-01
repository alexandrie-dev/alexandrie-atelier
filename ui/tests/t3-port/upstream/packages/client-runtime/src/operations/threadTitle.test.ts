// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/client-runtime/src/operations/threadTitle.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { threadTitleTextFromPrompt } from "../../../../../../../src/t3/base/client-runtime/operations/threadTitle.ts";

describe("threadTitleTextFromPrompt", () => {
  it("names a mentioned model by its slug, without the reference syntax", () => {
    expect(threadTitleTextFromPrompt("Delegate to model:codex/gpt-6.1-sol and report back")).toBe(
      "Delegate to gpt-6.1-sol and report back",
    );
    expect(
      threadTitleTextFromPrompt("model:opencode/anthropic/opus, then model:codex/gpt-5.4."),
    ).toBe("anthropic/opus, then gpt-5.4.");
  });
});
