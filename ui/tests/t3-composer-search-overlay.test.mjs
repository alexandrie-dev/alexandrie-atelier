import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { loadConfigFromFile } from 'vite';

const ui = resolve(import.meta.dirname, '..');

test('T3 Vite overlay carries search errors and retry from the path query into the existing menu', async () => {
  const { config } = await loadConfigFromFile({ command: 'build', mode: 't3' }, resolve(ui, 'vite.config.ts'), ui, 'silent', undefined, 'runner');
  const plugin = config.plugins.find(entry => entry.name === 'hoh-t3-entry');
  assert.ok(plugin, 'HoH T3 overlay plugin is loaded');

  const transform = async (relative) => {
    const id = resolve(ui, relative);
    const source = await readFile(id, 'utf8');
    return (await plugin.transform.call({}, source, id)).code;
  };
  const hook = await transform('src/t3/base/web/components/chat/useComposerMenuItems.ts');
  const menu = await transform('src/t3/base/web/components/chat/ComposerCommandMenu.tsx');
  const composer = await transform('src/t3/base/web/components/chat/ChatComposer.tsx');

  assert.match(hook, /searchError: composerTriggerKind === "path" && !workspaceEntries\.isPending/);
  assert.match(hook, /retrySearch: workspaceEntries\.refresh/);
  assert.match(menu, /<HohComposerSearchFailure error=\{props\.searchError\} onRetry=\{props\.onRetrySearch\}/);
  assert.match(composer, /onRetrySearch=\{retryComposerMenuSearch\}/);
});

test('05-02 clears stale Git data after a read failure and exposes one in-panel Retry', async () => {
  const { config } = await loadConfigFromFile({ command: 'build', mode: 't3' }, resolve(ui, 'vite.config.ts'), ui, 'silent', undefined, 'runner');
  const plugin = config.plugins.find(entry => entry.name === 'hoh-t3-entry');
  const id = resolve(ui, 'src/t3/base/web/components/DiffPanel.tsx');
  const source = await readFile(id, 'utf8');
  const transformed = (await plugin.transform.call({}, source, id)).code;
  const actionsId = resolve(ui, 'src/t3/base/web/components/GitActionsControl.tsx');
  const actions = (await plugin.transform.call({}, await readFile(actionsId, 'utf8'), actionsId)).code;

  assert.match(transformed, /const gitReadError = isGitSelection\s+\? branchDiffPreview\.error \?\? gitStatusQuery\.error/);
  assert.match(transformed, /Git data could not be refreshed: \{error\}/);
  assert.match(transformed, /<Button type="button" size="sm" variant="secondary" onClick=\{retryGitRead\}>\s*<T>Retry<\/T>/);
  assert.match(transformed, /if \(isGitSelection\) branchDiffPreview\.refresh\(\)/);
  assert.match(actions, /const gitStatus = gitStatusError \? null : lastGitStatus/);
});

test('05-04 explains preserved chat folders before the single folder-change action', async () => {
  const { config } = await loadConfigFromFile({ command: 'build', mode: 't3' }, resolve(ui, 'vite.config.ts'), ui, 'silent', undefined, 'runner');
  const plugin = config.plugins.find(entry => entry.name === 'hoh-t3-entry');
  const id = resolve(ui, 'src/t3/base/web/components/settings/ProjectSettingsPanel.tsx');
  const source = await readFile(id, 'utf8');
  const transformed = (await plugin.transform.call({}, source, id)).code;
  const action = await readFile(resolve(ui, 'src/t3-entry/hoh-screens/ChangeProjectFolder.tsx'), 'utf8');

  assert.match(transformed, /HohChangeProjectFolder/);
  assert.match(transformed, /group\.memberProjects\.length === 1 && canEditGroup/);
  assert.match(action, /Existing chats will keep their working directory/);
  assert.match(action, /dialogs\.confirm\(gt\(/);
  assert.match(action, /api\.dialogs\.pickFolder\(\{ initialPath: project\.workspaceRoot \}\)/);
  assert.match(action, /updateProjectGroup\(\[project\], \{ workspaceRoot: selected \}/);
});
