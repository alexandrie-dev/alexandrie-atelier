// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/client-runtime/src/errors/transport.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { NETWORK_BLOCKING_HINT } from "../../../../../../../src/t3/base/client-runtime/errors/network.ts";
import { isTransportConnectionErrorMessage, sanitizeThreadErrorMessage } from "../../../../../../../src/t3/base/client-runtime/errors/transport.ts";

describe("isTransportConnectionErrorMessage", () => {
  it("returns true for React Native disconnected socket errors", () => {
    expect(
      isTransportConnectionErrorMessage(
        "The operation couldn't be completed. Socket is not connected",
      ),
    ).toBe(true);
  });

  it("recognizes relay connection errors that carry the network hint", () => {
    for (const sentence of [
      "Relay environment disconnected.",
      "Relay environment stopped responding.",
      "Relay environment could not establish a WebSocket connection.",
    ]) {
      expect(isTransportConnectionErrorMessage(`${sentence} ${NETWORK_BLOCKING_HINT}`)).toBe(true);
    }
    expect(
      isTransportConnectionErrorMessage(
        "Your ChatGPT connection expired or was disconnected. Sign in again.",
      ),
    ).toBe(false);
  });
});

describe("sanitizeThreadErrorMessage", () => {
  it("strips transport errors", () => {
    expect(sanitizeThreadErrorMessage("SocketCloseError: oops")).toBeNull();
  });
});
