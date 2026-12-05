// ============================================================
// node-sdr — Client-side spectral noise reduction
// ============================================================
// Decision-directed Wiener noise suppression with a minimum-
// statistics noise floor. Runs on 48 kHz demodulated audio before
// the client audio filters and AGC.
//
// 1024-point real FFT, 75% overlap-add, Hann analysis/synthesis.
// Noise is estimated from the quietest recent sub-windows, which
// avoids the "learn the first 0.5 s as noise" problem of simple
// spectral subtraction while still tracking a changing floor.
// The output is delayed by one FFT frame (~21 ms at 48 kHz).

const FFT_SIZE = 1024;
const HALF = FFT_SIZE / 2;
const BINS = HALF + 1;
const HOP = FFT_SIZE / 4;
const SUBWINDOWS = 4;
const SUB_FRAMES = 32;
const OUT_CAP = 32768;
const OLA_SCALE = 1 / 1.5; // Hann analysis + synthesis at 75% overlap
const NOISE_BIAS = 2.0;
const GAIN_FLOOR = 0.05;

class Radix2Fft {
  readonly n: number;
  private readonly bitrev: Uint16Array;
  private readonly cos: Float32Array;
  private readonly sin: Float32Array;

  constructor(n: number) {
    if ((n & (n - 1)) !== 0) throw new Error('FFT size must be a power of two');
    this.n = n;
    this.bitrev = new Uint16Array(n);
    this.cos = new Float32Array(n / 2);
    this.sin = new Float32Array(n / 2);

    const bits = Math.log2(n);
    for (let i = 0; i < n; i++) {
      let value = i;
      let reversed = 0;
      for (let bit = 0; bit < bits; bit++) {
        reversed = (reversed << 1) | (value & 1);
        value >>= 1;
      }
      this.bitrev[i] = reversed;
    }

    for (let i = 0; i < n / 2; i++) {
      const angle = (-2 * Math.PI * i) / n;
      this.cos[i] = Math.cos(angle);
      this.sin[i] = Math.sin(angle);
    }
  }

  forward(re: Float32Array, im: Float32Array): void {
    const n = this.n;
    for (let i = 0; i < n; i++) {
      const j = this.bitrev[i];
      if (i < j) {
        let t = re[i]; re[i] = re[j]; re[j] = t;
        t = im[i]; im[i] = im[j]; im[j] = t;
      }
    }

    for (let len = 2; len <= n; len <<= 1) {
      const half = len >> 1;
      const step = n / len;
      for (let base = 0; base < n; base += len) {
        for (let j = 0; j < half; j++) {
          const tw = j * step;
          const wr = this.cos[tw];
          const wi = this.sin[tw];
          const a = base + j;
          const b = a + half;
          const vr = re[b] * wr - im[b] * wi;
          const vi = re[b] * wi + im[b] * wr;
          re[b] = re[a] - vr;
          im[b] = im[a] - vi;
          re[a] += vr;
          im[a] += vi;
        }
      }
    }
  }

  inverse(re: Float32Array, im: Float32Array): void {
    const n = this.n;
    for (let i = 0; i < n; i++) im[i] = -im[i];
    this.forward(re, im);
    const inv = 1 / n;
    for (let i = 0; i < n; i++) {
      re[i] *= inv;
      im[i] = -im[i] * inv;
    }
  }
}

export class SpectralNr {
  private readonly fft = new Radix2Fft(FFT_SIZE);
  private readonly window = new Float32Array(FFT_SIZE);

  private readonly inputFrame = new Float32Array(FFT_SIZE);
  private readonly pending = new Float32Array(HOP);
  private pendingLen = 0;
  private samplesFed = 0;

  private readonly ola = new Float32Array(FFT_SIZE);
  private readonly outQueue = new Float32Array(OUT_CAP);
  private outHead = 0;
  private outTail = FFT_SIZE;
  private outCount = FFT_SIZE;

  private readonly re = new Float32Array(FFT_SIZE);
  private readonly im = new Float32Array(FFT_SIZE);
  private readonly power = new Float32Array(BINS);
  private readonly smoothPower = new Float32Array(BINS);
  private readonly minSub = Array.from(
    { length: SUBWINDOWS },
    () => new Float32Array(BINS),
  );
  private readonly prevGain = new Float32Array(BINS);
  private readonly prevPost = new Float32Array(BINS);
  private readonly gainNow = new Float32Array(BINS);
  private readonly gainFreq = new Float32Array(BINS);

  private enabled = false;
  private strength = 0.5;
  private frameCount = 0;
  private noiseSeeded = false;

  constructor() {
    for (let i = 0; i < FFT_SIZE; i++) {
      this.window[i] = 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (FFT_SIZE - 1));
    }
    this.reset();
  }

  setEnabled(enabled: boolean): void {
    if (this.enabled === enabled) return;
    this.enabled = enabled;
    if (enabled) this.reset();
  }

  isEnabled(): boolean {
    return this.enabled;
  }

  /** 0 = bypass, 1 = full suppression. */
  setStrength(strength: number): void {
    this.strength = Math.max(0, Math.min(1, strength));
  }

  /** Clear audio history, noise estimate and overlap-add tail. */
  reset(): void {
    this.inputFrame.fill(0);
    this.pending.fill(0);
    this.pendingLen = 0;
    this.samplesFed = 0;
    this.ola.fill(0);
    this.outQueue.fill(0);
    this.outHead = 0;
    this.outTail = FFT_SIZE;
    this.outCount = FFT_SIZE;
    this.smoothPower.fill(0);
    for (const sub of this.minSub) sub.fill(0);
    this.prevGain.fill(1);
    this.prevPost.fill(1);
    this.gainNow.fill(1);
    this.gainFreq.fill(1);
    this.frameCount = 0;
    this.noiseSeeded = false;
  }

  /**
   * Process mono audio in place. The first output block is delayed by
   * one FFT frame; that delay is part of the spectrum estimate.
   */
  process(samples: Float32Array): void {
    if (!this.enabled) return;

    for (let i = 0; i < samples.length; i++) {
      this.pending[this.pendingLen++] = samples[i];
      if (this.pendingLen < HOP) continue;

      this.inputFrame.copyWithin(0, HOP);
      this.inputFrame.set(this.pending, FFT_SIZE - HOP);
      this.pendingLen = 0;
      this.samplesFed += HOP;
      if (this.samplesFed >= FFT_SIZE) this.processFrame();
    }

    for (let i = 0; i < samples.length; i++) samples[i] = this.popOutput();
  }

  private processFrame(): void {
    const re = this.re;
    const im = this.im;
    const power = this.power;
    const window = this.window;

    for (let i = 0; i < FFT_SIZE; i++) {
      re[i] = this.inputFrame[i] * window[i];
      im[i] = 0;
    }
    this.fft.forward(re, im);

    const smoothPower = this.smoothPower;
    for (let b = 0; b < BINS; b++) {
      power[b] = re[b] * re[b] + im[b] * im[b];
      smoothPower[b] = this.noiseSeeded
        ? smoothPower[b] * 0.7 + power[b] * 0.3
        : power[b];
    }

    if (!this.noiseSeeded) {
      for (const sub of this.minSub) {
        for (let b = 0; b < BINS; b++) sub[b] = smoothPower[b] * 0.25;
      }
      this.noiseSeeded = true;
    }

    // Minimum statistics: four staggered sub-windows. A bin's noise
    // estimate is the quietest smoothed power seen recently, with a
    // bias to compensate for the minimum being below the mean.
    const subIndex = this.frameCount % SUBWINDOWS;
    const subAge = this.frameCount % SUB_FRAMES;
    const sub = this.minSub[subIndex];
    if (subAge === 0) {
      sub.set(smoothPower);
    } else {
      for (let b = 0; b < BINS; b++) {
        if (smoothPower[b] < sub[b]) sub[b] = smoothPower[b];
      }
    }

    const over = 1 + this.strength * 1.5;
    for (let b = 0; b < BINS; b++) {
      let noise = this.minSub[0][b];
      for (let k = 1; k < SUBWINDOWS; k++) {
        const candidate = this.minSub[k][b];
        if (candidate < noise) noise = candidate;
      }
      noise = Math.max(noise * NOISE_BIAS, 1e-12);

      const post = Math.min(power[b] / (noise * over), 1e6);
      const prior = 0.98 * this.prevGain[b] * this.prevGain[b] * this.prevPost[b]
        + 0.02 * Math.max(post - 1, 0);
      const raw = prior / (1 + prior);
      const smoothed = 0.7 * raw + 0.3 * this.prevGain[b];

      this.prevGain[b] = raw;
      this.prevPost[b] = post;
      this.gainNow[b] = Math.max(GAIN_FLOOR, smoothed);
    }

    // Small frequency smoothing softens isolated gain peaks and
    // keeps the residual noise from sounding like chirping.
    for (let b = 0; b < BINS; b++) {
      const left = this.gainNow[b > 0 ? b - 1 : 0];
      const right = this.gainNow[b < BINS - 1 ? b + 1 : BINS - 1];
      this.gainFreq[b] = (left + 2 * this.gainNow[b] + right) * 0.25;
    }

    for (let b = 0; b < BINS; b++) {
      const gain = 1 - this.strength * (1 - this.gainFreq[b]);
      re[b] *= gain;
      im[b] *= gain;
    }

    // Hermitian mirror for the inverse real FFT.
    for (let b = 1; b < HALF; b++) {
      re[FFT_SIZE - b] = re[b];
      im[FFT_SIZE - b] = -im[b];
    }

    this.fft.inverse(re, im);

    const out = this.ola;
    for (let i = 0; i < FFT_SIZE; i++) {
      out[i] += re[i] * window[i] * OLA_SCALE;
    }
    this.pushOutput(out, HOP);
    out.copyWithin(0, HOP);
    out.fill(0, FFT_SIZE - HOP);

    this.frameCount++;
  }

  private pushOutput(source: Float32Array, count: number): void {
    if (this.outCount + count > OUT_CAP) {
      const drop = this.outCount + count - OUT_CAP;
      this.outHead = (this.outHead + drop) % OUT_CAP;
      this.outCount -= drop;
    }
    for (let i = 0; i < count; i++) {
      this.outQueue[this.outTail] = source[i];
      this.outTail = (this.outTail + 1) % OUT_CAP;
      this.outCount++;
    }
  }

  private popOutput(): number {
    if (this.outCount <= 0) return 0;
    const value = this.outQueue[this.outHead];
    this.outHead = (this.outHead + 1) % OUT_CAP;
    this.outCount--;
    return value;
  }
}
