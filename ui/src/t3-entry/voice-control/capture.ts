import { PcmResampler } from '../../t3/base/web/speech/pcmResampler';

declare const sampleRate: number;
declare class AudioWorkletProcessor { readonly port: MessagePort }
declare function registerProcessor(name: string, processor: typeof AudioWorkletProcessor): void;

class WakeCapture extends AudioWorkletProcessor {
  private readonly resample = new PcmResampler(sampleRate);
  private readonly block = new Float32Array(512 * 6);
  private cursor = 0;

  process(inputs: Float32Array[][]) {
    const channel = inputs[0]?.[0];
    if (!channel) return true;
    for (const sample of this.resample.push(channel)) {
      this.block[this.cursor++] = sample;
      if (this.cursor === this.block.length) {
        this.port.postMessage(this.block);
        this.cursor = 0;
      }
    }
    return true;
  }
}
registerProcessor('atelier-voice', WakeCapture);
