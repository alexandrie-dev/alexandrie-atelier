// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/lib/projectScriptTerminal.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { findReusableProjectScriptTerminal } from "../../../../../../../src/t3/base/web/lib/projectScriptTerminal.ts";

describe("findReusableProjectScriptTerminal", () => {
  it.each([
    {
      name: "never reuses a right-panel terminal, even when stale in drawer state",
      drawerTerminalIds: ["term-1"],
      activeTerminalId: "term-1",
      panelTerminalIds: ["term-1"],
      runningTerminalIds: [],
      expected: null,
    },
    {
      name: "reuses the active idle drawer terminal",
      drawerTerminalIds: ["term-1", "term-2"],
      activeTerminalId: "term-2",
      panelTerminalIds: [],
      runningTerminalIds: [],
      expected: "term-2",
    },
    {
      name: "falls back to another idle drawer terminal when the active one is busy",
      drawerTerminalIds: ["term-1", "term-2"],
      activeTerminalId: "term-1",
      panelTerminalIds: [],
      runningTerminalIds: ["term-1"],
      expected: "term-2",
    },
    {
      name: "finds nothing when every drawer terminal is busy",
      drawerTerminalIds: ["term-1"],
      activeTerminalId: "term-1",
      panelTerminalIds: [],
      runningTerminalIds: ["term-1"],
      expected: null,
    },
    {
      name: "skips an idle terminal whose close is still pending",
      drawerTerminalIds: ["term-1"],
      activeTerminalId: "term-1",
      panelTerminalIds: [],
      runningTerminalIds: [],
      closingTerminalIds: ["term-1"],
      expected: null,
    },
  ])("$name", ({ panelTerminalIds, closingTerminalIds = [], expected, ...input }) => {
    expect(
      findReusableProjectScriptTerminal({
        ...input,
        panelTerminalIds: new Set(panelTerminalIds),
        closingTerminalIds,
      }),
    ).toBe(expected);
  });
});
