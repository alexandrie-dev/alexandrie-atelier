import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import test from 'node:test';
import { buildHost } from './build.mjs';

test('opening a Task detail reads its latest child output before any timeline snapshot', async t => {
  const built = await buildHost();
  t.after(() => rm(built.dir, { recursive: true, force: true }));
  const { ThreadModel } = await built.load('threads');
  const thread = new ThreadModel({ id: 'chat', createdAt: 1000, model: 'claude', mode: 'confirm' });
  let seq = 0;
  const event = (type, data) => thread.applyEvent({ type, data, seq: ++seq, time: 1000 + seq });
  event('tool/call', { turn: 1, callId: 'task', name: 'Task', arguments: { description: 'Inspect the checkout' } });
  event('tool/call', { turn: 1, callId: 'command', parentCallId: 'task', name: 'Bash', arguments: { command: 'pwd' } });

  const detail = () => thread.turnItemDetail('item-tool-1:task');
  assert.match(detail().output, /\[running\] Command: pwd/);
  event('tool/result', { turn: 1, message: { toolCallId: 'command', content: [{ type: 'text', text: '/workspace' }] } });
  assert.match(detail().output, /\[done\] Command: pwd\n\/workspace/);
  assert.deepEqual(thread.projection().visibleTurnItems[0].item, detail());
});
