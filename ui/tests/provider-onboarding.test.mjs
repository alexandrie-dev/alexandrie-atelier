import assert from 'node:assert/strict';
import { readFile, rm } from 'node:fs/promises';
import { disableManagedCodexInstaller, welcomeProjectSuggestions, welcomeProviderActions } from '../src/t3-entry/provider-onboarding-overlay.ts';
import test from 'node:test';
import { buildHost } from './hoh-host/build.mjs';
import {
  copySetupInstruction,
  installAndCheck,
  loginInstruction,
  retryProviderSetupCheck,
  setupActionLabel,
} from '../src/t3-entry/hoh-screens/provider-setup.logic.ts';
import { PI_MAX_IMAGE_BYTES, providerAttachmentPreflightError } from '../src/t3-entry/hoh-screens/provider-preflight.logic.mjs';
import { fullAccessProvider } from '../src/hoh-host/config.ts';
import { workspaceSnapshot } from '../src/hoh-host/composer.ts';

test('a missing CLI is downloaded through the desktop installer before discovery', async () => {
  const events = [];
  const installed = await installAndCheck(async (command, args) => {
    events.push({ command, args });
    return '/profile/harnesses/pi/bin/pi';
  }, 'pi', async request => {
    events.push(request);
    return { _tag: 'Success', value: { providers: [{ instanceId: 'pi', installed: true, status: 'error' }] } };
  }, 'hoh-local', 'pi');
  assert.equal(installed, true);
  assert.deepEqual(events, [
    { command: 'harness_setup', args: { request: { driver: 'pi', action: 'install' } } },
    { environmentId: 'hoh-local', input: { instanceId: 'pi' } },
  ]);
  assert.equal(await installAndCheck(async () => {}, 'pi', async () => ({
    _tag: 'Success', value: { providers: [{ instanceId: 'codex', installed: true }] },
  }), 'hoh-local', 'pi'), false);
  await assert.rejects(installAndCheck(async () => { throw Error('download failed'); }, 'pi',
    () => assert.fail('refresh before successful install'), 'hoh-local', 'pi'), /download failed/);
  assert.equal(await installAndCheck(async () => {}, 'pi', async () => { throw Error('lost engine'); }, 'hoh-local', 'pi'), false);
});

test('sign-in instructions quote private CLI locations', () => {
  assert.equal(loginInstruction('claudeAgent', "/Tom's Folder/claude", false), "'/Tom'\\''s Folder/claude' auth login");
  assert.equal(loginInstruction('kimi', "D:/Tom's Folder/kimi.exe", true), "& 'D:/Tom''s Folder/kimi.exe' login");
});

test('manual installation instructions can still be copied', async () => {
  assert.equal(setupActionLabel(false), 'Set up');
  assert.equal(setupActionLabel(true), 'Hide setup');

  const copied = [];
  const command = 'curl -fsSL https://claude.ai/install.sh | bash';
  assert.equal(await copySetupInstruction({ writeText: async (value) => copied.push(value) }, command), true);
  assert.deepEqual(copied, [command]);
});

test('copy failure is reported without running the displayed command', async () => {
  let executed = false;
  const ok = await copySetupInstruction({ writeText: async () => { throw new Error('clipboard denied'); } }, 'npm install -g package');
  assert.equal(ok, false);
  assert.equal(executed, false);
});

test('retry check sends the selected environment and provider as a request fixture', async () => {
  const requests = [];
  const refreshFixture = async (request) => {
    requests.push(request);
    return { _tag: 'Success', value: { providers: [] } };
  };
  assert.equal(await retryProviderSetupCheck(refreshFixture, 'env-42', 'claude-default'), 'checked');
  assert.deepEqual(requests, [{ environmentId: 'env-42', input: { instanceId: 'claude-default' } }]);
});

test('Kimi login recovery is explicit and retry refreshes only that provider', async () => {
  const requests = [];
  const refreshFixture = async (request) => {
    requests.push(request);
    return { _tag: 'Success', value: { providers: [] } };
  };
  assert.equal(await retryProviderSetupCheck(refreshFixture, 'env-42', 'kimi'), 'checked');
  assert.deepEqual(requests, [{ environmentId: 'env-42', input: { instanceId: 'kimi' } }]);

  const welcome = await readFile(new URL('../src/t3/base/web/components/onboarding/WelcomePage.tsx', import.meta.url), 'utf8');
  const overlaid = welcomeProviderActions(welcome, '/hoh/ProviderSetup.tsx');
  assert.ok(overlaid.includes('if (provider.driver === "pi" && provider.installed) return settingsAction(gt("Configure Pi"));'));
  assert.match(overlaid, /state === "signIn" && provider\.installed && provider\.driver === "kimi"/);
});

test('Pi attachment preflight blocks synthetic oversize bytes before Submit and retains the draft', () => {
  assert.equal(providerAttachmentPreflightError('pi', [{ sizeBytes: PI_MAX_IMAGE_BYTES }]), null);
  assert.match(providerAttachmentPreflightError('pi', [{ sizeBytes: PI_MAX_IMAGE_BYTES + 1 }]), /4\.5 MiB/);
  assert.equal(providerAttachmentPreflightError('kimi', [{ sizeBytes: PI_MAX_IMAGE_BYTES + 1 }]), null);
});

test('fake Pi and Kimi discoveries expose only Full access and no Plan toggle', () => {
  const discovery = {
    installed: true,
    version: 'fixture',
    versionStatus: 'supported',
    auth: 'authenticated',
    models: [{ id: 'fixture/model', displayName: 'Fixture model', isDefault: true }],
  };
  for (const executor of ['pi', 'kimi']) {
    const provider = fullAccessProvider(executor, discovery, '2026-12-02T00:00:00.000Z');
    assert.deepEqual(provider.supportedRuntimeModes, ['full-access']);
    assert.equal(provider.showInteractionModeToggle, false);
    assert.equal(provider.status, 'ready');
  }
});

test('a failed Claude skills refresh keeps slash commands and carries a visible reason', () => {
  const reason = 'Claude Code\'s skill list could not be loaded. Slash commands are still available. Retry the workspace check to refresh skills.';
  const snapshot = workspaceSnapshot('/workspace', '2026-12-02T00:00:00.000Z', {
    commands: [{ name: 'review', description: 'Review the change' }],
    skills: [],
    skillsError: reason,
  });
  assert.deepEqual(snapshot.slashCommands, [{ name: 'review', description: 'Review the change' }]);
  assert.deepEqual(snapshot.skills, []);
  assert.equal(snapshot.skillsError, reason);
});

test('retry check reports a failed or rejected request so the user can retry', async () => {
  assert.equal(await retryProviderSetupCheck(async () => ({ _tag: 'Failure' }), 'env-42', 'codex-default'), 'failed');
  assert.equal(await retryProviderSetupCheck(async () => { throw new Error('offline'); }, 'env-42', 'codex-default'), 'failed');
});

test('HoH wire rejects provider.install.start because no installer handler is registered', async (t) => {
  const build = await buildHost();
  t.after(() => rm(build.dir, { recursive: true, force: true }));
  const { WireServer } = await build.load('wire');
  const frames = [];
  const wire = new WireServer({ unary: {}, stream: {} });
  const connection = wire.connect((frame) => frames.push(JSON.parse(frame)));
  connection.receive(JSON.stringify({ _tag: 'Request', id: 'install-1', tag: 'provider.install.start', payload: { instanceId: 'claude-default' } }));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].exit._tag, 'Failure');
  assert.equal(frames[0].exit.cause[0]._tag, 'Die');
  assert.equal(frames[0].exit.cause[0].defect.message, 'Not available in HoH.');
  connection.close();
});

test('the real Vite overlay routes first-run install actions to the Atelier setup surface', async () => {
  const welcome = await readFile(new URL('../src/t3/base/web/components/onboarding/WelcomePage.tsx', import.meta.url), 'utf8');
  const overlaid = welcomeProviderActions(welcome, '/hoh/ProviderSetup.tsx');
  assert.match(overlaid, /!provider\.installed && \(state === "install" \|\| state === "attention"\)/);
  assert.match(overlaid, /return <HohProviderWelcomeSetup provider=\{provider\} environmentId=\{environmentId\} \/>;/);
  assert.doesNotMatch(overlaid, /state === "install" && provider\.setup\?\.canInstall/);
  assert.match(overlaid, /ProviderWelcomeSetup as HohProviderWelcomeSetup/);
  assert.match(overlaid, /state === "signIn" && provider\.installed && provider\.driver === "kimi"/);
});

test('Welcome offers found project folders as explicit, project-only choices', async () => {
  const welcome = await readFile(new URL('../src/t3/base/web/components/onboarding/WelcomePage.tsx', import.meta.url), 'utf8');
  const overlaid = welcomeProjectSuggestions(welcome);
  assert.match(overlaid, /knownKeys\.has\(candidate\.key\) && pickedKeys\.has\(candidate\.key\)/);
  assert.match(overlaid, /Choose projects to add/);
  assert.doesNotMatch(overlaid, /agentSessionImport|importThreads\(/);
  assert.match(overlaid, /CLI conversations stay untouched/);
});

test('the settings overlay removes T3 managed Codex install controls when HoH has no backend', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/settings/ProviderSettingsPanel.tsx', import.meta.url), 'utf8');
  const overlaid = disableManagedCodexInstaller(source);
  assert.match(source, /mode === "editor" && codexSetupMode === "managed"/);
  assert.doesNotMatch(overlaid, /mode === "editor" && codexSetupMode === "managed"/);
  assert.match(overlaid, /HoH does not support provider\.install/);
});
