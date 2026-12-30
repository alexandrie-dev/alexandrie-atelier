import { test } from 'node:test';
import { registerHooks } from 'node:module';
import assert from 'node:assert/strict';

// Exercise the real session loop with synthetic AudioWorklet frames, no network,
// no microphone and no access to the user's conversations.
test('voice assistant monitors both modes and only sends a spoken draft to its original unchanged chat', async t => {
  const hooks = registerHooks({ resolve(name, context, next) {
    if (name.includes('capture.ts?')) return { shortCircuit: true, url: 'data:text/javascript,export default "capture"' };
    if (name === '../whisper/client') return { shortCircuit: true, url: 'data:text/javascript,' + encodeURIComponent(
      'export const waitForWhisperSettings=async()=>{},getWhisperSettingsSnapshot=()=>({serverUrl:"http://localhost:8765"}),transcribeWhisperRecording=async()=>({kind:"transcript",text:window.input})'
    ) };
    if (['./logic', '../whisper/Wav', '../../hoh-host/voice-assistant', '../../t3/base/web/speech/requestMicrophone'].includes(name))
      return next(name + '.ts', context);
    return next(name, context);
  } });
  t.after(() => hooks.deregister());
  const runtime = await import('../src/t3-entry/voice-control/runtime.ts');
  let port, notify, progress, focus = 0;
  const spoken = [], sent = [], opened = [];
  globalThis.window = new EventTarget();
  window.atelierHost = { async request(method) { assert.equal(method, 'voice_show'); focus++; } };
  navigator.mediaDevices = { getUserMedia: async () => ({ getTracks: () => [] }) };
  globalThis.AudioWorkletNode = class {
    constructor() { this.port = port = { close() {} }; }
    disconnect() {}
  };
  globalThis.AudioContext = class {
    audioWorklet = { addModule() {} };
    async resume() {}
    async close() {}
    createMediaStreamSource() { return { connect() {} }; }
    createOscillator() { return { frequency: {}, connect: x => x, start() {}, stop() {} }; }
    createGain() { return { gain: {}, connect() {} }; }
    async decodeAudioData() { return {}; }
    createBufferSource() { return { connect() {}, start() { this.onended(); } }; }
  };
  const chat = { id: 'alpha', title: 'Проект', state: 'done', turnOrdinal: 1 };
  const other = { ...chat, id: 'beta' };
  let assistant = { ...chat, id: 'voice-assistant-' + crypto.randomUUID(), title: 'Джарвис' };
  const entries = new Map([[chat.id, chat], [other.id, other]]);
  globalThis.__HOH_HOME__ = {
    subscribe(fn) { progress = fn; return () => { progress = undefined; }; },
    listenVoice(fn) { notify = fn; return () => { notify = undefined; }; },
    entry(id) { return id === assistant.id ? assistant : entries.get(id); },
    async voiceAssistant() { return assistant; },
    async voiceMessage(target, text) { sent.push({ id: target.id, text }); return true; },
  };
  runtime.installVoiceControl({ async request(_, params) {
    if (params.action === 'start') return { kind: 'ready' };
    if (params.action === 'speak') { spoken.push(params.text); return { kind: 'audio', wav: '' }; }
    if (params.action === 'detect') {
      const scores = Array(30).fill(window.talking ? 1 : 0);
      if (window.input) scores[0] = 1;
      return { kind: 'detection', scores };
    }
  } });
  runtime.setChat(undefined, id => opened.push(id));
  await runtime.startVoice('');
  t.after(() => runtime.stopVoice());
  async function frame(input = '') {
    window.input = input;
    port.onmessage({ data: new Float32Array(512 * 30) });
    // Feeding goes through the serialized microphone queue. Let its promises
    // settle, including all playback and echo suppression before the next frame.
    await new Promise(resolve => setImmediate(resolve));
    while (runtime.snapshot().phase === 'speaking') await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(runtime.snapshot().phase, 'waiting');
  }
  const propose = text => {
    const marker = sent.at(-1).text.match(/Отправить [a-f0-9-]+ — /u)?.[0];
    assert.ok(marker);
    assistant = { ...assistant, turnOrdinal: assistant.turnOrdinal + 1 };
    notify(assistant, 'Готово.\n' + marker + text);
  };
  await frame('Джарвис, фоновый режим');
  notify(chat, 'Всё готово.');
  notify(chat, 'Всё готово.');
  await frame();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].id, assistant.id);
  propose('Проверь результат.');
  await frame();
  assert.ok(spoken.some(line => line.includes('Проверь результат.')));
  assert.equal(sent.length, 1);
  assert.deepEqual(opened, []);
  assert.equal(focus, 0);
  await frame('Джарвис, видимый режим');
  notify(other, 'Сборка готова.');
  await frame();
  assert.equal(opened.at(-1), chat.id);
  assert.ok(opened.includes(other.id));
  assert.equal(focus, opened.length);
  propose('Запусти тесты.');
  await frame();
  assert.equal(sent.length, 2);
  await frame('Джарвис, отправь');
  assert.deepEqual(sent[2], { id: chat.id, text: 'Проверь результат.' });
  assert.equal(opened.at(-1), other.id);
  entries.set(other.id, { ...other, turnOrdinal: 2 });
  await frame('Джарвис, отправь');
  assert.equal(sent.length, 3);
  assert.match(spoken.at(-1), /Чат изменился/);
  let receive, stopped, steered, speed;
  const panels = [], notices = [], actions = [];
  window.atelierHost = {
    subscribe(fn) { receive = msg => fn({ event: 'voice-panel', payload: msg }); },
    async request(method, msg) {
      if (method === 'voice_hands') {
        actions.push(msg.action);
        if (msg.speed) speed = msg.speed;
        if (msg.action === 'steer') return {value: 'corrected-permission'};
        return {value: msg.action === 'begin' ? 'test-permission' : true};
      }
      assert.equal(method, 'voice_panel');
      if (msg.action === 'update') panels.push(msg.state);
      if (msg.action === 'notify') notices.push(msg);
      return {value: true};
    },
  };
  globalThis.__HOH_HOME__.voiceMessage = async (target, text, signal, grant) => {
    sent.push({ id: target.id, text, grant });
    assistant = { ...assistant, state: 'working', turnOrdinal: assistant.turnOrdinal + 1 };
    return true;
  };
  globalThis.__HOH_HOME__.voiceSteer = async (_target, text, _signal, grant) => { steered = {text,grant}; return true; };
  globalThis.__HOH_HOME__.voiceStop = async id => { stopped = id; };
  runtime.installVoiceControl({});
  await runtime.openPilot();
  assert.equal(runtime.snapshot().pilot, true);
  await frame('Покажи кнопку запуска');
  assert.equal(speed, 'balanced');
  assert.equal(sent.at(-1).grant, 'test-permission');
  assert.ok(notices.some(m => m.title === 'Услышал' && m.text === 'Покажи кнопку запуска'));
  await frame('Уточняю, слева');
  assert.deepEqual(steered, {text:'Уточняю, слева', grant:'corrected-permission'});
  assert.deepEqual(actions.splice(1), ['steer']);
  assistant = { ...assistant, state:'done' };
  notify(assistant, 'Нашёл кнопку.\n[[point 240 380 Запуск]]\n[[box 25 37 58 110]]\n[[arrow 40 77 400 300 Сюда]]\n[[box 1 1 1001 2]]');
  assert.equal(panels.at(-1).marks[0].x, 240);
  assert.equal(panels.at(-1).marks.length, 3);
  assert.equal(panels.at(-1).marks[2].x2, 400);
  await frame();
  assert.equal(spoken.at(-1), 'Нашёл кнопку.');
  await frame('Открой пожалуйста файловый менеджер');
  assert.equal(sent.at(-1).text, 'Открой пожалуйста файловый менеджер');
  assert.equal(sent.at(-1).id, assistant.id);
  assistant = { ...assistant, computerAction: 'Niri · Открываю приложение' };
  progress();
  assert.equal(panels.at(-1).status, assistant.computerAction);
  assistant = { ...assistant, state:'done', computerAction: undefined };
  notify(assistant, 'Готово.');
  await frame();
  assert.deepEqual(actions.splice(2), ['begin','end']);
  assert.deepEqual(panels.at(-1).marks, []);
  assert.deepEqual(actions, ['begin','end']);
  const now = Date.now;
  let time = now();
  Date.now = () => time;
  t.after(() => { Date.now = now; });
  const talking = async text => {
    time += 1100;
    window.talking = true;
    window.input = text;
    port.onmessage({ data: new Float32Array(512 * 30) });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(runtime.snapshot().phase, 'listening');
  };
  await talking('открой');
  await talking('открой калькулятор и посчитай');
  assert.equal(actions.length, 2);
  await talking('открой калькулятор, и посчитай сто');
  assert.equal(actions.length, 2);
  await talking('открой калькулятор и посчитай сто плюс пять');
  window.talking = false;
  await frame('Открой калькулятор и посчитай сто плюс пять.');
  assert.equal(sent.at(-1).text, 'Открой калькулятор и посчитай сто плюс пять.');
  assert.deepEqual(actions.splice(2), ['begin']);
  assistant = { ...assistant, state:'done' };
  notify(assistant, 'Получилось сто пять.');
  await frame();
  assert.deepEqual(actions.splice(2), ['end']);
  await talking('открой');
  await talking('открой браузер и найди');
  receive({action:'stop'});
  await talking('открой браузер и найди документацию');
  assert.equal(actions.length, 2);
  window.talking = false;
  receive({action:'stop'});
  Date.now = now;
  receive({action:'microphone'});
  assert.equal(panels.at(-1).mic, false);
  receive({action:'send', text:'Открой файлы'});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(sent.at(-1).text, 'Открой файлы');
  receive({action:'preferences', speed:'deliberate'});
  assert.equal(speed, 'deliberate');
  assert.equal(panels.at(-1).speed, 'deliberate');
  receive({action:'stop'});
  assert.equal(stopped, assistant.id);
  assert.equal(runtime.snapshot().pilot, true);
  assert.deepEqual(actions, ['begin','end','begin','speed','end']);
  const settle = () => new Promise(resolve => setImmediate(resolve));
  assistant = { ...assistant, state:'done' };
  stopped = undefined;
  receive({action:'send', text:'Посмотри вверху'});
  await settle();
  globalThis.__HOH_HOME__.voiceSteer = async () => false;
  receive({action:'send', text:'Лучше внизу'});
  await settle();
  assert.equal(stopped, assistant.id);
  assert.deepEqual(actions.slice(-3), ['begin','steer','end']);
  assert.match(panels.at(-1).status, /Управление остановлено/);
  assistant = { ...assistant, state:'done' };
  receive({action:'send', text:'Найди папку с проектом'});
  await settle();
  let resolveCorrection;
  globalThis.__HOH_HOME__.voiceSteer = () => new Promise(resolve => { resolveCorrection = resolve; });
  receive({action:'send', text:'Другую папку'});
  await settle();
  receive({action:'stop'});
  resolveCorrection(true);
  await settle();
  assert.equal(panels.at(-1).status, 'Остановлено');
  assert.deepEqual(actions.slice(-3), ['begin','steer','end']);
  receive({action:'exit'});
  assert.equal(runtime.snapshot().pilot, false);
  runtime.stopVoice();
  assert.equal(notify, undefined);
});
