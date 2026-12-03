import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { componentHarness, deferred } from './screens-a/component-harness.mjs';

const file = fileURLToPath(new URL('../src/t3-entry/hoh-screens/workspace-secretary-chat.ts', import.meta.url));
const input = { revision: 'r1', instructions: 'Cabinet', context: {} };

function setup(openScratchProject) {
  const calls = [];
  let exists = false;
  const store = {
    setLogicalProjectDraftThreadId: () => calls.push('draft'),
    applyStickyState: () => {},
    getDraftSession: () => undefined,
  };
  const harness = componentHarness(file, 'useWorkspaceSecretaryChat', {
    '@tanstack/react-router': { useNavigate: () => async target => { calls.push(target.to); } },
    '@t3tools/client-runtime/environment': { scopeProjectRef: (environmentId, id) => ({ environmentId, id }) },
    '@t3tools/contracts': { EnvironmentId: { make: id => id }, ThreadId: { make: id => id } },
    '~/composerDraftStore': { useComposerDraftStore: { getState: () => store } },
    '~/hooks/useScratchProject': { useScratchProject: () => ({ openScratchProject }) },
    '~/lib/utils': { newDraftId: () => 'draft-1', newThreadId: () => 'thread-1' },
    '../../hoh-host/config': { HOH_ENVIRONMENT_ID: 'local' },
    '../../hoh-host/secretary-chat': {
      SECRETARY_THREAD_PREFIX: 'hoh-secretary-', isSecretaryThreadId: () => true, secretaryPromptPrefix: () => '',
    },
    './pages': { pages: { close: () => calls.push('close') } },
  }, {}, { __HOH_SECRETARY_CHAT__: {
    bind() { calls.push('bind'); },
    async hasThread() { return exists; },
  } });
  return { chat: harness.exports.useWorkspaceSecretaryChat(), calls, promote: () => { exists = true; } };
}

test('expired Cabinet opens leave the chat and draft alone, and retry opens the bound conversation', async () => {
  const project = deferred();
  const { chat, calls, promote } = setup(() => project.promise);
  const pending = chat.open('cabinet', input, () => true, async () => false);
  project.resolve({ environmentId: 'local', id: 'scratch' });
  await pending;
  assert.deepEqual(calls, []);

  await chat.open('cabinet', input, () => true, async () => true);
  assert.deepEqual(calls.splice(0), ['bind', 'draft', '/draft/$draftId', 'close']);
  promote();
  await chat.open('cabinet', input, () => true, async () => false);
  assert.deepEqual(calls, []);
  await chat.open('cabinet', input, () => true, async () => true);
  assert.deepEqual(calls, ['bind', '/$environmentId/$threadId', 'close']);
});

test('a replaced Cabinet page cannot navigate while an accepted reply returns', async () => {
  const { chat, calls } = setup(async () => ({ environmentId: 'local', id: 'scratch' }));
  const posted = deferred();
  const accepted = deferred();
  let active = true;
  const pending = chat.open('cabinet', input, () => active, () => {
    posted.resolve();
    return accepted.promise;
  });
  await posted.promise;
  active = false;
  accepted.resolve(true);
  await pending;
  assert.deepEqual(calls, []);
});
