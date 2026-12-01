// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/cloud/managedAuth.test.ts (MIT).
import { managedRelaySessionAtom } from "@t3tools/client-runtime/relay";
import * as Effect from "effect/Effect";
import { afterEach, describe, expect, it, vi } from "vite-plus/test";

import { appAtomRegistry } from "../../../../../../../src/t3/base/web/rpc/atomRegistry.ts";
import {
  activateManagedRelayAuthentication,
  deactivateManagedRelayAuthentication,
} from "../../../../../../../src/t3/base/web/cloud/managedAuth.tsx";

vi.mock("@clerk/react", () => ({
  useClerk: vi.fn(),
}));

vi.mock("../../../../../../../src/t3/base/web/lib/runtime.ts", () => ({
  runtime: {
    runPromiseExit: vi.fn(),
  },
}));

vi.mock("../../../../../../../src/t3/base/web/connection/catalog.ts", () => ({
  environmentCatalog: {
    removeRelayEnvironments: {},
  },
}));

afterEach(() => {
  deactivateManagedRelayAuthentication();
});

describe("managed relay authentication", () => {
  it("clears all token access synchronously before account cleanup can fail", async () => {
    activateManagedRelayAuthentication("account-1", async () => "account-1-token");
    expect(appAtomRegistry.get(managedRelaySessionAtom)?.accountId).toBe("account-1");
    const token = await Effect.fromNullishOr(appAtomRegistry.get(managedRelaySessionAtom)).pipe(
      Effect.flatMap((session) => session.readClerkToken()),
      Effect.runPromise,
    );
    expect(token).toBe("account-1-token");

    deactivateManagedRelayAuthentication();
    const cleanup = Promise.reject(new Error("Persistence removal failed.")).catch(() => undefined);

    expect(appAtomRegistry.get(managedRelaySessionAtom)).toBeNull();
    await cleanup;
  });
});
