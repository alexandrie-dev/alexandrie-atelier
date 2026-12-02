import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { test } from 'node:test';
import { resolve } from 'node:path';
import ts from 'typescript';

const source = resolve(import.meta.dirname, '../src/t3/base/client-runtime/voice-input/controller.ts');

function loadController() {
  class VoiceTranscriptionError extends Error {
    constructor({ code, message }) { super(message); this.code = code; }
  }
  const mocks = {
    '../errors/translatable.ts': { errorDisplayMessage: () => null },
    'effect/Schema': { is: Type => value => value instanceof Type },
    '@t3tools/shared/composerTrigger': {
      replaceTextRange(text, start, end, insertion) {
        const value = text.slice(0, start) + insertion + text.slice(end);
        const cursor = start + insertion.length;
        return { text: value, cursor };
      },
    },
    './transcription.ts': { VoiceTranscriptionError },
    'gt-i18n': { mFallback: value => value, msg: value => value },
  };
  const js = ts.transpileModule(readFileSync(source, 'utf8'), {
    fileName: source,
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const module = { exports: {} };
  runInNewContext(js, {
    exports: module.exports,
    module,
    require: id => {
      if (!(id in mocks)) throw new Error(`Unexpected dependency ${id}`);
      return mocks[id];
    },
    AbortController,
    setTimeout,
    clearTimeout,
  }, { filename: source });
  return { ...module.exports, VoiceTranscriptionError };
}

test('Retry transcription reuses the captured PCM and does not request another recording', async () => {
  const { VoiceInputController, VoiceTranscriptionError, resetVoiceInputGlobalsForTests } = loadController();
  resetVoiceInputGlobalsForTests();
  const audio = new Float32Array([0.25, -0.5, 0.75]);
  const observed = [];
  let attempts = 0;
  let records = 0;
  let preparations = 0;
  let draft = { ownerKey: 'chat:1', text: '', selection: { start: 0, end: 0 } };
  const prepared = {
    locale: 'en',
    transcribe: async () => assert.fail('streaming transcription should be used'),
    streaming: {
      feed(chunk) { assert.equal(chunk, audio); },
      async finish() {
        observed.push(audio);
        attempts += 1;
        if (attempts === 1) throw new VoiceTranscriptionError({ code: 'transcription-failed', message: 'temporary failure' });
        return 'synthetic transcript';
      },
    },
  };
  const controller = new VoiceInputController({
    recorder: {
      uri: null,
      async prepareToRecordAsync() { preparations += 1; },
      record() { records += 1; },
      async stop() {},
    },
    getTranscriber: () => ({ prepare: async () => prepared }),
    requestPermission: async () => ({ granted: true, canAskAgain: true }),
    configureRecording: async () => {},
    releaseRecording: async () => {},
    deleteRecording: () => {},
    retryFailedRecording: true,
    readDraft: () => draft,
    commitDraft: (text, selection) => { draft = { ...draft, text, selection }; },
    onStateChange: () => {},
  });

  await controller.start();
  prepared.streaming.feed(audio);
  await controller.stop();
  assert.equal(controller.currentState.errorCode, 'transcription-failed', JSON.stringify(controller.currentState));
  assert.equal(attempts, 1);

  await controller.start();
  assert.equal(attempts, 2);
  assert.equal(records, 1);
  assert.equal(preparations, 1);
  assert.deepEqual(observed, [audio, audio]);
  assert.equal(draft.text, 'synthetic transcript');
  assert.equal(controller.currentState.phase, 'idle');
});
