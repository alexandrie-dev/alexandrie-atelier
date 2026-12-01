// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/clerk/authRedirect.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { resolveClerkSignInProps } from "../../../../../../../../src/t3/base/web/components/clerk/authRedirect.ts";

describe("resolveClerkSignInProps", () => {
  it("removes a Clerk virtual pathname and callback params while preserving the desktop route", () => {
    expect(
      resolveClerkSignInProps(
        "t3code://app/CLERK-ROUTER/VIRTUAL/sign-up?__clerk_status=complete#/settings/connections",
        true,
      ),
    ).toEqual({
      forceRedirectUrl: "t3code://app/#/settings/connections",
      signUpForceRedirectUrl: "t3code://app/#/settings/connections",
    });
  });
});
