// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, packages/shared/src/threadSearch.test.ts (MIT).
import { expect, it } from "vite-plus/test";
import { findThreadSearchOccurrences } from "../../../../../../src/t3/base/shared/threadSearch.ts";

it("finds non-overlapping occurrences without invalidating Unicode offsets", () => {
  expect(findThreadSearchOccurrences("Deploy the Deployment", "deploy")).toEqual([0, 11]);
  expect(findThreadSearchOccurrences("aaaa", "aa")).toEqual([0, 2]);
  expect(findThreadSearchOccurrences("İİİ needle", "needle")).toEqual([4]);
});

it("matches both Greek sigma forms without changing source offsets", () => {
  expect(findThreadSearchOccurrences("ΟΣ ος οσ", "Σ")).toEqual([1, 4, 7]);
  expect(findThreadSearchOccurrences("ΟΣ ος οσ", "ς")).toEqual([1, 4, 7]);
  expect(findThreadSearchOccurrences("İ ΟΣ", "Σ")).toEqual([3]);
});

it("matches straight and curly apostrophes without changing source offsets", () => {
  expect(findThreadSearchOccurrences("don't don’t", "don’t")).toEqual([0, 6]);
  expect(findThreadSearchOccurrences("İ don‘t", "don't")).toEqual([2]);
});
