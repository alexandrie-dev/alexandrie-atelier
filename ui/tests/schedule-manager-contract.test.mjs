import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const root = new URL('../', import.meta.url);
const read = path => readFile(new URL(path, root), 'utf8');

test('schedule settings route consumes the native SDK surface and uses one manage entry point', async () => {
  const [features, vite, screen, fixtureText, scheduleRpc] = await Promise.all([
    read('src/t3-entry/features.ts'), read('src/t3-entry/vite.ts'),
    read('src/t3-entry/ScheduleManager.tsx'),
    read('../protocol/fixtures/hoh-schedule-list.response.json'),
    read('../apps/hoh/src/schedule_rpc.rs'),
  ]);
  const fixture = JSON.parse(fixtureText).result;
  assert.equal(fixture.total, 1);
  assert.equal(fixture.items[0].id, 'schedule-fixture-local-only');
  assert.match(features, /'\/settings\/scheduled-tasks'/);
  assert.match(vite, /SCHEDULE_ROUTE/);
  assert.match(screen, /hoh\/schedule\/list/);
  assert.match(screen, /hoh\/schedule\/update/);
  assert.match(screen, /hoh\/schedule\/run-now/);
  assert.match(screen, /hoh\/schedule\/history/);
  assert.match(screen, /busyRef\.current/);
  assert.match(screen, /run\.targetSessionId/);
  assert.match(screen, /to: '\/\$environmentId\/\$threadId'/);
  assert.match(screen, /schedule_execution_pending/);
  assert.equal((screen.match(/>Manage schedule<\/Button>/g) ?? []).length, 1);
  assert.doesNotMatch(screen, /hoh\/schedule\/create/);
  assert.match(scheduleRpc, /Schedule::NAME|Service<Schedule>/);
  assert.match(scheduleRpc, /register\(&ctx, "hoh\/schedule\/list"/);
  assert.match(scheduleRpc, /register\(&ctx, "hoh\/schedule\/history"/);
  assert.match(scheduleRpc, /service\.list\(Default::default\(\)\)/);
  assert.match(scheduleRpc, /service\.remote_history\(/);
});

test('schedule history fixture is service shaped and remains synthetic', async () => {
  const fixture = JSON.parse(await read('../protocol/fixtures/hoh-schedule-history.response.json')).result;
  assert.equal(fixture.id, 'schedule-fixture-local-only');
  assert.equal(fixture.records[0].targetSessionId, 'fixture-session-only');
  assert.match(fixture.records[0].prompt, /never execute/);
});

test('background jobs expose output and owner-scoped stop controls in their own timeline rows', async () => {
  const [threads, vite, jobsRpc, protocol] = await Promise.all([
    read('src/hoh-host/threads.ts'), read('src/t3-entry/vite.ts'),
    read('../apps/hoh/src/jobs_rpc.rs'), read('../crates/hoh-protocol/src/registry.rs'),
  ]);
  assert.match(threads, /case 'job\/registered'/);
  assert.match(threads, /case 'job\/settled'/);
  assert.match(threads, /`background-job:\$\{encodeURIComponent\(jobId\)\}`/);
  assert.match(vite, /Load job output/);
  assert.match(vite, /Stop job/);
  assert.match(vite, /decodeURIComponent\(item\.id\.slice\("background-job:"\.length\)\)/);
  assert.match(vite, /sessionId=\{props\.projectedItem\.sourceThreadId\}/);
  assert.match(vite, /"hoh\/jobs\/kill", \{ id: jobId, sessionId \}/);
  assert.match(jobsRpc, /read_at\(&JobId::from\(request.id\), request.from, Some\(&caller\)\)/);
  assert.match(jobsRpc, /jobs\.kill\([\s\S]*Some\(&caller\)/);
  assert.match(protocol, /"hoh\/jobs\/output"/);
  assert.match(protocol, /"hoh\/jobs\/kill"/);
});
