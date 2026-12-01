// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/client-runtime/src/errors/errorTrace.test.ts (MIT).
import * as Cause from "effect/Cause";
import { describe, expect, it } from "vite-plus/test";

import { findErrorTraceId } from "../../../../../../../src/t3/base/client-runtime/errors/errorTrace.ts";

describe("findErrorTraceId", () => {
  it("terminates for cyclic causes", () => {
    const error: { cause?: unknown } = {};
    error.cause = error;

    expect(findErrorTraceId(error)).toBeNull();
  });

  it("finds trace metadata in Effect cause branches", () => {
    const cause = Cause.fromReasons<unknown>([
      Cause.makeFailReason(new Error("first failure")),
      Cause.makeFailReason({ traceId: "trace-secondary" }),
    ]);

    expect(findErrorTraceId(cause)).toBe("trace-secondary");
  });
});
