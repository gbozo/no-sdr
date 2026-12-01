// ============================================================
// node-sdr — Audio Engine (Web Audio API + AudioWorklet)
// ============================================================
// Plays raw PCM audio from client-side demodulators.
// Uses AudioWorklet for zero-latency playback.
// Supports both mono and stereo output (for FM stereo).
//
// Audio graph:
//   WorkletNode → StereoPanner (balance) → EQ Low (lowshelf)
//     → EQ Mid (peaking) → EQ High (highshelf)
//     → Compressor (loudness) → GainNode (volume) → destination
// ============================================================

export class AudioEngine {
  private audioCtx: AudioContext | null = null;
  private gainNode: GainNode | null = null;
  private sinkId = '';
  private workletNode: AudioWorkletNode | null = null;
  private pannerNode: StereoPannerNode | null = null;
  private eqLowNode: BiquadFilterNode | null = null;
  private eqLowMidNode: BiquadFilterNode | null = null;
  private eqMidNode: BiquadFilterNode | null = null;
  private eqHighMidNode: BiquadFilterNode | null = null;
  private eqHighNode: BiquadFilterNode | null = null;
  private compressorNode: DynamicsCompressorNode | null = null;
  private loudnessGainNode: GainNode | null = null; // pre-compressor boost for loudness
  private analyserNode: AnalyserNode | null = null;
  // Per-channel analysers for L/R VU meter — fed by a ChannelSplitterNode after gainNode
  private splitterNode: ChannelSplitterNode | null = null;
  private analyserNodeL: AnalyserNode | null = null;
  private analyserNodeR: AnalyserNode | null = null;
  private initialized = false;
  private _loudnessEnabled = false;
  private volume = 1;
  private muted = false;

  // Standalone capture ring — filled by every push call regardless of worklet/AudioContext state.
  // 12s × 48kHz = 576 000 samples. Never decremented by playback.
  private static readonly CAPTURE_CAP = 48000 * 12;
  private captureRing = new Float32Array(AudioEngine.CAPTURE_CAP);
  private capturePos = 0;   // next write position
  private captureLen = 0;   // total samples written, capped at CAPTURE_CAP

  constructor() {}

  /**
   * Initialize the audio context. Must be called from a user gesture.
   */
  async init(): Promise<void> {
    if (this.initialized) return;

    // AudioWorklet requires a secure context (HTTPS or localhost).
    // On plain HTTP over the network, audioCtx.audioWorklet is undefined.
    if (!window.isSecureContext) {
      throw new Error(
        'Audio requires a secure context (HTTPS or localhost). ' +
        'Access the app via HTTPS or set up a reverse proxy with TLS.'
      );
    }

    this.audioCtx = new AudioContext({
      sampleRate: 48000,
    });

    // ---- Create audio nodes ----

    // Volume (master gain, last in chain before destination)
    this.gainNode = this.audioCtx.createGain();

    // Stereo balance (pan)
    this.pannerNode = this.audioCtx.createStereoPanner();
    this.pannerNode.pan.value = 0; // center

    // 5-band EQ
    this.eqLowNode = this.audioCtx.createBiquadFilter();
    this.eqLowNode.type = 'lowshelf';
    this.eqLowNode.frequency.value = 80; // Hz
    this.eqLowNode.gain.value = 0;

    this.eqLowMidNode = this.audioCtx.createBiquadFilter();
    this.eqLowMidNode.type = 'peaking';
    this.eqLowMidNode.frequency.value = 500; // Hz
    this.eqLowMidNode.Q.value = 1.0;
    this.eqLowMidNode.gain.value = 0;

    this.eqMidNode = this.audioCtx.createBiquadFilter();
    this.eqMidNode.type = 'peaking';
    this.eqMidNode.frequency.value = 1500; // Hz
    this.eqMidNode.Q.value = 1.0;
    this.eqMidNode.gain.value = 0;

    this.eqHighMidNode = this.audioCtx.createBiquadFilter();
    this.eqHighMidNode.type = 'peaking';
    this.eqHighMidNode.frequency.value = 4000; // Hz
    this.eqHighMidNode.Q.value = 1.0;
    this.eqHighMidNode.gain.value = 0;

    this.eqHighNode = this.audioCtx.createBiquadFilter();
    this.eqHighNode.type = 'highshelf';
    this.eqHighNode.frequency.value = 12000; // Hz
    this.eqHighNode.gain.value = 0;

    // Loudness: pre-boost gain + compressor
    // When loudness is OFF, compressor has no effect (high threshold)
    // When loudness is ON, compressor squashes dynamics and boost lifts quiet parts
    this.loudnessGainNode = this.audioCtx.createGain();
    this.loudnessGainNode.gain.value = 1.0;

    this.compressorNode = this.audioCtx.createDynamicsCompressor();
    // Default: inactive (very high threshold = no compression)
    this.compressorNode.threshold.value = 0;
    this.compressorNode.knee.value = 40;
    this.compressorNode.ratio.value = 1;
    this.compressorNode.attack.value = 0.003;
    this.compressorNode.release.value = 0.25;

    // ---- Connect the audio graph ----
    // panner → eqLow → eqLowMid → eqMid → eqHighMid → eqHigh → loudnessGain → compressor → gain → analyser → destination
    this.pannerNode.connect(this.eqLowNode);
    this.eqLowNode.connect(this.eqLowMidNode);
    this.eqLowMidNode.connect(this.eqMidNode);
    this.eqMidNode.connect(this.eqHighMidNode);
    this.eqHighMidNode.connect(this.eqHighNode);
    this.eqHighNode.connect(this.loudnessGainNode);
    this.loudnessGainNode.connect(this.compressorNode);
    this.compressorNode.connect(this.gainNode);

    // Analyser taps the final output for the spectrum display
    this.analyserNode = this.audioCtx.createAnalyser();
    this.analyserNode.fftSize = 64;          // 32 bins — we use 16 of them
    this.analyserNode.smoothingTimeConstant = 0.75;
    this.gainNode.connect(this.analyserNode);
    this.gainNode.connect(this.audioCtx.destination);

    // Per-channel L/R analysers for VU meter
    // ChannelSplitter splits stereo gainNode output into separate mono streams
    this.splitterNode = this.audioCtx.createChannelSplitter(2);
    this.analyserNodeL = this.audioCtx.createAnalyser();
    this.analyserNodeL.fftSize = 1024;
    this.analyserNodeL.smoothingTimeConstant = 0.0; // raw, no smoothing — VU uses RMS over window
    this.analyserNodeR = this.audioCtx.createAnalyser();
    this.analyserNodeR.fftSize = 1024;
    this.analyserNodeR.smoothingTimeConstant = 0.0;
    this.gainNode.connect(this.splitterNode);
    this.splitterNode.connect(this.analyserNodeL, 0); // channel 0 = Left
    this.splitterNode.connect(this.analyserNodeR, 1); // channel 1 = Right

    // Register the audio worklet processor with stereo support.
    // Uses a jitter buffer: accumulates samples before starting playback,
    // and smoothly handles underruns/overruns to avoid clicks.
    //
    // Message protocol:
    //   'reset'                          → flush buffer
    //   { left: Float32Array }           → mono (duplicated to both channels)
    //   { left: Float32Array, right: Float32Array } → stereo
    //   Float32Array                     → mono (legacy, duplicated to both)
    const processorCode = `
      class SdrAudioProcessor extends AudioWorkletProcessor {
        constructor() {
          super();
          // Ring buffers: 12 seconds at 48kHz, separate L and R.
          // 12s matches the server-side Opus PCM ring so ADPCM/none and Opus paths
          // both have the same capture window for music identification.
          this.bufferLen = 48000 * 12;
          this.bufferL = new Float32Array(this.bufferLen);
          this.bufferR = new Float32Array(this.bufferLen);
          this.writePos = 0;
          this.readPos = 0;
          this.buffered = 0;

          // Jitter buffer: don't start playing until we have this many samples.
          // 200ms provides headroom for variable IQ chunk sizes and Opus 60ms frames.
          this.minBuffer = 9600; // 200ms at 48kHz
          // Target buffer level for adaptive rate control.
          // The proportional controller always nudges toward this level.
          this.targetBuffer = 9600; // 200ms at 48kHz
          this.playing = false;

          // Fade-in state: ramp from 0 to 1 over fadeInLen samples after playback starts
          this.fadeInRemaining = 0;
          this.fadeInLen = 64; // ~1.3ms ramp — eliminates pop on playback resume

          // Retune crossfade state. Instead of flushing the whole jitter buffer
          // (which zeroed 200ms of audio), a retune trims the backlog and fades
          // the retained tail out while fading the next incoming audio in.
          // tailRemaining counts source samples left in the retained region;
          // writeFadeRemaining is applied to newly written samples.
          this.tailRemaining = 0;
          this.tailFadeOutLen = 0;
          this.writeFadeRemaining = 0;
          this.writeFadeLen = 1;
          // Stay in playing state across a retune: wait for the next packet
          // without the 200ms prefill and without the 3-underrun bail-out.
          this.fastResume = false;
          // Keep the tolerant resume behaviour for ~1s after a retune so a
          // brief jitter burst does not trigger a 200ms re-buffer.
          this.retuneGuard = 0;

          // Underrun detection
          this.underruns = 0;
          // Consecutive underrun counter — only reset playing after 3 in a row
          // to avoid a 200ms silence gap from a single late IQ chunk
          this.consecutiveUnderruns = 0;

          // Proportional controller gain for drift correction.
          // Higher = faster response but more jitter; lower = smoother but slower.
          // 0.002 means: for every 1% deviation from target, adjust by ~0.26 samples/quantum.
          this.driftGain = 0.002;
          // Maximum samples to add/subtract per quantum (caps correction rate at ~1.5%)
          this.maxCorrection = 2;

          this.port.onmessage = (e) => {
            if (e.data === 'reset') {
              // Flush buffer on frequency/mode change
              this.writePos = 0;
              this.readPos = 0;
              this.buffered = 0;
              this.playing = false;
              this.consecutiveUnderruns = 0;
              this.fadeInRemaining = 0;
              this.tailRemaining = 0;
              this.tailFadeOutLen = 0;
              this.writeFadeRemaining = 0;
              this.fastResume = false;
              this.retuneGuard = 0;
              return;
            }

            // Soft retune: trim the backlog and crossfade instead of flushing.
            if (e.data && e.data.type === 'retune') {
              const retain = Math.max(0, Math.round((e.data.retainMs > 0 ? e.data.retainMs : 90) * 48));
              const fade = Math.max(1, Math.round((e.data.fadeMs > 0 ? e.data.fadeMs : 10) * 48));
              this.retuneGuard = 48000; // ~1s of tolerant underrun handling
              if (!this.playing) {
                // Not audible yet: drop stale audio and start on fresh data.
                this.buffered = 0;
                this.readPos = this.writePos;
                this.tailRemaining = 0;
                this.tailFadeOutLen = 0;
                this.fastResume = true;
                return;
              }
              // Only pay the crossfade when there is a real backlog to drop.
              // During a fine-tune drag the buffer is already short, so later
              // retunes leave it alone (and avoid repeated dips).
              if (e.data.trim !== false && this.buffered > retain + fade) {
                const drop = this.buffered - retain;
                this.readPos = (this.readPos + drop) % this.bufferLen;
                this.buffered = retain;
                this.tailRemaining = this.buffered;
                this.tailFadeOutLen = Math.min(this.buffered, fade);
                this.writeFadeLen = fade;
                this.writeFadeRemaining = fade;
                this.fastResume = true;
              }
              return;
            }

            // Exact retune boundary for the IQ/ADPCM path: the server flagged
            // the first frame after switching the NCO. Keep only a short tail
            // of the old frequency, fade it out, and fade the new frame in.
            if (e.data && e.data.type === 'boundary') {
              const fade = Math.max(1, Math.round((e.data.ms > 0 ? e.data.ms : 10) * 48));
              this.retuneGuard = 48000;
              this.writeFadeLen = fade;
              this.writeFadeRemaining = fade;
              if (!this.playing) {
                this.buffered = 0;
                this.readPos = this.writePos;
                this.tailRemaining = 0;
                this.tailFadeOutLen = 0;
                this.fastResume = true;
                return;
              }
              if (this.buffered > fade) {
                const drop = this.buffered - fade;
                this.readPos = (this.readPos + drop) % this.bufferLen;
                this.buffered = fade;
              }
              this.tailRemaining = this.buffered;
              this.tailFadeOutLen = Math.min(this.buffered, fade);
              this.fastResume = true;
              return;
            }

            // Arm a fade-in on the next samples written.
            if (e.data && e.data.type === 'fade-in') {
              const len = Math.max(1, Math.round((e.data.ms > 0 ? e.data.ms : 10) * 48));
              this.writeFadeLen = len;
              this.writeFadeRemaining = len;
              return;
            }

            let left, right;

            if (e.data instanceof Float32Array) {
              // Legacy mono path: Float32Array directly
              left = e.data;
              right = e.data;
            } else if (e.data && e.data.left) {
              // New path: { left, right? }
              left = e.data.left;
              right = e.data.right || e.data.left; // fallback to mono
            } else {
              return;
            }

            const len = left.length;

            // Check for overflow (buffer full) — drop oldest data
            if (this.buffered + len > this.bufferLen - 128) {
              const drop = len + 4800; // drop an extra 100ms to avoid repeated overflow
              this.readPos = (this.readPos + drop) % this.bufferLen;
              this.buffered = Math.max(0, this.buffered - drop);
            }

            // Write samples into ring buffers, applying the retune fade-in to
            // the first samples that follow a trimmed/crossfaded region.
            let wf = this.writeFadeRemaining;
            const wfLen = Math.max(1, this.writeFadeLen);
            for (let i = 0; i < len; i++) {
              let gain = 1;
              if (wf > 0) {
                gain = 1 - wf / wfLen;
                wf--;
              }
              this.bufferL[this.writePos] = left[i] * gain;
              this.bufferR[this.writePos] = right[i] * gain;
              this.writePos = (this.writePos + 1) % this.bufferLen;
            }
            this.writeFadeRemaining = wf;
            this.buffered += len;
          };
        }

        process(inputs, outputs) {
          const outL = outputs[0][0];
          const outR = outputs[0][1];
          if (!outL) return true;
          const len = outL.length; // typically 128

          if (this.retuneGuard > 0) {
            this.retuneGuard = Math.max(0, this.retuneGuard - len);
          }

          // Wait for minimum buffer before starting playback
          if (!this.playing) {
            if (this.buffered >= this.minBuffer) {
              this.playing = true;
              // Arm fade-in to prevent pop when transitioning from silence
              this.fadeInRemaining = this.fadeInLen;
            } else {
              // Silence while buffering
              outL.fill(0);
              if (outR) outR.fill(0);
              return true;
            }
          }

          // Check for underrun
          if (this.buffered < len) {
            outL.fill(0);
            if (outR) outR.fill(0);
            // After a retune we deliberately stay in playing state: the next
            // packet resumes the stream immediately instead of waiting for the
            // 200ms prefill (which is what made tuning feel like a dropout).
            if (this.fastResume || this.retuneGuard > 0) {
              return true;
            }
            this.underruns++;
            this.consecutiveUnderruns++;
            // Only drop back to re-fill mode after 3 consecutive underruns
            // (i.e. ~8ms of silence). A single late IQ chunk must not cause
            // a 200ms hard rebuffer — that produces the audible pop/click.
            if (this.consecutiveUnderruns >= 3) {
              this.playing = false;
              this.consecutiveUnderruns = 0;
            }
            return true;
          }
          // Underrun resolved — reset counter
          this.consecutiveUnderruns = 0;
          this.fastResume = false;

          // ---- Continuous proportional drift correction ----
          // Instead of a dead-zone threshold, always nudge toward targetBuffer.
          // This prevents drift from accumulating silently and then causing a
          // sudden correction glitch every 10-30 seconds.
          const error = (this.buffered - this.targetBuffer) / this.targetBuffer;
          const rawCorrection = error * this.driftGain * len;
          const correction = Math.max(-this.maxCorrection, Math.min(this.maxCorrection, rawCorrection));
          let consume = len + Math.round(correction);

          // Safety: ensure consume is at least 1 and doesn't exceed available
          if (consume < 1) consume = 1;
          if (consume > this.buffered) consume = this.buffered;

          // ---- Read samples with linear interpolation for rate adjustment ----
          // When consume != len, we resample using linear interpolation.
          // This produces a smooth sub-sample correction without discontinuities.
          if (consume === len) {
            // Fast path: 1:1 copy, no resampling needed
            for (let i = 0; i < len; i++) {
              const pos = (this.readPos + i) % this.bufferLen;
              outL[i] = this.bufferL[pos];
              if (outR) outR[i] = this.bufferR[pos];
            }
          } else {
            // Linear interpolation resampling
            const ratio = consume / len;
            for (let i = 0; i < len; i++) {
              const srcF = i * ratio; // fractional source index
              const srcI = Math.floor(srcF);
              const frac = srcF - srcI;

              const idx0 = (this.readPos + Math.min(srcI, consume - 1)) % this.bufferLen;
              const idx1 = (this.readPos + Math.min(srcI + 1, consume - 1)) % this.bufferLen;

              outL[i] = this.bufferL[idx0] * (1 - frac) + this.bufferL[idx1] * frac;
              if (outR) outR[i] = this.bufferR[idx0] * (1 - frac) + this.bufferR[idx1] * frac;
            }
          }
          this.readPos = (this.readPos + consume) % this.bufferLen;
          this.buffered -= consume;

          // ---- Retune fade-out over the retained tail ----
          // The trimmed region ends where the first post-retune samples were
          // written, which have their own fade-in. Ramping the tail down to
          // zero makes the join click-free even across a gap.
          if (this.tailRemaining > 0) {
            const fadeLen = Math.max(1, this.tailFadeOutLen);
            for (let i = 0; i < len && this.tailRemaining > 0; i++) {
              const g = Math.min(1.0, this.tailRemaining / fadeLen);
              outL[i] *= g;
              if (outR) outR[i] *= g;
              this.tailRemaining--;
            }
          }

          // ---- Fade-in ramp after playback resume (prevents pop) ----
          if (this.fadeInRemaining > 0) {
            const startGain = 1.0 - (this.fadeInRemaining / this.fadeInLen);
            for (let i = 0; i < len && this.fadeInRemaining > 0; i++) {
              const gain = startGain + (i + 1) / this.fadeInLen;
              const g = Math.min(1.0, gain);
              outL[i] *= g;
              if (outR) outR[i] *= g;
              this.fadeInRemaining--;
            }
          }

          return true;
        }
      }
      registerProcessor('sdr-audio', SdrAudioProcessor);
    `;

    const blob = new Blob([processorCode], { type: 'application/javascript' });
    const url = URL.createObjectURL(blob);

    try {
      await this.audioCtx.audioWorklet.addModule(url);
      this.workletNode = new AudioWorkletNode(this.audioCtx, 'sdr-audio', {
        outputChannelCount: [2], // stereo output
      });
      // Worklet feeds into the processing chain (starts at panner)
      this.workletNode.connect(this.pannerNode);
      // Ensure context is running before marking initialized.
      // Firefox (Android) may leave AudioContext in 'suspended' state even after
      // a user gesture. Without this, audio_enabled is sent to the server, IQ/Opus
      // data arrives, worklet ring fills for ~12s, then overflows — silence.
      if (this.audioCtx.state !== 'running') {
        await this.audioCtx.resume();
      }
      await this.applySinkId();
      this.initialized = true;
    } finally {
      // Delay revocation: Firefox Android may still reference the blob URL in its
      // worklet thread registry immediately after addModule() resolves.
      // A short delay ensures the module is fully registered before we revoke.
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    }
  }

  /**
   * Push Int16 PCM audio data from the WebSocket (server-side demodulated)
   */
  pushAudio(int16Data: Int16Array): void {
    // Convert Int16 to Float32
    const float32 = new Float32Array(int16Data.length);
    for (let i = 0; i < int16Data.length; i++) {
      float32[i] = int16Data[i] / 32768;
    }
    this.writeCaptureRing(float32);
    if (!this.workletNode) return;
    // Mono → duplicated to both channels by worklet
    // Transfer ownership to worklet thread (zero-copy, reduces GC pressure)
    this.workletNode.port.postMessage({ left: float32 }, [float32.buffer]);
  }

  /**
   * Push mono Float32 audio data from client-side demodulator
   */
  pushDemodulatedAudio(float32Data: Float32Array): void {
    this.writeCaptureRing(float32Data);
    if (!this.workletNode) return;
    // Copy to a fresh buffer for transfer — the source may be a subarray of a
    // reusable pre-allocated buffer that must not be detached.
    const copy = new Float32Array(float32Data.length);
    for (let i = 0; i < float32Data.length; i++) {
      const v = float32Data[i];
      // Sanitize: clamp and replace NaN/Infinity to prevent biquad instability
      copy[i] = (v !== v || v === Infinity || v === -Infinity) ? 0
        : v > 1.0 ? 1.0 : v < -1.0 ? -1.0 : v;
    }
    // Transfer ownership to worklet thread (zero-copy)
    this.workletNode.port.postMessage({ left: copy }, [copy.buffer]);
  }

  /**
   * Push stereo Float32 audio data from client-side demodulator (e.g., WFM stereo)
   */
  pushStereoAudio(left: Float32Array, right: Float32Array): void {
    // Capture mono downmix (L+R)*0.5 into the capture ring
    const mono = new Float32Array(left.length);
    for (let i = 0; i < left.length; i++) mono[i] = (left[i] + right[i]) * 0.5;
    this.writeCaptureRing(mono);
    if (!this.workletNode) return;
    // Copy to fresh buffers for transfer — sources may be subarrays of reusable
    // pre-allocated demodulator buffers that must not be detached.
    const leftCopy = new Float32Array(left.length);
    const rightCopy = new Float32Array(right.length);
    for (let i = 0; i < left.length; i++) {
      const v = left[i];
      leftCopy[i] = (v !== v || v === Infinity || v === -Infinity) ? 0
        : v > 1.0 ? 1.0 : v < -1.0 ? -1.0 : v;
    }
    for (let i = 0; i < right.length; i++) {
      const v = right[i];
      rightCopy[i] = (v !== v || v === Infinity || v === -Infinity) ? 0
        : v > 1.0 ? 1.0 : v < -1.0 ? -1.0 : v;
    }
    // Transfer ownership to worklet thread (zero-copy)
    this.workletNode.port.postMessage({ left: leftCopy, right: rightCopy }, [leftCopy.buffer, rightCopy.buffer]);
  }

  /**
   * Reset the audio buffer (call on frequency/mode change to flush stale data)
   */
  resetBuffer(): void {
    // Flush the capture ring so identify doesn't see audio from the old frequency
    this.capturePos = 0;
    this.captureLen = 0;
    if (this.workletNode) {
      this.workletNode.port.postMessage('reset');
    }
  }

  /**
   * Clear the standalone capture ring without touching playback. Used on a
   * retune so music identification does not see audio from the old frequency.
   */
  resetCapture(): void {
    this.capturePos = 0;
    this.captureLen = 0;
  }

  /**
   * Soft retune: keep playback running, trim the backlog to `retainMs`, and
   * crossfade over the dropped audio instead of flushing the jitter buffer.
   * The capture ring is left intact so identify still has its history.
   */
  retune(opts?: { retainMs?: number; fadeMs?: number; trim?: boolean }): void {
    if (!this.workletNode) return;
    this.workletNode.port.postMessage({
      type: 'retune',
      retainMs: opts?.retainMs ?? 90,
      fadeMs: opts?.fadeMs ?? 10,
      trim: opts?.trim !== false,
    });
  }

  /**
   * Trim to the exact server-side retune boundary and crossfade. Used on the
   * IQ/ADPCM path, where the client demodulates and the server flags the first
   * frame after the NCO switch.
   */
  retuneBoundary(ms = 10): void {
    if (!this.workletNode) return;
    this.workletNode.port.postMessage({ type: 'boundary', ms });
  }

  /**
   * Capture the last `secs` seconds of audio from the standalone ring buffer.
   * Works regardless of whether the Web Audio context / worklet is active.
   * Returns a mono Float32Array at 48kHz, or null if nothing has been buffered yet.
   */
  captureAudio(secs = 10): Promise<Float32Array | null> {
    const cap = AudioEngine.CAPTURE_CAP;
    const want = Math.min(secs * 48000, this.captureLen, cap);
    if (want === 0) return Promise.resolve(null);
    const out = new Float32Array(want);
    const startPos = (this.capturePos - want + cap) % cap;
    for (let i = 0; i < want; i++) {
      out[i] = this.captureRing[(startPos + i) % cap];
    }
    return Promise.resolve(out);
  }

  /** Write mono samples into the standalone capture ring. */
  private writeCaptureRing(samples: Float32Array): void {
    const cap = AudioEngine.CAPTURE_CAP;
    for (let i = 0; i < samples.length; i++) {
      this.captureRing[this.capturePos] = samples[i];
      this.capturePos = (this.capturePos + 1) % cap;
    }
    if (this.captureLen < cap) {
      this.captureLen = Math.min(this.captureLen + samples.length, cap);
    }
  }

  /**
   * Set volume (0.0 - 1.0)
   */
  setVolume(volume: number): void {
    this.volume = Math.max(0, Math.min(1, volume));
    if (this.gainNode && this.audioCtx) {
      this.gainNode.gain.setValueAtTime(
        this.muted ? 0 : this.volume,
        this.audioCtx.currentTime,
      );
    }
  }

  /**
   * Mute / unmute. Unmuting restores the current volume, not full scale.
   */
  setMuted(muted: boolean): void {
    this.muted = muted;
    if (this.gainNode && this.audioCtx) {
      this.gainNode.gain.setValueAtTime(
        muted ? 0 : this.volume,
        this.audioCtx.currentTime,
      );
    }
  }

  /**
   * Set stereo balance (-1.0 = full left, 0 = center, +1.0 = full right)
   */
  setBalance(value: number): void {
    if (this.pannerNode && this.audioCtx) {
      const clamped = Math.max(-1, Math.min(1, value));
      this.pannerNode.pan.setValueAtTime(clamped, this.audioCtx.currentTime);
    }
  }

  /**
   * Set 5-band equalizer gains (in dB, typically -12 to +12)
   */
  setEqLow(dB: number): void {
    if (this.eqLowNode && this.audioCtx) {
      this.eqLowNode.gain.setValueAtTime(
        Math.max(-12, Math.min(12, dB)),
        this.audioCtx.currentTime,
      );
    }
  }

  setEqLowMid(dB: number): void {
    if (this.eqLowMidNode && this.audioCtx) {
      this.eqLowMidNode.gain.setValueAtTime(
        Math.max(-12, Math.min(12, dB)),
        this.audioCtx.currentTime,
      );
    }
  }

  setEqMid(dB: number): void {
    if (this.eqMidNode && this.audioCtx) {
      this.eqMidNode.gain.setValueAtTime(
        Math.max(-12, Math.min(12, dB)),
        this.audioCtx.currentTime,
      );
    }
  }

  setEqHighMid(dB: number): void {
    if (this.eqHighMidNode && this.audioCtx) {
      this.eqHighMidNode.gain.setValueAtTime(
        Math.max(-12, Math.min(12, dB)),
        this.audioCtx.currentTime,
      );
    }
  }

  setEqHigh(dB: number): void {
    if (this.eqHighNode && this.audioCtx) {
      this.eqHighNode.gain.setValueAtTime(
        Math.max(-12, Math.min(12, dB)),
        this.audioCtx.currentTime,
      );
    }
  }

  /**
   * Enable/disable loudness enhancement.
   * When ON: applies dynamic compression + bass/treble boost to make
   * quiet signals more audible and flatten volume peaks.
   * When OFF: compressor is effectively bypassed (ratio=1, threshold=0).
   */
  setLoudness(enabled: boolean): void {
    this._loudnessEnabled = enabled;
    if (!this.compressorNode || !this.loudnessGainNode || !this.audioCtx) return;

    const t = this.audioCtx.currentTime;

    if (enabled) {
      // Aggressive compression: squash dynamic range
      this.compressorNode.threshold.setValueAtTime(-30, t);
      this.compressorNode.knee.setValueAtTime(10, t);
      this.compressorNode.ratio.setValueAtTime(8, t);
      this.compressorNode.attack.setValueAtTime(0.003, t);
      this.compressorNode.release.setValueAtTime(0.15, t);
      // Pre-boost to drive signals into the compressor
      this.loudnessGainNode.gain.setValueAtTime(1.8, t); // ~5 dB
    } else {
      // Bypass: no compression
      this.compressorNode.threshold.setValueAtTime(0, t);
      this.compressorNode.knee.setValueAtTime(40, t);
      this.compressorNode.ratio.setValueAtTime(1, t);
      this.compressorNode.attack.setValueAtTime(0.003, t);
      this.compressorNode.release.setValueAtTime(0.25, t);
      // No pre-boost
      this.loudnessGainNode.gain.setValueAtTime(1.0, t);
    }
  }

  /**
   * Get whether loudness is currently enabled
   */
  get loudnessEnabled(): boolean {
    return this._loudnessEnabled;
  }

  /**
   * Resume audio context (needed after user gesture)
   */
  async resume(): Promise<void> {
    if (this.audioCtx?.state === 'suspended') {
      await this.audioCtx.resume();
    }
    await this.applySinkId();
  }

  /** Apply the preferred output device to the current context, if any. */
  private async applySinkId(): Promise<void> {
    if (!this.sinkId || !this.audioCtx) return;
    try {
      const ctx = this.audioCtx as AudioContext & { setSinkId?: (id: string) => Promise<void> };
      await ctx.setSinkId?.(this.sinkId);
    } catch {
      /* device unavailable — keep the default output */
    }
  }

  get isInitialized(): boolean {
    return this.initialized;
  }

  getAnalyser(): AnalyserNode | null {
    return this.analyserNode;
  }

  /** Returns [leftAnalyser, rightAnalyser] for per-channel VU metering. Both null until initialized. */
  getAnalysersLR(): [AnalyserNode | null, AnalyserNode | null] {
    return [this.analyserNodeL, this.analyserNodeR];
  }

  /**
   * Create a dedicated analyser tap on the final audio output.
   *
   * The scope needs a long time-domain window and a configurable FFT without
   * disturbing the VU meters' fixed 1024-sample analysers.
   */
  createAnalyser(fftSize: number): AnalyserNode | null {
    if (!this.audioCtx || !this.gainNode) return null;
    const analyser = this.audioCtx.createAnalyser();
    analyser.fftSize = Math.max(256, Math.min(32768, fftSize));
    analyser.smoothingTimeConstant = 0;
    this.gainNode.connect(analyser);
    return analyser;
  }

  releaseAnalyser(analyser: AnalyserNode): void {
    try {
      this.gainNode?.disconnect(analyser);
    } catch {
      /* already disconnected */
    }
  }

  /** True when this browser can route an AudioContext to a chosen output. */
  supportsOutputSelection(): boolean {
    return typeof AudioContext !== 'undefined' && 'setSinkId' in AudioContext.prototype;
  }

  /**
   * Choose the audio output. Safe before audio initialization: the id is kept
   * and applied when the AudioContext is created.
   */
  async setOutputDevice(deviceId: string): Promise<boolean> {
    if (!this.supportsOutputSelection()) return false;
    const previous = this.sinkId;
    this.sinkId = deviceId;
    if (!this.audioCtx) return true;
    try {
      const ctx = this.audioCtx as AudioContext & { setSinkId: (id: string) => Promise<void> };
      await ctx.setSinkId(deviceId || '');
      return true;
    } catch {
      this.sinkId = previous;
      return false;
    }
  }

  /**
   * Tap the audio before the master volume/mute, for speech-to-text.
   * Returns a disposer, or null until audio has been initialized.
   */
  createPcmTap(onSamples: (samples: Float32Array, sampleRate: number) => void): (() => void) | null {
    if (!this.audioCtx || !this.compressorNode) return null;
    const ctx = this.audioCtx;
    const processor = ctx.createScriptProcessor(4096, 1, 1);
    const sink = ctx.createGain();
    sink.gain.value = 0;
    processor.onaudioprocess = (e) => {
      const input = e.inputBuffer.getChannelData(0);
      onSamples(new Float32Array(input), ctx.sampleRate);
    };
    this.compressorNode.connect(processor);
    processor.connect(sink);
    sink.connect(ctx.destination);
    return () => {
      processor.onaudioprocess = null;
      try { this.compressorNode?.disconnect(processor); } catch { /* already gone */ }
      try { processor.disconnect(); } catch { /* already gone */ }
      try { sink.disconnect(); } catch { /* already gone */ }
    };
  }

  getCompressor(): DynamicsCompressorNode | null {
    return this.compressorNode;
  }

  /**
   * Clean up
   */
  destroy(): void {
    this.workletNode?.disconnect();
    this.pannerNode?.disconnect();
    this.eqLowNode?.disconnect();
    this.eqLowMidNode?.disconnect();
    this.eqMidNode?.disconnect();
    this.eqHighMidNode?.disconnect();
    this.eqHighNode?.disconnect();
    this.loudnessGainNode?.disconnect();
    this.compressorNode?.disconnect();
    this.gainNode?.disconnect();
    this.splitterNode?.disconnect();
    this.audioCtx?.close();
    this.initialized = false;
  }
}
