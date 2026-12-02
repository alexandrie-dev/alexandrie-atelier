import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './screens-a/component-harness.mjs';

const setting = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/whisper/WhisperSetting.tsx');

test('Whisper setup saves the address, checks a fake ready model, then offers one continuation', async () => {
  const calls = [];
  const routes = [];
  const resume = { owner: 'chat:fake', href: '/hoh/thread-7', phase: 'pending' };
  const h = componentHarness(setting, 'WhisperSetting', {
    'gt-react': { useLocale: () => 'en' },
    '@tanstack/react-router': { Link: 'link', useNavigate: () => async to => routes.push(to.href) },
    'lucide-react': { AudioLinesIcon: 'icon' },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/input': { Input: 'input' },
    '../../whisper/client': {
      useWhisperServer: () => null,
      useWhisperSettings: () => ({ serverUrl: null, status: 'ready' }),
      retryWhisperSettings: async () => {},
      async saveWhisperServer(url) { calls.push(['save', url]); return { kind: 'settings', serverUrl: url }; },
      async checkWhisperServer(url) { calls.push(['check', url]); return { kind: 'checked' }; },
      whisperFailureMessage: () => 'fake failure',
    },
  }, { __sessionStorage: { 'hoh.whisper.resume': JSON.stringify(resume) } });

  assert.match(h.text(), /whisper-server -m models\/ggml-base\.bin/);
  assert.match(h.text(), /whisper\.cpp server guide/);
  await h.input('hoh-whisper-url', 'http://127.0.0.1:8765');
  await h.nodes().find(node => node.type === 'form').props.onSubmit({ preventDefault() {} });
  await h.settle();
  assert.deepEqual(calls, [
    ['check', 'http://127.0.0.1:8765'],
    ['save', 'http://127.0.0.1:8765'],
  ]);
  assert.match(h.text(), /model processed the test recording/);
  assert.equal(h.nodes().filter(node => node.type === 'button' && node.props.children === 'Continue dictation').length, 1);

  await h.click('Continue dictation');
  assert.deepEqual(JSON.parse(h.sessionStorage.getItem('hoh.whisper.resume')), {...resume, phase: 'start'});
  assert.deepEqual(routes, [resume.href]);
  h.unmount();
});

test('Whisper availability check only probes with synthetic audio and keeps the saved address on failure', async () => {
  const sent = [];
  const h = componentHarness(setting, 'WhisperSetting', {
    'gt-react': { useLocale: () => 'en' },
    '@tanstack/react-router': { Link: 'link', useNavigate: () => async () => {} },
    'lucide-react': { AudioLinesIcon: 'icon' },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/input': { Input: 'input' },
    '../../whisper/client': {
      useWhisperServer: () => 'http://127.0.0.1:8765',
      useWhisperSettings: () => ({ serverUrl: 'http://127.0.0.1:8765', status: 'ready' }),
      retryWhisperSettings: async () => {},
      saveWhisperServer: async () => assert.fail('address did not change'),
      async checkWhisperServer(url) { sent.push(['synthetic-probe', url]); return { kind: 'error', failure: {code: 'timeout'} }; },
      transcribeWhisperRecording: async (...args) => { sent.push(['recording', ...args]); },
      whisperFailureMessage: () => 'fake failure',
    },
  });
  await h.input('hoh-whisper-url', 'http://127.0.0.1:8766');
  await h.nodes().find(node => node.type === 'form').props.onSubmit({ preventDefault() {} });
  await h.settle();
  assert.deepEqual(sent, [['synthetic-probe', 'http://127.0.0.1:8766']]);
  assert.match(h.text(), /fake failure/);
  assert.equal(h.button('Continue dictation'), undefined);
  h.unmount();
});

test('invalid saved endpoint is explained and settings loading can be retried', async () => {
  let retries = 0;
  const h = componentHarness(setting, 'WhisperSetting', {
    'gt-react': { useLocale: () => 'en' },
    '@tanstack/react-router': { Link: 'link', useNavigate: () => async () => {} },
    'lucide-react': { AudioLinesIcon: 'icon' },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/input': { Input: 'input' },
    '../../whisper/client': {
      useWhisperSettings: () => ({ serverUrl: undefined, status: 'error', error: { code: 'invalidAddress' } }),
      retryWhisperSettings: async () => { retries++; },
      saveWhisperServer: async () => ({ kind: 'settings', serverUrl: 'http://127.0.0.1:8765/' }),
      checkWhisperServer: async () => ({ kind: 'checked' }),
      whisperFailureMessage: () => 'Saved Whisper address is invalid.',
    },
  });
  assert.match(h.text(), /Saved Whisper address is invalid/);
  assert.ok(h.byId('hoh-whisper-url'), 'the address can be replaced without clearing the profile');
  await h.click('Retry loading settings');
  assert.equal(retries, 1);
  h.unmount();
});

test('a server without a loaded model is not reported as ready', async () => {
  const h = componentHarness(setting, 'WhisperSetting', {
    'gt-react': { useLocale: () => 'en' },
    '@tanstack/react-router': { Link: 'link', useNavigate: () => async () => {} },
    'lucide-react': { AudioLinesIcon: 'icon' },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/input': { Input: 'input' },
    '../../whisper/client': {
      useWhisperSettings: () => ({ serverUrl: 'http://127.0.0.1:8765', status: 'ready' }),
      checkWhisperServer: async () => ({ kind: 'error', failure: { code: 'serverRejected', status: 500 } }),
      saveWhisperServer: async () => assert.fail('an unready model must not be saved as checked'),
      whisperFailureMessage: failure => `Whisper returned HTTP ${failure.status}.`,
    },
  });
  await h.nodes().find(node => node.type === 'form').props.onSubmit({ preventDefault() {} });
  await h.settle();
  assert.match(h.text(), /Whisper returned HTTP 500/);
  assert.doesNotMatch(h.text(), /model processed the test recording/i);
  assert.equal(h.button('Continue dictation'), undefined);
  h.unmount();
});
