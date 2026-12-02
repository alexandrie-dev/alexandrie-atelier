import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness, deferred } from './component-harness.mjs';

test('rebind confirmation preserves the exact signed folder text', async () => {
  const text = 'The folder for this chat has changed: «/work/исполнитель«»‹›». Rebind this chat to this folder?';
  const h = componentHarness(resolve(ui, 'src/screens/approval/ApprovalWindow.tsx'), 'ApprovalWindow', {
    '../../lib/hostError.mjs': { errorText: (_error, fallback) => fallback },
    '../../lib/humanText': { tidyHuman: value => value.replace(/\s*«»/g, '') },
    '../shared/icons': { Icon: () => null },
    './bridge': { approvalHost: () => ({ current: async () => ({ approvalId: 'native-preflight-a', risk: 'high', humanText: text, expiresAt: 105000 }) }) },
  });
  await h.settle();
  assert(h.text().includes(text));
  h.unmount();
});

const ui = resolve(import.meta.dirname, '../..');
for (const [description, humanText, label] of [
  ['grant', 'Trust project settings in /work/project (Claude and Codex)?', 'Trust folder'],
  ['revoke', 'Revoke trust for project settings in /work/project (Claude and Codex)?', 'Revoke trust'],
]) {
  test(`folder trust ${description} has an accurate label and submits the existing decision`, async () => {
    const calls = [];
    const h = componentHarness(resolve(ui, 'src/screens/approval/ApprovalWindow.tsx'), 'ApprovalWindow', {
      '../../lib/hostError.mjs': { errorText: (_error, fallback) => fallback },
      '../../lib/humanText': { tidyHuman: text => text },
      '../shared/icons': { Icon: () => null },
      './bridge': { approvalHost: () => ({
        current: async () => ({ approvalId: 'a', risk: 'high', humanText, expiresAt: 105000, folderTrust: true }),
        decide: async (id, outcome) => { calls.push({ id, outcome }); },
      }) },
    });
    await h.settle();
    assert(h.button(label));
    assert.equal(h.button('Allow once'), undefined);
    await h.advance(1000);
    await h.click(label);
    assert.deepEqual(calls, [{ id: 'a', outcome: 'allowed-once' }]);
    assert(h.text().includes('Confirmed'));
    h.unmount();
  });
}

test('ordinary approval renders English and records a decision', async () => {
  const calls = [];
  const h = componentHarness(resolve(ui, 'src/screens/approval/ApprovalWindow.tsx'), 'ApprovalWindow', {
    '../../lib/humanText': { tidyHuman: text => text },
    '../shared/icons': { Icon: () => null },
    './bridge': { approvalHost: () => ({
      current: async () => ({ approvalId: 'ordinary', risk: 'high', humanText: 'Run a command in /work?', reason: 'This checks the project.', details: 'npm test', expiresAt: 105000 }),
      decide: async (id, outcome) => { calls.push({ id, outcome }); },
    }) },
  });
  await h.settle();
  assert(h.button('Decline'));
  assert(h.button('Allow once'));
  assert.doesNotMatch(h.text(), /[А-Яа-яЁё]/u);
  assert.match(h.text(), /This checks the project/);
  await h.advance(1000);
  await h.click('Allow once');
  assert.deepEqual(calls, [{ id: 'ordinary', outcome: 'allowed-once' }]);
  assert.doesNotMatch(h.text(), /[А-Яа-яЁё]/u);
  h.unmount();
});

test('ordinary approval translates a known host error without losing its meaning', async () => {
  const h = componentHarness(resolve(ui, 'src/screens/approval/ApprovalWindow.tsx'), 'ApprovalWindow', {
    '../../lib/humanText': { tidyHuman: text => text },
    '../shared/icons': { Icon: () => null },
    './bridge': { approvalHost: () => ({ current: async () => { throw 'Подтверждение уже сменилось'; } }) },
  });
  await h.settle();
  assert.match(h.text(), /The confirmation request has changed/);
  assert.doesNotMatch(h.text(), /[А-Яа-яЁё]/u);
  h.unmount();
});


test('FolderTrust does not send a tilde fallback after cwd lookup fails and retries later', async () => {
  const calls = []; let available = false;
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '~/Documents/HoH', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    calls.push({ method, params });
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') { if (!available) throw Error('unavailable'); return { cwd: '/work/project' }; }
    if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor: 'claude', trusted: false, changed: false };
    throw Error(method);
  } };
  await h.event('focus');
  assert.equal(calls.some(call => call.method === 'hoh/executor/trust/get'), false);
  assert.match(h.text(), /unknown/i);
  available = true; await h.event('focus');
  assert.deepEqual(calls.filter(call => call.method === 'hoh/executor/trust/get').map(call => call.params.cwd), ['/work/project']);
  h.unmount();
});

test('FolderTrust reports a failed status read and retries from the visible action', async () => {
  let fail = true;
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    if (method === 'session/working-directory/status') return { changed: false };
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') return { cwd: '/work/project' };
    if (method === 'hoh/executor/trust/get') { if (fail) throw Error('synthetic status failure'); return { cwd: params.cwd, executor: 'claude', trusted: false, changed: false }; }
    throw Error(method);
  } };
  await h.event('focus');
  assert.match(h.text(), /Folder trust status is unknown/);
  assert(h.button('Retry'));
  fail = false;
  await h.click('Retry');
  assert.match(h.text(), /inactive/);
  h.unmount();
});

test('FolderTrust shows a checking status while the initial trust response is pending', async () => {
  const pending = deferred();
  const engine = { request: async (method) => {
    if (method === 'session/working-directory/status') return { changed: false };
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') return { cwd: '/work/project' };
    if (method === 'hoh/executor/trust/get') return pending.promise;
    throw Error(method);
  } };
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {},
    { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true }, { __HOH_TRUST_ENGINE__: engine });
  await h.settle();
  assert.match(h.text(), /Checking folder trust/);
  pending.resolve({ cwd: '/work/project', executor: 'claude', trusted: false, changed: false });
  await h.settle();
  assert.match(h.text(), /inactive/);
  h.unmount();
});

test('FolderTrust follows the selected Russian locale without translating the filesystem path', async () => {
  const calls = [];
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {
    'gt-react': { useLocale: () => 'ru' },
  }, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    calls.push({ method, params });
    if (method === 'session/working-directory/status') return { cwd: '/work/project', rootIdentity: { device: '1', inode: '2' }, changed: false };
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor: 'claude', trusted: false, changed: false };
    throw Error(method);
  } };
  await h.event('focus');
  await h.settle();
  assert.match(h.text(), /Настройки проекта в этой папке/);
  assert.deepEqual(calls.find(call => call.method === 'hoh/executor/trust/get')?.params.cwd, '/work/project');
  h.unmount();
});

const grantTrustLabel = 'Trust project settings in this folder (Claude and Codex)';
const revokeTrustLabel = 'Revoke trust for project settings in this folder';
const trustAction = (h, label) => h.nodes().find(node => node.type === 'button' && node.props['aria-label'] === label);

async function clickTrustAction(h, label) {
  const action = trustAction(h, label);
  assert(action && !action.disabled);
  await action.props.onClick();
  await h.settle();
}

test('FolderTrust shows a generic trust change rejection and leaves the action available', async () => {
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    if (method === 'session/working-directory/status') return { changed: false };
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') return { cwd: '/work/project' };
    if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor: 'claude', trusted: false, changed: false };
    if (method === 'hoh/executor/trust/set') throw Error('synthetic refusal');
    throw Error(method);
  } };
  await h.event('focus');
  await clickTrustAction(h, grantTrustLabel);
  assert.match(h.text(), /Could not update folder trust/);
  assert(trustAction(h, grantTrustLabel));
  h.unmount();
});

for (const executor of ['claude', 'codex']) {
  test(`FolderTrust asks the host to revoke ${executor} project trust`, async () => {
    const calls = [];
    const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
    h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
      calls.push({ method, params });
      if (method === 'session/working-directory/status') return { changed: false };
      if (method === 'hoh/executor/access/get') return { session: { executor }, effective: { flags: [] } };
      if (method === 'session/working-directory/get') return { cwd: '/work/project' };
      if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor, trusted: true, changed: false };
      if (method === 'hoh/executor/trust/set') return {};
      throw Error(method);
    } };
    await h.event('focus');
    await h.settle();
    await clickTrustAction(h, revokeTrustLabel);
    assert.deepEqual({ ...calls.find(call => call.method === 'hoh/executor/trust/set')?.params }, { executor, cwd: '/work/project', trust: false });
    h.unmount();
  });
}

test('a busy conversation explains why trust cannot yet be revoked', async () => {
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    if (method === 'session/working-directory/status') return { changed: false };
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude', running: true }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') return { cwd: '/work/project' };
    if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor: 'claude', trusted: true, changed: false };
    throw Error(method);
  } };
  await h.event('focus'); await h.settle();
  assert.match(h.text(), /revoke after this conversation finishes/i);
  assert.equal(trustAction(h, revokeTrustLabel)?.props.disabled, true);
  h.unmount();
});

test('changed chat folder requires an explicit rebind of the inspected identity', async () => {
  const calls = []; let changed = true; let reject = true;
  const identity = { device: '123', inode: '456' };
  const h = componentHarness(resolve(ui, 'src/t3-entry/hoh-screens/FolderTrust.tsx'), 'FolderTrust', {}, { threadId: 'saved', fallbackCwd: '/work/project', isServerThread: true });
  h.window.__HOH_TRUST_ENGINE__ = { request: async (method, params) => {
    calls.push({ method, params });
    if (method === 'session/working-directory/status') return { cwd: '/work/project', rootIdentity: identity, changed };
    if (method === 'session/working-directory/rebind') { if (reject) throw { code: 'rejected' }; changed = false; return {}; }
    if (method === 'hoh/executor/access/get') return { session: { executor: 'claude' }, effective: { flags: [] } };
    if (method === 'session/working-directory/get') return { cwd: '/work/project' };
    if (method === 'hoh/executor/trust/get') return { cwd: params.cwd, executor: 'claude', trusted: false, changed: false };
    throw Error(method);
  } };
  await h.event('focus');
  assert.match(h.text(), /folder for this chat has changed/i);
  assert.equal(calls.some(call => call.method === 'session/working-directory/rebind'), false);
  assert.match(h.text(), /separate confirmation will open before rebinding/i);
  await h.click('Request rebind…');
  assert.match(h.text(), /You declined the folder change. Retry to open a new confirmation./i);
  assert.match(h.text(), /folder for this chat has changed/i);
  reject = false;
  await h.click('Retry rebind…');
  const request = calls.filter(call => call.method === 'session/working-directory/rebind').at(-1).params;
  assert.equal(request.sessionId, 'saved');
  assert.equal(request.path, '/work/project');
  assert.equal(request.rootIdentity.device, '123');
  assert.equal(request.rootIdentity.inode, '456');
  assert.doesNotMatch(h.text(), /folder for this chat has changed/i);
  h.unmount();
});
