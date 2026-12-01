// ============================================================
// Audio scope — scope + audio spectrum/waterfall
// ============================================================
// Modelled on ka9q_ubersdr's Audio scope panel (GPL-3.0):
//
//   scope      time domain, triggered and auto-scaled, with a timebase
//   spectrum   line or bars, with peak hold, heat and a dB scale
//   waterfall  the audio spectrum over time, in the RF palette
//
// Both read a dedicated AnalyserNode tapped after the main audio gain, so the
// VU meters keep their own fixed analysers. The display shows the audio the
// current mode carries, not Nyquist.

import { Component, For, Show, createEffect, createSignal, onCleanup } from 'solid-js';
import PanelDragHandle from './PanelDragHandle.js';
import { usePanelState } from '../lib/panels.js';
import { engine } from '../engine/sdr-engine.js';
import { store } from '../store/index.js';
import { getPalette } from '../engine/palettes.js';

type ScopeView = 'both' | 'scope' | 'waterfall';
type ScopeShape = 'line' | 'bars' | 'wave';

interface ScopeSettings {
  enabled: boolean;
  view: ScopeView;
  shape: ScopeShape;
  fftSize: number;
  timebase: number;
  wfRate: number;
  autoLevel: boolean;
  floorDb: number;
  contrast: number;
  peaks: boolean;
  heat: boolean;
  scale: boolean;
  stats: boolean;
}

const DEFAULTS: ScopeSettings = {
  enabled: false,
  view: 'both',
  shape: 'line',
  fftSize: 4096,
  timebase: 20,
  wfRate: 20,
  autoLevel: true,
  floorDb: -90,
  contrast: 1,
  peaks: true,
  heat: false,
  scale: true,
  stats: true,
};

const STORAGE_KEY = 'node-sdr:audioScope';
const VIEWS = [
  { value: 'both', label: 'Both' },
  { value: 'scope', label: 'Scope' },
  { value: 'waterfall', label: 'Waterfall' },
];
const FFT_SIZES = [
  { value: '2048', label: 'Fast' },
  { value: '4096', label: 'Balanced' },
  { value: '8192', label: 'Detail' },
  { value: '16384', label: 'Max' },
];
const SHAPES: ScopeShape[] = ['line', 'bars', 'wave'];
const BAR_WIDTH_PX: Record<number, number> = { 2048: 14, 4096: 7, 8192: 4, 16384: 2 };
const SHAPE_LABEL: Record<ScopeShape, string> = {
  line: 'Spectrum line',
  bars: 'Spectrum bars',
  wave: 'Waveform',
};
const SCOPE_H = 96;
const WF_H = 120;
const RULER_H = 13;
const WAVE_FFT = 16384;
const ROWS_MIN = 2;
const ROWS_MAX = 60;
const FLOOR_MIN = -120;
const FLOOR_MAX = -30;
const SCOPE_MIN_PEAK = 0.002;
const SCOPE_SILENT = 0.0015;

interface AudioStats {
  peakHz: number;
  peakDb: number;
  snrDb: number;
  centroidHz: number;
  floorDb: number;
}

interface ScopeTip {
  area: 'scope' | 'wf';
  x: number;
  y: number;
  w: number;
  cursorHz: number;
  cursorDb: number;
  peakHz: number;
  peakDb: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

const fmtHz = (hz: number) =>
  hz >= 1000 ? `${(hz / 1000).toFixed(hz % 1000 ? 1 : 0)}k` : `${Math.round(hz)}`;

function loadSettings(): ScopeSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? 'null');
    if (!raw || typeof raw !== 'object') return DEFAULTS;
    const s = raw as Partial<ScopeSettings>;
    return {
      enabled: s.enabled === true,
      view: s.view === 'both' || s.view === 'scope' || s.view === 'waterfall' ? s.view : DEFAULTS.view,
      shape: s.shape === 'line' || s.shape === 'bars' || s.shape === 'wave' ? s.shape : DEFAULTS.shape,
      fftSize: [2048, 4096, 8192, 16384].includes(Number(s.fftSize)) ? Number(s.fftSize) : DEFAULTS.fftSize,
      timebase: Number.isFinite(Number(s.timebase)) ? clamp(Number(s.timebase), 2, 200) : DEFAULTS.timebase,
      wfRate: Number.isFinite(Number(s.wfRate)) ? clamp(Number(s.wfRate), ROWS_MIN, ROWS_MAX) : DEFAULTS.wfRate,
      autoLevel: s.autoLevel !== false,
      floorDb: Number.isFinite(Number(s.floorDb)) ? clamp(Number(s.floorDb), FLOOR_MIN, FLOOR_MAX) : DEFAULTS.floorDb,
      contrast: Number.isFinite(Number(s.contrast)) ? clamp(Number(s.contrast), 0.4, 2.5) : DEFAULTS.contrast,
      peaks: s.peaks !== false,
      heat: s.heat === true,
      scale: s.scale !== false,
      stats: s.stats !== false,
    };
  } catch {
    return DEFAULTS;
  }
}

const fitCanvas = (canvas: HTMLCanvasElement, cssH: number) => {
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.round(cssH * dpr));
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
  return { w, h, dpr };
};

const drawFace = (ctx: CanvasRenderingContext2D, w: number, h: number) => {
  ctx.fillStyle = '#04080f';
  ctx.fillRect(0, 0, w, h);
  ctx.strokeStyle = 'rgba(255,255,255,0.045)';
  ctx.lineWidth = 1;
  for (let i = 1; i < 4; i++) {
    const y = Math.round((h * i) / 4) + 0.5;
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(w, y);
    ctx.stroke();
  }
  for (let i = 1; i < 8; i++) {
    const x = Math.round((w * i) / 8) + 0.5;
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x, h);
    ctx.stroke();
  }
  ctx.strokeStyle = 'rgba(255,255,255,0.11)';
  ctx.beginPath();
  ctx.moveTo(0, Math.round(h / 2) + 0.5);
  ctx.lineTo(w, Math.round(h / 2) + 0.5);
  ctx.stroke();
};

const drawIdle = (canvas: HTMLCanvasElement | undefined, cssH: number, text: string) => {
  if (!canvas) return;
  const { w, h, dpr } = fitCanvas(canvas, cssH);
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const cw = Math.round(w / dpr);
  const ch = Math.round(h / dpr);
  drawFace(ctx, cw, ch);
  ctx.strokeStyle = 'rgba(215,224,238,0.22)';
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, ch / 2);
  ctx.lineTo(cw, ch / 2);
  ctx.stroke();
  ctx.font = '9px monospace';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = 'rgba(215,224,238,0.30)';
  ctx.fillText(text, cw / 2, ch / 2 - 10);
};

const Segmented: Component<{
  options: { value: string; label: string }[];
  value: string;
  onChange: (value: string) => void;
  compact?: boolean;
}> = (props) => (
  <div class="flex rounded-sm border border-border overflow-hidden">
    <For each={props.options}>
      {(option) => (
        <button
          class={`flex-1 ${props.compact ? 'h-5 text-[8px]' : 'h-6 text-[9px]'} font-mono uppercase tracking-wider transition-colors
            ${props.value === option.value
              ? 'bg-[var(--sdr-accent)]/15 text-[var(--sdr-accent)]'
              : 'text-text-dim hover:text-text-secondary hover:bg-sdr-hover'}`}
          onClick={() => props.onChange(option.value)}
        >
          {option.label}
        </button>
      )}
    </For>
  </div>
);

const Toggle: Component<{
  label: string;
  on: boolean;
  onChange: (on: boolean) => void;
}> = (props) => (
  <button
    class={`px-1.5 h-5 rounded-sm border text-[8px] font-mono uppercase tracking-wider transition-colors
      ${props.on
        ? 'border-[var(--sdr-accent)]/60 bg-[var(--sdr-accent)]/15 text-[var(--sdr-accent)]'
        : 'border-border text-text-dim hover:text-text-secondary'}`}
    onClick={() => props.onChange(!props.on)}
  >
    {props.label}
  </button>
);

const AudioScope: Component = () => {
  const saved = loadSettings();
  const [open, setOpen] = usePanelState('audioScope');
  const [enabled, setEnabled] = createSignal(saved.enabled);
  const [view, setView] = createSignal<ScopeView>(saved.view);
  const [shape, setShape] = createSignal<ScopeShape>(saved.shape);
  const [fftSize, setFftSize] = createSignal(saved.fftSize);
  const [timebase, setTimebase] = createSignal(saved.timebase);
  const [wfRate, setWfRate] = createSignal(saved.wfRate);
  const [autoLevel, setAutoLevel] = createSignal(saved.autoLevel);
  const [floorDb, setFloorDb] = createSignal(saved.floorDb);
  const [contrast, setContrast] = createSignal(saved.contrast);
  const [peaks, setPeaks] = createSignal(saved.peaks);
  const [heat, setHeat] = createSignal(saved.heat);
  const [scale, setScale] = createSignal(saved.scale);
  const [stats, setStats] = createSignal(saved.stats);
  const [statsRead, setStatsRead] = createSignal<AudioStats | null>(null);
  const [tip, setTip] = createSignal<ScopeTip | null>(null);
  const [sampleRate, setSampleRate] = createSignal(48000);

  let scopeCanvas: HTMLCanvasElement | undefined;
  let scopeRuler: HTMLCanvasElement | undefined;
  let wfCanvas: HTMLCanvasElement | undefined;
  let wfRuler: HTMLCanvasElement | undefined;

  let waveAnalyser: AnalyserNode | null = null;
  let specAnalyser: AnalyserNode | null = null;
  let waveBuf: Float32Array<ArrayBuffer> | null = null;
  let specFreq: Float32Array<ArrayBuffer> | null = null;
  let ring: HTMLCanvasElement | null = null;
  let ringRow = 0;

  let levelMin = -100;
  let levelMax = -20;
  let levelInit = false;
  let peakHold: Float32Array | null = null;
  let barHold: Float32Array | null = null;
  let gain = 0;

  let lastAudioMax = 0;
  let lastMaxBin = 0;
  let lastRowAt = 0;
  let lastStatsAt = 0;
  let rafId = 0;
  let lastFrame = 0;

  const showScope = () => view() !== 'waterfall';
  const showWf = () => view() !== 'scope';

  const audioMax = () => {
    const mode = store.mode();
    const bw = store.bandwidth();
    const max = mode === 'wfm'
      ? 16000
      : mode === 'am' || mode === 'am-stereo' || mode === 'sam' || mode === 'nfm'
        ? bw / 2
        : bw;
    return Math.max(100, Math.min(max, sampleRate() / 2));
  };

  const nextShape = () => SHAPES[(SHAPES.indexOf(shape()) + 1) % SHAPES.length];

  const resetWaterfall = () => {
    ring = null;
    ringRow = 0;
    levelInit = false;
    peakHold = null;
    barHold = null;
  };

  const release = () => {
    if (waveAnalyser) engine.releaseAudioAnalyser(waveAnalyser);
    if (specAnalyser) engine.releaseAudioAnalyser(specAnalyser);
    waveAnalyser = null;
    specAnalyser = null;
    waveBuf = null;
    specFreq = null;
    ring = null;
    ringRow = 0;
    peakHold = null;
    barHold = null;
    levelInit = false;
    gain = 0;
  };

  const ensureAnalysers = () => {
    if (!engine.isAudioInitialized) return false;

    if (!waveAnalyser || waveAnalyser.context.state === 'closed') {
      if (waveAnalyser) engine.releaseAudioAnalyser(waveAnalyser);
      waveAnalyser = engine.createAudioAnalyser(WAVE_FFT);
      waveBuf = null;
    }
    if (!specAnalyser || specAnalyser.context.state === 'closed') {
      if (specAnalyser) engine.releaseAudioAnalyser(specAnalyser);
      specAnalyser = engine.createAudioAnalyser(fftSize());
      if (specAnalyser) specAnalyser.smoothingTimeConstant = 0.55;
      specFreq = null;
      resetWaterfall();
    }

    if (!waveAnalyser || !specAnalyser) return false;

    if (specAnalyser.fftSize !== fftSize()) {
      specAnalyser.fftSize = fftSize();
      specFreq = null;
      resetWaterfall();
    }

    const sr = waveAnalyser.context.sampleRate;
    if (sampleRate() !== sr) setSampleRate(sr);
    return true;
  };

  const updateLevels = (maxBin: number) => {
    if (!specFreq) return;
    if (!autoLevel()) {
      levelMin = floorDb();
      levelMax = 0;
      levelInit = true;
      return;
    }

    const vals: number[] = [];
    const step = Math.max(1, Math.floor(maxBin / 256));
    for (let i = 1; i <= maxBin; i += step) {
      const v = specFreq[i];
      if (Number.isFinite(v)) vals.push(v);
    }
    if (!vals.length) return;
    vals.sort((a, b) => a - b);
    const quiet = vals[Math.floor(vals.length * 0.2)];
    const loud = vals[vals.length - 1];

    let targetMin = Math.max(-120, quiet - 4);
    let targetMax = Math.min(0, loud + 4);
    if (loud - quiet < 6) {
      targetMin = -100;
      targetMax = -20;
    }
    if (targetMax - targetMin < 12) targetMax = targetMin + 12;

    if (!levelInit) {
      levelMin = targetMin;
      levelMax = targetMax;
      levelInit = true;
    } else {
      levelMin += (targetMin - levelMin) * 0.12;
      levelMax += (targetMax - levelMax) * 0.12;
    }
  };

  const drawRulerCanvas = (canvas: HTMLCanvasElement | undefined, maxHz: number) => {
    if (!canvas) return;
    const { w, h, dpr } = fitCanvas(canvas, RULER_H);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const cw = Math.round(w / dpr);
    const ch = Math.round(h / dpr);

    ctx.fillStyle = '#070b12';
    ctx.fillRect(0, 0, cw, ch);

    ctx.font = '8px monospace';
    ctx.textBaseline = 'bottom';
    for (let i = 0; i <= 4; i++) {
      const x = (i / 4) * cw;
      const hz = (i / 4) * maxHz;
      ctx.strokeStyle = i === 0 || i === 4 ? 'rgba(215,224,238,0.55)' : 'rgba(150,150,150,0.45)';
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(Math.round(x) + 0.5, 0);
      ctx.lineTo(Math.round(x) + 0.5, 5);
      ctx.stroke();

      ctx.fillStyle = 'rgba(215,224,238,0.58)';
      ctx.textAlign = i === 0 ? 'left' : i === 4 ? 'right' : 'center';
      ctx.fillText(fmtHz(hz), x, ch - 2);
    }
  };

  const drawWave = (analyser: AnalyserNode) => {
    const canvas = scopeCanvas;
    if (!canvas) return;
    const { w, h, dpr } = fitCanvas(canvas, SCOPE_H);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const cw = Math.round(w / dpr);
    const ch = Math.round(h / dpr);
    drawFace(ctx, cw, ch);
    const accent = getComputedStyle(document.documentElement)
      .getPropertyValue('--sdr-accent').trim() || '#08a2fb';

    const size = analyser.fftSize;
    if (!waveBuf || waveBuf.length !== size) waveBuf = new Float32Array(size);
    analyser.getFloatTimeDomainData(waveBuf);

    const sr = analyser.context.sampleRate;
    const want = Math.max(16, Math.round((timebase() / 1000) * sr));
    const n = Math.min(size, want);
    const first = size - n;
    const windowMs = (n / sr) * 1000;

    let start = first;
    const triggerLimit = first + Math.floor(n / 2);
    for (let i = first; i < triggerLimit; i++) {
      if (waveBuf[i] < 0 && waveBuf[i + 1] >= 0) {
        start = i;
        break;
      }
    }
    const count = Math.min(n, size - start);

    let peak = 0;
    for (let i = start; i < start + count; i++) {
      const d = Math.abs(waveBuf[i]);
      if (d > peak) peak = d;
    }

    const caption = (text: string, x: number, align: CanvasTextAlign) => {
      ctx.font = '8px monospace';
      ctx.textAlign = align;
      ctx.textBaseline = 'bottom';
      ctx.fillStyle = 'rgba(215,224,238,0.42)';
      ctx.fillText(text, x, ch - 3);
    };

    if (peak < SCOPE_SILENT) {
      gain = 0;
      ctx.strokeStyle = 'rgba(215,224,238,0.22)';
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(0, ch / 2);
      ctx.lineTo(cw, ch / 2);
      ctx.stroke();
      caption(`${Math.round(windowMs)} ms`, 4, 'left');
      caption('L+R · AUTO', cw - 4, 'right');
      return;
    }

    const target = Math.min(300, ((ch / 2) * 0.9) / Math.max(peak, SCOPE_MIN_PEAK));
    gain = gain > 0 ? gain + (target - gain) * 0.18 : target;

    ctx.beginPath();
    for (let i = 0; i < count; i++) {
      const x = count > 1 ? (i / (count - 1)) * cw : 0;
      const y = ch / 2 - waveBuf[start + i] * gain;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.strokeStyle = accent;
    ctx.lineWidth = 1.4;
    ctx.shadowColor = accent;
    ctx.shadowBlur = 3;
    ctx.stroke();
    ctx.shadowBlur = 0;

    caption(`${Math.round(windowMs)} ms`, 4, 'left');
    caption('L+R · AUTO', cw - 4, 'right');
  };

  const drawSpectrum = (maxBin: number) => {
    const canvas = scopeCanvas;
    if (!canvas || !specFreq) return;
    const { w, h, dpr } = fitCanvas(canvas, SCOPE_H);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const cw = Math.round(w / dpr);
    const ch = Math.round(h / dpr);
    drawFace(ctx, cw, ch);

    const accent = getComputedStyle(document.documentElement)
      .getPropertyValue('--sdr-accent').trim() || '#08a2fb';
    const span = Math.max(6, levelMax - levelMin);
    const yFor = (db: number) => ch - ((clamp(db, levelMin, levelMax) - levelMin) / span) * ch;
    const dbAt = (x: number) => {
      const lo = Math.min(maxBin, Math.max(1, Math.floor((x / cw) * maxBin)));
      const hi = Math.max(lo + 1, Math.min(maxBin + 1, Math.floor(((x + 1) / cw) * maxBin)));
      let v = -Infinity;
      for (let i = lo; i < hi; i++) v = Math.max(v, specFreq![i] ?? -Infinity);
      return v;
    };

    if (shape() === 'line') {
      const pts: number[] = [];
      for (let x = 0; x < cw; x++) pts.push(yFor(dbAt(x)));

      ctx.beginPath();
      ctx.moveTo(0, pts[0] ?? ch);
      for (let x = 1; x < cw; x++) ctx.lineTo(x, pts[x]);
      ctx.lineTo(cw, ch);
      ctx.lineTo(0, ch);
      ctx.closePath();
      ctx.globalAlpha = heat() ? 0.22 : 0.10;
      ctx.fillStyle = accent;
      ctx.fill();
      ctx.globalAlpha = 1;

      ctx.beginPath();
      ctx.moveTo(0, pts[0] ?? ch);
      for (let x = 1; x < cw; x++) ctx.lineTo(x, pts[x]);
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1.3;
      ctx.shadowColor = accent;
      ctx.shadowBlur = 2;
      ctx.stroke();
      ctx.shadowBlur = 0;

      if (peaks()) {
        if (!peakHold || peakHold.length !== cw) peakHold = new Float32Array(cw).fill(-Infinity);
        ctx.beginPath();
        for (let x = 0; x < cw; x++) {
          const db = dbAt(x);
          peakHold[x] = Math.max(db, peakHold[x] - 0.4);
          const y = yFor(peakHold[x]);
          if (x === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.globalAlpha = 0.55;
        ctx.strokeStyle = accent;
        ctx.lineWidth = 1;
        ctx.stroke();
        ctx.globalAlpha = 1;
      }
    } else {
      const barWidth = BAR_WIDTH_PX[fftSize()] ?? 7;
      const bars = Math.max(8, Math.min(160, Math.floor(cw / barWidth)));
      const barW = cw / bars;
      if (!barHold || barHold.length !== bars) barHold = new Float32Array(bars).fill(-Infinity);
      const palette = heat() ? getPalette(store.waterfallTheme()) : null;

      for (let b = 0; b < bars; b++) {
        const start = Math.round((b / bars) * maxBin);
        const end = Math.max(start, Math.round(((b + 1) / bars) * maxBin) - 1);
        let db = -Infinity;
        for (let i = start; i <= end; i++) db = Math.max(db, specFreq[i] ?? -Infinity);
        if (!Number.isFinite(db)) db = levelMin;

        const y = yFor(db);
        let colour = accent;
        if (palette) {
          const t = clamp((db - levelMin) / span, 0, 1);
          const [r, g, bl] = palette[Math.round(t * 255)] ?? [0, 0, 0];
          colour = `rgb(${r},${g},${bl})`;
        }
        ctx.globalAlpha = 0.85;
        ctx.fillStyle = colour;
        ctx.fillRect(b * barW + 0.5, y, Math.max(1, barW - 2), ch - y);
        ctx.globalAlpha = 1;

        if (peaks()) {
          barHold[b] = Math.max(db, barHold[b] - 0.4);
          ctx.fillStyle = accent;
          ctx.globalAlpha = 0.7;
          ctx.fillRect(b * barW + 0.5, yFor(barHold[b]), Math.max(1, barW - 2), 1);
          ctx.globalAlpha = 1;
        }
      }
    }

    if (scale()) {
      ctx.font = '8px monospace';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'bottom';
      const label = (db: number, y: number) => {
        const text = `${Math.round(db)}`;
        const tw = ctx.measureText(text).width;
        ctx.fillStyle = 'rgba(0,0,0,0.45)';
        ctx.fillRect(2, y - 8, tw + 3, 9);
        ctx.fillStyle = 'rgba(215,224,238,0.55)';
        ctx.fillText(text, 4, y);
      };
      label(levelMax, 9);
      label((levelMin + levelMax) / 2, ch / 2);
      label(levelMin, ch - 2);
    }
  };

  const drawWaterfall = (maxBin: number) => {
    const canvas = wfCanvas;
    if (!canvas || !specFreq) return;
    const { w, h, dpr } = fitCanvas(canvas, WF_H);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const cw = Math.round(w / dpr);
    const ch = Math.round(h / dpr);

    if (!ring || ring.width !== Math.max(1, Math.round(cw)) || ring.height !== WF_H) {
      ring = document.createElement('canvas');
      ring.width = Math.max(1, Math.round(cw));
      ring.height = WF_H;
      const rctx = ring.getContext('2d');
      if (rctx) {
        rctx.fillStyle = '#04080f';
        rctx.fillRect(0, 0, ring.width, ring.height);
      }
      ringRow = 0;
    }

    const now = performance.now();
    if (now - lastRowAt >= 1000 / wfRate()) {
      lastRowAt = now;
      const rctx = ring.getContext('2d');
      if (rctx) {
        const rw = ring.width;
        const row = rctx.createImageData(rw, 1);
        const palette = getPalette(store.waterfallTheme());
        const span = Math.max(6, levelMax - levelMin);
        for (let x = 0; x < rw; x++) {
          const lo = Math.min(maxBin, Math.max(1, Math.floor((x / rw) * maxBin)));
          const hi = Math.max(lo + 1, Math.min(maxBin + 1, Math.floor(((x + 1) / rw) * maxBin)));
          let v = -Infinity;
          for (let i = lo; i < hi; i++) v = Math.max(v, specFreq[i] ?? -Infinity);
          if (!Number.isFinite(v)) v = levelMin;
          let t = clamp((v - levelMin) / span, 0, 1);
          t = Math.pow(t, 1 / Math.max(0.1, contrast()));
          const [r, g, b] = palette[Math.round(t * 255)] ?? [0, 0, 0];
          const o = x * 4;
          row.data[o] = r;
          row.data[o + 1] = g;
          row.data[o + 2] = b;
          row.data[o + 3] = 255;
        }
        ringRow = (ringRow - 1 + ring.height) % ring.height;
        rctx.putImageData(row, 0, ringRow);
      }
    }

    ctx.fillStyle = '#04080f';
    ctx.fillRect(0, 0, cw, ch);
    ctx.imageSmoothingEnabled = false;
    const rw = ring.width;
    const rh = ring.height;
    const firstH = rh - ringRow;
    ctx.drawImage(ring, 0, ringRow, rw, firstH, 0, 0, cw, (firstH / rh) * ch);
    if (ringRow > 0) {
      ctx.drawImage(ring, 0, 0, rw, ringRow, 0, (firstH / rh) * ch, cw, (ringRow / rh) * ch);
    }
  };

  const computeStats = (maxBin: number) => {
    if (!specFreq) return;
    let peakBin = 0;
    let peakDb = -Infinity;
    for (let i = 1; i <= maxBin; i++) {
      if (specFreq[i] > peakDb) {
        peakDb = specFreq[i];
        peakBin = i;
      }
    }

    const samples: number[] = [];
    const step = Math.max(1, Math.floor(maxBin / 256));
    for (let i = 1; i <= maxBin; i += step) {
      if (Number.isFinite(specFreq[i])) samples.push(specFreq[i]);
    }
    if (!samples.length) return;
    samples.sort((a, b) => a - b);
    const floor = samples[Math.floor(samples.length / 2)];
    const hz = audioMax();

    let num = 0;
    let den = 0;
    for (let i = 1; i <= maxBin; i++) {
      const p = Math.pow(10, clamp(specFreq[i], -140, 0) / 10);
      num += (i / maxBin) * hz * p;
      den += p;
    }

    setStatsRead({
      peakHz: (peakBin / maxBin) * hz,
      peakDb,
      snrDb: peakDb - floor,
      centroidHz: den > 0 ? num / den : 0,
      floorDb: floor,
    });
  };

  const draw = () => {
    if (!open() || store.mode() === 'raw') return;
    const isScope = showScope();
    const isWf = showWf();

    if (!ensureAnalysers()) {
      if (statsRead()) setStatsRead(null);
      if (isScope) {
        drawIdle(scopeCanvas, SCOPE_H, 'AUDIO OFF');
        if (shape() !== 'wave') drawRulerCanvas(scopeRuler, audioMax());
      }
      if (isWf) {
        drawIdle(wfCanvas, WF_H, 'AUDIO OFF');
        drawRulerCanvas(wfRuler, audioMax());
      }
      return;
    }

    const an = specAnalyser!;
    const waveAn = waveAnalyser!;
    const bins = an.frequencyBinCount;
    if (!specFreq || specFreq.length !== bins) specFreq = new Float32Array(bins);
    an.getFloatFrequencyData(specFreq);

    const hz = audioMax();
    if (hz !== lastAudioMax) {
      lastAudioMax = hz;
      resetWaterfall();
    }
    const binHz = (an.context.sampleRate / 2) / bins;
    const maxBin = Math.max(1, Math.min(bins - 1, Math.floor(hz / binHz)));
    lastMaxBin = maxBin;

    updateLevels(maxBin);

    if (isScope) {
      if (shape() === 'wave') {
        drawWave(waveAn);
      } else {
        drawSpectrum(maxBin);
        drawRulerCanvas(scopeRuler, hz);
      }
    }
    if (isWf) {
      drawWaterfall(maxBin);
      drawRulerCanvas(wfRuler, hz);
    }

    const now = performance.now();
    if (stats() && now - lastStatsAt >= 250) {
      lastStatsAt = now;
      computeStats(maxBin);
    }
  };

  const frame = (t: number) => {
    if (!enabled() || !open() || store.mode() === 'raw') {
      rafId = 0;
      return;
    }
    if (t - lastFrame >= 33) {
      lastFrame = t;
      draw();
    }
    rafId = requestAnimationFrame(frame);
  };

  createEffect(() => {
    const running = enabled() && open() && store.mode() !== 'raw';
    if (running) {
      if (!rafId) {
        lastFrame = 0;
        rafId = requestAnimationFrame(frame);
      }
    } else {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      release();
      setStatsRead(null);
      setTip(null);
    }
  });

  // Closing the panel also switches the scope off: no loop, no analyser taps.
  createEffect(() => {
    if (!open()) setEnabled(false);
  });

  // Persist the panel settings, debounced so slider drags do not hammer storage.
  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  createEffect(() => {
    const next: ScopeSettings = {
      enabled: enabled(),
      view: view(),
      shape: shape(),
      fftSize: fftSize(),
      timebase: timebase(),
      wfRate: wfRate(),
      autoLevel: autoLevel(),
      floorDb: floorDb(),
      contrast: contrast(),
      peaks: peaks(),
      heat: heat(),
      scale: scale(),
      stats: stats(),
    };
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      try {
        localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
        /* private browsing */
      }
    }, 250);
  });

  onCleanup(() => {
    if (rafId) cancelAnimationFrame(rafId);
    if (saveTimer) clearTimeout(saveTimer);
    release();
  });

  const handleTip = (e: PointerEvent, area: 'scope' | 'wf') => {
    if (area === 'scope' && shape() === 'wave') return;
    if (!specFreq || !lastMaxBin) return;
    const target = e.currentTarget as HTMLCanvasElement | null;
    if (!target) return;
    const rect = target.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const w = Math.max(1, rect.width);
    const frac = clamp(x / w, 0, 1);
    const bin = Math.min(lastMaxBin, Math.max(0, Math.round(frac * lastMaxBin)));

    let peakBin = 0;
    let peakDb = -Infinity;
    for (let i = 1; i <= lastMaxBin; i++) {
      if (specFreq[i] > peakDb) {
        peakDb = specFreq[i];
        peakBin = i;
      }
    }
    const hz = audioMax();
    setTip({
      area,
      x,
      y,
      w,
      cursorHz: frac * hz,
      cursorDb: specFreq[bin] ?? -120,
      peakHz: (peakBin / lastMaxBin) * hz,
      peakDb,
    });
  };

  const tipStyle = (t: ScopeTip) => ({
    left: `${clamp(t.x + 8, 4, Math.max(4, t.w - 150))}px`,
    top: `${t.y + 8}px`,
  });

  const StatsCard: Component<{ label: string; value: string }> = (props) => (
    <div class="rounded-sm border border-border bg-sdr-base/50 px-1.5 py-1 min-w-0">
      <div class="text-[7px] font-mono uppercase tracking-[0.14em] text-text-muted truncate">
        {props.label}
      </div>
      <div class="text-[9px] font-mono text-text-primary truncate tabular-nums">{props.value}</div>
    </div>
  );

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen((o) => !o)}
      >
        <PanelDragHandle id="audioScope" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M1.5 8h2l1.5-4 2 8 2-8 1.5 4h2.5" />
        </svg>
        <span>Audio scope</span>
        <button
          class={`ml-auto flex items-center gap-1 h-5 px-1.5 rounded-sm border text-[8px] font-mono uppercase tracking-wider transition-colors
            ${enabled() && open()
              ? 'border-[var(--sdr-accent)]/50 bg-[var(--sdr-accent)]/10 text-[var(--sdr-accent)]'
              : 'border-border text-text-muted'}
            ${open() ? 'hover:border-[var(--sdr-accent)]/60' : 'opacity-50 cursor-default'}`}
          disabled={!open()}
          onClick={(e) => {
            e.stopPropagation();
            setEnabled((v) => !v);
          }}
          title={enabled() ? 'Turn audio scope off' : 'Turn audio scope on'}
        >
          <span
            class={`w-1.5 h-1.5 rounded-full ${enabled() && open() ? 'bg-[var(--sdr-accent)]' : 'bg-text-muted'}`}
          />
          {enabled() && open() ? 'ON' : 'OFF'}
        </button>
        <span class={`text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>
          ▾
        </span>
      </div>

      <Show when={open()}>
        <div class="p-2">
          <Show
            when={store.mode() !== 'raw'}
            fallback={
              <div class="px-1 py-2 text-[10px] font-mono text-text-dim">
                Not available in IQ mode — the stream is a quadrature pair, not audio.
              </div>
            }
          >
            <Show
              when={enabled()}
              fallback={
                <div class="flex flex-col items-center gap-2 px-2 py-6 text-center">
                  <div class="text-[9px] font-mono uppercase tracking-[0.14em] text-text-muted">
                    Audio scope off
                  </div>
                  <div class="text-[8px] font-mono text-text-dim">
                    Enable to analyse the decoded audio.
                  </div>
                  <button
                    class="mt-1 h-6 px-3 rounded-sm border border-[var(--sdr-accent)]/60 text-[9px] font-mono uppercase tracking-wider text-[var(--sdr-accent)] hover:bg-[var(--sdr-accent)]/10"
                    onClick={() => setEnabled(true)}
                  >
                    Turn on
                  </button>
                </div>
              }
            >
            <Segmented
              options={VIEWS}
              value={view()}
              onChange={(v) => setView(v as ScopeView)}
            />

            <div class="mt-2 flex flex-col gap-2">
              <Show when={showScope()}>
                <div class="relative">
                  <canvas
                    ref={(el) => { scopeCanvas = el; }}
                    class={`w-full rounded-sm ${shape() === 'wave' ? '' : 'cursor-crosshair'}`}
                    style={{ height: `${SCOPE_H}px` }}
                    title={`${SHAPE_LABEL[shape()]} — click for ${SHAPE_LABEL[nextShape()]}`}
                    onClick={() => { setShape(nextShape()); setTip(null); }}
                    onPointerMove={(e) => handleTip(e, 'scope')}
                    onPointerLeave={() => setTip(null)}
                  />
                  <Show when={shape() !== 'wave'}>
                    <canvas
                      ref={(el) => { scopeRuler = el; }}
                      class="w-full pointer-events-none"
                      style={{ height: `${RULER_H}px` }}
                    />
                  </Show>
                  <Show when={tip() && tip()!.area === 'scope'}>
                    <div
                      class="pointer-events-none absolute z-20 rounded-sm border border-white/15 bg-[#222] px-1.5 py-1 text-[8px] font-mono text-text-secondary shadow-lg"
                      style={tipStyle(tip()!)}
                    >
                      <div>Cursor: {fmtHz(tip()!.cursorHz)} Hz | {tip()!.cursorDb.toFixed(1)} dB</div>
                      <div>Peak: {fmtHz(tip()!.peakHz)} Hz | {tip()!.peakDb.toFixed(1)} dB</div>
                    </div>
                  </Show>
                </div>
              </Show>

              <Show when={showWf()}>
                <div class="relative">
                  <canvas
                    ref={(el) => { wfCanvas = el; }}
                    class="w-full rounded-sm cursor-crosshair"
                    style={{ height: `${WF_H}px` }}
                    title="Audio waterfall — frequency across, time down"
                    onPointerMove={(e) => handleTip(e, 'wf')}
                    onPointerLeave={() => setTip(null)}
                  />
                  <canvas
                    ref={(el) => { wfRuler = el; }}
                    class="w-full pointer-events-none"
                    style={{ height: `${RULER_H}px` }}
                  />
                  <Show when={tip() && tip()!.area === 'wf'}>
                    <div
                      class="pointer-events-none absolute z-20 rounded-sm border border-white/15 bg-[#222] px-1.5 py-1 text-[8px] font-mono text-text-secondary shadow-lg"
                      style={tipStyle(tip()!)}
                    >
                      <div>Cursor: {fmtHz(tip()!.cursorHz)} Hz | {tip()!.cursorDb.toFixed(1)} dB</div>
                      <div>Peak: {fmtHz(tip()!.peakHz)} Hz | {tip()!.peakDb.toFixed(1)} dB</div>
                    </div>
                  </Show>
                </div>
              </Show>
            </div>

            <Show when={stats()}>
              <div class="mt-2 grid grid-cols-2 gap-1">
                <StatsCard
                  label="Peak"
                  value={statsRead() ? `${fmtHz(statsRead()!.peakHz)} Hz` : '—'}
                />
                <StatsCard
                  label="SNR"
                  value={statsRead() ? `${statsRead()!.snrDb.toFixed(1)} dB` : '—'}
                />
                <StatsCard
                  label="Centre"
                  value={statsRead() ? `${fmtHz(statsRead()!.centroidHz)} Hz` : '—'}
                />
                <StatsCard
                  label="Floor"
                  value={statsRead() ? `${statsRead()!.floorDb.toFixed(1)} dB` : '—'}
                />
              </div>
            </Show>

            <div class="mt-2 pt-2 border-t border-border/40 flex flex-col gap-1.5">
              <Show when={showScope()}>
                <div class="flex items-center gap-2">
                  <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                    Timebase
                  </span>
                  <input
                    type="range"
                    class="sdr-range flex-1"
                    min="2"
                    max="200"
                    step="1"
                    value={timebase()}
                    onInput={(e) => setTimebase(parseInt(e.currentTarget.value, 10))}
                  />
                  <span class="w-9 shrink-0 text-right text-[8px] font-mono text-text-secondary">
                    {timebase()} ms
                  </span>
                </div>
              </Show>

              <Show when={showWf()}>
                <div class="flex items-center gap-2">
                  <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                    Speed
                  </span>
                  <input
                    type="range"
                    class="sdr-range flex-1"
                    min={ROWS_MIN}
                    max={ROWS_MAX}
                    step="1"
                    value={wfRate()}
                    onInput={(e) => setWfRate(parseInt(e.currentTarget.value, 10))}
                  />
                  <span class="w-9 shrink-0 text-right text-[8px] font-mono text-text-secondary">
                    {wfRate()}/s
                  </span>
                </div>
              </Show>

              <div class="flex items-center gap-2">
                <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                  Levels
                </span>
                <div class="flex-1">
                  <Segmented
                    compact
                    options={[
                      { value: 'auto', label: 'Auto' },
                      { value: 'manual', label: 'Manual' },
                    ]}
                    value={autoLevel() ? 'auto' : 'manual'}
                    onChange={(v) => setAutoLevel(v === 'auto')}
                  />
                </div>
              </div>

              <Show when={!autoLevel()}>
                <div class="flex items-center gap-2">
                  <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                    Floor
                  </span>
                  <input
                    type="range"
                    class="sdr-range flex-1"
                    min={FLOOR_MIN}
                    max={FLOOR_MAX}
                    step="1"
                    value={floorDb()}
                    onInput={(e) => setFloorDb(parseInt(e.currentTarget.value, 10))}
                  />
                  <span class="w-9 shrink-0 text-right text-[8px] font-mono text-text-secondary">
                    {floorDb()} dB
                  </span>
                </div>
              </Show>

              <Show when={showWf()}>
                <div class="flex items-center gap-2">
                  <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                    Contrast
                  </span>
                  <input
                    type="range"
                    class="sdr-range flex-1"
                    min="0.4"
                    max="2.5"
                    step="0.05"
                    value={contrast()}
                    onInput={(e) => setContrast(parseFloat(e.currentTarget.value))}
                  />
                  <span class="w-9 shrink-0 text-right text-[8px] font-mono text-text-secondary">
                    {contrast().toFixed(2)}
                  </span>
                </div>
              </Show>

              <div class="flex items-center gap-2">
                <span class="w-12 shrink-0 text-[8px] font-mono uppercase tracking-wider text-text-muted">
                  FFT
                </span>
                <div class="flex-1">
                  <Segmented
                    compact
                    options={FFT_SIZES}
                    value={String(fftSize())}
                    onChange={(v) => setFftSize(parseInt(v, 10))}
                  />
                </div>
              </div>

              <div class="flex items-center gap-1">
                <span class="mr-auto text-[8px] font-mono uppercase tracking-wider text-text-muted">
                  Display
                </span>
                <Show when={showScope() && shape() !== 'wave'}>
                  <Toggle label="Peak" on={peaks()} onChange={setPeaks} />
                  <Toggle label="Heat" on={heat()} onChange={setHeat} />
                  <Toggle label="Scale" on={scale()} onChange={setScale} />
                </Show>
                <Toggle label="Stats" on={stats()} onChange={setStats} />
              </div>

              <div class="text-[8px] font-mono text-text-dim">
                0–{fmtHz(audioMax())} Hz of {fmtHz(sampleRate() / 2)} Hz
              </div>
            </div>
            </Show>
          </Show>
        </div>
      </Show>
    </div>
  );
};

export default AudioScope;
