import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const root = new URL('../../src/t3/base/', import.meta.url);
const [relationships, commands, workLog, tooltip, navigation] = await Promise.all([
  readFile(new URL('web/components/chat/ThreadRelationshipsControl.tsx', root), 'utf8'),
  readFile(new URL('client-runtime/operations/commands.ts', root), 'utf8'),
  readFile(new URL('web/components/chat/TimelineWorkEntryRow.tsx', root), 'utf8'),
  readFile(new URL('web/components/chat/SubagentTooltipContent.tsx', root), 'utf8'),
  readFile(new URL('../../t3-entry/subagentWorkNavigation.ts', root), 'utf8'),
]);

test('provider-native cancellation requires a strong supported child identity', () => {
  assert.match(relationships, /agent\.driver === "claudeAgent"/);
  assert.match(relationships, /agent\.nativeTaskRef\?\.strength === "strong"/);
  assert.match(relationships, /threadId: agent\.threadId,\s*subagentId: agent\.id,/);
  assert.match(relationships, /agent\.origin === "provider_native" && agent\.runId !== null\s*\? \{ nativeSubagentRunId: agent\.runId \}/);
});

test('the exact child command does not fall back to cancelling its parent run', () => {
  const start = commands.indexOf('if (input.subagentId !== undefined) {');
  const end = commands.indexOf('\n  let runId =', start);
  const subagentBranch = commands.slice(start, end);
  assert(start >= 0 && end > start, 'the exact-child cancellation branch exists');
  assert.match(subagentBranch, /type: "subagent\.stop"/);
  assert.match(subagentBranch, /subagentId: subagent\.id/);
  assert.match(subagentBranch, /if \(subagent\?\.runId == null\) return \{ sequence: 0 \}/);
  assert.doesNotMatch(subagentBranch, /type: "thread\.stop"|type: "run\.interrupt"/);
});

test('a Claude relationship row can focus and expand its exact work item', () => {
  assert.match(workLog, /data-v2-item-id=\{workEntry\.projectedItem\?\.sourceItemId/);
  assert.match(relationships, /revealSubagentWorkItem\(sourceItemId\)/);
  assert.match(navigation, /element\.dataset\.v2ItemId === sourceItemId/);
  assert.match(navigation, /target\.scrollIntoView[\s\S]{0,100}target\.focus[\s\S]{0,125}target\.click/);
  assert.match(tooltip, /onOpenWork\?: \(\(\) => void\)/);
  assert.match(tooltip, /Open work in chat/);
  assert.match(tooltip, /Report preview shortened\. Full report: \{count\} characters\./);
  assert.match(tooltip, /<summary className="cursor-pointer text-primary">[\s\S]*Read full report/);
  assert.match(tooltip, /aria-label=\{gt\("Full subagent report"\)\}/);
});

test('unsupported provider-native stops explain the limitation without offering a parent stop', () => {
  assert.match(relationships, /agent\.nativeTaskRef\?\.strength !== "strong"[\s\S]{0,100}cannot stop this provider-native agent independently/);
  assert.match(relationships, /agent\.nativeTaskRef\?\.strength === "strong"/);
  assert.doesNotMatch(relationships, /stopSubagent\([^)]*\).*thread\.stop/s);
});
