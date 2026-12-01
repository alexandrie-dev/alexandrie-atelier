// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/contracts/src/secretRequest.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { secretRequestPageUrl } from "../../../../../../src/t3/base/contracts/secretRequest.ts";

describe("secretRequestPageUrl", () => {
  it("opens only http and https pages", () => {
    expect(secretRequestPageUrl("https://accounts.google.com/o/oauth2/auth?x=1")?.host).toBe(
      "accounts.google.com",
    );
    expect(secretRequestPageUrl("javascript:alert(1)")).toBeNull();
    expect(secretRequestPageUrl("https://?state=x")).toBeNull();
    expect(secretRequestPageUrl("not a url")).toBeNull();
  });
});
