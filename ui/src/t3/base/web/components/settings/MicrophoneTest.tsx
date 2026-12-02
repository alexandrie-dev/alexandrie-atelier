import { errorDisplayMessage } from "@t3tools/client-runtime/errors";
import { m } from "~/i18n/messages";
import { MICROPHONE_PERMISSION_ERROR } from "@t3tools/client-runtime/voice-input";
import { MicIcon, PauseIcon, PlayIcon, RotateCcwIcon, SquareIcon, XIcon } from "lucide-react";
import { T, useGT, useMessages } from "gt-react";
import { useEffect, useRef, useState } from "react";

import { useStableCallback } from "~/hooks/useStableCallback";
import { createBrowserPcmRecorder } from "../../speech/browserPcmCapture";
import { VoiceWaveform } from "../chat/VoiceInputPill";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import { SettingsRow } from "./settingsLayout";
import { useSearchableSetting } from "./settingsSearch";

const LOOPBACK_SECONDS = 10;
const formatTime = (seconds: number) =>
  `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;

type Capture = {
  cancel: () => void;
  stop: () => Promise<void>;
};

/**
 * Records a few seconds and plays them back in the browser. The audio never leaves this
 * device: no environment, transcriber, or provider is involved, so a silent result points
 * at the microphone rather than at transcription.
 */
export function MicrophoneTest({
  microphoneId,
  onMicrophoneAccess,
}: {
  microphoneId: string;
  /** Labels and device ids become readable once the browser grants access. */
  onMicrophoneAccess: () => void;
}) {
  const searchableSetting = useSearchableSetting();
  const gt = useGT();
  const messages = useMessages();
  const [phase, setPhase] = useState<"idle" | "starting" | "recording" | "ready">("idle");
  const [recording, setRecording] = useState<AudioBuffer | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [level, setLevel] = useState(0);
  const [elapsed, setElapsed] = useState(0);
  const capture = useRef<Capture | null>(null);

  const releaseCapture = useStableCallback(() => {
    const current = capture.current;
    if (!current) return;
    capture.current = null;
    current.cancel();
  });
  const discard = () => {
    setRecording(null);
    setPhase("idle");
  };
  // oxlint-disable-next-line t3code/no-unreasoned-state-sync -- releases the microphone on unmount
  useEffect(() => releaseCapture, [releaseCapture]);

  const start = async () => {
    releaseCapture();
    discard();
    setError(null);
    setLevel(0);
    setElapsed(0);
    setPhase("starting");
    if (
      !navigator.mediaDevices?.getUserMedia ||
      typeof AudioWorkletNode === "undefined"
    ) {
      setError(
        gt("Microphone testing is unavailable in this browser. Use HTTPS or the desktop app."),
      );
      setPhase("idle");
      return;
    }
    const abort = new AbortController();
    const { signal } = abort;
    const chunks: Float32Array[] = [];
    let elapsedTimer: ReturnType<typeof setInterval> | undefined;
    let stopping = false;
    const fail = (message: string) => {
      if (signal.aborted) return;
      releaseCapture();
      setError(message);
      setPhase("idle");
    };
    const pcm = createBrowserPcmRecorder({
      getMicrophoneId: () => microphoneId,
      onLevel: (value) => {
        if (!signal.aborted) setLevel(value);
      },
      onDurationLimit: () => void current.stop(),
      onError: fail,
    });
    const current: Capture = {
      cancel: () => {
        abort.abort();
        clearInterval(elapsedTimer);
        pcm.cancelRecording();
      },
      stop: async () => {
        if (stopping || signal.aborted) return;
        stopping = true;
        clearInterval(elapsedTimer);
        try {
          await pcm.recorder.stop();
          if (signal.aborted) return;
          const length = chunks.reduce((total, chunk) => total + chunk.length, 0);
          if (!length) {
            fail(gt("No audio was recorded. Try again."));
            return;
          }
          // The shared worklet returns 16 kHz mono PCM. Playback needs no media container.
          const buffer = new AudioBuffer({ length, numberOfChannels: 1, sampleRate: 16_000 });
          const samples = buffer.getChannelData(0);
          let offset = 0;
          for (const chunk of chunks) {
            samples.set(chunk, offset);
            offset += chunk.length;
          }
          releaseCapture();
          setRecording(buffer);
          setPhase("ready");
        } catch {
          fail(gt("Could not record microphone audio. Try again."));
        }
      },
    };
    capture.current = current;
    try {
      pcm.configureRecording(signal, (chunk) => chunks.push(chunk));
      await pcm.recorder.prepareToRecordAsync();
      if (signal.aborted) return;
      onMicrophoneAccess();
      const startedAt = performance.now();
      pcm.recorder.record({ forDuration: LOOPBACK_SECONDS });
      elapsedTimer = setInterval(() => {
        setElapsed(Math.min(LOOPBACK_SECONDS, Math.floor((performance.now() - startedAt) / 1_000)));
      }, 100);
      setPhase("recording");
    } catch (cause) {
      const name = typeof cause === "object" && cause !== null && "name" in cause && cause.name;
      fail(
        name === "NotAllowedError"
          ? messages(MICROPHONE_PERMISSION_ERROR)
          : name === "NotFoundError"
            ? gt("No microphone found.")
            : cause instanceof Error
              ? (errorDisplayMessage(cause, m) ?? cause.message)
              : gt("Could not access the microphone."),
      );
    }
  };
  const cancel = () => {
    releaseCapture();
    discard();
    setError(null);
  };

  const control =
    phase === "recording" || phase === "starting" ? (
      <Button
        size="sm"
        variant="outline"
        aria-label={gt("Stop recording")}
        disabled={phase !== "recording"}
        onClick={() => void capture.current?.stop()}
      >
        <SquareIcon />
        <T>Stop</T>
      </Button>
    ) : (
      <Button size="sm" variant="outline" onClick={() => void start()}>
        {phase === "ready" ? <RotateCcwIcon /> : <MicIcon />}
        {phase === "ready" ? gt("Record again") : gt("Record")}
      </Button>
    );
  const panel = error ? (
    <p role="alert" className="min-w-0 flex-1 text-xs text-destructive">
      {error}
    </p>
  ) : phase === "starting" ? (
    <span role="status" className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
      <T>Opening microphone…</T>
    </span>
  ) : phase === "recording" ? (
    <>
      <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-destructive" />
      <div className="flex w-24 min-w-0">
        <VoiceWaveform level={level} />
      </div>
      <span
        className="ms-auto shrink-0 text-xs tabular-nums text-muted-foreground"
        aria-label={gt("Recording time")}
      >
        {formatTime(elapsed)} / {formatTime(LOOPBACK_SECONDS)}
      </span>
      <meter
        aria-label={gt("Microphone input level")}
        min={0}
        max={1}
        value={level}
        className="sr-only"
      />
    </>
  ) : phase === "ready" && recording ? (
    <MicrophonePlayback buffer={recording} />
  ) : null;

  return (
    <SettingsRow
      {...searchableSetting("microphone-test")}
      title={gt("Test microphone")}
      description={gt("Test your microphone with a ten-second local recording. This asks for microphone access, then refreshes device names. Audio stays on this device.")}
      control={control}
    >
      {panel ? (
        <div
          className={cn(
            "mt-3 mb-2 flex min-h-10 items-center gap-3 rounded-lg border border-border/60 bg-muted/30 py-1 pe-1",
            phase === "ready" && !error ? "ps-1" : "ps-3",
          )}
        >
          {panel}
          <Button
            size="icon-sm"
            variant="ghost-muted"
            aria-label={phase === "ready" ? gt("Discard recording") : gt("Cancel microphone test")}
            onClick={cancel}
          >
            <XIcon />
          </Button>
        </div>
      ) : null}
    </SettingsRow>
  );
}

function MicrophonePlayback({ buffer }: { buffer: AudioBuffer }) {
  const gt = useGT();
  const context = useRef<AudioContext | null>(null);
  const playback = useRef<{
    source: AudioBufferSourceNode;
    startTime: number;
    offset: number;
  } | null>(null);
  const [playing, setPlaying] = useState(false);
  const [position, setPosition] = useState(0);
  const [failed, setFailed] = useState(false);
  const duration = buffer.duration;
  const progress = Math.min(position / duration, 1) * 100;

  const stopPlayback = useStableCallback(() => {
    const current = playback.current;
    if (!current) return;
    playback.current = null;
    current.source.onended = null;
    current.source.stop();
    current.source.disconnect();
  });
  const readPosition = useStableCallback(() => {
    const current = playback.current;
    const audio = context.current;
    return current && audio
      ? Math.min(current.offset + audio.currentTime - current.startTime, duration)
      : undefined;
  });
  // oxlint-disable-next-line t3code/no-unreasoned-state-sync -- releases the audio graph on discard or unmount
  useEffect(
    () => () => {
      stopPlayback();
      void context.current?.close().catch(() => undefined);
      context.current = null;
    },
    [stopPlayback],
  );
  // oxlint-disable-next-line t3code/no-unreasoned-state-sync -- playback time follows the Web Audio clock
  useEffect(() => {
    if (!playing) return;
    const timer = setInterval(() => {
      const next = readPosition();
      if (next !== undefined) setPosition(next);
    }, 50);
    return () => clearInterval(timer);
  }, [playing, readPosition]);

  const play = (offset: number) => {
    stopPlayback();
    setPosition(offset);
    setFailed(false);
    try {
      const audio = context.current ?? new AudioContext();
      context.current = audio;
      const source = audio.createBufferSource();
      source.buffer = buffer;
      source.connect(audio.destination);
      source.onended = () => {
        if (playback.current?.source !== source) return;
        playback.current = null;
        source.disconnect();
        setPosition(duration);
        setPlaying(false);
      };
      const startTime = audio.currentTime;
      source.start(startTime, offset);
      playback.current = { source, startTime, offset };
      setPlaying(true);
      void audio.resume().catch(() => {
        if (playback.current?.source !== source) return;
        stopPlayback();
        setFailed(true);
        setPlaying(false);
      });
    } catch {
      setFailed(true);
      setPlaying(false);
    }
  };
  const togglePlayback = () => {
    if (playback.current) {
      setPosition(readPosition() ?? position);
      stopPlayback();
      setPlaying(false);
    } else {
      play(position < duration ? position : 0);
    }
  };

  return (
    <>
      <Button
        size="icon-sm-pill"
        variant="outline"
        aria-label={playing ? gt("Pause recording") : gt("Play recording")}
        onClick={togglePlayback}
      >
        {playing ? <PauseIcon /> : <PlayIcon />}
      </Button>
      {failed ? (
        <p role="alert" className="min-w-0 flex-1 text-xs text-destructive">
          <T>Could not play this recording. Try recording again.</T>
        </p>
      ) : (
        <input
          type="range"
          aria-label={gt("Recording playback position")}
          min={0}
          max={duration}
          step={0.01}
          value={Math.min(position, duration)}
          style={{
            background: `linear-gradient(to right, var(--primary) ${progress}%, var(--muted) ${progress}%)`,
          }}
          onChange={(event) => {
            const next = Number(event.target.value);
            if (playback.current) play(next);
            else setPosition(next);
          }}
          className="h-1 min-w-0 flex-1 cursor-pointer appearance-none rounded-full bg-muted accent-primary focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring [&::-webkit-slider-thumb]:size-2.5 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:bg-primary [&::-moz-range-thumb]:size-2.5 [&::-moz-range-thumb]:rounded-full [&::-moz-range-thumb]:border-0 [&::-moz-range-thumb]:bg-primary"
        />
      )}
      <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
        {formatTime(position)} / {formatTime(duration)}
      </span>
    </>
  );
}
