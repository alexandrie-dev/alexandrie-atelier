import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import { createStore } from 'zustand/vanilla';

const source = await readFile(new URL('../src/t3-entry/desktop-update.ts', import.meta.url), 'utf8');
const compiled = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText;

test('desktop checks automatically and installs the requested Preview revision in-app', async () => {
  const commands = [];
  const timers = [];
  let tauri = false;
  let answerCheck;
  let reportProgress;
  const available = { kind: 'available', version: '0.1.2-macos-preview.2' };
  const modules = {
    '@tauri-apps/api/core': {
      isTauri: () => tauri,
      Channel: class Channel {
        constructor(onmessage) { this.onmessage = onmessage; }
      },
      invoke(command, args) {
        commands.push(command);
        if (command === 'check_for_update') return new Promise(resolve => { answerCheck = resolve; });
        assert.equal(command, 'auto_update');
        assert.equal(args.expectedVersion, available.version);
        reportProgress = args.onProgress.onmessage;
        args.onProgress.onmessage({
          kind: 'downloading', version: available.version, receivedBytes: 512, totalBytes: 4096,
        });
        return Promise.resolve({ kind: 'restarting', version: available.version });
      },
    },
    'zustand/vanilla': { createStore },
  };
  const controls = {};
  Function('exports', 'require', 'window', 'navigator', compiled)(controls, id => modules[id], {
    setInterval: (callback, delay) => timers.push({ callback, delay }),
    addEventListener() {},
    setTimeout() {},
  }, { onLine: true });

  controls.startUpdateChecks();
  assert.deepEqual(commands, []);
  assert.deepEqual(timers, []);

  tauri = true;
  controls.startUpdateChecks();
  assert.deepEqual(commands, ['check_for_update']);
  assert.deepEqual(controls.desktopUpdate.getState(), { kind: 'checking' });
  await controls.installUpdate();
  assert.deepEqual(commands, ['check_for_update']);

  answerCheck(available);
  await Promise.resolve();
  assert.deepEqual(controls.desktopUpdate.getState(), available);
  assert.equal(timers.length, 1);
  assert.equal(timers[0].delay, 6 * 60 * 60 * 1000);
  timers[0].callback();
  answerCheck(available);
  await Promise.resolve();
  assert.deepEqual(commands, ['check_for_update', 'check_for_update']);

  await controls.installUpdate();
  assert.deepEqual(commands, ['check_for_update', 'check_for_update', 'auto_update']);
  reportProgress({ kind: 'installing', version: available.version });
  assert.deepEqual(controls.desktopUpdate.getState(), { kind: 'restarting', version: available.version });
});

test('switching a non-Preview Mac installation to Preview opens its release', async () => {
  const commands = [];
  const preview = { kind: 'macosPreviewAvailable', version: '0.1.1-macos-preview.2' };
  const modules = {
    '@tauri-apps/api/core': {
      invoke(command, args) {
        commands.push({ command, args });
        return Promise.resolve(command === 'check_for_update' ? preview : undefined);
      },
    },
    'zustand/vanilla': { createStore },
  };
  const controls = {};
  Function('exports', 'require', 'window', compiled)(controls, id => modules[id], {});

  assert.deepEqual(await controls.checkForUpdate(), preview);
  await controls.installUpdate();
  await controls.openUpdateReleases();
  assert.deepEqual(commands, [
    { command: 'check_for_update', args: undefined },
    { command: 'open_update_releases', args: { macosPreview: preview.version } },
  ]);
  assert.deepEqual(controls.desktopUpdate.getState(), preview);
});

test('a manual update opens the release for the selected version', async () => {
  const commands = [];
  const available = { kind: 'manualUpdateAvailable', version: '0.1.9' };
  const modules = {
    '@tauri-apps/api/core': {
      invoke(command, args) {
        commands.push({ command, args });
        return Promise.resolve(command === 'check_for_update' ? available : undefined);
      },
    },
    'zustand/vanilla': { createStore },
  };
  const controls = {};
  Function('exports', 'require', 'window', compiled)(controls, id => modules[id], {});

  await controls.checkForUpdate();
  await controls.openUpdateReleases();
  assert.deepEqual(commands, [
    { command: 'check_for_update', args: undefined },
    { command: 'open_update_releases', args: { version: available.version } },
  ]);
});

test('retry resumes the selected update version without checking for a release again', async () => {
  const commands = [];
  let installCount = 0;
  const available = { kind: 'available', version: '0.1.8' };
  const modules = {
    '@tauri-apps/api/core': {
      isTauri: () => true,
      Channel: class {},
      invoke(command, args) {
        commands.push({ command, args });
        if (command === 'check_for_update') return Promise.resolve(available);
        installCount += 1;
        assert.equal(args.expectedVersion, available.version);
        return installCount === 1
          ? Promise.reject('HoH update transfer interrupted')
          : Promise.resolve({ kind: 'restarting', version: available.version });
      },
    },
    'zustand/vanilla': { createStore },
  };
  const controls = {};
  Function('exports', 'require', 'window', compiled)(controls, id => modules[id], {});

  await controls.checkForUpdate();
  await controls.installUpdate();
  assert.deepEqual(controls.desktopUpdate.getState(), {
    kind: 'error',
    version: available.version,
    message: `Atelier could not install version ${available.version}. Retry the update.`,
    details: 'Atelier update transfer interrupted',
  });
  await controls.retryUpdate();
  assert.deepEqual(controls.desktopUpdate.getState(), { kind: 'restarting', version: available.version });
  assert.deepEqual(commands.map(({ command }) => command), [
    'check_for_update', 'auto_update', 'auto_update',
  ]);
});

test('background checks preserve a failed install or rollback, and a manual check can replace it', async () => {
  const available = { kind: 'available', version: '0.1.9' };
  const states = [
    { kind: 'rolledBack', version: '0.1.7' },
    { kind: 'error', version: '0.1.8', message: 'Install failed', details: 'Package unavailable' },
  ];
  const commands = [];
  let periodicCheck;
  const controls = {};
  const modules = {
    '@tauri-apps/api/core': {
      isTauri: () => true,
      invoke(command) {
        commands.push(command);
        return Promise.resolve(available);
      },
    },
    'zustand/vanilla': { createStore },
  };
  Function('exports', 'require', 'window', compiled)(controls, id => modules[id], {
    addEventListener() {},
    setInterval(callback) { periodicCheck = callback; },
  });

  controls.desktopUpdate.setState(states[0], true);
  controls.startUpdateChecks();
  for (const state of states) {
    controls.desktopUpdate.setState(state, true);
    periodicCheck();
    assert.deepEqual(controls.desktopUpdate.getState(), state);
  }
  assert.deepEqual(commands, []);
  assert.deepEqual(await controls.checkForUpdate(), available);
  assert.deepEqual(commands, ['check_for_update']);
});
