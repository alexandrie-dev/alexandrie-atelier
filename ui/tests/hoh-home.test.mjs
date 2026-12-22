import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import * as grouping from '../src/t3-entry/hoh-screens/grouping.ts';
import { homeReviewEntries, reviewSelection } from '../src/t3-entry/hoh-screens/home-review-queue.ts';

const homeUrl = new URL('../src/t3-entry/hoh-screens/HomeBody.tsx', import.meta.url);
const homeSource = await readFile(homeUrl, 'utf8');

function loadFunctions(source, names) {
  const tree = ts.createSourceFile('HomeBody.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const declarations = tree.statements.filter(
    (node) => ts.isFunctionDeclaration(node) && node.name && names.includes(node.name.text),
  );
  assert.deepEqual(declarations.map((node) => node.name.text), names, 'pure home functions are exported as declarations');
  const moduleSource = declarations.map((node) => node.getText(tree)).join('\n');
  const output = ts.transpileModule(moduleSource, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports = {};
  Function('exports', output)(exports);
  return exports;
}

function loadModule(source, fileName = 'module.ts') {
  const output = ts.transpileModule(source, {
    fileName,
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports = {};
  Function('exports', output)(exports);
  return exports;
}

const { greeting, projectLabel, projectPanelInsertAfter } = loadFunctions(homeSource, ['greeting', 'projectLabel', 'projectPanelInsertAfter']);

test('the Home review queue keeps pinned chats separate and orders by the actual wait', () => {
  const pending = { state: 'waiting', startedAt: 1, canComplete: true };
  const question = { id: 'question', state: 'waiting', request: { id: 'q' }, startedAt: 0, requestStartedAt: 17 };
  assert.deepEqual(homeReviewEntries([
    { ...pending, id: 'review', doneAt: 12 }, question,
    { ...pending, id: 'pinned', pinnedAt: 4 },
    { ...pending, id: 'stopped', stopped: true },
    { ...pending, id: 'creator', pluginCreator: true, doneAt: 22 },
    { ...pending, id: 'done', state: 'done' },
  ]).map(entry => entry.id), ['review', 'question', 'creator']);
  assert.deepEqual(homeReviewEntries([{ ...pending, id: 'returned', pinnedAt: null }]).map(entry => entry.id), ['returned']);
});

test('a removed carousel selection keeps its queue slot and chooses the adjacent task', () => {
  const entries = [{ id: 'a' }, { id: 'c' }, { id: 'd' }];
  assert.deepEqual(reviewSelection(entries, 'b', 1), { index: 1, selectedId: 'c' });
  assert.deepEqual(reviewSelection(entries, 'd', 2), { index: 2, selectedId: 'd' });
  assert.deepEqual(reviewSelection(entries.slice(0, 2), 'd', 2), { index: 1, selectedId: 'c' });
  assert.deepEqual(reviewSelection([], 'd', 2), { index: 0, selectedId: undefined });
});

test('carousel pin failures retain the reason and expose an explicit retry', async () => {
  const source = await readFile(new URL('../src/t3-entry/hoh-screens/HomeReviewCarousel.tsx', import.meta.url), 'utf8');
  assert.match(source, /catch \(error\)\s*\{[\s\S]{0,180}message: actionErrorMessage\(error/);
  assert.match(source, /Retry \{pinErrors\.get\(entry\.id\)!\.pinned \? 'pin' : 'unpin'\}/);
  assert.match(source, /reviewSelection\(waiting, selected, selectedPosition\.current\)/);
  assert.match(source, /selectedPosition\.current = index/);
});

test('a named project stays a project when its folder is also the engine default', async () => {
  const source = await readFile(new URL('../src/t3/base/client-runtime/state/projects.ts', import.meta.url), 'utf8');
  const tree = ts.createSourceFile('projects.ts', source, ts.ScriptTarget.Latest, true);
  const fn = tree.statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'isScratchProject');
  const js = ts.transpileModule(fn.getText(tree), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  Function('exports', 'findProjectByPath', js)(exports, (projects, path) => projects.find(project => project.workspaceRoot === path));
  const root = '/home/person/Documents/HoH';
  assert.equal(exports.isScratchProject({ id: 'project-hoh', workspaceRoot: root }, root), false);
  assert.equal(exports.isScratchProject({ id: 'hoh-project', workspaceRoot: root }, root), true);
  assert.equal(exports.isScratchProject({ workspaceRoot: root }, root), true);
});

test('greeting uses the four requested hour ranges at every boundary', () => {
  const cases = [
    [0, 'Good night'], [4, 'Good night'],
    [5, 'Good morning'], [11, 'Good morning'],
    [12, 'Good afternoon'], [17, 'Good afternoon'],
    [18, 'Good evening'], [23, 'Good evening'],
  ];
  for (const [hour, expected] of cases) assert.equal(greeting(hour), expected, `${hour}:00`);
});

test('agent cards hide only the scratch project label', () => {
  assert.equal(projectLabel('hoh-project', 'No project'), null);
  assert.equal(projectLabel('hoh-project', 'Anything'), null);
  assert.equal(projectLabel('p-empty', ''), null);
  assert.equal(projectLabel('p-alexandrie', '  Alexandrie  '), 'Alexandrie');
  assert.equal(projectLabel('p-named-no-project', 'No project'), 'No project');
  assert.match(homeSource, /project \? <span className="hoh-card__where">\{project\}<\/span> : null/);
});

test('Home keeps all native agent states visible and offers a keyboard-readable full report', () => {
  assert.match(homeSource, /entry\.agents\.length > 0 \? \(\s*<div className="hoh-subs">/);
  assert.match(homeSource, /state === 'waiting' \|\| state === 'interrupted'/);
  assert.match(homeSource, /<details className="hoh-sub__report">[\s\S]*?<pre tabIndex=\{0\} aria-label=\{`Full report from/);
  assert.match(homeSource, /report\.length > 180 \? '…' : ''/);
  assert.match(homeSource, /Read full report from/);
});

test('project grouping derives counts, warning priority, runners and rename-stable colors from the path', () => {
  const entries = [
    { id: 'a', projectId: 'alpha', state: 'working', startedAt: 30, agents: [{ kind: 'explore' }] },
    { id: 'b', projectId: 'alpha', state: 'done', startedAt: 20, runner: 'codex', agents: [{ kind: 'codex' }] },
    { id: 'c', projectId: 'hoh-project', state: 'waiting', startedAt: 10, agents: [] },
  ];
  const paths = { alpha: '/work/alpha', 'hoh-project': '/work/no-project' };
  const first = grouping.groupEntriesByProject(entries, id => id === 'alpha' ? 'Alpha' : 'No project', id => paths[id]);
  assert.equal(first[0].title, 'Chats', 'a waiting project sorts first');
  assert.deepEqual(first[0].states, { working: 0, waiting: 1, review: 0, failed: 0, stopped: 0, interrupted: 0, done: 0, inactive: 0 });
  const alpha = first.find(group => group.id === 'alpha');
  assert.deepEqual(alpha.entries.map(entry => entry.id), ['a', 'b']);
  assert.deepEqual(alpha.states, { working: 1, waiting: 0, review: 0, failed: 0, stopped: 0, interrupted: 0, done: 1, inactive: 0 });
  assert.deepEqual(alpha.runners, ['claude', 'codex']);
  assert.deepEqual(grouping.runnerKinds([
    ...entries,
    { id: 'd', projectId: 'alpha', state: 'done', startedAt: 5, agents: [] },
  ]), ['claude', 'codex', 'claude', 'claude'], 'runner marks retain participants so the fourth becomes +N');
  const renamed = grouping.groupEntriesByProject(entries, id => id === 'alpha' ? 'Renamed' : 'No project', id => paths[id]);
  assert.equal(renamed.find(group => group.id === 'alpha').color, alpha.color, 'title changes do not alter path-derived color');
  assert.equal(grouping.groupEntriesByProject(entries.filter(entry => entry.projectId !== 'hoh-project'), id => id, id => id).some(group => group.title === 'Chats'), false);
  assert.equal(grouping.PROJECT_COLOR_COUNT, 8, 'the folder palette has eight distinct slots');
  assert.notEqual(first[0].color, first[1].color, 'neighboring projects never share a palette slot');
  const fixtureColors = ['/work/alexandrie', '/work/hoh', '/work/no-project'].map(path => grouping.projectColor(path));
  assert.equal(new Set(fixtureColors).size, fixtureColors.length, 'the screenshot projects receive visibly different stable colors');

  const pathByColor = new Map();
  let collision;
  for (let index = 0; index < 100 && !collision; index += 1) {
    const path = `/work/collision-${index}`;
    const color = grouping.projectColor(path);
    if (pathByColor.has(color)) collision = [pathByColor.get(color), path]; else pathByColor.set(color, path);
  }
  assert(collision, 'the collision fixture finds two paths in the finite palette');
  const collidingEntries = [
    { id: 'left', projectId: 'left', state: 'working', startedAt: 2, agents: [] },
    { id: 'right', projectId: 'right', state: 'working', startedAt: 1, agents: [] },
  ];
  const collisionPaths = { left: collision[0], right: collision[1] };
  const colorsBeforeRename = grouping.groupEntriesByProject(collidingEntries, id => id === 'left' ? 'A' : 'B', id => collisionPaths[id]);
  const colorsAfterRename = grouping.groupEntriesByProject(collidingEntries, id => id === 'left' ? 'Z' : 'A', id => collisionPaths[id]);
  const colorsById = groups => Object.fromEntries(groups.map(group => [group.id, group.color]));
  assert.deepEqual(colorsById(colorsAfterRename), colorsById(colorsBeforeRename), 'collision resolution is stable across presentation reordering');
  assert.notEqual(colorsBeforeRename[0].color, colorsBeforeRename[1].color, 'colliding paths still receive adjacent distinct colors');
});

test('adjacent folder hues differ by at least 40 degrees', () => {
  const hues = [240, 180, 120, 45, 315, 25, 0, 280];
  for (let count = 2; count <= 16; count += 1) {
    const entries = Array.from({ length: count }, (_, index) => ({ id: String(index), projectId: `p${index}`, state: 'working', startedAt: index, agents: [] }));
    const groups = grouping.groupEntriesByProject(entries, id => id, id => `/work/${id}`);
    for (let index = 1; index < groups.length; index += 1) {
      const difference = Math.abs(hues[groups[index].color] - hues[groups[index - 1].color]);
      assert(Math.min(difference, 360 - difference) >= 40);
    }
  }
});

test('folder status segments represent counts with proportional widths and separate colors', async () => {
  const css = await readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8');
  assert.match(homeSource, /data-state=\{state\} style=\{\{ flexGrow: group\.states\[state\] \}\}/);
  assert.match(css, /\.hoh-project__segments\s*\{[^}]*gap:\s*4px/);
  assert.match(css, /\.hoh-project__segments i\[data-state="waiting"\][^{]*\{[^}]*var\(--destructive\)/);
});

test('project disclosure supports hover, pinned click/keyboard semantics, leave and Escape/outside close', () => {
  let state = { hovered: null, pinned: null };
  state = grouping.updateProjectDisclosure(state, { type: 'hover', id: 'alpha' });
  assert.deepEqual(state, { hovered: 'alpha', pinned: null });
  state = grouping.updateProjectDisclosure(state, { type: 'toggle', id: 'alpha' });
  assert.deepEqual(state, { hovered: null, pinned: 'alpha' });
  assert.equal(grouping.updateProjectDisclosure(state, { type: 'hover', id: 'beta' }), state, 'hover cannot replace a pinned folder');
  assert.equal(grouping.updateProjectDisclosure(state, { type: 'leave' }), state, 'pointer leave keeps a pinned folder open');
  state = grouping.updateProjectDisclosure(state, { type: 'close' });
  assert.deepEqual(state, { hovered: null, pinned: null });
  assert.match(homeSource, /closeTimer\.current = setTimeout\([\s\S]{0,220}, 180\)/, 'hover close has a bridge delay');
  assert.match(homeSource, /event\.key !== 'Escape'/);
  assert.match(homeSource, /document\.addEventListener\('pointerdown', close\)/);
  assert.match(homeSource, /if \(openId && !openGroupId\) setDisclosure/, 'a removed open group cannot leave stale pinned state');
});

test('folder disclosure is inserted after its rendered grid row instead of escaping into a viewport portal', async () => {
  assert.equal(projectPanelInsertAfter(0, 3, 2), 1);
  assert.equal(projectPanelInsertAfter(1, 3, 2), 1);
  assert.equal(projectPanelInsertAfter(2, 3, 2), 2);
  assert.equal(projectPanelInsertAfter(1, 3, 1), 1);
  assert.equal(projectPanelInsertAfter(2, 3, 3), 2);
  assert.equal(projectPanelInsertAfter(-1, 3, 2), -1);
  assert.doesNotMatch(homeSource, /createPortal|folderPanelPosition/);
  const css = await readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8');
  assert.match(css, /\.hoh-project-popover\s*\{[^}]*position:\s*relative[^}]*grid-column:\s*g1\s*\/\s*g21[^}]*overflow:\s*auto/);
  assert.doesNotMatch(css, /\.hoh-project-popover\s*\{[^}]*position:\s*fixed/);
});

test('folder art keeps project hues and the dark HoH palette uses graphite, orange activity and distinct waiting indicators', async () => {
  const css = await readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8');
  assert.match(homeSource, /data-working=\{\(group\.waiting === 0 && group\.states\.working > 0\)/);
  assert.match(css, /html\.dark\[data-theme-id="hoh"\] \.hoh-project\[data-working\] \.hoh-project__chip i\s*\{[^}]*background:\s*var\(--app-theme-accent\)/);
  assert.match(css, /html\.dark\[data-theme-id="hoh"\] \.hoh-project\[data-waiting\] \.hoh-project__chip i\s*\{[^}]*background:\s*var\(--destructive\)/);
  assert.match(css, /\.hoh-project__icon\s*\{[^}]*--hoh-project-icon-color:\s*var\(--hoh-project-color\)/);
  assert.match(css, /html\.dark\[data-theme-id="hoh"\] \.hoh-project__icon\s*\{[^}]*--hoh-project-icon-color:[^;]*var\(--card\)/);
  assert.match(css, /\.hoh-project__icon i[^}]*var\(--hoh-project-icon-color\)/);
  assert.match(css, /\.hoh-project__icon b[^}]*var\(--hoh-project-icon-color\)/);
  assert.match(css, /\.hoh-project__icon i::before/);
  assert.match(css, /\.hoh-project__icon em[^}]*border-radius:\s*50%/);
});

test('grouping preference persists and notifies the home in the same window', () => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const values = new Map();
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) } });
  let changes = 0;
  const unsubscribe = grouping.subscribeGroupAgentsByProject(() => { changes += 1; });
  grouping.setGroupAgentsByProject(true);
  assert.equal(grouping.getGroupAgentsByProject(), true);
  assert.equal(values.get(grouping.GROUP_AGENTS_STORAGE_KEY), 'true');
  assert.equal(changes, 1);
  unsubscribe();
  if (descriptor) Object.defineProperty(globalThis, 'localStorage', descriptor); else delete globalThis.localStorage;
});

test('request detail is an accessible two-line disclosure', async () => {
  const css = await readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8');
  assert.match(homeSource, /aria-expanded=\{expanded\}/);
  assert.match(homeSource, /onClick=\{\(\) => setExpanded/);
  assert.match(css, /\.hoh-ask__text[^}]*-webkit-line-clamp: 2/);
  assert.match(css, /\.hoh-ask__text\[data-expanded\][^}]*-webkit-line-clamp: initial/);
});

test('Home approval actions lock fast clicks, surface a rejected answer and allow retry', async () => {
  const source = await readFile(new URL('../src/t3-entry/hoh-screens/home-action-flight.ts', import.meta.url), 'utf8');
  const { createActionFlight } = loadModule(source, 'home-action-flight.ts');
  const flight = createActionFlight();
  let release;
  let sends = 0;
  const operation = () => {
    sends += 1;
    return new Promise(resolve => { release = resolve; });
  };
  const first = flight.run(operation);
  const switchedDecision = await flight.run(operation);
  assert.equal(switchedDecision.started, false, 'a click switching from Approve to Decline while pending is dropped');
  assert.equal(sends, 1, 'two rapid clicks send one host operation');
  release();
  assert.deepEqual(await first, { started: true, value: undefined });
  assert.equal(flight.active, false);

  await assert.rejects(flight.run(async () => { throw new Error('host rejected approval'); }), /host rejected approval/);
  assert.equal(flight.active, false, 'a rejected host call releases the guard');
  const retry = await flight.run(async () => 'confirmed');
  assert.deepEqual(retry, { started: true, value: 'confirmed' }, 'the failed decision can be retried');
  assert.match(homeSource, /disabled=\{!expanded \|\| sending !== null\}/);
  assert.match(homeSource, /role="alert"/);
  assert.match(homeSource, /localized\(locale, `Retry \$\{failure\.decision/);
  assert.match(homeSource, /aria-describedby=\{`\$\{detailId\} \$\{contextId\}`\}/);
});

test('agent cards have a separate accessible open target and an explicit human completion action', async () => {
  const css = await readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8');
  assert.match(homeSource, /className="hoh-card__open" aria-label=\{`Open \$\{entry\.title\}`\}/);
  assert.match(homeSource, /className="hoh-card__complete"[^>]*onClick=\{\(event\) => complete\(entry, event\)\}/);
  assert.match(homeSource, /localized\(locale, 'Mark done', 'Завершить'\)/);
  assert.match(homeSource, /const progress = localized\(locale, `\$\{entry\.steps\.done\} of \$\{entry\.steps\.total\} steps`, `\$\{entry\.steps\.done\} из \$\{entry\.steps\.total\} шагов`\)/);
  assert.match(homeSource, /<span className="hoh-steps__label">\{progress\}<\/span>/);
  assert.match(homeSource, /<small className="hoh-sub__status" role="status">\{status\}<\/small>/);
  assert.match(css, /--hoh-card-width:\s*min\(100%, 360px, calc\(\(50vw - 14px\) \/ 2\)\)/);
  assert.match(css, /grid-template-columns:\s*repeat\(auto-fill, var\(--hoh-card-width\)\)/);
  assert.match(css, /\.hoh-home__cards\s*\{[^}]*justify-content:\s*start/);
  assert.match(css, /\.hoh-projects\s*\{[^}]*justify-content:\s*start/);
  assert.match(css, /scroll-padding-bottom:\s*var\(--hoh-home-scroll-clearance\)/);
  assert.match(css, /padding:\s*28px 0 var\(--hoh-home-scroll-clearance\)/);
  assert.match(css, /\.hoh-card__complete\s*\{[^}]*pointer-events:\s*auto/);
});

test('agent cards open the shared quick-view host while Mark done keeps its direct action', () => {
  assert.match(homeSource, /import \{ openQuickView, QuickViewDialog \} from '\.\/QuickViewDialog'/);
  assert.match(homeSource, /open: openQuickView/);
  assert.match(homeSource, /<QuickViewDialog reviewActions=\{Boolean\(carousel\)\} \/>/);
  assert.doesNotMatch(homeSource, /open:\s*\(threadId\).*navigate/);
  assert.match(homeSource, /view\.host\.complete\(entry\.id, entry\.turnOrdinal\)/);
});

test('empty Home keeps the greeting below the header and the native composer docked', async () => {
  const [css, vite] = await Promise.all([
    readFile(new URL('../src/t3-entry/hoh-screens/home.css', import.meta.url), 'utf8'),
    readFile(new URL('../src/t3-entry/vite.ts', import.meta.url), 'utf8'),
  ]);
  assert.match(vite, /hoh-draft-hero pointer-events-none absolute inset-0 z-20 flex flex-col justify-end/);
  assert.match(css, /\.hoh-home\s*\{[^}]*flex:\s*1 1 0[^}]*overflow-y:\s*auto/);
  assert.doesNotMatch(css, /\.hoh-draft-hero[^{}]*\{[^}]*block-size:\s*100dvh/);
  assert.match(homeSource, /className="hoh-home__date"[\s\S]*?<h1>[\s\S]*?className="hoh-home__intro"/);
});

test('visible T3 draft and palette copy is patched to New chat and documented', async () => {
  const root = new URL('../', import.meta.url);
  const [draftPatch, palettePatch, manifestText, map] = await Promise.all([
    readFile(new URL('src/t3/base-patches/web/components/ChatView.logic.ts.patch', root), 'utf8'),
    readFile(new URL('src/t3/base-patches/web/components/CommandPalette.tsx.patch', root), 'utf8'),
    readFile(new URL('src/t3/manifest.json', root), 'utf8'),
    readFile(new URL('T3-MAP.md', root), 'utf8'),
  ]);
  const additions = (patch) => patch.split('\n').filter((line) => line.startsWith('+') && !line.startsWith('+++')).join('\n');
  assert.match(additions(draftPatch), /New chat/);
  assert.doesNotMatch(additions(draftPatch), /New thread/);
  assert.match(additions(palettePatch), /New chat in/);
  assert.match(additions(palettePatch), /New chat without a project/);
  assert.doesNotMatch(additions(palettePatch), /New thread/);
  const manifest = JSON.parse(manifestText);
  assert(manifest.base.patched['web/components/ChatView.logic.ts']);
  assert(manifest.base.patched['web/components/CommandPalette.tsx']);
  assert.match(map, /ChatView\.logic\.ts\.patch[^\n]*New chat/);
  assert.match(map, /CommandPalette\.tsx\.patch[^\n]*New chat/);
});

test('folder status follows visible card labels and singular agent wording', () => {
  const entry = (id, extra = {}) => ({ id, projectId: 'p', state: 'waiting', startedAt: 1, agents: [], ...extra });
  const ready = [entry('a', { canComplete: true }), entry('b', { canComplete: true }), entry('c', { canComplete: true })];
  const folder = grouping.groupEntriesByProject(ready, id => id, id => id)[0];
  assert.equal(folder.waiting, 0);
  assert.equal(folder.states.review, 3);
  assert.equal(folder.states.done, 0);
  assert.equal(grouping.projectChatStatus(folder.states), 'review');
  const mixed = grouping.groupEntriesByProject([...ready, entry('d', { canComplete: true, request: { kind: 'approval' } })], id => id, id => id)[0];
  assert.equal(mixed.waiting, 1);
  assert.equal(mixed.states.review, 3);
  assert.equal(grouping.projectChatStatus(mixed.states), 'waiting');
  assert.match(homeSource, /agent\$\{count === 1 \? '' : 's'\}/);
  assert.match(homeSource, /agent\{\(openGroup\.totalChats \?\? openGroup\.entries\.length\) === 1 \? '' : 's'\}/);
});

test('folder totals and status counts come from the displayed project cards', () => {
  assert.doesNotMatch(homeSource, /projectCounts\(\)\[group\.id\]/);
  const group = grouping.groupEntriesByProject([
    { id: 'interrupted', projectId: 'p', state: 'waiting', interrupted: true, startedAt: 1, agents: [] },
    { id: 'done', projectId: 'p', state: 'done', startedAt: 2, agents: [] },
    { id: 'cold', projectId: 'p', state: 'ended', startedAt: 3, agents: [] },
    { id: 'failed', projectId: 'p', state: 'ended', failed: true, startedAt: 4, agents: [] },
  ], id => id, id => id)[0];
  assert.equal(group.entries.length, 4);
  assert.equal(group.states.failed, 1);
  assert.equal(group.states.inactive, 1);
  assert.equal(group.states.interrupted, 1);
  assert.equal(group.states.done, 1);
  assert.equal(grouping.projectChatStatus(group.states), 'failed');
});

test('sidebar New chat resolves the same context regardless of the current route', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/Sidebar.tsx', import.meta.url), 'utf8');
  const handler = source.slice(source.indexOf('  const handleNewThreadClick ='), source.indexOf('  const newThreadShortcutLabel ='));
  assert.match(handler, /startNewThreadFromContext/);
  assert.match(handler, /activeDraftThread: newThreadContext\.activeDraftThread/);
  assert.match(handler, /activeThread: newThreadContext\.activeThread/);
  assert.match(handler, /if \(!started\) openCommandPalette/);
  assert.doesNotMatch(handler, /shouldCreateNewThreadInCurrentProject/);
});

test('folder trust never sends a relative or tilde fallback as an engine cwd', async () => {
  const mod = await import('../src/t3-entry/hoh-screens/folder-trust-view.mjs');
  assert.equal(mod.isKnownAbsoluteFolder('~/Documents/HoH'), false);
  assert.equal(mod.isKnownAbsoluteFolder('relative'), false);
  assert.equal(mod.isKnownAbsoluteFolder('/home/person/project'), true);
  assert.equal(mod.isKnownAbsoluteFolder(null), false);
});

test('sidebar waits for the project snapshot before showing No projects yet', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/Sidebar.tsx', import.meta.url), 'utf8');
  const condition = source.slice(source.indexOf('{/* A scope can hide every active thread'), source.indexOf('<T>No projects yet</T>'));
  assert.match(condition, /allProjectSnapshotsReady/);
});

test('composer suppresses the Claude placeholder while its model is unknown', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/chat/ProviderModelPicker.tsx', import.meta.url), 'utf8');
  assert.match(source, /isComposerOwned.*selectedModel/s);
  assert.match(source, /hideUnknownComposerModel/);
});

test('sidebar New chat marks the opened draft as a project chat', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/Sidebar.tsx', import.meta.url), 'utf8');
  const handler = source.slice(source.indexOf('  const handleNewThreadClick ='), source.indexOf('  const newThreadShortcutLabel ='));
  assert.match(handler, /hoh-project-new-chat/);
});

test('collapsed sidebar project count includes the currently open chat', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/sidebar/SidebarProjectFolderHeader.tsx', import.meta.url), 'utf8');
  assert.match(source, /totalThreads/);
  assert.doesNotMatch(source, /\{hiddenThreads\.length\}/);
});

test('all counted working cards remain visible, including the seventh', () => {
  assert.doesNotMatch(homeSource, /working\.slice\(0,\s*6\)/);
});

test('clicking another project folder is not handled as an outside click', () => {
  assert.match(homeSource, /buttons\.current\.values\(\)/);
});

test('composer retains a known label through a temporary model catalog placeholder', async () => {
  const source=await readFile(new URL('../src/t3/base/web/components/chat/ProviderModelPicker.tsx',import.meta.url),'utf8');
  assert.match(source,/lastKnownComposerModel/);
});

test('transient composer startup does not label a run Thinking before it starts', async () => {
  const source=await readFile(new URL('../src/t3/base/web/components/ChatView.tsx',import.meta.url),'utf8');
  assert.match(source,/hohStartingLabel/);
});

test('a known composer model remains visible through an unknown catalog frame without inventing another model', async () => {
  const source = await readFile(new URL('../src/t3/base/web/components/chat/ProviderModelPicker.tsx', import.meta.url), 'utf8');
  const { retainComposerModel } = loadFunctions(source, ['retainComposerModel']);
  const known = retainComposerModel(null, { key: 'local:claude', model: 'opus', label: 'Opus 5.5', unknown: false });
  assert.equal(known.label, 'Opus 5.5');
  const pending = retainComposerModel(known.cache, { key: 'local:claude', model: 'default', label: 'Claude', unknown: true });
  assert.equal(pending.label, 'Opus 5.5');
  const other = retainComposerModel(known.cache, { key: 'local:claude', model: 'other', label: 'Claude', unknown: true });
  assert.equal(other.label, '');
  const first = retainComposerModel(null, { key: 'local:claude', model: 'default', label: 'Claude', unknown: true });
  assert.equal(first.label, '');
});

test('cold composer uses the saved provider model until discovery and never borrows another provider', async () => {
  const { coldComposerModel } = await import('../src/t3-entry/hoh-screens/cold-model.mjs');
  const value = JSON.stringify({state:{stickyModelSelectionByProvider:{claudeAgent:{instanceId:'claudeAgent',model:'opus'},codex:{instanceId:'codex',model:'gpt-6.2-sol'}}},version:9});
  const storage = {getItem: key => key === 't3code:composer-drafts:v1' ? value : null};
  assert.equal(coldComposerModel(storage,'claudeAgent','default'), 'opus');
  assert.equal(coldComposerModel(storage,'claudeAgent','sonnet'), 'sonnet');
  assert.equal(coldComposerModel(storage,'claudeAgent','unknown'), 'opus');
  assert.equal(coldComposerModel(storage,'codex','default'), 'gpt-6.2-sol');
  assert.equal(coldComposerModel(storage,'other','default'), null);
  assert.equal(coldComposerModel({getItem(){throw new Error('unavailable')}},'claudeAgent','default'), null);
});

test('photo glass separates the dominant hue from its reflection and ignores transparent pixels', async () => {
  const source = await readFile(new URL('../src/t3-entry/hoh-screens/wallpaper.ts', import.meta.url), 'utf8');
  const { glassPalette } = loadModule(source, 'wallpaper.ts');
  const red = [255, 0, 0, 255];
  const blue = [0, 0, 255, 255];
  const clear = [0, 255, 0, 0];
  const sample = (...pixels) => glassPalette(Uint8ClampedArray.from(pixels.flat()));
  const twoTone = sample(red, blue, red);
  assert.equal(twoTone.base, sample(red).base);
  assert.equal(twoTone.glow, sample(blue).glow);
  assert.notEqual(twoTone.base, sample(blue, red, blue).base);
  assert.deepEqual(twoTone, sample(clear, red, red, clear, blue, clear));
  assert.equal(sample(clear), undefined);
  const grey = sample([120, 120, 120, 255]);
  assert.match(grey.base, / 0% /);
  assert.match(grey.glow, / 0% /);
});
