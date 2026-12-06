import { useWhisperDictation } from '../src/t3-entry/hoh-screens/whisper/useComposerSpeechInput';

export function WhisperHookHarness(props: {
  draft: { text: string; selection?: { start: number; end: number } };
  onSend: (transcript: string, context: string) => void;
  ownerKey?: string;
  offerSetup?: boolean;
}) {
  const voice = useWhisperDictation({
    ownerKey: props.ownerKey ?? 'chat:fake',
    offerSetup: props.offerSetup,
    presented: true,
    commitDraft: (text) => { props.draft.text = text; },
    readDraft: () => ({ text: props.draft.text, selection: props.draft.selection }),
  });
  return <section>
    <button onClick={() => void voice.start()} disabled={!voice.available}>Start</button>
    <button onClick={() => voice.submitAfterDictation((transcript) => props.onSend(transcript, 'codex:thread-7'))}>Send</button>
    <button onClick={() => voice.stop()}>Stop</button>
    <button onClick={() => voice.cancel()}>Cancel</button>
    <p>{voice.state.phase}</p>
    <p>{voice.whisperError}</p>
  </section>;
}
