import { RegistryContext, useAtomValue } from "@effect/atom-react";
import { Atom, AtomRegistry } from "effect/reactivity";
import { describe, expect, it, vi } from "vite-plus/test";

import { render } from "../render";
import { revisionedQuery } from "~/state/revisionedQuery";

describe("revisionedQuery in React", () => {
  it("refetches for a new revision without updating a component during render", async () => {
    let fetches = 0;
    const query = Atom.make(() => {
      fetches += 1;
      return fetches;
    }).pipe(Atom.keepAlive);
    const registry = AtomRegistry.make();
    function Reader({ revision }: { revision: string }) {
      return <span>fetch {useAtomValue(revisionedQuery(query, revision))}</span>;
    }
    const ui = (revision: string) => (
      <RegistryContext.Provider value={registry}>
        <Reader revision={revision} />
      </RegistryContext.Provider>
    );
    using consoleError = vi.spyOn(console, "error");
    // A bare atom reader: no links or navigation to route.
    await using screen = await render(ui("mutation-1"), { router: false });
    await expect.element(screen.getByText("fetch 1")).toBeInTheDocument();

    await screen.rerender(ui("mutation-2"));

    await expect.element(screen.getByText("fetch 2")).toBeInTheDocument();
    expect(consoleError.mock.calls.map(([message]) => String(message))).not.toContainEqual(
      expect.stringContaining("Cannot update a component"),
    );
  });
});

it("updates the query under one atom registry without refreshing another registry's readers", async () => {
  const readsByRegistry = new WeakMap<AtomRegistry.AtomRegistry, number>();
  const query = Atom.make((get) => {
    const reads = (readsByRegistry.get(get.registry) ?? 0) + 1;
    readsByRegistry.set(get.registry, reads);
    return reads;
  }).pipe(Atom.keepAlive);
  const left = AtomRegistry.make();
  const right = AtomRegistry.make();
  using _registries = {
    [Symbol.dispose]: () => {
      left.dispose();
      right.dispose();
    },
  };
  function Reader({ label, revision }: { label: string; revision: string | undefined }) {
    const value = useAtomValue(revisionedQuery(query, revision));
    return <output aria-label={label}>{value}</output>;
  }
  const view = (revision: string) => (
    <>
      <RegistryContext.Provider value={left}>
        <Reader label="Left revision" revision={revision} />
        <Reader label="Left observer" revision={undefined} />
      </RegistryContext.Provider>
      <RegistryContext.Provider value={right}>
        <Reader label="Right revision" revision="mutation-a" />
      </RegistryContext.Provider>
    </>
  );
  await using screen = await render(view("mutation-a"), { router: false });
  const status = (name: string) => screen.getByRole("status", { name });
  await expect.element(status("Left revision")).toHaveTextContent("1");
  await expect.element(status("Right revision")).toHaveTextContent("1");

  await screen.rerender(view("mutation-b"));
  await expect.element(status("Left revision")).toHaveTextContent("2");
  await expect.element(status("Left observer")).toHaveTextContent("2");
  await expect.element(status("Right revision")).toHaveTextContent("1");
  expect(readsByRegistry.get(left)).toBe(2);
  expect(readsByRegistry.get(right)).toBe(1);
});
