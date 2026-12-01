// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/hooks/useThreadActions.test.ts (MIT).
import { afterEach, describe, expect, it, vi } from "vite-plus/test";

import { navigateAfterThreadDeletion } from "../../../../../../../src/t3/base/web/hooks/useThreadActions.ts";
import { toastManager } from "../../../../../../../src/t3/base/web/components/ui/toast.tsx";

describe("navigateAfterThreadDeletion", () => {
  afterEach(() => vi.restoreAllMocks());

  it("reports a rejected navigation without failing the completed deletion", async () => {
    const addToast = vi.spyOn(toastManager, "add").mockReturnValue("navigation-error");

    await expect(
      navigateAfterThreadDeletion(() => Promise.reject(new Error("route unavailable"))),
    ).resolves.toBeUndefined();

    expect(addToast).toHaveBeenCalledOnce();
    expect(addToast).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Chat deleted, but navigation failed",
        description: "route unavailable",
      }),
    );
  });
});
