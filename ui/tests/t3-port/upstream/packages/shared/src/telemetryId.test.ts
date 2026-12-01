// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/shared/src/telemetryId.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { hashTelemetryId, isTelemetryIdHash } from "../../../../../../src/t3/base/shared/telemetryId.ts";

describe("telemetry ids", () => {
  it("accepts only hashes, never a raw id", () => {
    expect(isTelemetryIdHash(hashTelemetryId("user_connect"))).toBe(true);
    expect(isTelemetryIdHash("user_connect")).toBe(false);
    expect(isTelemetryIdHash(hashTelemetryId("x").toUpperCase())).toBe(false);
  });
});
