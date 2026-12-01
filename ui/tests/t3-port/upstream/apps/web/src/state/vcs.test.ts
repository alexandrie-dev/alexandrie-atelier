// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/state/vcs.test.ts (MIT).
import type { VcsStatusResult } from "@t3tools/contracts";
import { AsyncResult, Atom, AtomRegistry } from "effect/reactivity";
import { describe, expect, it, vi } from "vite-plus/test";

import { chatGitStatusAtom } from "../../../../../../../src/t3/base/web/state/vcs.ts";

vi.mock("../../../../../../../src/t3/base/web/connection/runtime.ts", () => ({ connectionAtomRuntime: {} }));
vi.mock("@t3tools/client-runtime/state/vcs", () => ({
  createVcsActionManager: () => ({}),
  createVcsEnvironmentAtoms: () => ({}),
  createVcsStatusRevalidationAtomFamily: () => () => null,
}));

const status = (changes: Partial<VcsStatusResult> = {}) =>
  AsyncResult.success({
    isRepo: true,
    hasPrimaryRemote: true,
    isDefaultRef: true,
    refName: "main",
    hasWorkingTreeChanges: true,
    workingTree: { files: [], insertions: 1, deletions: 0 },
    hasUpstream: true,
    aheadCount: 0,
    behindCount: 0,
    pr: null,
    ...changes,
  } satisfies VcsStatusResult);

describe("chatGitStatusAtom", () => {
  it("notifies only when a field the chat view reads changes", () => {
    const registry = AtomRegistry.make();
    const source = Atom.make<AsyncResult.AsyncResult<VcsStatusResult, never>>(status());
    const selected = chatGitStatusAtom(source as never);
    const notified: unknown[] = [];
    const unsubscribe = registry.subscribe(selected, (value) => notified.push(value));
    registry.get(selected);
    notified.length = 0;

    registry.set(
      source,
      status({ workingTree: { files: [], insertions: 2, deletions: 0 }, aheadCount: 1 }),
    );
    expect(notified).toEqual([]);

    registry.set(source, status({ refName: "feature" }));
    expect(notified).toHaveLength(1);

    registry.set(source, status({ refName: "feature", hasWorkingTreeChanges: false }));
    expect(notified).toHaveLength(2);

    const pr = () => ({
      number: 42,
      title: "Feature PR",
      url: "https://github.com/pingdotgg/t3code/pull/42",
      baseRef: "main",
      headRef: "feature",
      state: "open" as const,
    });
    const linked = { refName: "feature", hasWorkingTreeChanges: false };
    registry.set(source, status({ ...linked, pr: pr() }));
    expect(notified).toHaveLength(3);

    // A new object with the same data, as each remote status refresh sends.
    registry.set(source, status({ ...linked, pr: pr() }));
    expect(notified).toHaveLength(3);
    unsubscribe();
  });
});
