import { describe, expect, it } from "vite-plus/test";

import { createRecordingCompositor } from "~/browser/recordingCompositor";

const paintSource = (canvas: HTMLCanvasElement, color: string) => {
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Source canvas is unavailable.");
  context.fillStyle = color;
  context.fillRect(0, 0, canvas.width, canvas.height);
};

const samplePixel = (video: HTMLVideoElement, x: number, y: number) => {
  const canvas = document.createElement("canvas");
  canvas.width = video.videoWidth;
  canvas.height = video.videoHeight;
  const context = canvas.getContext("2d", { willReadFrequently: true });
  if (!context) throw new Error("Sample canvas is unavailable.");
  context.drawImage(video, 0, 0);
  return Array.from(context.getImageData(x, y, 1, 1).data.slice(0, 3));
};

// Sampling a timer can repeatedly inspect the same decoded video frame. Wait for actual output
// frames and only finish after the compositor has delivered the expected center and side pixels.
const waitForFrame = (video: HTMLVideoElement, center: number[], edge?: number[]) =>
  new Promise<void>((resolve, reject) => {
    let callback = 0;
    let last: number[] | undefined;
    const timeout = window.setTimeout(() => {
      video.cancelVideoFrameCallback(callback);
      reject(new Error(`Compositor did not deliver the expected frame; last center: ${last}`));
    }, 15_000);
    const check: VideoFrameRequestCallback = () => {
      if (video.videoWidth === 320 && video.videoHeight === 180) {
        last = samplePixel(video, 160, 90);
        const side = edge && samplePixel(video, 10, 90);
        if (
          last.every((value, index) => value === center[index]) &&
          (!edge || side?.every((value, index) => value === edge[index]))
        ) {
          window.clearTimeout(timeout);
          resolve();
          return;
        }
      }
      callback = video.requestVideoFrameCallback(check);
    };
    callback = video.requestVideoFrameCallback(check);
  });

describe("recording compositor", () => {
  it("keeps the starting size and letterboxes a resized source", async () => {
    const source = document.createElement("canvas");
    source.width = 320;
    source.height = 180;
    let color = "#f00";
    paintSource(source, color);
    const sourceStream = source.captureStream(30);
    const sourceTrack = sourceStream.getVideoTracks()[0] as CanvasCaptureMediaStreamTrack;
    const compositor = await createRecordingCompositor(
      sourceStream,
      { showKeyPresses: false, showMousePresses: false, frameRate: 30 },
      () => () => {},
    );
    const output = document.createElement("video");
    output.muted = true;
    output.srcObject = compositor.stream;
    let pump = 0;
    const drawSource = () => {
      paintSource(source, color);
      sourceTrack.requestFrame();
      pump = requestAnimationFrame(drawSource);
    };
    try {
      await output.play();
      pump = requestAnimationFrame(drawSource);
      await waitForFrame(output, [255, 0, 0]);
      expect([output.videoWidth, output.videoHeight]).toEqual([320, 180]);
      expect(samplePixel(output, 160, 90)).toEqual([255, 0, 0]);

      source.width = 90;
      source.height = 160;
      color = "#0f0";
      await waitForFrame(output, [0, 255, 0], [0, 0, 0]);
      expect([output.videoWidth, output.videoHeight]).toEqual([320, 180]);
      expect(samplePixel(output, 160, 90)).toEqual([0, 255, 0]);
      expect(samplePixel(output, 10, 90)).toEqual([0, 0, 0]);
    } finally {
      cancelAnimationFrame(pump);
      output.srcObject = null;
      compositor.dispose();
      for (const track of sourceStream.getTracks()) track.stop();
    }
  }, 20_000);
});
