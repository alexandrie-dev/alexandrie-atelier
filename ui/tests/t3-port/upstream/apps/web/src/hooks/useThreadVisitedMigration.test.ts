// Ported from T3 Code 803f21f6a5211dd83ca26e02f7382a2396338bee, apps/web/src/hooks/useThreadVisitedMigration.test.ts (MIT).
import { scopeThreadRef, scopedThreadKey } from "@t3tools/client-runtime/environment";
import { runAtomCommand } from "@t3tools/client-runtime/state/runtime";
import type { EnvironmentThreadShell } from "@t3tools/client-runtime/state/shell";
import { EnvironmentId } from "@t3tools/contracts";
import { AsyncResult, Atom, AtomRegistry } from "effect/reactivity";
import { describe, expect, it, vi } from "vite-plus/test";

import { environmentThreadShells } from "../../../../../../../src/t3/base/web/state/threads.ts";
import { makeThreadFixture } from "../../../../../../../src/t3/base/web/test-fixtures.ts";
import { startThreadVisitedMigration } from "../../../../../../../src/t3/base/web/hooks/useThreadVisitedMigration.ts";

const state = vi.hoisted(() => ({
  localVisits: {} as Record<string, string>,
}));

vi.mock("@t3tools/client-runtime/state/runtime", () => ({ runAtomCommand: vi.fn() }));
vi.mock("../../../../../../../src/t3/base/web/uiStateStore.ts", () => ({
  useUiStateStore: { getState: () => ({ threadLastVisitedAtById: state.localVisits }) },
}));
vi.mock("../../../../../../../src/t3/base/web/state/threads.ts", async () => {
  const { Atom } = await import("effect/reactivity");
  return {
    environmentThreadShells: {
      threadShellsAtom: Atom.make<ReadonlyArray<EnvironmentThreadShell>>([]),
    },
    threadEnvironment: { visit: {} },
  };
});

const localVisit = "2026-10-27T10:00:00.000Z";

function setup(threads: ReadonlyArray<EnvironmentThreadShell>, local = localVisit) {
  state.localVisits = Object.fromEntries(
    threads.map((thread) => [
      scopedThreadKey(scopeThreadRef(thread.environmentId, thread.id)),
      local,
    ]),
  );
  vi.mocked(runAtomCommand).mockReset().mockResolvedValue(AsyncResult.success(undefined));
  const tasks: Array<() => void> = [];
  const registry = AtomRegistry.make({
    scheduleTask: (task) => {
      tasks.push(task);
      return () => {};
    },
  });
  const shells = environmentThreadShells.threadShellsAtom;
  if (!Atom.isWritable(shells)) throw new Error("Expected writable test shell state");
  registry.set(shells, threads);
  const stop = startThreadVisitedMigration(registry);
  return {
    setThreads(next: ReadonlyArray<EnvironmentThreadShell>) {
      registry.set(shells, next);
      for (let task = tasks.shift(); task !== undefined; task = tasks.shift()) task();
    },
    [Symbol.dispose]() {
      stop();
      registry.dispose();
    },
  };
}

describe("startThreadVisitedMigration", () => {
  it("preserves mark unread when a client with a newer local visit reloads", () => {
    using _migration = setup([makeThreadFixture({ lastVisitedAt: "2026-10-27T09:59:59.999Z" })]);

    expect(runAtomCommand).not.toHaveBeenCalled();
  });

  it("seeds unset visits once per environment and thread", () => {
    const thread = makeThreadFixture({ lastVisitedAt: null });
    const remote = { ...thread, environmentId: EnvironmentId.make("remote") };
    using migration = setup([thread, remote]);

    expect(vi.mocked(runAtomCommand).mock.calls.map((call) => call[2])).toEqual([
      {
        environmentId: thread.environmentId,
        input: { threadId: thread.id, visitedAt: localVisit },
      },
      {
        environmentId: remote.environmentId,
        input: { threadId: remote.id, visitedAt: localVisit },
      },
    ]);
    migration.setThreads([{ ...thread }, { ...remote }]);
    expect(runAtomCommand).toHaveBeenCalledTimes(2);
  });

  it("waits for older servers to support visits before migrating", () => {
    const thread = makeThreadFixture();
    expect(thread.lastVisitedAt).toBeUndefined();
    using migration = setup([thread]);
    expect(runAtomCommand).not.toHaveBeenCalled();

    migration.setThreads([{ ...thread, lastVisitedAt: null }]);
    expect(runAtomCommand).toHaveBeenCalledTimes(1);
  });

  it.each(["", "not-a-date"])("ignores invalid local visits: %s", (local) => {
    using _migration = setup([makeThreadFixture({ lastVisitedAt: null })], local);
    expect(runAtomCommand).not.toHaveBeenCalled();
  });
});
