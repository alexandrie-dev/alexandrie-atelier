// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/components/files/fileContentRevision.test.ts (MIT).
import { describe, expect, it } from "vite-plus/test";

import { projectFileCacheKey } from "../../../../../../../../src/t3/base/web/components/files/fileContentRevision.ts";

describe("file cache identity", () => {
  it("changes for same-length edits", () => {
    expect(projectFileCacheKey("/repo", "file.json", "nodeVersion")).not.toBe(
      projectFileCacheKey("/repo", "file.json", "nodeVeasdrs"),
    );
  });
});
