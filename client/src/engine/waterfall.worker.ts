// ============================================================
// node-sdr — Waterfall Worker (OffscreenCanvas)
// ============================================================
// Owns the WaterfallRenderer entirely inside a Worker.
// The main thread transfers OffscreenCanvas control once at init;
// after that all draw calls happen here, freeing the main thread
// from getImageData/putImageData/palette-lookup work.
//
// Message protocol (main → worker):
//
//   { type: 'init', canvas: OffscreenCanvas,
//     width: number, height: number,
//     theme: WaterfallColorTheme, minDb: number, maxDb: number, gamma: number }
//     (canvas is transferred)
//
//   { type: 'frame', fftData: Float32Array }   (fftData transferred)
//
//   { type: 'prefill', frames: Float32Array[] }
//
//   { type: 'set-range', minDb: number, maxDb: number }
//   { type: 'set-theme', theme: WaterfallColorTheme }
//   { type: 'set-gamma', gamma: number }
//   { type: 'set-zoom',  start: number, end: number }
//   { type: 'reset-zoom' }
//   { type: 'resize', width: number, height: number }
//   { type: 'clear' }
// ============================================================

import { normalizeSpectrumZoom, type WaterfallColorTheme } from '~/shared';

// ---- Inline palette (no DOM import needed) ----

type PaletteEntry = [number, number, number];
type Palette = PaletteEntry[];

interface ColorStop { pos: number; rgb: [number, number, number] }

const THEME_STOPS: Record<WaterfallColorTheme, ColorStop[]> = {
  turbo: [
    { pos: 0.00, rgb: [48, 18, 59] },
    { pos: 0.10, rgb: [65, 69, 171] },
    { pos: 0.20, rgb: [70, 117, 237] },
    { pos: 0.30, rgb: [57, 162, 252] },
    { pos: 0.40, rgb: [27, 207, 212] },
    { pos: 0.50, rgb: [36, 236, 166] },
    { pos: 0.60, rgb: [97, 252, 108] },
    { pos: 0.70, rgb: [164, 252, 59] },
    { pos: 0.80, rgb: [209, 232, 52] },
    { pos: 0.90, rgb: [243, 198, 58] },
    { pos: 0.95, rgb: [254, 155, 45] },
    { pos: 1.00, rgb: [122, 4, 2] },
  ],
  viridis: [
    { pos: 0.00, rgb: [68, 1, 84] },
    { pos: 0.13, rgb: [72, 40, 120] },
    { pos: 0.25, rgb: [62, 73, 137] },
    { pos: 0.38, rgb: [49, 104, 142] },
    { pos: 0.50, rgb: [38, 130, 142] },
    { pos: 0.63, rgb: [31, 158, 137] },
    { pos: 0.75, rgb: [53, 183, 121] },
    { pos: 0.88, rgb: [110, 206, 88] },
    { pos: 1.00, rgb: [253, 231, 37] },
  ],
  classic: [
    { pos: 0.00, rgb: [0, 0, 0] },
    { pos: 0.15, rgb: [0, 0, 128] },
    { pos: 0.30, rgb: [0, 0, 255] },
    { pos: 0.50, rgb: [0, 255, 255] },
    { pos: 0.70, rgb: [255, 255, 0] },
    { pos: 0.85, rgb: [255, 128, 0] },
    { pos: 0.95, rgb: [255, 0, 0] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  grayscale: [
    { pos: 0.00, rgb: [0, 0, 0] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  hot: [
    { pos: 0.00, rgb: [0, 0, 0] },
    { pos: 0.25, rgb: [128, 0, 0] },
    { pos: 0.50, rgb: [255, 0, 0] },
    { pos: 0.75, rgb: [255, 200, 0] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  ocean: [
    { pos: 0.00, rgb: [0, 0, 80] },
    { pos: 0.15, rgb: [0, 50, 160] },
    { pos: 0.30, rgb: [0, 120, 200] },
    { pos: 0.50, rgb: [0, 180, 210] },
    { pos: 0.70, rgb: [100, 220, 230] },
    { pos: 0.85, rgb: [180, 240, 250] },
    { pos: 1.00, rgb: [240, 250, 255] },
  ],
  inferno: [
    { pos: 0.00, rgb: [0, 0, 4] },
    { pos: 0.15, rgb: [69, 24, 87] },
    { pos: 0.30, rgb: [133, 54, 120] },
    { pos: 0.45, rgb: [188, 55, 76] },
    { pos: 0.60, rgb: [227, 117, 48] },
    { pos: 0.75, rgb: [249, 193, 60] },
    { pos: 0.90, rgb: [252, 254, 164] },
    { pos: 1.00, rgb: [255, 255, 200] },
  ],
  magma: [
    { pos: 0.00, rgb: [0, 0, 4] },
    { pos: 0.15, rgb: [64, 37, 90] },
    { pos: 0.30, rgb: [140, 58, 115] },
    { pos: 0.45, rgb: [186, 73, 103] },
    { pos: 0.60, rgb: [224, 109, 67] },
    { pos: 0.75, rgb: [252, 164, 56] },
    { pos: 0.90, rgb: [252, 223, 148] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  plasma: [
    { pos: 0.00, rgb: [4, 6, 68] },
    { pos: 0.15, rgb: [68, 36, 131] },
    { pos: 0.30, rgb: [120, 42, 164] },
    { pos: 0.45, rgb: [162, 63, 144] },
    { pos: 0.60, rgb: [195, 99, 107] },
    { pos: 0.75, rgb: [222, 148, 73] },
    { pos: 0.90, rgb: [247, 211, 66] },
    { pos: 1.00, rgb: [252, 253, 85] },
  ],
  fire: [
    { pos: 0.00, rgb: [0, 0, 0] },
    { pos: 0.20, rgb: [64, 0, 0] },
    { pos: 0.40, rgb: [180, 0, 0] },
    { pos: 0.55, rgb: [255, 80, 0] },
    { pos: 0.70, rgb: [255, 160, 0] },
    { pos: 0.85, rgb: [255, 240, 80] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  radio: [
    { pos: 0.00, rgb: [8, 24, 32] },
    { pos: 0.20, rgb: [24, 80, 120] },
    { pos: 0.40, rgb: [32, 140, 140] },
    { pos: 0.60, rgb: [80, 200, 120] },
    { pos: 0.80, rgb: [200, 220, 80] },
    { pos: 0.95, rgb: [255, 220, 100] },
    { pos: 1.00, rgb: [255, 255, 200] },
  ],
  // Neon: near-black low end, dense cyan detail through the upper range,
  // then a magenta/white hot peak.
  neon: [
    { pos: 0.00, rgb: [0, 0, 0] },
    { pos: 0.12, rgb: [0, 10, 24] },
    { pos: 0.24, rgb: [0, 24, 48] },
    { pos: 0.36, rgb: [0, 44, 82] },
    { pos: 0.47, rgb: [0, 64, 108] },
    { pos: 0.56, rgb: [0, 85, 138] },
    { pos: 0.64, rgb: [0, 105, 163] },
    { pos: 0.71, rgb: [0, 128, 190] },
    { pos: 0.77, rgb: [0, 154, 215] },
    { pos: 0.82, rgb: [0, 179, 232] },
    { pos: 0.86, rgb: [0, 200, 245] },
    { pos: 0.895, rgb: [0, 216, 250] },
    { pos: 0.91, rgb: [70, 245, 255] },
    { pos: 0.925, rgb: [180, 150, 255] },
    { pos: 0.94, rgb: [255, 80, 228] },
    { pos: 0.955, rgb: [255, 150, 240] },
    { pos: 0.975, rgb: [255, 220, 255] },
    { pos: 1.00, rgb: [255, 255, 255] },
  ],
  // Custom SDR palette: black → blue → cyan → yellow → red
  sdr: [
    { pos: 0.00, rgb: [0, 0, 8] },
    { pos: 0.10, rgb: [0, 0, 64] },
    { pos: 0.20, rgb: [0, 48, 128] },
    { pos: 0.30, rgb: [0, 96, 192] },
    { pos: 0.40, rgb: [0, 160, 220] },
    { pos: 0.50, rgb: [0, 200, 180] },
    { pos: 0.60, rgb: [80, 220, 120] },
    { pos: 0.70, rgb: [180, 220, 40] },
    { pos: 0.80, rgb: [255, 200, 0] },
    { pos: 0.90, rgb: [255, 120, 0] },
    { pos: 0.95, rgb: [255, 60, 0] },
    { pos: 1.00, rgb: [255, 0, 0] },
  ],
};

function buildPalette(stops: ColorStop[]): Palette {
  const palette: Palette = new Array(256);
  for (let i = 0; i < 256; i++) {
    const pos = i / 255;
    let lower = stops[0];
    let upper = stops[stops.length - 1];
    for (let s = 0; s < stops.length - 1; s++) {
      if (pos >= stops[s].pos && pos <= stops[s + 1].pos) {
        lower = stops[s];
        upper = stops[s + 1];
        break;
      }
    }
    const range = upper.pos - lower.pos;
    const t = range === 0 ? 0 : (pos - lower.pos) / range;
    palette[i] = [
      Math.round(lower.rgb[0] + t * (upper.rgb[0] - lower.rgb[0])),
      Math.round(lower.rgb[1] + t * (upper.rgb[1] - lower.rgb[1])),
      Math.round(lower.rgb[2] + t * (upper.rgb[2] - lower.rgb[2])),
    ];
  }
  return palette;
}

const paletteCache = new Map<WaterfallColorTheme, Palette>();
function getPalette(theme: WaterfallColorTheme): Palette {
  let p = paletteCache.get(theme);
  if (!p) { p = buildPalette(THEME_STOPS[theme]); paletteCache.set(theme, p); }
  return p;
}

// ---- Worker state ----

let ctx: OffscreenCanvasRenderingContext2D | null = null;
let w = 0;
let h = 0;
let minDb = -60;
let maxDb = -10;
let gamma = 1.0;
let palette: Palette = getPalette('turbo');
let zoomStart = 0;
let zoomEnd = 1;
let rowImageData: ImageData | null = null;

// Sharp settled-view overlay. The base canvas is the full-span, CSS-zoomed
// bitmap; this second canvas is rendered at display resolution for the current
// zoom window and only shown once the view stops moving.
let dctx: OffscreenCanvasRenderingContext2D | null = null;
let dw = 0;
let dh = 0;
let detailActive = false;
let detailStart = 0;
let detailEnd = 1;
let detailRowImageData: ImageData | null = null;

// Quantized FFT-bin ring for the sharp overlay. One byte per bin, sized to the
// visible detail height (byte-capped so huge FFT sizes stay bounded). This is
// what lets a settled view be redrawn sharply from history, not just from the
// base canvas pixels.
const RING_MIN_DB = -140;
const RING_MAX_DB = 10;
const RING_RANGE = RING_MAX_DB - RING_MIN_DB;
const RING_MAX_BYTES = 64 * 1024 * 1024;
let ringData: Uint8Array | null = null;
let ringBins = 0;
let ringCapacity = 0;
let ringHead = 0;
let ringCount = 0;

function ensureRing(rows: number, bins: number): void {
  if (!(bins > 0)) return;
  const cap = Math.max(
    1,
    Math.min(Math.max(1, Math.floor(rows)), Math.floor(RING_MAX_BYTES / bins) || 1),
  );
  if (cap === ringCapacity && bins === ringBins) return;
  ringCapacity = cap;
  ringBins = bins;
  ringData = new Uint8Array(cap * bins);
  ringHead = 0;
  ringCount = 0;
}

function pushRing(fftData: Float32Array): void {
  if (!dctx) return;
  ensureRing(dh, fftData.length);
  if (!ringData || ringBins === 0) return;
  const off = ringHead * ringBins;
  const inv = 255 / RING_RANGE;
  for (let i = 0; i < ringBins; i++) {
    let t = (fftData[i] - RING_MIN_DB) * inv;
    t = t < 0 ? 0 : t > 255 ? 255 : t;
    ringData[off + i] = Math.round(t);
  }
  ringHead = (ringHead + 1) % ringCapacity;
  if (ringCount < ringCapacity) ringCount++;
}

// Pan snapshot — preserves full-view waterfall during pan for stale display
let panSnapshot: OffscreenCanvas | null = null;

// No render throttle: every frame is drawn. The server's frame rate is the
// only limit; dropping rows here would compress the waterfall time axis.

// ---- Draw helpers ----

function drawRow(fftData: Float32Array): void {
  if (!ctx || fftData.length === 0 || w < 1 || h < 2) return;

  const range = maxDb - minDb;
  if (range === 0) return;

  // Keep quantized history for the sharp settled-view overlay.
  pushRing(fftData);

  // GPU-side scroll (avoids CPU readback of entire canvas)
  ctx.drawImage(ctx.canvas, 0, 1);

  // Build new top row
  if (!rowImageData || rowImageData.width !== w) {
    rowImageData = ctx.createImageData(w, 1);
  }

  const pixels = rowImageData.data;
  const bins = fftData.length;
  const viewStart = zoomStart * bins;
  const viewEnd   = zoomEnd   * bins;
  const viewBins  = viewEnd - viewStart;
  const binsPerPx = viewBins / w;

  for (let x = 0; x < w; x++) {
    const binF = viewStart + (x / (w - 1)) * (viewBins - 1);
    let db: number;
    if (binsPerPx <= 1) {
      const lo = Math.floor(binF);
      const hi = Math.min(lo + 1, bins - 1);
      db = fftData[lo] + (binF - lo) * (fftData[hi] - fftData[lo]);
    } else {
      const bs = Math.max(0, Math.floor(binF));
      const be = Math.min(bins, Math.ceil(binF + binsPerPx));
      db = fftData[bs];
      for (let b = bs + 1; b < be; b++) if (fftData[b] > db) db = fftData[b];
    }

    const normalized = (db - minDb) / range;
    const palIdx = Math.max(0, Math.min(255, Math.round(Math.pow(Math.max(0, normalized), gamma) * 255)));
    const color  = palette[palIdx];
    const offset = x * 4;
    pixels[offset]     = color[0];
    pixels[offset + 1] = color[1];
    pixels[offset + 2] = color[2];
    pixels[offset + 3] = 255;
  }

  ctx.putImageData(rowImageData, 0, 0);

  if (detailActive) drawDetailRow(fftData);
}

/** Overlay row at display resolution for the settled view window. */
function drawDetailRow(fftData: Float32Array): void {
  if (!dctx || fftData.length === 0 || dw < 1 || dh < 2) return;

  const range = maxDb - minDb;
  if (range === 0) return;

  dctx.drawImage(dctx.canvas, 0, 1);

  if (!detailRowImageData || detailRowImageData.width !== dw) {
    detailRowImageData = dctx.createImageData(dw, 1);
  }

  const pixels = detailRowImageData.data;
  const bins = fftData.length;
  const viewStart = detailStart * bins;
  const viewEnd   = detailEnd   * bins;
  const viewBins  = viewEnd - viewStart;
  const binsPerPx = viewBins / dw;

  for (let x = 0; x < dw; x++) {
    const binF = viewStart + (x / (dw - 1)) * (viewBins - 1);
    let db: number;
    if (binsPerPx <= 1) {
      const lo = Math.floor(binF);
      const hi = Math.min(lo + 1, bins - 1);
      db = fftData[lo] + (binF - lo) * (fftData[hi] - fftData[lo]);
    } else {
      const bs = Math.max(0, Math.floor(binF));
      const be = Math.min(bins, Math.ceil(binF + binsPerPx));
      db = fftData[bs];
      for (let b = bs + 1; b < be; b++) if (fftData[b] > db) db = fftData[b];
    }

    const normalized = (db - minDb) / range;
    const palIdx = Math.max(0, Math.min(255, Math.round(Math.pow(Math.max(0, normalized), gamma) * 255)));
    const color  = palette[palIdx];
    const offset = x * 4;
    pixels[offset]     = color[0];
    pixels[offset + 1] = color[1];
    pixels[offset + 2] = color[2];
    pixels[offset + 3] = 255;
  }

  dctx.putImageData(detailRowImageData, 0, 0);
}

/** Copy the existing full-span history into the detail canvas once, so the
 *  overlay is complete the moment it appears. */
function bootstrapDetail(): void {
  if (!ctx || !dctx) return;
  const W = ctx.canvas.width;
  const H = ctx.canvas.height;
  const sx = Math.max(0, Math.min(W, detailStart * W));
  const sw = Math.max(1, (detailEnd - detailStart) * W);
  dctx.clearRect(0, 0, dw, dh);
  dctx.drawImage(ctx.canvas, sx, 0, sw, H, 0, 0, dw, dh);
  detailRowImageData = null;
}

/** Overwrite the top rows of the detail canvas with the quantized bin ring at
 *  the current view. Newest row goes at the top, matching the base canvas. */
function redrawDetailFromRing(): void {
  if (!dctx || !ringData || !ringBins || ringCount === 0) return;

  const rows = Math.min(dh, ringCount);
  const viewStart = detailStart * ringBins;
  const viewEnd   = detailEnd   * ringBins;
  const viewBins  = viewEnd - viewStart;
  const binsPerPx = viewBins / Math.max(1, dw);
  const range = maxDb - minDb;
  if (range === 0) return;

  const img = dctx.createImageData(dw, rows);
  const pixels = img.data;
  const scale = RING_RANGE / 255;

  for (let row = 0; row < rows; row++) {
    const ringIdx = (ringHead - 1 - row + ringCapacity) % ringCapacity;
    const src = ringIdx * ringBins;
    const rowOffset = row * dw * 4;

    for (let x = 0; x < dw; x++) {
      const binF = viewStart + (x / (dw - 1)) * (viewBins - 1);
      let u8: number;
      if (binsPerPx <= 1) {
        const lo = Math.floor(binF);
        const hi = Math.min(lo + 1, ringBins - 1);
        const a = ringData[src + lo];
        const b = ringData[src + hi];
        u8 = Math.round(a + (binF - lo) * (b - a));
      } else {
        const bs = Math.max(0, Math.floor(binF));
        const be = Math.min(ringBins, Math.ceil(binF + binsPerPx));
        u8 = ringData[src + bs];
        for (let k = bs + 1; k < be; k++) {
          const v = ringData[src + k];
          if (v > u8) u8 = v;
        }
      }

      const db = RING_MIN_DB + u8 * scale;
      const normalized = (db - minDb) / range;
      const palIdx = Math.max(0, Math.min(255, Math.round(Math.pow(Math.max(0, normalized), gamma) * 255)));
      const color = palette[palIdx];
      const o = rowOffset + x * 4;
      pixels[o]     = color[0];
      pixels[o + 1] = color[1];
      pixels[o + 2] = color[2];
      pixels[o + 3] = 255;
    }
  }

  dctx.putImageData(img, 0, 0);
}

/** Server history (Uint8-quantized dB) into the full-span base canvas. */
function prefillMainFromHistory(
  allFrames: Uint8Array,
  frameCount: number,
  binCount: number,
  serverMinDb: number,
  serverMaxDb: number,
): void {
  if (!ctx || w < 1 || h < 1 || frameCount <= 0 || binCount <= 0) return;
  const serverRange = serverMaxDb - serverMinDb;
  const clientRange = maxDb - minDb;
  if (serverRange === 0 || clientRange === 0) return;

  const rowCount = Math.min(frameCount, h);
  const startIdx = frameCount - rowCount;
  const binsPerPx = binCount / w;
  const img = ctx.createImageData(w, rowCount);
  const pixels = img.data;

  for (let row = 0; row < rowCount; row++) {
    const frame = startIdx + (rowCount - 1 - row); // newest at the top
    const off = frame * binCount;
    const rowOffset = row * w * 4;

    for (let x = 0; x < w; x++) {
      const binF = w > 1 ? (x / (w - 1)) * (binCount - 1) : 0;
      let u8: number;
      if (binsPerPx <= 1) {
        const lo = Math.floor(binF);
        const hi = Math.min(lo + 1, binCount - 1);
        u8 = Math.round(allFrames[off + lo] + (binF - lo) * (allFrames[off + hi] - allFrames[off + lo]));
      } else {
        const bs = Math.max(0, Math.floor(binF));
        const be = Math.min(binCount, Math.ceil(binF + binsPerPx));
        u8 = allFrames[off + bs];
        for (let k = bs + 1; k < be; k++) {
          const v = allFrames[off + k];
          if (v > u8) u8 = v;
        }
      }
      const db = serverMinDb + (u8 / 255) * serverRange;
      const normalized = (db - minDb) / clientRange;
      const palIdx = Math.max(0, Math.min(255, Math.round(Math.pow(Math.max(0, normalized), gamma) * 255)));
      const color = palette[palIdx];
      const o = rowOffset + x * 4;
      pixels[o]     = color[0];
      pixels[o + 1] = color[1];
      pixels[o + 2] = color[2];
      pixels[o + 3] = 255;
    }
  }

  ctx.putImageData(img, 0, 0);
}

/** Server history into the quantized ring, resampled to the live bin count. */
function prefillRingFromHistory(
  allFrames: Uint8Array,
  frameCount: number,
  binCount: number,
  serverMinDb: number,
  serverMaxDb: number,
  liveBinCount: number,
): void {
  if (!dctx || frameCount <= 0 || binCount <= 0) return;
  const bins = liveBinCount > 0 ? liveBinCount : binCount;
  ensureRing(dh, bins);
  if (!ringData || ringBins === 0) return;

  const serverRange = serverMaxDb - serverMinDb;
  const ringScale = 255 / RING_RANGE;
  const lut = new Uint8Array(256);
  for (let i = 0; i < 256; i++) {
    const db = serverMinDb + (i / 255) * serverRange;
    let t = (db - RING_MIN_DB) * ringScale;
    t = t < 0 ? 0 : t > 255 ? 255 : t;
    lut[i] = Math.round(t);
  }

  // Only the newest capacity rows survive; skip the rest to save work.
  const first = Math.max(0, frameCount - ringCapacity);
  for (let f = first; f < frameCount; f++) {
    const off = f * binCount;
    const dst = ringHead * ringBins;

    if (binCount === ringBins) {
      for (let x = 0; x < ringBins; x++) ringData[dst + x] = lut[allFrames[off + x]];
    } else if (binCount > ringBins) {
      const ratio = binCount / ringBins;
      for (let x = 0; x < ringBins; x++) {
        const bs = Math.floor(x * ratio);
        const be = Math.min(binCount, Math.max(bs + 1, Math.floor((x + 1) * ratio)));
        let u8 = allFrames[off + bs];
        for (let k = bs + 1; k < be; k++) {
          const v = allFrames[off + k];
          if (v > u8) u8 = v;
        }
        ringData[dst + x] = lut[u8];
      }
    } else {
      const scale = (binCount - 1) / Math.max(1, ringBins - 1);
      for (let x = 0; x < ringBins; x++) {
        const src = x * scale;
        const lo = Math.floor(src);
        const hi = Math.min(lo + 1, binCount - 1);
        const t = src - lo;
        const u8 = Math.round(allFrames[off + lo] + t * (allFrames[off + hi] - allFrames[off + lo]));
        ringData[dst + x] = lut[u8];
      }
    }

    ringHead = (ringHead + 1) % ringCapacity;
    if (ringCount < ringCapacity) ringCount++;
  }
}

function prefillFromBuffer(frames: Float32Array[]): void {
  if (!ctx || frames.length === 0 || w < 1 || h < 1) return;

  const range = maxDb - minDb;
  if (range === 0) return;

  const rowCount = Math.min(frames.length, h);
  const startIdx = frames.length - rowCount;
  const binCount = frames[0].length;
  const viewStart = zoomStart * binCount;
  const viewEnd   = zoomEnd   * binCount;
  const viewBins  = viewEnd - viewStart;
  const binsPerPx = viewBins / w;

  const imgData = ctx.createImageData(w, rowCount);
  const pixels  = imgData.data;

  for (let row = 0; row < rowCount; row++) {
    const frame     = frames[startIdx + (rowCount - 1 - row)];
    const rowOffset = row * w * 4;

    for (let x = 0; x < w; x++) {
      const binF = viewStart + (x / (w - 1)) * (viewBins - 1);
      let db: number;
      if (binsPerPx <= 1) {
        const lo = Math.floor(binF);
        const hi = Math.min(lo + 1, binCount - 1);
        db = frame[lo] + (binF - lo) * (frame[hi] - frame[lo]);
      } else {
        const bs = Math.max(0, Math.floor(binF));
        const be = Math.min(binCount, Math.ceil(binF + binsPerPx));
        db = frame[bs];
        for (let b = bs + 1; b < be; b++) if (frame[b] > db) db = frame[b];
      }

      const normalized = (db - minDb) / range;
      const palIdx = Math.max(0, Math.min(255, Math.round(Math.pow(Math.max(0, normalized), gamma) * 255)));
      const color  = palette[palIdx];
      const offset = rowOffset + x * 4;
      pixels[offset]     = color[0];
      pixels[offset + 1] = color[1];
      pixels[offset + 2] = color[2];
      pixels[offset + 3] = 255;
    }
  }

  ctx.putImageData(imgData, 0, 0);
}

function clear(): void {
  if (!ctx) return;
  ctx.fillStyle = '#000';
  ctx.fillRect(0, 0, w, h);
}

function resize(newW: number, newH: number): void {
  if (!ctx) return;

  // Guard: skip if dimensions are unchanged. ResizeObserver fires on every
  // pixel of Android URL-bar animation — without this every tick clears the canvas.
  if (newW === w && newH === h) return;

  // Snapshot existing content before resize clears it
  if (w > 0 && h > 0) {
    // createImageBitmap is available in workers
    // We do this synchronously via getImageData since createImageBitmap is async
    const oldData = ctx.getImageData(0, 0, w, h);
    // We'll redraw old content after resize
    const canvas = ctx.canvas;
    canvas.width  = newW;
    canvas.height = newH;
    rowImageData = null;
    w = newW;
    h = newH;
    // Stretch old content — create a tmp OffscreenCanvas to hold it
    if (oldData) {
      const tmp = new OffscreenCanvas(oldData.width, oldData.height);
      tmp.getContext('2d')!.putImageData(oldData, 0, 0);
      ctx.drawImage(tmp, 0, 0, oldData.width, oldData.height, 0, 0, newW, newH);
    }
    return;
  }

  ctx.canvas.width  = newW;
  ctx.canvas.height = newH;
  rowImageData = null;
  w = newW;
  h = newH;
}

// ---- Message handler ----

function handleMessage(msg: any): void {
  switch (msg.type) {
    case 'init': {
      const canvas = msg.canvas as OffscreenCanvas;
      ctx = canvas.getContext('2d') as OffscreenCanvasRenderingContext2D;
      w = msg.width;
      h = msg.height;
      canvas.width  = w;
      canvas.height = h;
      minDb  = msg.minDb  ?? -60;
      maxDb  = msg.maxDb  ?? -10;
      gamma  = msg.gamma  ?? 1.0;
      palette = getPalette(msg.theme ?? 'turbo');

      if (msg.detailCanvas) {
        const dc = msg.detailCanvas as OffscreenCanvas;
        dw = Math.max(1, msg.detailWidth ?? msg.width);
        dh = Math.max(1, msg.detailHeight ?? msg.height);
        dc.width = dw;
        dc.height = dh;
        dctx = dc.getContext('2d') as OffscreenCanvasRenderingContext2D;
        detailRowImageData = null;
      }
      break;
    }

    case 'frame': {
      drawRow(msg.fftData as Float32Array);
      break;
    }

    case 'prefill': {
      prefillFromBuffer(msg.frames as Float32Array[]);
      break;
    }

    case 'history': {
      const allFrames = msg.allFrames as Uint8Array;
      prefillMainFromHistory(
        allFrames,
        msg.frameCount as number,
        msg.binCount as number,
        msg.serverMinDb as number,
        msg.serverMaxDb as number,
      );
      prefillRingFromHistory(
        allFrames,
        msg.frameCount as number,
        msg.binCount as number,
        msg.serverMinDb as number,
        msg.serverMaxDb as number,
        msg.liveBinCount as number,
      );
      if (detailActive) {
        bootstrapDetail();
        redrawDetailFromRing();
      }
      break;
    }

    case 'set-range': {
      minDb = msg.minDb;
      maxDb = msg.maxDb;
      break;
    }

    case 'set-theme': {
      palette = getPalette(msg.theme as WaterfallColorTheme);
      break;
    }

    case 'set-gamma': {
      gamma = Math.max(0.1, msg.gamma as number);
      break;
    }

    case 'set-zoom': {
      [zoomStart, zoomEnd] = normalizeSpectrumZoom(msg.start, msg.end);
      rowImageData = null;
      clear();
      break;
    }

    case 'reset-zoom': {
      zoomStart    = 0;
      zoomEnd      = 1;
      rowImageData = null;
      clear();
      break;
    }

    case 'resize': {
      resize(msg.width as number, msg.height as number);
      if (dctx && msg.detailWidth && msg.detailHeight) {
        dw = Math.max(1, msg.detailWidth as number);
        dh = Math.max(1, msg.detailHeight as number);
        dctx.canvas.width = dw;
        dctx.canvas.height = dh;
        detailRowImageData = null;
        if (ringBins > 0) ensureRing(dh, ringBins);
        if (detailActive) {
          bootstrapDetail();
          redrawDetailFromRing();
        }
      }
      break;
    }

    case 'detail': {
      if (!dctx) break;
      if (msg.active) {
        [detailStart, detailEnd] = normalizeSpectrumZoom(msg.start, msg.end);
        detailActive = true;
        bootstrapDetail();
        redrawDetailFromRing();
      } else {
        detailActive = false;
        dctx.clearRect(0, 0, dw, dh);
      }
      break;
    }

    case 'clear': {
      clear();
      break;
    }

    case 'begin-pan': {
      if (!ctx || w < 1 || h < 1) break;
      panSnapshot = new OffscreenCanvas(w, h);
      panSnapshot.getContext('2d')!.drawImage(ctx.canvas, 0, 0);
      break;
    }

    case 'draw-pan': {
      if (!ctx || !panSnapshot) break;
      ctx.drawImage(panSnapshot, 0, 0);
      break;
    }

    case 'end-pan': {
      panSnapshot = null;
      break;
    }
  }
}

// Main thread messages arrive on self; decoded FFT rows can also arrive over a
// direct MessagePort from the FFT decode worker, bypassing the main thread.
self.onmessage = (e: MessageEvent) => {
  if (e.data?.type === 'attach-port') {
    const port = e.ports[0];
    if (port) {
      port.onmessage = (ev) => handleMessage(ev.data);
      port.start();
    }
    return;
  }
  handleMessage(e.data);
};
