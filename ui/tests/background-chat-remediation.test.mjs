import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { loadConfigFromFile } from 'vite';

const ui = resolve(import.meta.dirname, '..');

test('ordinary T3 Vite overlay keeps side-chat drafts, adds results without sending, and exposes pending state', async () => {
  const { config } = await loadConfigFromFile({ command: 'build', mode: 't3' }, resolve(ui, 'vite.config.ts'), ui, 'silent', undefined, 'runner');
  const plugin = config.plugins.find(entry => entry.name === 'hoh-t3-entry');
  assert.ok(plugin);
  const transform = async relative => {
    const id = resolve(ui, relative);
    return (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  };

  const close = await transform('src/t3/base/web/hooks/useRightPanelSurfaceClose.ts');
  assert.match(close, /Closing a tab only hides it/);
  assert.doesNotMatch(close, /onlyIfUnused: true/);

  const sidePane = await transform('src/t3/base/web/components/chat/SideChatPane.tsx');
  assert.match(sidePane, /Bring back/);
  assert.match(sidePane, /home\?\.canMergeBack\(threadId, parentRef.threadId, mergeRun.id\)/);
  assert.match(sidePane, /await mergeBack\(/);
  assert.doesNotMatch(sidePane, /SideChatResultTransfer|startThreadTurn|sendMessage/);
  const relationships = await transform('src/t3/base/web/components/chat/ThreadRelationshipsControl.tsx');
  assert.match(relationships, /home\?\.canMergeBack\(props.threadId, mergeTargetThreadId, latestMergeBackRun.id\)/);
  assert.match(relationships, /if \(!canMerge \|\| !latestMergeBackRun/);

  const opener = await transform('src/t3/base/web/components/chat/useSideChat.ts');
  const tabs = await transform('src/t3/base/web/components/RightPanelTabs.tsx');
  assert.match(opener, /setPending\(true\)/);
  assert.match(opener, /available: input\.threadRef !== null, pending/);
  assert.match(tabs, /sideChatDisabledReason === gt\("Opening a side chat…"\) \? LoaderCircle/);
});

test('ordinary T3 Vite overlay distinguishes the saved goal from the first request', async () => {
  const { config } = await loadConfigFromFile({ command: 'build', mode: 't3' }, resolve(ui, 'vite.config.ts'), ui, 'silent', undefined, 'runner');
  const plugin = config.plugins.find(entry => entry.name === 'hoh-t3-entry');
  const id = resolve(ui, 'src/t3/base/web/components/chat/ThreadDetailsPanel.tsx');
  const transformed = (await plugin.transform.call({}, await readFile(id, 'utf8'), id)).code;
  assert.match(transformed, /projection\?\.thread\.goal \?\? null/);
  assert.match(transformed, /row\("Goal status", goal\.status\)/);
  assert.match(transformed, /row\("First request", firstRequest\.text\.trim\(\)\)/);
});
