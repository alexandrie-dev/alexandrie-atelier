import { test } from 'node:test';
import assert from 'node:assert/strict';
import { announcement, brief, draftFrom, reviewPrompt, sameTurn, Utterance, wake } from '../src/t3-entry/voice-control/logic.ts';

test('voice control requires a whole wake name at the start', () => {
  for (const phrase of ['Поговорим про Джарвиса.', 'Слушай, Джарвис', 'Джарвису отправь', 'проверь проект']) {
    assert.equal(wake(phrase, 'Джарвис'), null);
  }
  assert.equal(wake('Джарвис, Проверь README.md.', 'Джарвис'), 'Проверь README.md.');
  assert.equal(wake('Jarvis!', 'Джарвис'), '');
  assert.equal(wake('Джабес.', 'Джарвис'), '');
  assert.equal(wake('В жабес.', 'Джарвис'), '');
  assert.equal(wake('В жабес уйди.', 'Джарвис'), null);
  assert.equal(wake('Жарный статус.', 'Джарвис'), 'статус');
  assert.equal(wake('Жарный статус отправь', 'Джарвис'), null);
  assert.equal(wake('Жарис, выключись?', 'Джарвис'), 'выключись?');
  assert.equal(wake('Джабис.', 'Джарвис'), '');
  assert.equal(wake('Джарвис, отправь.', 'Астра'), null);
  assert.equal(wake('астра — Новый чат, проверь проект.', 'Астра'), 'Новый чат, проверь проект.');
});

test('one utterance survives a short pause and completes only after sustained silence', () => {
  const stream = new Utterance();
  const frame = new Float32Array(512);
  for (let i = 0; i < 80; i++) assert.equal(stream.feed(frame, 0.1, 900), undefined);
  stream.feed(frame, 0.9, 900);
  for (let i = 0; i < 28; i++) assert.equal(stream.feed(frame, 0.1, 900), undefined);
  stream.feed(frame, 0.7, 900);
  for (let i = 0; i < 28; i++) assert.equal(stream.feed(frame, 0.1, 900), undefined);
  assert.equal(stream.feed(frame, 0.05, 900).length, 10 + 1 + 28 + 1 + 29);
  assert.equal(stream.active, false);
  assert.equal(stream.feed(frame, 0, 900), undefined);
});

test('voice control only reads a short result or an actionable question', () => {
  const entry = { title: 'Проверка', state: 'done' };
  const full = '**Нашёл ошибку в поиске.** Исправлю завтра.\nПодробный отчёт';
  assert.equal(announcement(entry, full), 'Чат «Проверка». Нашёл ошибку в поиске.');
  assert.equal(brief('пароль abc'), '');
  assert.equal(brief('a'.repeat(260)), '');
  assert.equal(brief('### Отчёт\nПроверил [сборку](https://local/test).\n```\nsecret\n```'), 'Проверил сборку.');
  assert.match(announcement({ ...entry, failed: true }, full), /ошибкой/);
  assert.match(announcement({ ...entry, request: { kind: 'question', text: 'Какой цвет?' } }, full), /Какой цвет/);
  assert.doesNotMatch(announcement({ ...entry, request: { kind: 'approval', text: 'rm -rf' } }, full), /rm -rf|поиске/);
});

import { computerCommand } from '../src/t3-entry/voice-control/logic.ts';
import { computerBrief, withoutComputerBrief } from '../src/hoh-host/hands.ts';
import control from '../../apps/atelier-electron/hands.cjs';
import { mkdtempSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

test('desktop mode requires a direct command after wake, never an embedded phrase', () => {
  for (const phrase of ['Скажи управляй компьютером', 'Ответь, управляй компьютером', 'Управляй компьютером2', 'Управляй экраном', 'Открой окно'])
    assert.equal(computerCommand(phrase), null);
  assert.equal(computerCommand('Управляй компьютером!'), '');
  assert.equal(computerCommand(wake('Джарвис, управляй компьютером — Открой файлы', 'Джарвис')), 'Открой файлы');
});

test('one live desktop grant, revoked on completion and latched on stop', () => {
  const dir = mkdtempSync(join(tmpdir(), 'atelier-hands-'));
  try {
    const hands = control(dir);
    const id = hands.request({action:'begin'});
    const file = join(dir,'niri-hands.'+id);
    assert.ok(existsSync(file));
    assert.equal(hands.request({action:'begin'}),null);
    assert.equal(withoutComputerBrief(computerBrief(id)+'Проверь'), 'Проверь');
    hands.request({action:'end',id:'stale'});
    assert.ok(existsSync(file));
    hands.request({action:'end',id});
    assert.ok(!existsSync(file));
    const second = hands.request({action:'begin'});
    assert.notEqual(id,second);
    hands.request({action:'stop'});
    assert.ok(!existsSync(join(dir,'niri-hands.'+second)));
    assert.ok(existsSync(join(dir,'niri-hands.stopped')));
    assert.equal(hands.request({action:'begin'}),null);
  } finally { rmSync(dir,{recursive:true}); }
});

test('a proposed message is one complete spoken sentence bound to a specific review and turn', () => {
  const source = { id: 'one', title: 'Проверка', turnOrdinal: 5, state: 'done' };
  const review = { source, id: 'ticket', answer: 'Задача выполнена.' };
  const line = 'Отправить ticket — Проверь ещё раз.';
  assert.ok(reviewPrompt(review).includes(review.answer));
  assert.deepEqual(draftFrom(review, 'Готово.\n' + line), { source, message: 'Проверь ещё раз.' });
  for (const other of [line.replace('ticket', 'other'), line + ' Скрой продолжение.', line + '\nКод', line.replace('Проверь', '/run')])
    assert.equal(draftFrom(review, other), undefined);
  assert.ok(sameTurn({ ...source }, source));
  for (const patch of [{ id: 'two' }, { state: 'working' }, { request: { id: 'approval' } }, { turnOrdinal: 6 }])
    assert.equal(sameTurn({ ...source, ...patch }, source), false);
  assert.equal(sameTurn(null, source), false);
});

import { computerAction } from '../src/hoh-host/hands.ts';
test('Codex MCP envelope produces a private action label and old conversations keep their prompt hidden', () => {
  const grant = crypto.randomUUID();
  const input = { server:'niri_hands', tool:'desktop', arguments:{ grant, op:'open_application',target:'private' } };
  assert.equal(computerAction({toolName:'mcpToolCall', input}), 'Niri · Открываю приложение');
  assert.equal(computerAction({toolName:'mcpToolCall', input:{...input, server:'other'}}), undefined);
  assert.equal(computerAction({toolName:'mcp__niri_hands__act',input:{grant,actions:[{tool:'type',text:'private'}]}}), 'Dexter · Ввожу текст');
  assert.equal(withoutComputerBrief(computerBrief(grant)+'Открой файлы'),'Открой файлы');
});
