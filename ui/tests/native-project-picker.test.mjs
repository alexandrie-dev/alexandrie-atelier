import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';

const pickerUrl = new URL('../src/t3-entry/native-project-picker.ts', import.meta.url);
const pickerSource = await readFile(pickerUrl, 'utf8');
const pickerModule = ts.transpileModule(pickerSource, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText;

test('the project palette picker only uses native IPC for local macOS and Windows environments', async () => {
  const calls = [];
  let tauri = false;
  let selection = '/Users/test/My Project';
  const modules = {
    '@tauri-apps/api/core': {
      isTauri: () => tauri,
      invoke: async (command) => {
        calls.push(command);
        return selection;
      },
    },
    '../hoh-host/config.ts': { HOH_ENVIRONMENT_ID: 'hoh-local' },
  };
  const picker = {};
  Function('exports', 'require', pickerModule)(picker, (id) => modules[id]);

  picker.configureNativeProjectPicker({ os: 'darwin', arch: 'arm64' });
  assert.equal(picker.nativeProjectPicker('hoh-local'), undefined);

  tauri = true;
  picker.configureNativeProjectPicker(undefined);
  assert.equal(picker.nativeProjectPicker('hoh-local'), undefined);
  picker.configureNativeProjectPicker({ os: 'linux', arch: 'x64' });
  assert.equal(picker.nativeProjectPicker('hoh-local'), undefined);

  picker.configureNativeProjectPicker({ os: 'darwin', arch: 'arm64' });
  assert.equal(picker.nativeProjectPicker('other-environment'), undefined);
  assert.equal(picker.nativeProjectPicker(null), undefined);
  assert.deepEqual(calls, []);

  const pickFolder = picker.nativeProjectPicker('hoh-local');
  assert.equal(await pickFolder(), '/Users/test/My Project');
  selection = null;
  assert.equal(await pickFolder(), null);
  picker.configureNativeProjectPicker({ os: 'windows', arch: 'x64' });
  selection = String.raw`C:\Users\test\My Project`;
  assert.equal(await picker.nativeProjectPicker('hoh-local')(), selection);
  assert.equal(picker.nativeProjectPicker('other-environment'), undefined);
  assert.deepEqual(calls, ['pick_folder', 'pick_folder', 'pick_folder']);
});

test('editing a project folder uses the existing desktop picker on Linux', async () => {
  const calls = [];
  const picker = {};
  const modules = {
    '@tauri-apps/api/core': {
      isTauri: () => true,
      invoke: async (command, args) => {
        calls.push({ command, args });
        return '/work/new project';
      },
    },
    '../hoh-host/config.ts': { HOH_ENVIRONMENT_ID: 'hoh-local' },
  };
  Function('exports', 'require', pickerModule)(picker, (id) => modules[id]);
  picker.configureNativeProjectPicker({ os: 'linux', arch: 'x64' });
  assert.equal(picker.nativeProjectPicker('hoh-local'), undefined);
  assert.equal(await picker.pickNativeProjectFolder('/work/current project'), '/work/new project');
  assert.deepEqual(calls, [{ command: 'pick_folder', args: { initialPath: '/work/current project' } }]);
});
