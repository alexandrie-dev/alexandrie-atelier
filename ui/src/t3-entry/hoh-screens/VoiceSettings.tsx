import { VoiceControls } from '../voice-control/Controls';
import { lanAddress } from './LanAccessSettings';
import type { VoiceShortcutMode } from '@t3tools/contracts';
import { useGT } from 'gt-react';
import { RefreshCwIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { MicrophoneOrderList } from '~/components/settings/MicrophoneOrderList';
import { MicrophoneTest } from '~/components/settings/MicrophoneTest';
import { SettingsPageContainer, SettingsRow, SettingsSection } from '~/components/settings/settingsLayout';
import { useSearchableSetting } from '~/components/settings/settingsSearch';
import { Button } from '~/components/ui/button';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '~/components/ui/select';
import { updateClientSettings, useClientSettings } from '~/hooks/useSettings';
import { useStableCallback } from '~/hooks/useStableCallback';
import { listAudioInputs, updateMicrophoneOrder, type BrowserMicrophone } from '~/speech/browserMicrophones';
import { microphoneOrder, preferredMicrophone, preferredMicrophoneId, rememberMicrophones } from '~/speech/microphoneOrder';
import { WhisperSetting } from './whisper/WhisperSetting';

export function VoiceSettingsPanel() {
  const gt = useGT();
  const setting = useSearchableSetting();
  const settings = useClientSettings();
  const [microphones, setMicrophones] = useState<BrowserMicrophone[]>([]);
  const [microphonesLoaded, setMicrophonesLoaded] = useState(false);
  const [microphoneError, setMicrophoneError] = useState<string | null>(null);
  const microphoneRequest = useRef(0);
  const refreshMicrophones = useStableCallback(async () => {
    const request = ++microphoneRequest.current;
    setMicrophonesLoaded(false);
    setMicrophoneError(null);
    try {
      const devices = await listAudioInputs();
      if (request !== microphoneRequest.current) return;
      setMicrophones(devices);
      setMicrophonesLoaded(true);
      setMicrophoneError(null);
      updateMicrophoneOrder(order => rememberMicrophones(order, devices));
    } catch {
      if (request !== microphoneRequest.current) return;
      setMicrophonesLoaded(true);
      setMicrophoneError(gt('Could not load microphones. Check microphone access or try refreshing.'));
    }
  });
  useEffect(() => {
    const mediaDevices = navigator.mediaDevices;
    void refreshMicrophones();
    mediaDevices?.addEventListener('devicechange', refreshMicrophones);
    return () => {
      microphoneRequest.current++;
      mediaDevices?.removeEventListener('devicechange', refreshMicrophones);
    };
  }, [refreshMicrophones]);

  const order = microphoneOrder(settings);
  const microphoneId = preferredMicrophoneId(order, microphones);
  const preferred = preferredMicrophone(order, microphones);
  const preferredName = preferred.kind === 'default'
    ? gt('System default')
    : preferred.label || gt('Saved microphone');
  const deviceIdsHidden = microphones.length > 0 && microphones.every(device => !device.deviceId);
  const noMicrophones = microphonesLoaded && microphones.length === 0;
  const shortcutModes: Record<VoiceShortcutMode, string> = {
    auto: gt('Automatic'),
    hold: gt('Hold to record'),
    toggle: gt('Press to start and stop'),
  };
  return (
    <SettingsPageContainer>
      <SettingsSection id="voice-input" title={gt('Input')}>
        <SettingsRow
          {...setting('voice-microphone')}
          description={deviceIdsHidden
            ? gt('Device names are hidden until microphone access is granted. Until then, voice input tries the saved priority order, starting with {name}.', { name: preferredName })
            : gt('Choose the microphone for voice input. Names may appear after you allow microphone access in the test below.')}
          control={
            <Button size="icon-sm" variant="outline" onClick={refreshMicrophones} aria-label={gt('Refresh microphones')}>
              <RefreshCwIcon />
            </Button>
          }
        >
          <div className="mt-3 pb-2">
            {microphoneError && <p role="alert" className="mb-2 text-sm text-destructive">{microphoneError}</p>}
            {!microphoneError && !microphonesLoaded && <p role="status" className="mb-2 text-sm text-muted-foreground">
              {gt('Looking for microphones…')}
            </p>}
            {!microphoneError && noMicrophones && <p role="status" className="mb-2 text-sm text-muted-foreground">
              {gt('No microphones found. Connect a microphone and refresh the list.')}
            </p>}
            <MicrophoneOrderList order={order} devices={microphones} />
          </div>
        </SettingsRow>
        <MicrophoneTest key={microphoneId} microphoneId={microphoneId} onMicrophoneAccess={refreshMicrophones} />
        <SettingsRow
          {...setting('dictation-shortcut-mode')}
          control={
            <Select
              value={settings.voiceShortcutMode}
              onValueChange={value => { if (value) void updateClientSettings({ voiceShortcutMode: value }); }}
            >
              <SelectTrigger size="sm" aria-label={gt('Dictation shortcut mode')}>
                <SelectValue>{shortcutModes[settings.voiceShortcutMode]}</SelectValue>
              </SelectTrigger>
              <SelectPopup align="end" alignItemWithTrigger={false}>
                {(Object.keys(shortcutModes) as VoiceShortcutMode[]).map(mode => (
                  <SelectItem key={mode} value={mode}>{shortcutModes[mode]}</SelectItem>
                ))}
              </SelectPopup>
            </Select>
          }
        />
      </SettingsSection>
      {!lanAddress() && <VoiceControls microphoneId={microphoneId} />}
      <WhisperSetting />
    </SettingsPageContainer>
  );
}
