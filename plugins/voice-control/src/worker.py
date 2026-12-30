"""Private stdin/stdout worker. No microphone, network or filesystem audio."""
import base64
import io
import json
import sys
import wave
from importlib.metadata import distribution

import numpy as np
import onnxruntime as ort
from pathlib import Path
import os
from contextlib import redirect_stdout

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["TOKENIZERS_PARALLELISM"] = "false"
release = Path.cwd() / "tera-v2"
sys.path.insert(0, str(release))


class Voice:
    model = None

    def synthesize_wav(self, text, audio):
        with redirect_stdout(sys.stderr):
            import teratts
            if self.model is None:
                self.model = teratts.load_model(release, model="teacher", provider="CPUExecutionProvider", threads=6)
            # Treat the input as literal speech, never as user-supplied language tags.
            text = text.replace("<", " ").replace(">", " ")
            samples = teratts.generate_speech(self.model, f"<ru>{text}</ru>", "ru_m5")
        audio.setnchannels(1)
        audio.setsampwidth(2)
        audio.setframerate(teratts.SAMPLE_RATE)
        audio.writeframes(np.rint(np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())


class Detector:
    def __init__(self):
        options = ort.SessionOptions()
        options.intra_op_num_threads = options.inter_op_num_threads = 1
        path = distribution("silero-vad").locate_file("silero_vad/data/silero_vad.onnx")
        self.session = ort.InferenceSession(str(path), options, providers=["CPUExecutionProvider"])
        self.reset()

    def reset(self):
        self.state = np.zeros((2, 1, 128), dtype=np.float32)
        self.context = np.zeros((1, 64), dtype=np.float32)

    def scores(self, pcm):
        frames = np.frombuffer(base64.b64decode(pcm, validate=True), dtype="<i2").reshape(-1, 512)
        for frame in frames:
            samples = np.concatenate((self.context, frame[None].astype(np.float32) / 32768), axis=1)
            prob, self.state = self.session.run(None, {
                "input": samples, "state": self.state, "sr": np.array(16000, dtype=np.int64),
            })
            self.context = samples[:, -64:]
            yield float(prob.item())


def main():
    detector = Detector()
    voice = Voice()
    for line in sys.stdin:
        request = json.loads(line)
        if request["action"] == "start":
            result = {"kind": "ready"}
        elif request["action"] == "detect":
            result = {"kind": "detection", "scores": list(detector.scores(request["pcm"]))}
        elif request["action"] == "speak":
            detector.reset()
            output = io.BytesIO()
            with wave.open(output, "wb") as audio:
                voice.synthesize_wav(request["text"], audio)
            result = {"kind": "audio", "wav": base64.b64encode(output.getvalue()).decode("ascii")}
        else:
            raise ValueError("unrecognized action")
        print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
