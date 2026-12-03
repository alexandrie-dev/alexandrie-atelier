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

test('nested Task transcripts settle inside out regardless of when a snapshot was read', async t => {
  const built = await buildHost();
  t.after(() => rm(built.dir, { recursive: true, force: true }));
  const { ThreadModel } = await built.load('threads');
  for (const ending of ['completed', 'aborted', 'unfinished']) {
    await t.test(ending, () => {
      const make = () => new ThreadModel({ id: 'nested', createdAt: 1000, model: 'claude', mode: 'confirm' });
      const live = make();
      const replay = make();
      let seq = 0;
      const emit = (type, data) => {
        const event = { seq: ++seq, time: 1000 + seq, type, data };
        live.applyEvent(event);
        replay.applyEvent(event);
      };
      emit('turn/start', { turn: 1 });
      emit('user/message', { id: 'u', source: { kind: 'user' }, content: [{ type: 'text', text: 'Inspect the checkout' }] });
      const call = (callId, name, parentCallId) => emit('tool/call', { turn: 1, callId, name, parentCallId, arguments: { command: 'pwd' } });
      call('outer', 'Task');
      call('middle', 'Agent', 'outer');
      call('inner', 'Task', 'middle');
      call('command', 'Bash', 'inner');
      call('middle-read', 'Read', 'middle');
      call('outer-read', 'Read', 'outer');
      const outer = 'item-tool-1:outer';
      assert.match(live.projection().turnItems.find(item => item.id === outer).output, /\[running\] Command: pwd/);

      if (ending === 'unfinished') {
        live.settleUnfinished(1100);
        replay.settleUnfinished(1100);
      } else {
        emit('turn/end', { turn: 1, reason: ending === 'completed' ? { kind: 'completed' } : { kind: 'aborted', reason: { kind: 'user' } } });
      }

      const status = ending === 'completed' ? 'completed' : 'interrupted';
      const label = ending === 'completed' ? 'done' : 'interrupted';
      for (const thread of [live, replay]) {
        const outerDetail = thread.turnItemDetail(outer);
        assert.equal(outerDetail.status, status);
        assert(outerDetail.output.includes('[' + label + '] Command: pwd'), outerDetail.output);
        assert.doesNotMatch(outerDetail.output, /\[running\]/);
        assert.equal(thread.turnItemDetail('item-tool-1:command').status, status);
      }
      assert.deepEqual(live.projection(), replay.projection());
    });
  }
});
