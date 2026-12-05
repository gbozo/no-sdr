// ============================================================
// node-sdr — Spectrum Renderer (OffscreenCanvas 2D)
// ============================================================
// Draws the FFT spectrum as a line graph above/below the waterfall.
// Operates entirely in a Web Worker via OffscreenCanvas.
// ============================================================

import { normalizeSpectrumZoom, type WaterfallColorTheme } from '~/shared';
import { getPalette, type Palette } from './palettes.js';

type SpectrumFillMode = 'off' | 'solid' | 'gradient';

function formatTuneFrequency(hz: number): string {
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(4)} GHz`;
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(4)} MHz`;
  if (hz >= 1e3) return `${(hz / 1e3).toFixed(1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

export class SpectrumRenderer {
  private ctx: OffscreenCanvasRenderingContext2D;
  private minDb: number;
  private maxDb: number;
  private accentColor: string;
  private fillColor: string;
  private signalFillColor: string;
  private gridColor: string;
  private ready = false;

  // Waterfall palette, used by the gradient signal-fill mode.
  private palette: Palette = getPalette('turbo');
  private gamma = 1;
  private fillGradient: CanvasGradient | null = null;

  // Peak hold
  private peakHoldEnabled = false;
  private _peakDb: Float32Array | null = null;
  private readonly peakDecayDbPerFrame = 0.4; // dB dropped per frame at 30fps
  private peakDirty = false; // tracks whether peaks need redraw

  // Signal fill (column fill mode)
  private signalFillMode: SpectrumFillMode = 'off';

  // Pause / freeze
  private paused = false;
  private frozenData: Float32Array | null = null;

  // Client-side display smoothing (independent of server-side FFT averaging)
  // 0 = off (raw), 0.4 = medium, 0.7 = slow
  private smoothingAlpha = 0;
  private smoothedDb: Float32Array | null = null;

  // Pre-allocated per-pixel dB buffer — reused every frame to avoid 30Hz allocation
  private _pixelDbBuf: Float32Array | null = null;

  // Noise floor estimation using a rolling minimum window per bin.
  // Tracks the true minimum dB seen in the last ~5 seconds (150 frames at 30fps).
  // Because we take the minimum, signal peaks never raise the floor estimate —
  // the floor only reflects the quietest moments at each frequency.
  // Memory budget: capped at ~4 MB to prevent excessive RAM on high bin counts.
  private noiseFloorEnabled = false;
  private noiseFloorWindow: Float32Array[] | null = null; // circular buffer of frames
  private noiseFloorWindowPos = 0;
  private noiseFloorBins: Float32Array | null = null;     // current per-bin minimum
  private readonly NOISE_FLOOR_MAX_FRAMES = 150;          // ideal frames (~5s at 30fps)
  private readonly NOISE_FLOOR_MAX_BYTES = 4 * 1024 * 1024; // 4 MB memory budget
  private noiseFloorWindowSize = 150;                     // actual window (may be reduced)

  // Zoom viewport — fractions of full bandwidth [0, 1]
  private zoomStart = 0;
  private zoomEnd   = 1;

  // Peak tracker for the frequency tag. The strongest visible bin is sampled at
  // 1 Hz so the tag tracks a stable signal instead of jumping every FFT frame.
  private peakTrackHz = 0;
  private peakTrackSnr = 0;
  private peakTrackValid = false;
  private lastPeakTrackAt = 0;

  get isZoomed(): boolean { return this.zoomStart > 0 || this.zoomEnd < 1; }
  getZoom(): [number, number] { return [this.zoomStart, this.zoomEnd]; }

  /** Pixel bounds of the current tuner passband, zoom-aware. */
  private passbandPixels(
    offset: number,
    bandwidth: number,
    sampleRate: number,
    sideband: 'both' | 'upper' | 'lower' | 'none',
  ): { centerX: number; left: number; right: number } {
    const w = this.canvas.width;
    const span = Math.max(1e-9, this.zoomEnd - this.zoomStart);
    const normFull = (offset / sampleRate) + 0.5;
    const centerX = ((normFull - this.zoomStart) / span) * w;
    const bwPx = ((bandwidth / sampleRate) / span) * w;

    let left: number;
    let right: number;
    if (sideband === 'upper') {
      left = centerX;
      right = centerX + bwPx;
    } else if (sideband === 'lower') {
      left = centerX - bwPx;
      right = centerX;
    } else {
      left = centerX - bwPx / 2;
      right = centerX + bwPx / 2;
    }
    return { centerX, left, right };
  }

  /**
   * Recompute the strongest passband bin from the last drawn pixel buffer.
   * This is the exact value used by the blue frequency tag, so auto-tune and
   * the tag always agree.
   */
  private updatePassbandPeak(
    offset: number,
    bandwidth: number,
    sampleRate: number,
    sideband: 'both' | 'upper' | 'lower' | 'none',
    centerFrequency?: number,
  ): void {
    this.peakTrackValid = false;
    if (centerFrequency == null || !this._pixelDbBuf || sampleRate <= 0) return;

    const w = this.canvas.width;
    const { left, right } = this.passbandPixels(offset, bandwidth, sampleRate, sideband);
    const buf = this._pixelDbBuf;
    const scanStart = Math.max(0, Math.ceil(left));
    const scanEnd = Math.min(w - 1, Math.floor(right));
    if (scanEnd < scanStart) return;

    let maxDb = -Infinity;
    let maxX = scanStart;
    for (let x = scanStart; x <= scanEnd; x++) {
      if (buf[x] > maxDb) {
        maxDb = buf[x];
        maxX = x;
      }
    }

    // Estimate the noise floor from the quiet quartile of the whole view;
    // the peak itself is restricted to the tuner passband above.
    const noiseSamples: number[] = [];
    for (let x = 0; x < w; x += 8) noiseSamples.push(buf[x]);
    noiseSamples.sort((a, b) => a - b);
    const noise = noiseSamples[Math.floor(noiseSamples.length * 0.25)] ?? this.minDb;
    const localSnr = maxDb - noise;
    if (localSnr < 4) return;

    const viewSpan = this.zoomEnd - this.zoomStart;
    const frac = this.zoomStart + (maxX / Math.max(1, w - 1)) * viewSpan;
    this.peakTrackHz = centerFrequency + (frac - 0.5) * sampleRate;
    this.peakTrackSnr = localSnr;
    this.peakTrackValid = true;
  }

  /**
   * Recompute and return the blue tag's passband peak immediately. Used by
   * auto-tune so the dial lands exactly where the tag says the peak is.
   */
  trackPassbandPeak(
    offset: number,
    bandwidth: number,
    sampleRate: number,
    sideband: 'both' | 'upper' | 'lower' | 'none',
    centerFrequency?: number,
  ): { hz: number; snr: number } | null {
    this.updatePassbandPeak(offset, bandwidth, sampleRate, sideband, centerFrequency);
    this.lastPeakTrackAt = performance.now();
    return this.peakTrackValid
      ? { hz: this.peakTrackHz, snr: this.peakTrackSnr }
      : null;
  }

  constructor(
    private canvas: OffscreenCanvas,
    minDb: number = -120,
    maxDb: number = -40,
    accentColor?: string,
  ) {
    this.ctx = canvas.getContext('2d', { alpha: true }) as OffscreenCanvasRenderingContext2D;
    this.minDb = minDb;
    this.maxDb = maxDb;
    this.accentColor = accentColor ?? '#4aa3ff';
    this.fillColor = 'rgba(74,163,255,0.12)';
    this.signalFillColor = 'rgba(74,163,255,0.25)';
    this.gridColor = 'rgba(254, 254, 254, 0.4)';
  }

  /**
   * Vertical palette gradient used by the gradient signal-fill mode.
   * Bottom (minDb) is black; the top (maxDb) is the palette's peak colour.
   * The waterfall's gamma mapping is applied so both views agree.
   */
  private getFillGradient(height: number): CanvasGradient {
    if (this.fillGradient) return this.fillGradient;
    const gradient = this.ctx.createLinearGradient(0, height, 0, 0);
    gradient.addColorStop(0, 'rgb(0,0,0)');
    const steps = 64;
    for (let i = 1; i <= steps; i++) {
      const t = i / steps;
      const idx = Math.max(0, Math.min(255, Math.round(Math.pow(t, this.gamma) * 255)));
      const [r, g, b] = this.palette[idx];
      gradient.addColorStop(t, `rgb(${r},${g},${b})`);
    }
    this.fillGradient = gradient;
    return gradient;
  }

  /**
   * Draw the spectrum for one FFT frame.
   * Throttled to ~30fps to avoid excessive redraws.
   */
  draw(fftData: Float32Array, mobile = false): boolean {
    if (fftData.length === 0 || !this.ready) return false;

    // Pause: freeze on the last frame, stop updating
    if (this.paused) {
      if (!this.frozenData) this.frozenData = new Float32Array(fftData);
      return false; // already drawn frozen frame; nothing to update
    }
    this.frozenData = null;

    // Client-side display smoothing
    let data = fftData;
    if (this.smoothingAlpha > 0) {
      if (!this.smoothedDb || this.smoothedDb.length !== fftData.length) {
        this.smoothedDb = new Float32Array(fftData);
      } else {
        const a = this.smoothingAlpha;
        const b = 1 - a;
        for (let i = 0; i < fftData.length; i++) {
          this.smoothedDb[i] = a * this.smoothedDb[i] + b * fftData[i];
        }
        data = this.smoothedDb;
      }
    } else {
      this.smoothedDb = null;
    }

    const w = this.canvas.width;
    const h = this.canvas.height;
    const ctx = this.ctx;
    const bins = data.length;
    const range = this.maxDb - this.minDb;

    // Clear
    ctx.clearRect(0, 0, w, h);

    // Grid lines (every 10 dB)
    const gridScale = mobile ? 3 : 1;
    ctx.strokeStyle = this.gridColor;
    ctx.lineWidth = 0.4;
    for (let db = Math.ceil(this.minDb / 10) * 10; db <= this.maxDb; db += 10) {
      const y = h - ((db - this.minDb) / range) * h;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }

    // dB labels
    ctx.fillStyle = '#6f7f94';
    ctx.font = `${10 * gridScale}px monospace`;
    ctx.textAlign = 'left';
    for (let db = Math.ceil(this.minDb / 20) * 20; db <= this.maxDb; db += 20) {
      const y = h - ((db - this.minDb) / range) * h;
      ctx.fillText(`${db}`, 4 * gridScale, y - 2 * gridScale);
    }

    // Precompute per-pixel dB values — zoom-aware bin mapping
    const viewStart = this.zoomStart * bins;
    const viewEnd   = this.zoomEnd   * bins;
    const viewBins  = viewEnd - viewStart;

     const pixelDb = (!this._pixelDbBuf || this._pixelDbBuf.length !== w)
      ? (this._pixelDbBuf = new Float32Array(w))
      : this._pixelDbBuf;
    for (let x = 0; x < w; x++) {
      let db: number;
      // Map canvas pixel to bin within the zoom viewport
      const binF = viewStart + (x / (w - 1)) * (viewBins - 1);
      const binsPerPx = viewBins / w;
      if (binsPerPx <= 1) {
        const lo = Math.floor(binF);
        const hi = Math.min(lo + 1, bins - 1);
        const frac = binF - lo;
        db = data[lo] + frac * (data[hi] - data[lo]);
      } else {
        const binStart = Math.max(0, Math.floor(binF));
        const binEnd   = Math.min(bins, Math.floor(binF + binsPerPx));
        db = data[binStart];
        for (let b = binStart + 1; b < binEnd; b++) {
          if (data[b] > db) db = data[b];
        }
      }
      pixelDb[x] = db;
    }

    // Spectrum line + fill
    ctx.beginPath();
    ctx.moveTo(0, h);

    for (let x = 0; x < w; x++) {
      const normalized = (pixelDb[x] - this.minDb) / range;
      const y = h - Math.max(0, Math.min(1, normalized)) * h;
      ctx.lineTo(x, y);
    }

    // Close path for fill
    ctx.lineTo(w, h);
    ctx.closePath();

    if (this.signalFillMode === 'solid') {
      // Column fill: each pixel column filled from bottom to its peak y
      // Uses a brighter accent fill so signals "glow" upward
      ctx.save();
      ctx.fillStyle = this.fillColor;
      ctx.fill(); // keep the dim base fill for the curve shape
      ctx.restore();

      ctx.save();
      ctx.fillStyle = this.signalFillColor;
      for (let x = 0; x < w; x++) {
        const normalized = (pixelDb[x] - this.minDb) / range;
        const y = h - Math.max(0, Math.min(1, normalized)) * h;
        ctx.fillRect(x, y, 1, h - y);
      }
      ctx.restore();
    } else if (this.signalFillMode === 'gradient') {
      // Each column reveals the waterfall palette from black at the bottom to
      // the palette colour at the peak's dB level.
      const gradient = this.getFillGradient(h);
      ctx.save();
      ctx.fillStyle = gradient;
      for (let x = 0; x < w; x++) {
        const normalized = (pixelDb[x] - this.minDb) / range;
        const y = h - Math.max(0, Math.min(1, normalized)) * h;
        ctx.fillRect(x, y, 1, h - y);
      }
      ctx.restore();
    } else {
      // Default: dim fill under the curve path
      ctx.fillStyle = this.fillColor;
      ctx.fill();
    }

    // Draw line on top — the gradient fill already paints the peak edge.
    if (this.signalFillMode !== 'gradient') {
      ctx.beginPath();
      for (let x = 0; x < w; x++) {
        const normalized = (pixelDb[x] - this.minDb) / range;
        const y = h - Math.max(0, Math.min(1, normalized)) * h;
        if (x === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }

      ctx.strokeStyle = this.accentColor;
      ctx.lineWidth = 1;
      ctx.stroke();
    }

    // Peak hold — always track peaks, only draw when enabled
    // Classic peak hold: captures new highs, decays slowly when signal drops
    if (!this._peakDb || this._peakDb.length !== w) {
      this._peakDb = new Float32Array(w).fill(this.minDb);
      this.peakDirty = true;
    }
    // Update peaks: capture new highs, apply slow decay
    for (let x = 0; x < w; x++) {
      if (pixelDb[x] > this._peakDb[x]) {
        this._peakDb[x] = pixelDb[x];
      } else {
        // Slow decay: 0.4 dB per frame (~13 dB/sec at 30fps, ~27 frames to drop 10dB)
        this._peakDb[x] -= this.peakDecayDbPerFrame;
        if (this._peakDb[x] < this.minDb) this._peakDb[x] = this.minDb;
      }
    }
    this.peakDirty = true;

    // Draw peak line only when enabled
    if (this.peakHoldEnabled && this.peakDirty) {
      // Draw peak line — same accent colour, slightly dimmer
      ctx.beginPath();
      for (let x = 0; x < w; x++) {
        const normalized = (this._peakDb[x] - this.minDb) / range;
        const y = h - Math.max(0, Math.min(1, normalized)) * h;
        if (x === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = this.accentColor;
      ctx.globalAlpha = 0.55;
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.globalAlpha = 1;
      this.peakDirty = false;
    }

    // Noise floor — rolling minimum over last ~5s, drawn as a dim dashed line.
    // Uses a circular buffer of frames; the floor per bin is the minimum across
    // all frames in the window. Signal peaks never push the floor up — they
    // simply become the minimum only if the bin is genuinely quiet at that level.
    if (this.noiseFloorEnabled) {
      // Init or resize window buffer when bin count changes
      if (!this.noiseFloorWindow || this.noiseFloorWindow[0].length !== bins) {
        // Compute window size within memory budget: bins * 4 bytes * windowSize <= budget
        this.noiseFloorWindowSize = Math.max(10, Math.min(
          this.NOISE_FLOOR_MAX_FRAMES,
          Math.floor(this.NOISE_FLOOR_MAX_BYTES / (bins * 4)),
        ));
        this.noiseFloorWindow = Array.from(
          { length: this.noiseFloorWindowSize },
          () => new Float32Array(bins).fill(0),
        );
        this.noiseFloorWindowPos = 0;
        this.noiseFloorBins = new Float32Array(bins).fill(0);
        // Seed all slots with current data so the floor is meaningful immediately
        for (const slot of this.noiseFloorWindow) slot.set(data);
      }

      // Write current frame into the circular buffer
      this.noiseFloorWindow[this.noiseFloorWindowPos].set(data);
      this.noiseFloorWindowPos = (this.noiseFloorWindowPos + 1) % this.noiseFloorWindowSize;

      // Recompute per-bin minimum across the whole window.
      // Only recompute every 3 frames to keep CPU cost low (~10fps update rate).
      if (this.noiseFloorWindowPos % 3 === 0) {
        const floor = this.noiseFloorBins!;
        const win = this.noiseFloorWindow;
        const wLen = win.length;
        for (let b = 0; b < bins; b++) {
          let mn = win[0][b];
          for (let f = 1; f < wLen; f++) {
            if (win[f][b] < mn) mn = win[f][b];
          }
          floor[b] = mn;
        }
      }

      // Map per-bin floor to per-pixel using same zoom-aware mapping as pixelDb
      const floor = this.noiseFloorBins!;
      ctx.beginPath();
      for (let x = 0; x < w; x++) {
        const binF = viewStart + (x / (w - 1)) * (viewBins - 1);
        const binsPerPx = viewBins / w;
        let floorDb: number;
        if (binsPerPx <= 1) {
          const lo = Math.floor(binF);
          const hi = Math.min(lo + 1, bins - 1);
          floorDb = floor[lo] + (binF - lo) * (floor[hi] - floor[lo]);
        } else {
          const bs = Math.max(0, Math.floor(binF));
          const be = Math.min(bins, Math.floor(binF + binsPerPx));
          floorDb = floor[bs];
          for (let b = bs + 1; b < be; b++) {
            if (floor[b] < floorDb) floorDb = floor[b];
          }
        }
        const normalized = (floorDb - this.minDb) / range;
        const y = h - Math.max(0, Math.min(1, normalized)) * h;
        if (x === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = '#a855f7';
      ctx.globalAlpha = 0.7;
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;
    }

    return true;
  }

  /**
   * Draw a tuning indicator at the given frequency offset
   */
  drawTuningIndicator(
    offset: number,
    bandwidth: number,
    sampleRate: number,
    sideband: 'both' | 'upper' | 'lower' | 'none' = 'both',
    centerFrequency?: number,
    snr?: number,
    mobile = false,
  ): void {
    if (!this.ready || this.paused) return;

    const w = this.canvas.width;
    const h = this.canvas.height;
    const ctx = this.ctx;

    // Convert frequency offset to canvas pixel — zoom-aware.
    // SSB puts the dial/carrier at one edge of the passband.
    const { centerX, left, right } = this.passbandPixels(offset, bandwidth, sampleRate, sideband);

    // Draw bandwidth rectangle
    ctx.fillStyle = 'rgba(74, 163, 255, 0.22)';
    ctx.fillRect(left, 0, right - left, h);

    // Draw dial / tuning line
    ctx.strokeStyle = 'rgba(255, 0, 255, 0.9)';
    ctx.lineWidth = 1;
    ctx.setLineDash([2, 2]);
    ctx.beginPath();
    ctx.moveTo(centerX, 0);
    ctx.lineTo(centerX, h);
    ctx.stroke();
    ctx.setLineDash([]);

    // Draw bandwidth edges
    ctx.strokeStyle = 'rgba(255, 0, 255, 0.95)';
    ctx.lineWidth = 0.8;
    ctx.beginPath();
    ctx.moveTo(left, 0);
    ctx.lineTo(left, h);
    ctx.moveTo(right, 0);
    ctx.lineTo(right, h);
    ctx.stroke();
    ctx.setLineDash([]);

    // Track the strongest bin inside the tuner passband once per second, then
    // place the frequency tag and arrow at that peak rather than at the dial.
    if (centerFrequency != null && this._pixelDbBuf) {
      const now = performance.now();
      if (now - this.lastPeakTrackAt >= 1000) {
        this.lastPeakTrackAt = now;
        this.updatePassbandPeak(offset, bandwidth, sampleRate, sideband, centerFrequency);
      }
    }

    if (centerFrequency != null) {
      const viewSpan = this.zoomEnd - this.zoomStart;
      const peakFrac = (this.peakTrackHz - centerFrequency) / sampleRate + 0.5;
      const peakX = this.peakTrackValid
        ? ((peakFrac - this.zoomStart) / viewSpan) * w
        : centerX;
      const onScreen = this.peakTrackValid && peakX >= 0 && peakX <= w;

      const tagX = onScreen ? peakX : centerX;
      const tagHz = onScreen ? this.peakTrackHz : centerFrequency + offset;
      const tagSnr = onScreen ? this.peakTrackSnr : (snr ?? 0);
      const snrPart = tagSnr > 0 ? ` +${Math.round(tagSnr)}` : '';
      const text = `${formatTuneFrequency(tagHz)}${snrPart}`;
      const scale = mobile ? 2.5 : 1;
      ctx.font = `bold ${10 * scale}px monospace`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'bottom';
      const textWidth = ctx.measureText(text).width;
      const margin = 4 * scale;
      const labelX = Math.max(textWidth / 2 + margin, Math.min(w - textWidth / 2 - margin, tagX));
      const labelTop = scale;
      const labelHeight = 12 * scale;
      const padX = 3 * scale;

      ctx.fillStyle = 'rgba(0,0,0,0.6)';
      ctx.fillRect(labelX - textWidth / 2 - padX, labelTop, textWidth + padX * 2, labelHeight);
      ctx.fillStyle = '#08a2fb';
      ctx.fillText(text, labelX, labelTop + 11 * scale);

      ctx.beginPath();
      ctx.moveTo(tagX, 18 * scale);
      ctx.lineTo(tagX - 4 * scale, 11 * scale);
      ctx.lineTo(tagX + 4 * scale, 11 * scale);
      ctx.closePath();
      ctx.fill();

      ctx.textBaseline = 'alphabetic';
    }

    const range = this.maxDb - this.minDb;
    // dB labels — larger on mobile where the canvas is DPR-scaled.
    const gridScale = mobile ? 3 : 1;
    ctx.fillStyle = '#ffffff65';
    ctx.font = `${9 * gridScale}px monospace`;
    ctx.textAlign = 'center';

    for (let db = Math.ceil(this.minDb / 20) * 20; db <= this.maxDb; db += 10) {
      const y = h - ((db - this.minDb) / range) * h;
      ctx.fillText(`${db}`, right + 9 * gridScale, y - 2 * gridScale);
    }
  }

  /**
   * Draw the exact RF window consumed by the active digital decoder.
   * Uses absolute offsets from the receiver centre so the range can differ
   * from the demodulator passband (e.g. an FT8 USB window above the dial).
   */
  drawDecoderIndicator(
    startOffset: number,
    endOffset: number,
    sampleRate: number,
  ): void {
    if (!this.ready || this.paused || sampleRate <= 0) return;

    const w = this.canvas.width;
    const h = this.canvas.height;
    const ctx = this.ctx;
    const zoomSpan = this.zoomEnd - this.zoomStart;
    if (zoomSpan <= 0) return;

    const xOf = (offset: number) =>
      (((offset / sampleRate) + 0.5 - this.zoomStart) / zoomSpan) * w;
    const a = xOf(startOffset);
    const b = xOf(endOffset);
    const left = Math.min(a, b);
    const right = Math.max(a, b);
    if (right < 0 || left > w) return;

    ctx.fillStyle = 'rgba(74, 163, 255, 0.12)';
    ctx.fillRect(left, 0, right - left, h);

    ctx.strokeStyle = 'rgba(120, 205, 255, 0.9)';
    ctx.lineWidth = 1;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(left, 0);
    ctx.lineTo(left, h);
    ctx.moveTo(right, 0);
    ctx.lineTo(right, h);
    ctx.stroke();

    // Dashed centre line makes the exact decoder band obvious over the
    // regular demodulator passband indicator.
    const center = (left + right) / 2;
    ctx.strokeStyle = 'rgba(74, 163, 255, 0.7)';
    ctx.setLineDash([2, 4]);
    ctx.beginPath();
    ctx.moveTo(center, 0);
    ctx.lineTo(center, h);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  /**
   * Enable or disable peak hold. Clears the peak buffer when disabled.
   */
  setPause(enabled: boolean): void {
    this.paused = enabled;
    if (!enabled) this.frozenData = null;
  }

  setSmoothing(alpha: number): void {
    this.smoothingAlpha = Math.max(0, Math.min(0.95, alpha));
    this.smoothedDb = null; // reset on change
  }

  setPeakHold(enabled: boolean): void {
    this.peakHoldEnabled = enabled;
    if (!enabled) this._peakDb = null;
  }

  setSignalFill(mode: SpectrumFillMode): void {
    this.signalFillMode = mode === 'solid' || mode === 'gradient' ? mode : 'off';
  }

  /** Use the waterfall's palette for the gradient fill. */
  setWaterfallTheme(theme: string): void {
    this.palette = getPalette(theme as WaterfallColorTheme);
    this.fillGradient = null;
  }

  /** Match the waterfall's contrast curve in the gradient fill. */
  setGamma(gamma: number): void {
    this.gamma = Math.max(0.1, gamma);
    this.fillGradient = null;
  }

  setNoiseFloor(enabled: boolean): void {
    this.noiseFloorEnabled = enabled;
    if (!enabled) {
      this.noiseFloorWindow = null;
      this.noiseFloorBins = null;
      this.noiseFloorWindowPos = 0;
    }
  }

  /**
   * Set the zoom viewport as fractions of the full bandwidth [0, 1].
   * e.g. setZoom(0.25, 0.75) zooms to the centre half of the spectrum.
   */
  setZoom(start: number, end: number): void {
    // Same clamp as the waterfall worker, the store and the click mapping.
    // A narrower minimum here used to stretch this canvas at max zoom.
    [this.zoomStart, this.zoomEnd] = normalizeSpectrumZoom(start, end);
    // Clear peak buffer — pixel-indexed and now stale after zoom change.
    // Noise floor is bin-indexed so it survives zoom changes without reset.
    this._peakDb = null;
  }

  resetZoom(): void {
    this.zoomStart = 0;
    this.zoomEnd   = 1;
    this._peakDb = null;
  }

  /**
   * Update dB range
   */
  setRange(minDb: number, maxDb: number): void {
    this.minDb = minDb;
    this.maxDb = maxDb;
    this.fillGradient = null;
  }

  /**
   * Update accent color (when UI theme changes)
   */
  setAccentColor(color: string): void {
    this.accentColor = color;
    // Parse hex (#rrggbb or #rgb) or rgb(...) into r,g,b components
    // so we can build correct rgba fill strings regardless of format.
    let r = 74, g = 163, b = 255; // fallback cyan
    const hex6 = color.match(/^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i);
    const hex3 = color.match(/^#([0-9a-f])([0-9a-f])([0-9a-f])$/i);
    const rgbM = color.match(/rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)/i);
    if (hex6) {
      r = parseInt(hex6[1], 16); g = parseInt(hex6[2], 16); b = parseInt(hex6[3], 16);
    } else if (hex3) {
      r = parseInt(hex3[1] + hex3[1], 16); g = parseInt(hex3[2] + hex3[2], 16); b = parseInt(hex3[3] + hex3[3], 16);
    } else if (rgbM) {
      r = parseInt(rgbM[1]); g = parseInt(rgbM[2]); b = parseInt(rgbM[3]);
    }
    this.fillColor       = `rgba(${r},${g},${b},0.12)`;
    this.signalFillColor = `rgba(${r},${g},${b},0.25)`;
  }

  /**
   * Resize canvas to given dimensions (already scaled by devicePixelRatio).
   * Called from the worker message handler with CSS-pixel dimensions * dpr.
   */
  resize(width: number, height: number): void {
    if (width < 1 || height < 1) {
      this.ready = false;
      return;
    }

    if (this.canvas.width !== width || this.canvas.height !== height) {
      this.canvas.width = width;
      this.canvas.height = height;
      this._peakDb = null;
      this._pixelDbBuf = null;
      this.fillGradient = null;
    }

    this.ready = true;
  }

  /**
   * Clear the canvas
   */
  clear(): void {
    if (!this.ctx) return;
    this.ctx.fillStyle = '#000';
    this.ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
  }
}
