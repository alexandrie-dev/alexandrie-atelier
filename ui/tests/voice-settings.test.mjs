import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolve } from 'node:path';
import { componentHarness } from './screens-a/component-harness.mjs';

const panel = resolve(import.meta.dirname, '../src/t3-entry/hoh-screens/VoiceSettings.tsx');
const defer = () => {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
};

test('microphone list ignores older device replies and asks for no access on mount', async () => {
  const first = defer();
  const second = defer();
  const requests = [first, second];
  const listeners = new Map();
  let enumerations = 0;
  let accessRequests = 0;
  let stableRefresh;
  const settings = { voiceMicrophones: [], voiceMicrophone: null, voiceShortcutMode: 'auto' };
  const h = componentHarness(panel, 'VoiceSettingsPanel', {
    'gt-react': { useGT: () => (message, params) => Object.entries(params ?? {}).reduce((out, [key, value]) => out.replace(`{${key}}`, value), message) },
    'lucide-react': { RefreshCwIcon: 'refresh' },
    '~/components/settings/MicrophoneOrderList': { MicrophoneOrderList: 'microphone-list' },
    '~/components/settings/MicrophoneTest': { MicrophoneTest: 'microphone-test' },
    '~/components/settings/settingsLayout': { SettingsPageContainer: 'settings-page', SettingsRow: 'settings-row', SettingsSection: 'settings-section' },
    '~/components/settings/settingsSearch': { useSearchableSetting: () => () => ({}) },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/select': { Select: 'select', SelectItem: 'select-item', SelectPopup: 'select-popup', SelectTrigger: 'select-trigger', SelectValue: 'select-value' },
    '~/hooks/useSettings': { updateClientSettings: async () => {}, useClientSettings: () => settings },
    '~/hooks/useStableCallback': { useStableCallback: fn => stableRefresh ??= fn },
    '~/speech/browserMicrophones': {
      listAudioInputs: () => { enumerations++; return requests.shift().promise; },
      updateMicrophoneOrder: fn => fn(settings.voiceMicrophones),
    },
    '~/speech/microphoneOrder': {
      microphoneOrder: () => [{ kind: 'default' }],
      preferredMicrophone: () => ({ kind: 'default' }),
      preferredMicrophoneId: () => '',
      rememberMicrophones: (order, devices) => [...order, ...devices.map(device => ({ kind: 'device', ...device }))],
    },
    '../voice-control/Controls': { VoiceControls: 'voice-controls' },
    './LanAccessSettings': { lanAddress: () => undefined },
    './whisper/WhisperSetting': { WhisperSetting: 'whisper-setting' },
  }, { __globals: { navigator: { mediaDevices: {
      enumerateDevices: async () => { accessRequests++; return []; },
      addEventListener: (name, callback) => listeners.set(name, callback),
      removeEventListener: name => listeners.delete(name),
    } } } });
  assert.equal(enumerations, 1);
  assert.match(h.text(), /Looking for microphones/);
  assert.doesNotMatch(h.text(), /No microphones found/);
  assert.equal(accessRequests, 0, 'mount must not request microphone permission');
  listeners.get('devicechange')();
  assert.equal(enumerations, 2);
  second.resolve([{ deviceId: 'new-device', label: 'USB headset' }]);
  await h.settle();
  first.resolve([{ deviceId: 'old-device', label: 'Old headset' }]);
  await h.settle();
  const list = h.nodes().find(node => node.type === 'microphone-list');
  const listProps = list.props;
  assert.deepEqual(listProps.devices, [{ deviceId: 'new-device', label: 'USB headset' }]);
  assert.equal(listProps.devices.some(device => device.label === 'Old headset'), false);
  h.unmount();
});

test('microphone list distinguishes a confirmed empty result from an enumeration error', async () => {
  const make = audioInputs => {
    let stableRefresh;
    return componentHarness(panel, 'VoiceSettingsPanel', {
    'gt-react': { useGT: () => (message) => message },
    'lucide-react': { RefreshCwIcon: 'refresh' },
    '~/components/settings/MicrophoneOrderList': { MicrophoneOrderList: 'microphone-list' },
    '~/components/settings/MicrophoneTest': { MicrophoneTest: 'microphone-test' },
    '~/components/settings/settingsLayout': { SettingsPageContainer: 'settings-page', SettingsRow: 'settings-row', SettingsSection: 'settings-section' },
    '~/components/settings/settingsSearch': { useSearchableSetting: () => () => ({}) },
    '~/components/ui/button': { Button: 'button' },
    '~/components/ui/select': { Select: 'select', SelectItem: 'select-item', SelectPopup: 'select-popup', SelectTrigger: 'select-trigger', SelectValue: 'select-value' },
    '~/hooks/useSettings': { updateClientSettings: async () => {}, useClientSettings: () => ({ voiceMicrophones: [], voiceMicrophone: null, voiceShortcutMode: 'auto' }) },
    '~/hooks/useStableCallback': { useStableCallback: fn => stableRefresh ??= fn },
    '~/speech/browserMicrophones': {
      listAudioInputs: audioInputs,
      updateMicrophoneOrder: fn => fn([]),
    },
    '~/speech/microphoneOrder': {
      microphoneOrder: () => [{ kind: 'default' }],
      preferredMicrophone: () => ({ kind: 'default' }),
      preferredMicrophoneId: () => '',
      rememberMicrophones: order => order,
    },
    '../voice-control/Controls': { VoiceControls: 'voice-controls' },
    './LanAccessSettings': { lanAddress: () => undefined },
    './whisper/WhisperSetting': { WhisperSetting: 'whisper-setting' },
    }, { __globals: { navigator: { mediaDevices: { addEventListener() {}, removeEventListener() {} } } } });
  };

  const empty = make(async () => []);
  await empty.settle();
  assert.match(empty.text(), /No microphones found/);
  assert.doesNotMatch(empty.text(), /Could not load microphones/);
  empty.unmount();

  const failed = make(async () => { throw new Error('synthetic enumeration failure'); });
  await failed.settle();
  assert.match(failed.text(), /Could not load microphones/);
  assert.doesNotMatch(failed.text(), /No microphones found/);
  failed.unmount();
});
