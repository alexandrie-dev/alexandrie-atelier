import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness, deferred } from './screens-a/component-harness.mjs';

const harnessFile = resolve(import.meta.dirname, './whisper-hook-harness.tsx');

function makeHarness({ transcribe, send = () => {}, prepareGate = null, sessionStorage = {}, draft: initialDraft = { text: '' }, serverUrl: configuredServerUrl, settingsStatus = 'ready', ownerKey = 'chat:fake', offerSetup }) {
  const serverUrl = configuredServerUrl === undefined && settingsStatus === 'ready' ? 'http://fake.invalid' : configuredServerUrl;
  let blocker;
  let controller;
  const routes = [];
  class VoiceTranscriptionError extends Error {
    constructor({ code, message }) { super(message); this.code = code; }
  }
  const mocks = {
    'gt-react': { useLocale: () => 'en' },
    '@t3tools/client-runtime/voice-input': {
      VoiceTranscriptionError,
      voiceInputBlocksSubmission: state => ['preparing', 'recording', 'transcribing', 'post-processing'].includes(state.phase),
      VoiceInputController: class {
        constructor(dependencies) { this.dependencies = dependencies; this.phase = 'idle'; controller = this; }
        set(phase, error = null, errorCode = undefined) {
          this.phase = phase;
          this.dependencies.onStateChange({ phase, error, errorAction: error ? 'retry' : null, ...(errorCode ? { errorCode } : {}) });
        }
        async start() {
          this.draftSnapshot = this.dependencies.readDraft();
          this.set('preparing');
          this.abort = new AbortController();
          this.prepared = await this.dependencies.getTranscriber().prepare({ signal: this.abort.signal });
          this.set('recording');
        }
        stop() {
          if (this.phase !== 'recording') return this.stopping;
          this.set('transcribing');
          this.stopping = (async () => {
            try {
              this.prepared.streaming.feed(new Float32Array([0.125, -0.25]));
              const text = await this.prepared.streaming.finish({ signal: this.abort.signal });
              this.abort.signal.throwIfAborted();
              this.dependencies.commitDraft(text, { start: text.length, end: text.length });
              this.set('idle');
            } catch (error) {
              if (!this.abort.signal.aborted) this.set('error', error.message, 'transcription-failed');
            }
          })();
          return this.stopping;
        }
        cancel() { this.abort?.abort(); this.set('idle'); }
        dispose() { this.cancel(); }
        skipPostProcessing() {}
      },
    },
    '@tanstack/react-router': {
      useNavigate: () => async route => { routes.push(route); },
      useRouterState: () => '/hoh/thread-7',
      useBlocker: options => { blocker = options; },
    },
    '~/hooks/useSettings': { getClientSettings: () => ({}) },
    '~/hooks/useStableCallback': { useStableCallback: fn => fn },
    '~/i18n/messages': { m: text => text },
    '~/speech/browserPcmCapture': {
      createBrowserPcmCapture: (_callbacks, prepare) => ({
        recorder: {
          uri: null,
          async prepareToRecordAsync() {},
          record() {},
          async stop() {},
        },
        transcriber: { prepare: async () => { if (prepareGate) await prepareGate.promise; return prepare(); } },
        cancelRecording: async () => {},
        deleteRecording: () => {},
      }),
    },
    '~/speech/browserMicrophones': { listAudioInputs: async () => [] },
    '~/speech/microphoneOrder': { microphoneOrder: value => value, preferredMicrophoneId: () => null },
    '~/speech/useEnvironmentSpeechInput': { useEnvironmentSpeechInput: () => ({ available: false }) },
    '../../whisper/Wav': { encodeWhisperWav: () => 'synthetic-wav' },
    '../../whisper/client': {
      useWhisperServer: () => serverUrl,
      useWhisperSettings: () => ({ serverUrl, status: settingsStatus }),
      transcribeWhisperRecording: transcribe,
      whisperFailureMessage: () => 'fake transcription failure',
    },
  };
  const draft = { ...initialDraft };
  const h = componentHarness(harnessFile, 'WhisperHookHarness', mocks, {
    draft,
    onSend: send,
    ownerKey,
    offerSetup,
    __sessionStorage: sessionStorage,
    __globals: {
      navigator: { mediaDevices: { getUserMedia: async () => { throw new Error('microphone must not be used'); } } },
      AudioWorkletNode: class {},
    },
  });
  return { h, draft, controller: () => controller, blocker: () => blocker, routes };
}

test('one continuation returns to the originating hook and starts the saved draft', async () => {
  const { h } = makeHarness({
    transcribe: async () => ({ kind: 'transcript', text: 'unused' }),
    sessionStorage: { 'hoh.whisper.resume': JSON.stringify({owner:'chat:fake',href:'/hoh/thread-7',phase:'start'}) },
  });
  await h.settle();
  assert.equal(h.sessionStorage.getItem('hoh.whisper.resume'), null);
  assert.match(h.text(), /recording/);
  h.unmount();
});


test('dictation captures the current caret or selected range instead of moving to the draft end', async () => {
  const { h, controller } = makeHarness({
    transcribe: async () => ({ kind: 'transcript', text: 'unused' }),
    draft: { text: 'keep this draft', selection: { start: 5, end: 9 } },
  });
  await h.click('Start');
  assert.deepEqual(JSON.parse(JSON.stringify(controller().draftSnapshot)), {
    ownerKey: 'chat:fake',
    text: 'keep this draft',
    selection: { start: 5, end: 9 },
  });
  h.unmount();
});

test('a different draft does not start recording or consume the setup return', async () => {
  const resume = JSON.stringify({owner:'chat:other',href:'/hoh/thread-8',phase:'start'});
  const { h } = makeHarness({
    transcribe: async () => assert.fail('an unrelated draft cannot transcribe'),
    sessionStorage: { 'hoh.whisper.resume': resume },
  });
  await h.settle();
  assert.match(h.text(), /idle/);
  assert.equal(h.sessionStorage.getItem('hoh.whisper.resume'), resume);
  h.unmount();
});

test('ordinary chat and Plugin Creator return to voice setup when no server is configured', async () => {
  for (const ownerKey of ['chat:fake', 'plugin-creator-brief']) {
    const resume = JSON.stringify({ owner: ownerKey, href: '/hoh/thread-7', phase: 'pending' });
    const { h, routes } = makeHarness({
      transcribe: async () => assert.fail('missing server must not record or transcribe'),
      serverUrl: null,
      draft: { text: 'Keep this draft' },
      ownerKey,
    });
    await h.click('Start');
    assert.deepEqual(JSON.parse(JSON.stringify(routes)), [{ to: '/settings/voice', hash: 'hoh-whisper-settings' }]);
    assert.equal(h.sessionStorage.getItem('hoh.whisper.resume'), resume);
    h.unmount();
  }
});

test('a comment draft keeps its typed text and submits locally when Whisper needs setup', async () => {
  const sent = [];
  const { h, routes } = makeHarness({
    transcribe: async () => assert.fail('an unconfigured editor cannot transcribe'),
    send: text => sent.push(text),
    serverUrl: null,
    offerSetup: false,
    draft: { text: 'Keep this typed comment' },
  });
  assert.equal(h.button('Start').disabled, true);
  await h.button('Start').props.onClick();
  assert.deepEqual(routes, []);
  assert.equal(h.sessionStorage.getItem('hoh.whisper.resume'), null);
  await h.click('Send');
  assert.deepEqual(sent, ['Keep this typed comment']);
  h.unmount();
});

test('a configured comment editor also submits its typed draft without recording', async () => {
  const sent = [];
  const { h } = makeHarness({
    transcribe: async () => assert.fail('a typed comment cannot send audio'),
    send: text => sent.push(text),
    offerSetup: false,
    draft: { text: 'Typed with voice enabled' },
  });
  assert.equal(h.button('Start').disabled, false);
  await h.click('Send');
  assert.deepEqual(sent, ['Typed with voice enabled']);
  h.unmount();
});

test('slow engine startup keeps a visible next step and routes dictation into setup', async () => {
  const { h, routes } = makeHarness({
    transcribe: async () => assert.fail('startup must not start a recording'),
    serverUrl: undefined,
    settingsStatus: 'loading',
  });
  await h.click('Start');
  assert.deepEqual(JSON.parse(JSON.stringify(routes)), [{ to: '/settings/voice', hash: 'hoh-whisper-settings' }]);
  assert.match(h.text(), /idle/);
  h.unmount();
});

test('one explicit Send waits for recognition and sends once with its captured thread context', async () => {
  let calls = 0;
  const sent = [];
  const preparation = deferred();
  const { h, draft } = makeHarness({
    async transcribe(url, wav) { calls += 1; assert.equal(wav, 'synthetic-wav'); return { kind: 'transcript', text: 'synthetic words' }; },
    send: (...args) => sent.push(args),
    prepareGate: preparation,
  });
  h.window.requestAnimationFrame = callback => { callback(); return 1; };
  h.button('Start').props.onClick();
  await h.settle();
  assert.match(h.text(), /preparing/);
  const send = h.button('Send').props.onClick;
  send();
  send();
  preparation.resolve();
  await h.settle();
  assert.equal(calls, 1);
  assert.equal(draft.text, 'synthetic words');
  assert.deepEqual(sent, [['synthetic words', 'codex:thread-7']]);
  h.unmount();
});

test('navigation blocker lets the user stay and keeps the recording active', async () => {
  const { h, blocker } = makeHarness({ transcribe: async () => ({ kind: 'transcript', text: 'unused' }) });
  await h.click('Start');
  h.window.confirm = () => false;
  assert.equal(await blocker().shouldBlockFn(), true);
  assert.equal(blocker().enableBeforeUnload, true);
  assert.equal(h.text().includes('recording'), true);
  h.window.confirm = () => true;
  assert.equal(await blocker().shouldBlockFn(), false);
  assert.equal(h.text().includes('recording'), true);
  h.unmount();
});

test('Cancel after dispatch explains the server may continue processing', async () => {
  const response = deferred();
  let calls = 0;
  const { h } = makeHarness({ transcribe: async () => { calls += 1; return response.promise; } });
  await h.click('Start');
  await h.click('Stop');
  await h.settle();
  assert.equal(calls, 1);
  await h.click('Cancel');
  assert.match(h.text(), /already sent to the server.*server may continue processing/i);
  response.resolve({ kind: 'transcript', text: 'discarded after cancel' });
  await h.settle();
  h.unmount();
});
