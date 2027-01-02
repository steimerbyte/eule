// AudioWorklet processor: resamples the microphone signal to 16 kHz mono s16le
// and posts 40 ms frames (640 samples = 1280 bytes) as transferable ArrayBuffers.
const TARGET_RATE = 16000;
const FRAME_SAMPLES = 640;

class PcmS16leWorklet extends AudioWorkletProcessor {
  constructor() {
    super();
    this.step = sampleRate / TARGET_RATE;
    this.position = 0;
    this.hasCarry = false;
    this.carry = 0;
    this.frame = new Int16Array(FRAME_SAMPLES);
    this.frameLength = 0;
    this.port.onmessage = (event) => {
      if (event.data?.type === 'flush') {
        this.postFinalFrame();
        this.port.postMessage({ type: 'flushed' });
      }
    };
  }

  emitSample(value) {
    const clamped = Math.max(-1, Math.min(1, value));
    this.frame[this.frameLength] = clamped < 0
      ? Math.round(clamped * 32768)
      : Math.round(clamped * 32767);
    this.frameLength += 1;
    if (this.frameLength === FRAME_SAMPLES) {
      const out = this.frame;
      this.frame = new Int16Array(FRAME_SAMPLES);
      this.frameLength = 0;
      this.port.postMessage(out.buffer, [out.buffer]);
    }
  }

  postFinalFrame() {
    if (this.frameLength === 0) return;
    // Pad the final partial frame to 40 ms so every binary WS frame is 1280 bytes.
    const padded = new Int16Array(FRAME_SAMPLES);
    padded.set(this.frame.subarray(0, this.frameLength));
    this.frame = new Int16Array(FRAME_SAMPLES);
    this.frameLength = 0;
    this.port.postMessage({ type: 'flush-frame', buffer: padded.buffer }, [padded.buffer]);
  }

  process(inputs) {
    const input = inputs[0]?.[0];
    if (!input || input.length === 0) return true;
    const length = input.length;
    const step = this.step;
    let pos = this.position;
    while (pos < length - 1) {
      let sample;
      if (pos < 0) {
        const frac = pos + 1;
        sample = this.hasCarry ? this.carry + (input[0] - this.carry) * frac : input[0];
      } else {
        const index = Math.floor(pos);
        const frac = pos - index;
        sample = input[index] + (input[index + 1] - input[index]) * frac;
      }
      this.emitSample(sample);
      pos += step;
    }
    this.position = pos - length;
    this.carry = input[length - 1];
    this.hasCarry = true;
    return true;
  }
}

registerProcessor('eule-pcm-s16le-16k', PcmS16leWorklet);
