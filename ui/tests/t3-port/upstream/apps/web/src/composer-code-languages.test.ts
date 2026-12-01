// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/composer-code-languages.test.ts (MIT).
import { expect, it } from "vite-plus/test";

import { codeLanguageEntry, languageOfInfoString } from "../../../../../../src/t3/base/web/composer-code-languages.ts";

it("recognizes plain-text fence info strings without treating metadata as the language", () => {
  const entries = ["Text", "TEXT", "plaintext", "txt"].map((language) =>
    codeLanguageEntry(languageOfInfoString(` ${language} title=notes.txt`)),
  );

  expect(entries).toEqual(Array.from({ length: 4 }, () => ({ id: "", label: "Plain text" })));
});
