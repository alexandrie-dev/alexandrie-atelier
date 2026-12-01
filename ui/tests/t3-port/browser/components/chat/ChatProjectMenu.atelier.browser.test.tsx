// Atelier-specific project menu coverage, informed by T3's DraftHeroHeadline.browser.test.tsx
// (803f21f6a5211dd83ca26e02f7382a2396338bee, MIT). Atelier replaces that picker.
import { EnvironmentId, ProjectId } from "@t3tools/contracts";
import { expect, it, vi } from "vite-plus/test";
import { page } from "vite-plus/test/browser";
import { render } from "../../render";
import "./timeline-fixture.css";

const state = vi.hoisted(() => ({ projects: [] as any[], openProject: vi.fn(), palette: vi.fn() }));
vi.mock("~/state/entities", async original => ({ ...await original<typeof import("~/state/entities")>(), useProjects: () => state.projects }));
vi.mock("~/hooks/useHandleNewThread", async original => ({ ...await original<typeof import("~/hooks/useHandleNewThread")>(), useNewThreadHandler: () => state.openProject }));
vi.mock("~/commandPaletteBus", async original => ({ ...await original<typeof import("~/commandPaletteBus")>(), openCommandPalette: state.palette }));
import { ChatProjectMenu } from "../../../../../src/t3-entry/hoh-screens/ChatProjectMenu";

const env = EnvironmentId.make("local");
const project = (id: string, extra: Record<string, unknown> = {}) => ({
  id: ProjectId.make(id), environmentId: env, title: id, workspaceRoot: `/work/${id}`,
  repositoryIdentity: null, defaultModelSelection: null, scripts: [], createdAt: "2026-01-01T00:00:00Z",
  updatedAt: "2026-01-01T00:00:00Z", archivedAt: null, pinnedAt: null, ...extra,
}) as any;
function setup() { state.openProject.mockReset().mockResolvedValue(undefined); state.palette.mockReset(); state.projects = []; }

it("lists the current project first, then pinned and alphabetical projects, hiding archived ones", async () => {
  setup(); const current = project("zeta");
  state.projects = [project("charlie"), project("old", { archivedAt: "2026-01-01T00:00:00Z" }), project("beta", { pinnedAt: "2026-01-01T00:00:00Z" }), current, project("alpha")];
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/zeta" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: zeta" }).click();
  const items = page.getByRole("menuitem").elements();
  expect(items.map(item => item.querySelector("span.block.truncate")?.textContent ?? item.textContent?.trim())).toEqual([
    "zeta", "beta", "alpha", "charlie", "New chat in zeta", "Add project",
  ]);
  expect(items[0]?.getAttribute("aria-current")).toBe("true");
});

it("shows the current working directory and other project paths", async () => {
  setup(); const current = project("alpha"); state.projects = [current, project("beta")];
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha/subdir" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await expect.element(page.getByText("/work/alpha/subdir")).toBeVisible();
  await expect.element(page.getByText("/work/beta")).toBeVisible();
});

it("opens another project's draft with the scoped project reference", async () => {
  setup(); const current = project("alpha"); state.projects = [current, project("beta")];
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByText("beta", { exact: true }).click();
  await vi.waitFor(() => expect(state.openProject).toHaveBeenCalledWith({ environmentId: env, projectId: ProjectId.make("beta") }));
});

it("new chat opens the current project without switching it", async () => {
  setup(); const current = project("alpha"); state.projects = [current]; const onNewChat = vi.fn();
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={null} onNewChat={onNewChat} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByRole("menuitem", { name: "New chat in alpha" }).click();
  expect(onNewChat).toHaveBeenCalledOnce(); expect(state.openProject).not.toHaveBeenCalled();
});

it("offers adding a project when no project is selected", async () => {
  setup(); await using _screen = await render(<ChatProjectMenu project={null} cwd={null} draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Choose a project" }).click();
  await page.getByRole("menuitem", { name: "Add project" }).click();
  expect(state.palette).toHaveBeenCalledWith({ open: "add-project" });
});

it("selecting the current project leaves the draft and route alone", async () => {
  setup(); const current = project("alpha"); state.projects = [current];
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByText("alpha", { exact: true }).last().click();
  expect(state.openProject).not.toHaveBeenCalled();
});

it("keeps the active archived project visible while hiding other archived projects", async () => {
  setup(); const current = project("old-active", { archivedAt: "2026-01-01T00:00:00Z" });
  state.projects = [current, project("old-other", { archivedAt: "2026-01-01T00:00:00Z" }), project("active")];
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/old-active" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: old-active" }).click();
  await expect.element(page.getByText("old-active", { exact: true }).last()).toBeVisible();
  await expect.element(page.getByText("active", { exact: true })).toBeVisible();
  expect(page.getByText("old-other", { exact: true }).query()).toBeNull();
});

it("does not offer an extra new chat action while editing a draft", async () => {
  setup(); const current = project("alpha"); state.projects = [current];
  const { DraftId } = await import("~/composerDraftStore");
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={DraftId.make("menu-draft")} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  expect(page.getByRole("menuitem", { name: "New chat in alpha" }).query()).toBeNull();
  await expect.element(page.getByRole("menuitem", { name: "Add project" })).toBeVisible();
});

it("moves a populated draft to the selected project without losing its text", async () => {
  setup(); const current = project("alpha"); const other = project("beta"); state.projects = [current, other];
  const { DraftId, useComposerDraftStore } = await import("~/composerDraftStore");
  const draftId = DraftId.make("project-menu-populated-draft");
  const originalRef = { environmentId: env, projectId: current.id };
  const nextRef = { environmentId: env, projectId: other.id };
  const store = useComposerDraftStore.getState();
  store.setProjectDraftThreadId(originalRef, draftId);
  store.setPrompt(draftId, "Keep this unfinished message");
  using cleanup = { [Symbol.dispose]: () => useComposerDraftStore.getState().clearDraftThread(draftId) };
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={draftId} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByText("beta", { exact: true }).click();
  await vi.waitFor(() => expect(useComposerDraftStore.getState().getDraftSessionByProjectRef(nextRef)?.draftId).toBe(draftId));
  expect(useComposerDraftStore.getState().getComposerDraft(draftId)?.prompt).toBe("Keep this unfinished message");
  expect(state.openProject).not.toHaveBeenCalled();
});

it("opens the target project's normal draft when the current draft is empty", async () => {
  setup(); const current = project("alpha"); const other = project("beta"); state.projects = [current, other];
  const { DraftId, useComposerDraftStore } = await import("~/composerDraftStore");
  const draftId = DraftId.make("project-menu-empty-draft");
  useComposerDraftStore.getState().setProjectDraftThreadId({ environmentId: env, projectId: current.id }, draftId);
  using cleanup = { [Symbol.dispose]: () => useComposerDraftStore.getState().clearDraftThread(draftId) };
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={draftId} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByText("beta", { exact: true }).click();
  await vi.waitFor(() => expect(state.openProject).toHaveBeenCalledWith({ environmentId: env, projectId: other.id }));
});

it("reports a failed project switch to the user", async () => {
  setup(); const current = project("alpha"); state.projects = [current, project("beta")];
  state.openProject.mockRejectedValue(new Error("Environment disconnected"));
  const { toastManager } = await import("~/components/ui/toast");
  using toast = vi.spyOn(toastManager, "add");
  await using _screen = await render(<ChatProjectMenu project={current} cwd="/work/alpha" draftId={null} onNewChat={() => {}} />);
  await page.getByRole("button", { name: "Switch project: alpha" }).click();
  await page.getByText("beta", { exact: true }).click();
  await vi.waitFor(() => expect(toast).toHaveBeenCalledWith(expect.objectContaining({ type: "error", title: "Failed to open project", description: "Environment disconnected" })));
});
