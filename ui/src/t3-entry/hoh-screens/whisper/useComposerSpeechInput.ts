import { useLocale } from 'gt-react';
import {
  VoiceInputController,
  VoiceTranscriptionError,
  voiceInputBlocksSubmission,
  type VoiceInputState,
} from '@t3tools/client-runtime/voice-input';
import { useBlocker, useNavigate, useRouterState } from '@tanstack/react-router';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { getClientSettings } from '~/hooks/useSettings';
import { useStableCallback } from '~/hooks/useStableCallback';
import { m } from '~/i18n/messages';
import { createBrowserPcmCapture } from '~/speech/browserPcmCapture';
import { listAudioInputs } from '~/speech/browserMicrophones';
import { microphoneOrder, preferredMicrophoneId } from '~/speech/microphoneOrder';
import { useEnvironmentSpeechInput } from '~/speech/useEnvironmentSpeechInput';
import { encodeWhisperWav } from '../../whisper/Wav';
import { retryWhisperSettings, transcribeWhisperRecording, useWhisperSettings, whisperFailureMessage } from '../../whisper/client';
import { readWhisperResume, writeWhisperResume } from '../../whisper/resume';

type SpeechInputOptions = Parameters<typeof useEnvironmentSpeechInput>[0];

type WhisperDraft = Pick<SpeechInputOptions, 'ownerKey' | 'disabled' | 'presented' | 'offerSetup' | 'commitDraft'> & {
  readDraft: () => { text: string; selection?: { start: number; end: number } } | null;
};
const idle: VoiceInputState = { phase: 'idle', error: null, errorAction: null };

export function useWhisperDictation(input: WhisperDraft) {
  const navigate = useNavigate();
  const href = useRouterState({ select: state => state.location.href });
  const whisperSettings = useWhisperSettings();
  const serverUrl = whisperSettings.serverUrl;
  const offerSetup = input.offerSetup !== false;
  const russian = useLocale() === 'ru';
  const active = !input.disabled && input.presented !== false;
  const [state, setState] = useState(idle);
  const [level, setLevel] = useState(0);
  const [recordingStartedAt, setRecordingStartedAt] = useState<number | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const pendingSubmit = useRef<((text: string) => void) | null>(null);
  const pendingStopAfterStart = useRef(false);
  const requestStarted = useRef(false);
  const draftRevision = useRef(0);
  const readDraft = useStableCallback(() => {
    const draft = active && input.readDraft();
    if (!draft) return null;
    // Capture the active caret or selection before recording begins.
    const selection = draft.selection ?? { start: draft.text.length, end: draft.text.length };
    return { ownerKey: input.ownerKey, text: draft.text, selection };
  });
  const commitDraft = useStableCallback((text: string, selection: { start: number; end: number }) => {
    input.commitDraft(text, selection);
    const submit = pendingSubmit.current;
    pendingSubmit.current = null;
    if (!submit) return;
    const committedRevision = draftRevision.current;
    window.requestAnimationFrame(() => {
      if (draftRevision.current === committedRevision && readDraft()?.text === text) submit(text);
    });
  });
  const settings = useStableCallback(() => ({ active, serverUrl, russian }));

  const [controller] = useState(() => {
    const platform = createBrowserPcmCapture({
      getMicrophoneId: async () => {
        const devices = await listAudioInputs().catch(() => []);
        return preferredMicrophoneId(microphoneOrder(getClientSettings()), devices);
      },
      onLevel: setLevel,
      onDurationLimit: () => void voice.stop(),
      onError: (message, code) => void voice.interruptRecording(message, null, code),
    }, async () => {
      const { serverUrl, russian } = settings();
      if (!serverUrl || !navigator.mediaDevices?.getUserMedia || typeof AudioWorkletNode === 'undefined') {
        throw new VoiceTranscriptionError({
          code: 'preparation-failed',
          message: russian ? 'Микрофон недоступен в этом окне.' : 'Microphone capture is unavailable in this window.',
        });
      }
      const chunks: Float32Array[] = [];
      const finish = async ({ signal }: { signal: AbortSignal }) => {
        signal.throwIfAborted();
        if (!chunks.length) return '';
        try {
          requestStarted.current = true;
          const result = await transcribeWhisperRecording(serverUrl, encodeWhisperWav(chunks));
          signal.throwIfAborted();
          requestStarted.current = false;
          if (result.kind === 'error') throw new Error(whisperFailureMessage(result.failure, russian));
          if (result.kind === 'transcript') {
            chunks.length = 0;
            return result.text;
          }
        } catch (cause) {
          signal.throwIfAborted();
          requestStarted.current = false;
          const message = cause instanceof Error ? cause.message
            : russian ? 'Не удалось получить ответ Whisper.' : 'Could not get a response from Whisper.';
          throw new VoiceTranscriptionError({ code: 'transcription-failed', message });
        }
        throw new VoiceTranscriptionError({
          code: 'transcription-failed',
          message: russian ? 'Whisper вернул некорректный ответ.' : 'Whisper returned an invalid response.',
        });
      };
      // Keep PCM in memory until Stop. The daemon accepts a complete WAV in one request.
      return {
        locale: 'und',
        transcribe: (_uri, options) => finish(options),
        streaming: { feed: pcm => { chunks.push(pcm); }, finish },
      };
    });
    const voice = new VoiceInputController({
      resolve: m,
      recorder: platform.recorder,
      getTranscriber: () => platform.transcriber,
      requestPermission: async () => ({ granted: true, canAskAgain: true }),
      configureRecording: async () => undefined,
      releaseRecording: async () => platform.cancelRecording(),
      deleteRecording: platform.deleteRecording,
      retryFailedRecording: true,
      readDraft,
      commitDraft,
      onStateChange: next => {
        setState(next);
        setRecordingStartedAt(next.phase === 'recording' ? Date.now() : null);
        if (next.phase === 'error') {
          pendingSubmit.current = null;
          pendingStopAfterStart.current = false;
        }
        if (next.phase === 'recording' && pendingStopAfterStart.current) {
          pendingStopAfterStart.current = false;
          void voice.stop();
        }
      },
    });
    return voice;
  });

  // A confirmed navigation or destination change disposes the active take.
  useLayoutEffect(() => () => {
    draftRevision.current++;
    pendingSubmit.current = null;
    pendingStopAfterStart.current = false;
    requestStarted.current = false;
    controller.dispose();
  }, [active, controller, input.ownerKey, serverUrl]);
  const start = useStableCallback(async () => {
    const options = settings();
    if (!options.active || (!options.serverUrl && !offerSetup)) return;
    setNotice(null);
    requestStarted.current = false;
    if (options.serverUrl === null || (options.serverUrl === undefined && whisperSettings.status !== 'unavailable')) {
      writeWhisperResume({ owner: input.ownerKey, href, phase: 'pending' });
      await navigate({ to: '/settings/voice', hash: 'hoh-whisper-settings' });
    } else if (options.serverUrl) {
      await controller.start();
    }
  });
  const stop = useStableCallback(() => controller.stop());
  const busy = voiceInputBlocksSubmission(state);
  const submitAfterDictation = useStableCallback((submit: (text: string) => void) => {
    if (!busy) {
      const draft = readDraft();
      if (draft) submit(draft.text);
      return;
    }
    pendingSubmit.current ??= submit;
    if (state.phase === 'preparing') pendingStopAfterStart.current = true;
    else void controller.stop();
  });
  const cancel = useStableCallback(() => {
    if (requestStarted.current) {
      setNotice(russian
        ? 'Запись уже отправлена серверу. Отмена прекращает ожидание в Atelier, но сервер может продолжить распознавание.'
        : 'The recording was already sent to the server. Cancel stops waiting in Atelier; the server may continue processing it.');
    }
    pendingSubmit.current = null;
    pendingStopAfterStart.current = false;
    requestStarted.current = false;
    controller.cancel();
  });
  const wouldDiscardRecording = busy || (state.phase === 'error' && state.errorCode === 'transcription-failed');
  const shouldBlockNavigation = useStableCallback(() => {
    if (!wouldDiscardRecording) return false;
    return !window.confirm(russian
      ? 'Покинуть этот чат и удалить незавершённую запись?'
      : 'Leave this chat and discard the unfinished recording?');
  });
  useBlocker({ shouldBlockFn: shouldBlockNavigation, enableBeforeUnload: wouldDiscardRecording });
  useEffect(() => {
    if (!active || !serverUrl || !offerSetup) return;
    const resume = readWhisperResume();
    if (resume?.phase !== 'start' || resume.owner !== input.ownerKey || resume.href !== href) return;
    writeWhisperResume(null);
    void start();
  }, [active, href, input.ownerKey, offerSetup, serverUrl, start]);
  return {
    available: whisperSettings.status !== 'unavailable' && (Boolean(serverUrl) || offerSetup),
    configured: Boolean(serverUrl),
    settingsStatus: whisperSettings.status,
    state,
    whisperError: state.phase === 'error' ? state.error : notice,
    level,
    recordingStartedAt,
    preparing: state.phase === 'preparing',
    blocksSubmission: busy,
    freezesEditor: busy,
    start,
    stop,
    submitAfterDictation,
    cancel,
    retrySettings: retryWhisperSettings,
  };
}

export function useHohComposerSpeechInput(input: SpeechInputOptions) {
  const fallback = useEnvironmentSpeechInput(input);
  const whisper = useWhisperDictation(input);
  const skipPostProcessing = useStableCallback(() => {});

  if (whisper.settingsStatus === 'unavailable') return { ...fallback, available: false, whisperError: null };
  return {
    ...fallback,
    ...whisper,
    setup: { ...fallback.setup, open: false },
    preview: null,
    submitAfterDictation: whisper.submitAfterDictation,
    skipPostProcessing,
  };
}
