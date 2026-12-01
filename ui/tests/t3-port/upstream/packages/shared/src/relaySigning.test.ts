// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/shared/src/relaySigning.test.ts (MIT).
import { describe, expect, it } from "@effect/vitest";

import { stableStringify } from "../../../../../../src/t3/base/shared/relaySigning.ts";

describe("relaySigning", () => {
  it("canonicalizes object keys recursively", () => {
    expect(
      stableStringify({
        z: 1,
        a: {
          y: true,
          b: null,
        },
        list: [{ c: "three", a: "one" }],
      }),
    ).toBe('{"a":{"b":null,"y":true},"list":[{"a":"one","c":"three"}],"z":1}');
  });
});
