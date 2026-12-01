// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/settings/DiagnosticsSettings.logic.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { formatDiagnosticsDuration } from "../../../../../../../../src/t3/base/web/components/settings/DiagnosticsSettings.logic.ts";

describe("formatDiagnosticsDuration", () => {
  it("prints durations that round up to a second in seconds", () => {
    expect([999.4, 999.6, 1_000].map(formatDiagnosticsDuration)).toEqual(["999 ms", "1 s", "1 s"]);
  });
});
