import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './component-harness.mjs';

const ui = resolve(import.meta.dirname, '../..');
const scratchFolder = '/tmp/atelier-personal-chat-fixture';

function renderProjectMenu(project) {
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/ChatProjectMenu.tsx'), 'ChatProjectMenu', {
    '@t3tools/client-runtime/environment': {
      scopeProjectRef: (environmentId, projectId) => ({ environmentId, projectId }),
      scopedProjectKey: ref => `${ref.environmentId}:${ref.projectId}`,
    },
    '@t3tools/client-runtime/state/project-grouping': {
      deriveLogicalProjectKeyFromSettings: () => 'logical-project',
      selectProjectGroupingSettings: () => ({}),
    },
    '@t3tools/client-runtime/state/projects': {
      inferProjectTitleFromPath: path => path.split('/').at(-1),
      isScratchProject: candidate => candidate.id === 'hoh-project',
    },
    'gt-react': { useGT: () => (key, values = {}) => key.replace(/\{(\w+)\}/g, (_match, name) => values[name] ?? `{${name}}`) },
    'lucide-react': { CheckIcon: 'svg', ChevronDownIcon: 'svg', FolderIcon: 'svg', FolderPlusIcon: 'svg', PlusIcon: 'svg' },
    '~/commandPaletteBus': { openCommandPalette() {} },
    '~/composerDraftStore': { composerDraftHasUserContent: () => false, useComposerDraftStore: { getState: () => ({}) } },
    '~/components/ProjectFavicon': { ProjectFavicon: 'svg' },
    '~/components/WorkspaceBreadcrumb': { WorkspaceBreadcrumbText: 'span' },
    '~/components/ui/menu': {
      Menu: 'div', MenuGroup: 'div', MenuGroupLabel: 'div', MenuItem: 'button',
      MenuPopup: 'div', MenuSeparator: 'hr', MenuTrigger: 'button',
    },
    '~/components/ui/toast': { toastManager: { add() {} } },
    '~/hooks/useHandleNewThread': { useNewThreadHandler: () => async () => {} },
    '~/hooks/useSettings': { useClientSettings: selector => selector({}) },
    '~/lib/seedDraftModelSelection': { seedDraftModelSelection() {} },
    '~/state/entities': { useProjects: () => [project] },
    './folder-trust-view.mjs': { isKnownAbsoluteFolder: path => path.startsWith('/') },
  }, { project, cwd: project.workspaceRoot, draftId: null, onNewChat() {} });
  return h;
}

test('personal chat keeps its name and exposes the configured working folder', () => {
  const h = renderProjectMenu({ id: 'hoh-project', environmentId: 'local', title: 'HoH', workspaceRoot: scratchFolder });
  const trigger = h.nodes().find(node => node.props['data-hoh-chat-project']);
  assert.equal(trigger.props['aria-label'], 'Switch project: Personal chat');
  const cwd = h.nodes().find(node => node.props['data-hoh-chat-cwd']);
  assert.match(h.text(), /Working folder for this chat/);
  assert(h.text().includes(scratchFolder));
  assert(h.nodes().some(node => node.props.dir === 'auto' && node.props.children === scratchFolder));
  h.unmount();
});

test('a chat in an explicitly chosen project retains its name and working folder', () => {
  const project = { id: 'project-fixture', environmentId: 'local', title: 'Chosen project', workspaceRoot: '/tmp/atelier-project-fixture' };
  const h = renderProjectMenu(project);
  const trigger = h.nodes().find(node => node.props['data-hoh-chat-project']);
  assert.equal(trigger.props['aria-label'], 'Switch project: Chosen project');
  assert(h.text().includes('Working directory'));
  assert(h.text().includes(project.workspaceRoot));
  assert.doesNotMatch(h.text(), /Personal chat/);
  h.unmount();
});
