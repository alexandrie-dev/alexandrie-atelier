import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import test from 'node:test';
import ts from 'typescript';

const overlay = await readFile(new URL('../src/t3-entry/vite.ts', import.meta.url), 'utf8');
const palette = await readFile(new URL('../src/t3/base/web/components/CommandPalette.tsx', import.meta.url), 'utf8');
const ast = ts.createSourceFile('vite.ts', overlay, ts.ScriptTarget.Latest, true);
const transforms = ast.statements.filter(node =>
  ts.isFunctionDeclaration(node) && ['anchorPatch', 'commandPalettePicker'].includes(node.name?.text));
assert.equal(transforms.length, 2);
const javascript = ts.transpileModule(transforms.map(node => node.getText(ast)).join('\n'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const ui = resolve(import.meta.dirname, '..');
const patch = new Function('UI', 'HOST', 'resolve', javascript + '\nreturn commandPalettePicker;')(
  ui, resolve(ui, 'src/hoh-host'), resolve,
);
const component = patch(palette);
const submit = component.match(/  const submitTypedProject = async \(\) => \{\n[\s\S]+?\n  \};/)?.[0];
assert.ok(submit, 'the active Atelier palette contains the typed path handler');
const createSubmit = new Function('query', 'loadBrowsePath', 'handleAddProject',
  [
    'const browseEnvironmentId = "hoh-local";',
    'const projectBrowseInput = query;',
    'const currentProjectCwdForBrowse = null;',
    'const browseEnvironmentPlatform = "linux";',
    'const submittingTypedProject = { current: false };',
    'const setIsAddingProject = () => {};',
    'const hasTrailingPathSeparator = path => path.endsWith("/");',
    'const getFilesystemBrowsePath = path => ({ isBrowsing: true, directoryPath: path, filterQuery: "" });',
    'const browseResult = { parentPath: "/home/test/Documents/fix" };',
    submit,
    'return submitTypedProject;',
  ].join('\n'));

test('Enter and Add use the same path lookup at the moment of submission', async () => {
  assert.equal((component.match(/void submitTypedProject\(\);/g) ?? []).length, 2);
  const added = [];
  let finishLookup;
  const submitFolder = createSubmit('~/Documents/fixture/', ({ environmentId, input }) => {
    assert.equal(environmentId, 'hoh-local');
    assert.equal(input.partialPath, '~/Documents/fixture/');
    return new Promise(resolveLookup => { finishLookup = resolveLookup; });
  }, async folder => added.push(folder));
  const pending = submitFolder();
  await submitFolder();
  assert.deepEqual(added, []);
  finishLookup({ _tag: 'Success', value: { parentPath: '/home/test/Documents/fixture', entries: [] } });
  await pending;
  assert.deepEqual(added, ['/home/test/Documents/fixture']);
});

test('a failed path lookup falls back to the submitted input', async () => {
  const submitted = '~/Documents/fixture/';
  const submitFolder = createSubmit(submitted, async () => ({ _tag: 'Failure' }),
    async folder => assert.equal(folder, submitted));
  await submitFolder();
});

test('retry opens the saved project after navigation fails without creating it again', async () => {
  const handler = component.match(/  const handleAddProjectForEnvironment = async \([\s\S]+?\n  \};/)?.[0];
  assert.ok(handler);
  const output = ts.transpileModule(handler, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
  const saved = [];
  const navigation = [];
  const notices = [];
  const dialog = [];
  const fixtures = {
    environments: [{ environmentId: 'hoh-local', connection: { phase: 'connected' } }],
    canCreateProjectInEnvironment: phase => phase === 'connected',
    isUnsupportedWindowsProjectPath: () => false,
    isExplicitRelativeProjectPath: () => false,
    resolveProjectPathForDispatch: path => path,
    projects: [],
    findProjectByPath: () => undefined,
    readEnvironmentScope: () => true,
    AuthOrchestrationOperateScope: 'operate',
    newProjectId: () => 'saved-project',
    inferProjectTitleFromPath: path => path.split('/').at(-1),
    createProject: async ({ input }) => { saved.push(input); return { _tag: 'Success' }; },
    scopeProjectRef: (environmentId, projectId) => ({ environmentId, projectId }),
    handleNewThread: async target => {
      navigation.push(target);
      if (navigation.length === 1) throw new Error('Temporary navigation failure');
    },
    settlePromise: async run => {
      try { await run(); return { _tag: 'Success' }; }
      catch { return { _tag: 'Failure' }; }
    },
    toastManager: { add: payload => notices.push(payload) },
    stackedThreadToast: payload => payload,
    gt: message => message,
    setOpen: value => dialog.push(value),
  };
  const add = new Function(...Object.keys(fixtures), `${output}\nreturn handleAddProjectForEnvironment;`)(...Object.values(fixtures));
  await add({ environmentId: 'hoh-local', rawCwd: '/work/repository', platform: 'linux', currentProjectCwd: null });
  assert.equal(saved[0]?.workspaceRoot, '/work/repository');
  assert.deepEqual(dialog, [false]);
  assert.equal(notices[0]?.title, 'Project added');
  assert.equal(notices[0]?.actionProps.children, 'Open project');
  notices[0].actionProps.onClick();
  await Promise.resolve();
  assert.equal(saved.length, 1);
  assert.deepEqual(navigation, [
    { environmentId: 'hoh-local', projectId: 'saved-project' },
    { environmentId: 'hoh-local', projectId: 'saved-project' },
  ]);
});
