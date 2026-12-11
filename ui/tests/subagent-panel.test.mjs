import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import * as DateTime from 'effect/DateTime';

const source = await readFile(new URL('../src/t3-entry/hoh-screens/subagent-panel.ts', import.meta.url), 'utf8');
const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
const panel = {};
Function('exports', 'require', compiled)(panel, name => {
  assert.equal(name, 'effect/DateTime');
  return DateTime;
});
const row = (id, status) => ({ id, status });

test('large completed histories collapse; current work and failures stay ahead of history with a four-row budget', () => {
  const history = Array.from({ length: 100 }, (_, index) => row(`done-${index}`, 'completed'));
  assert.deepEqual(panel.subagentPanelWindow(history, false).visible, []);
  const active = ['running', 'waiting', 'pending', 'running', 'waiting'].map((status, index) => row(`active-${index}`, status));
  const failed = row('failed', 'failed');
  const rows = [...history, failed, ...active, row('stopped', 'interrupted'), row('idle', 'idle')];
  const compact = panel.subagentPanelWindow(rows, false);
  assert.deepEqual(compact.visible, active.slice(0, 4));
  assert.deepEqual([compact.active, compact.failed, compact.done, compact.stopped, compact.idle], [5, 1, 100, 1, 1]);
  assert.deepEqual(panel.subagentPanelWindow(rows, true).visible, [...active, failed, ...history, rows.at(-2), rows.at(-1)]);
  assert.deepEqual(rows.slice(0, 100), history, 'selection must not reorder the host projection');
  assert.deepEqual(panel.subagentPanelWindow([failed, ...history], false).visible, [failed]);
  assert.deepEqual(panel.subagentPanelWindow([], false).visible, []);
});

test('panel reads real Agent/Task items and excludes nested calls and unrelated tools', () => {
  const at = DateTime.makeUnsafe('2026-12-11T12:00:00Z');
  const base = { type: 'dynamic_tool', parentItemId: null, status: 'running', startedAt: at, completedAt: null };
  const rows = panel.subagentPanelRows([
    { ...base, id: 'a', toolName: 'Agent', title: 'Review storage' },
    { ...base, id: 'b', toolName: 'Task', title: 'Subagent: Review UI', status: 'completed', completedAt: at },
    { ...base, id: 'nested', toolName: 'Agent', parentItemId: 'a' },
    { ...base, id: 'bash', toolName: 'Bash' },
    { ...base, id: 'null', toolName: null },
  ]);
  assert.deepEqual(rows.map(({ id, title, status }) => ({ id, title, status })), [
    { id: 'a', title: 'Review storage', status: 'running' },
    { id: 'b', title: 'Review UI', status: 'completed' },
  ]);
  assert.equal(rows[0].startedAt, '2026-12-11T12:00:00.000Z');
  assert.equal(rows[0].completedAt, null);
  assert.equal(rows[1].completedAt, '2026-12-11T12:00:00.000Z');
  assert.deepEqual(panel.subagentPanelWindow(rows.map(row => ({ ...row, status: 'completed' })), false).visible, [], 'settled agents leave the compact preview after a live update');
});
