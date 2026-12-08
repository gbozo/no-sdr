// ============================================================
// node-sdr — live neon decode globe
// ============================================================
// Canvas orthographic globe with a rotating wireframe, decode-origin
// markers and animated Bezier arcs from each new grid-bearing decode
// to the receiver. New decodes are fetched incrementally so the globe
// can live alongside the static analytics page.

import { Component, For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { extractGridFromText, gridCenter, gridFromLatLon } from '~/shared';
import { CONTINENT_RINGS } from './continents.js';
import { DecodeSimulator } from './decode-simulator.js';

interface GlobeStation {
  callsign: string;
  location: string;
  lat: number;
  lon: number;
}

interface GridRow {
  grid: string;
  count: number;
  mode?: string;
  modes?: Array<{ mode: string; count: number }>;
}

interface PositionRow {
  lat: number;
  lon: number;
  count: number;
  mode: string;
}

interface DecodeArc {
  id: number;
  startedAt: number;
  originLat: number;
  originLon: number;
  stationLat: number;
  stationLon: number;
  callsign: string;
  mode: string;
  grid: string;
  distanceKm: number;
}

interface DecodeRow {
  id: number;
  decoderId: string;
  mode: string;
  receivedMs: number;
  text: string;
  payload: Record<string, unknown> | null;
}

interface DecodeGlobeProps {
  station?: GlobeStation;
  grids: GridRow[];
  positions: PositionRow[];
  serverTimeMs?: number;
}

interface Point3 {
  x: number;
  y: number;
  z: number;
}

interface ScreenPoint {
  x: number;
  y: number;
  z: number;
  visible: boolean;
}

const DEG = Math.PI / 180;
const RAD = Math.PI / 180;
const ARC_LIFETIME_MS = 7_000;
const ARC_TRAVEL_MS = 1_450;
const ARC_START_GAP_MS = 1_800;
const ARC_START_GAP_FAST_MS = 900;
const ARC_QUEUE_MAX = 24;
const POLL_MS = 2_500;
const MIN_ZOOM = 0.65;
const MAX_ZOOM = 2.5;

// Neon palette for decoder types. The legend and every spotting share this
// mapping, so a colour always means one decoder.
const DECODER_PALETTE = [
  '#00e5ff', // cyan
  '#ff2bd6', // magenta
  '#7cff5a', // neon green
  '#ffb020', // amber
  '#a78bfa', // violet
  '#ff5c7a', // pink-red
  '#5ad1ff', // ice blue
  '#faff5a', // neon yellow
  '#4dffcf', // mint
  '#ff8a3d', // orange
  '#c084fc', // lavender
  '#ff4fd8', // hot pink
];

// Stable colour ordering: adding a new live decoder must not recolor every
// existing spotting. Unknown modes fall back to a hash.
const DECODER_ORDER = [
  'ft8', 'ft4', 'ft2', 'js8', 'wspr', 'acars', 'ais', 'aprs', 'vdl2',
  'hfdl', 'navtex', 'rtty', 'psk31', 'olivia', 'sstv', 'wefax', 'ism',
  'packet', 'hell', 'thor', 'fsq', 'msk144', 'fsk441', 'time',
];

function decoderPaletteIndex(mode: string): number {
  const index = DECODER_ORDER.indexOf(mode.toLowerCase());
  return index >= 0
    ? index % DECODER_PALETTE.length
    : hashString(mode.toLowerCase()) % DECODER_PALETTE.length;
}

function withAlpha(hex: string, alpha: number): string {
  const raw = hex.replace('#', '');
  const value = parseInt(raw.length === 3
    ? raw.split('').map((c) => c + c).join('')
    : raw, 16);
  const r = (value >> 16) & 255;
  const g = (value >> 8) & 255;
  const b = value & 255;
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

// Deterministic unit-disk offsets so each decode keeps the same dot position
// between frames. Growing a cluster only appends new dots; existing ones stay
// where they were.
interface DotOffset { x: number; y: number }
const dotCache = new Map<string, DotOffset[]>();

interface GlobeView {
  rotation: number;
  tilt: number;
  zoom: number;
}

const GLOBE_VIEW_KEY = 'node-sdr.decodeGlobe.view';
const GLOBE_HIDDEN_KEY = 'node-sdr.decodeGlobe.hidden';
const GLOBE_AUTOROTATE_KEY = 'node-sdr.decodeGlobe.autorotate';

function loadAutoRotate(): boolean {
  try {
    return localStorage.getItem(GLOBE_AUTOROTATE_KEY) !== '0';
  } catch {
    return true;
  }
}

function saveAutoRotate(enabled: boolean): void {
  try {
    localStorage.setItem(GLOBE_AUTOROTATE_KEY, enabled ? '1' : '0');
  } catch {
    /* storage unavailable */
  }
}

function loadHiddenModes(): Set<string> {
  try {
    const raw = localStorage.getItem(GLOBE_HIDDEN_KEY);
    if (!raw) return new Set();
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((mode): mode is string => typeof mode === 'string').map((mode) => mode.toLowerCase()));
  } catch {
    return new Set();
  }
}

function saveHiddenModes(modes: Set<string>): void {
  try {
    localStorage.setItem(GLOBE_HIDDEN_KEY, JSON.stringify([...modes]));
  } catch {
    /* storage unavailable */
  }
}

function loadGlobeView(): GlobeView {
  const fallback: GlobeView = { rotation: 0, tilt: -0.24, zoom: 1 };
  try {
    const raw = localStorage.getItem(GLOBE_VIEW_KEY);
    if (!raw) return fallback;
    const value = JSON.parse(raw) as Partial<GlobeView>;
    if (
      !Number.isFinite(value.rotation) ||
      !Number.isFinite(value.tilt) ||
      !Number.isFinite(value.zoom)
    ) {
      return fallback;
    }
    return {
      rotation: normalizeAngle(value.rotation as number),
      tilt: Math.max(-1.1, Math.min(1.1, value.tilt as number)),
      zoom: Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, value.zoom as number)),
    };
  } catch {
    return fallback;
  }
}

function hashString(text: string): number {
  let hash = 2166136261;
  for (let i = 0; i < text.length; i++) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6D2B79F5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function unitDots(key: string, count: number): DotOffset[] {
  const existing = dotCache.get(key);
  if (existing && existing.length >= count) return existing;
  const random = seededRandom(hashString(key));
  const out: DotOffset[] = new Array(count);
  for (let i = 0; i < count; i++) {
    const angle = random() * Math.PI * 2;
    const radius = Math.sqrt(random()); // uniform inside the disk
    out[i] = { x: Math.cos(angle) * radius, y: Math.sin(angle) * radius };
  }
  dotCache.set(key, out);
  return out;
}

function normalizeAngle(value: number): number {
  while (value > Math.PI) value -= Math.PI * 2;
  while (value < -Math.PI) value += Math.PI * 2;
  return value;
}

function project(
  lat: number,
  lon: number,
  rotation: number,
  tilt: number,
  cx: number,
  cy: number,
  radius: number,
): ScreenPoint {
  const la = lat * RAD;
  const lo = lon * RAD + rotation;
  const cl = Math.cos(la);
  const x = cl * Math.sin(lo);
  const y = Math.sin(la);
  let z = cl * Math.cos(lo);

  const ct = Math.cos(tilt);
  const st = Math.sin(tilt);
  const y2 = y * ct - z * st;
  z = y * st + z * ct;

  return {
    x: cx + x * radius,
    y: cy - y2 * radius,
    z,
    visible: z >= 0,
  };
}

function haversineKm(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const p1 = lat1 * DEG;
  const p2 = lat2 * DEG;
  const dp = (lat2 - lat1) * DEG;
  const dl = (lon2 - lon1) * DEG;
  const a = Math.sin(dp / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  return 6371 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
}

function asNumber(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function asString(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function textCallsign(text: string): string {
  for (const token of text.split(/\s+/)) {
    const value = token.trim().replace(/^[^A-Z0-9/]+|[^A-Z0-9/]+$/gi, '').toUpperCase();
    if (value.length < 3 || value.length > 16) continue;
    if (!/[A-Z]/.test(value) || !/[0-9]/.test(value)) continue;
    if (['CQ', 'DX', 'QRZ', 'TEST', 'RR73', '73'].includes(value)) continue;
    if (/^[A-R]{2}[0-9]{2}$/.test(value)) continue;
    return value;
  }
  return '';
}

function callsignFrom(row: DecodeRow): string {
  const payload = row.payload ?? {};
  for (const key of ['callsign', 'from', 'src', 'flight', 'station']) {
    const value = asString(payload[key]).trim().toUpperCase();
    if (value.length >= 3) return value;
  }
  const acars = payload.acars;
  if (acars && typeof acars === 'object') {
    const value = asString((acars as Record<string, unknown>).flight)
      || asString((acars as Record<string, unknown>).address);
    if (value.trim().length >= 3) return value.trim().toUpperCase();
  }
  const value = asString(payload.vessel && typeof payload.vessel === 'object'
    ? (payload.vessel as Record<string, unknown>).name
    : '');
  return value.trim() ? value.trim().toUpperCase() : textCallsign(row.text);
}

function originFrom(row: DecodeRow): { lat: number; lon: number; grid: string } | null {
  const payload = row.payload ?? {};
  let grid = asString(payload.grid).trim().toUpperCase();
  if (!grid) grid = extractGridFromText(row.mode, row.text);
  const center = grid ? gridCenter(grid) : null;
  if (center) return { lat: center.lat, lon: center.lon, grid };

  const lat = asNumber(payload.lat)
    ?? (payload.aprs && typeof payload.aprs === 'object'
      ? asNumber((payload.aprs as Record<string, unknown>).lat)
      : null);
  const lon = asNumber(payload.lon)
    ?? (payload.aprs && typeof payload.aprs === 'object'
      ? asNumber((payload.aprs as Record<string, unknown>).lon)
      : null);
  if (lat !== null && lon !== null && !(lat === 0 && lon === 0)) {
    return { lat, lon, grid: grid || gridFromLatLon(lat, lon) };
  }
  return null;
}

function formatDistance(km: number): string {
  if (!Number.isFinite(km) || km <= 0) return '—';
  if (km >= 1000) return `${(km / 1000).toFixed(1)} Mm`;
  return `${Math.round(km)} km`;
}

function roundRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  width: number,
  height: number,
  radius: number,
): void {
  const r = Math.min(radius, width / 2, height / 2);
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + width, y, x + width, y + height, r);
  ctx.arcTo(x + width, y + height, x, y + height, r);
  ctx.arcTo(x, y + height, x, y, r);
  ctx.arcTo(x, y, x + width, y, r);
  ctx.closePath();
}

const DecodeGlobe: Component<DecodeGlobeProps> = (props) => {
  let canvasEl: HTMLCanvasElement | undefined;
  let ctx: CanvasRenderingContext2D | null = null;
  let raf = 0;
  let disposed = false;
  let w = 0;
  let h = 0;
  let dpr = 1;
  let lastMs = Date.now();
  let lastPoll = 0;
  let seen = new Set<number>();
  let arcs: DecodeArc[] = [];
  let pendingArcs: Array<Omit<DecodeArc, 'startedAt'>> = [];
  let lastArcStartAt = 0;
  let lastArcCount = 0;
  const initialView = loadGlobeView();
  let rotation = initialView.rotation;
  let tilt = initialView.tilt;
  let zoom = initialView.zoom;
  let userView: GlobeView = { ...initialView };
  let savedView: GlobeView | null = null;
  let focusActive = false;
  let focusUntil = 0;
  let cameraTween: {
    from: GlobeView;
    to: GlobeView;
    startedAt: number;
    duration: number;
    kind: 'focus' | 'return';
  } | null = null;
  let lastViewPersistAt = 0;
  let lastFrame = 0;
  let dragging = false;
  let pinchDistance = 0;
  const pointers = new Map<number, { x: number; y: number }>();
  let lastPointerX = 0;
  let lastPointerY = 0;
  let lastInteraction = performance.now() - 6_000;
  let stars: Array<{ x: number; y: number; r: number; phase: number }> = [];
  const [arcCount, setArcCount] = createSignal(0);
  const [queuedCount, setQueuedCount] = createSignal(0);
  const [live, setLive] = createSignal(false);
  const [zoomLevel, setZoomLevel] = createSignal(initialView.zoom);
  const [simulating, setSimulating] = createSignal(false);
  const [hiddenModes, setHiddenModes] = createSignal<Set<string>>(loadHiddenModes());
  const [autoRotate, setAutoRotate] = createSignal(loadAutoRotate());
  let simulator: DecodeSimulator | null = null;

  const toggleAutoRotate = () => {
    setAutoRotate((enabled) => {
      const next = !enabled;
      saveAutoRotate(next);
      return next;
    });
  };

  const modeHidden = (mode: string): boolean => hiddenModes().has(mode.toLowerCase());

  const toggleMode = (mode: string): void => {
    const key = mode.toLowerCase();
    setHiddenModes((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      saveHiddenModes(next);
      return next;
    });
  };

  const decoderColors = createMemo(() => {
    void arcCount();
    const set = new Set<string>();
    const counts = new Map<string, number>();
    const add = (mode: string, count: number) => {
      if (!mode) return;
      const key = mode.toLowerCase();
      set.add(key);
      counts.set(key, (counts.get(key) ?? 0) + count);
    };

    for (const row of props.grids) {
      const modes = row.modes && row.modes.length > 0
        ? row.modes
        : [{ mode: row.mode ?? '', count: row.count }];
      for (const entry of modes) add(entry.mode, entry.count);
    }
    for (const row of props.positions) add(row.mode, row.count);
    for (const arc of arcs) add(arc.mode, 1);
    // Keep hidden decoders in the legend so they can be switched back on even
    // when no current decode of that type is present.
    for (const mode of hiddenModes()) add(mode, 0);

    const list = [...set].sort();
    const map = new Map<string, string>();
    list.forEach((mode) => map.set(mode, DECODER_PALETTE[decoderPaletteIndex(mode)]));
    return { list, map, counts };
  });

  const modeColor = (mode: string): string =>
    decoderColors().map.get(mode.toLowerCase()) ?? DECODER_PALETTE[0];

  // Only decoders with an actual location (grid or position) belong here.
  const legend = createMemo(() => {
    const colors = decoderColors();
    return colors.list
      .map((mode) => ({
        mode,
        color: colors.map.get(mode) ?? DECODER_PALETTE[0],
        count: colors.counts.get(mode) ?? 0,
      }))
      .sort((a, b) => b.count - a.count || a.mode.localeCompare(b.mode))
      .slice(0, 12);
  });

  const resize = () => {
    if (!canvasEl) return;
    const rect = canvasEl.getBoundingClientRect();
    dpr = window.devicePixelRatio || 1;
    w = Math.max(1, rect.width);
    h = Math.max(1, rect.height);
    canvasEl.width = Math.round(w * dpr);
    canvasEl.height = Math.round(h * dpr);
    ctx = canvasEl.getContext('2d');
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // Regenerate the star field at the new aspect ratio.
    stars = [];
    const count = Math.round((w * h) / 10_000);
    for (let i = 0; i < count; i++) {
      stars.push({
        x: Math.random() * w,
        y: Math.random() * h,
        r: Math.random() < 0.88 ? 0.55 : 1.15,
        phase: Math.random() * Math.PI * 2,
      });
    }
  };

  const persistUserView = () => {
    try {
      localStorage.setItem(GLOBE_VIEW_KEY, JSON.stringify(userView));
    } catch {
      /* storage unavailable */
    }
  };

  const captureUserView = () => {
    userView = { rotation, tilt, zoom };
  };

  const startViewTween = (to: GlobeView, duration: number, kind: 'focus' | 'return') => {
    const from: GlobeView = { rotation, tilt, zoom };
    cameraTween = {
      from,
      to: {
        ...to,
        rotation: from.rotation + normalizeAngle(to.rotation - from.rotation),
      },
      startedAt: performance.now(),
      duration,
      kind,
    };
  };

  const fitArcView = (arc: Omit<DecodeArc, 'startedAt'>): GlobeView => {
    const lat1 = arc.originLat * RAD;
    const lat2 = arc.stationLat * RAD;
    const lon1 = arc.originLon * RAD;
    const lon2 = arc.stationLon * RAD;
    // Circular mean handles arcs crossing the date line.
    const midLon = Math.atan2(Math.sin(lon1) + Math.sin(lon2), Math.cos(lon1) + Math.cos(lon2));
    const midLat = (lat1 + lat2) / 2;
    const angle = haversineKm(arc.originLat, arc.originLon, arc.stationLat, arc.stationLon) / 6371;
    const baseRadius = Math.min(w * 0.34, h * 0.44);
    const fitZoom = baseRadius > 0
      ? (0.78 * Math.min(w, h)) / (2 * baseRadius * Math.max(0.08, Math.sin(Math.min(Math.PI, angle) / 2)))
      : zoom;
    return {
      rotation: normalizeAngle(-midLon),
      tilt: Math.max(-1.1, Math.min(1.1, midLat)),
      zoom: Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, fitZoom)),
    };
  };

  const focusArc = (arc: Omit<DecodeArc, 'startedAt'>, now: number) => {
    if (!savedView) savedView = { ...userView };
    focusActive = true;
    focusUntil = now + 4_500;
    startViewTween(fitArcView(arc), 850, 'focus');
  };

  const cancelFocus = () => {
    cameraTween = null;
    focusActive = false;
    focusUntil = 0;
    savedView = null;
  };

  const startArc = (arc: Omit<DecodeArc, 'startedAt'>, now: number) => {
    if (!dragging && pointers.size === 0) focusArc(arc, now);
    lastArcStartAt = now;
    arcs.push({ ...arc, startedAt: now });
    if (arcs.length > 10) arcs.splice(0, arcs.length - 10);
    setArcCount(arcs.length);
  };

  const pushDecode = (row: DecodeRow) => {
    if (!props.station || !Number.isFinite(props.station.lat) || !Number.isFinite(props.station.lon)) return;
    const origin = originFrom(row);
    if (!origin) return;
    const distanceKm = haversineKm(
      origin.lat, origin.lon,
      props.station.lat, props.station.lon,
    );
    if (distanceKm < 20) return; // local reception, not a globe arc
    if (modeHidden(row.mode)) return;
    pendingArcs.push({
      id: row.id,
      originLat: origin.lat,
      originLon: origin.lon,
      stationLat: props.station.lat,
      stationLon: props.station.lon,
      callsign: callsignFrom(row) || origin.grid || row.mode.toUpperCase(),
      mode: row.mode.toUpperCase(),
      grid: origin.grid,
      distanceKm,
    });
    // A burst of decodes is shown in series instead of every banner fighting
    // for the newest slot. Keep the queue bounded during very busy periods.
    if (pendingArcs.length > ARC_QUEUE_MAX) {
      pendingArcs.splice(0, pendingArcs.length - ARC_QUEUE_MAX);
    }
    setQueuedCount(pendingArcs.length);
  };

  const toggleSimulation = () => {
    if (simulating()) {
      simulator?.stop();
      simulator = null;
      setSimulating(false);
      return;
    }
    simulator = new DecodeSimulator((rows) => {
      for (const row of rows) {
        pushDecode({
          id: row.id,
          decoderId: `sim-${row.mode}`,
          mode: row.mode,
          receivedMs: Date.now(),
          text: `SIM ${row.callsign}`,
          payload: { callsign: row.callsign, lat: row.lat, lon: row.lon },
        });
      }
    });
    simulator.start();
    setSimulating(true);
  };

  const poll = async () => {
    if (disposed) return;
    const now = Date.now();
    if (now - lastPoll < POLL_MS) return;
    lastPoll = now;
    try {
      const response = await fetch(
        `/api/decoder/history?since=${lastMs}&limit=100&includeUnconfigured=true`,
        { cache: 'no-store', credentials: 'same-origin' },
      );
      if (!response.ok) return;
      const page = await response.json() as { messages?: DecodeRow[] };
      const messages = Array.isArray(page.messages) ? page.messages : [];
      setLive(true);
      for (const row of messages.sort((a, b) => a.receivedMs - b.receivedMs)) {
        if (!Number.isFinite(row.receivedMs) || row.receivedMs < lastMs) continue;
        if (seen.has(row.id)) continue;
        seen.add(row.id);
        lastMs = Math.max(lastMs, row.receivedMs);
        pushDecode(row);
      }
    } catch {
      setLive(false);
    }
  };

  const draw = (now: number) => {
    if (disposed || !ctx) return;
    const c = ctx;
    const cx = w / 2;
    const cy = h * 0.5;
    const dt = now - (lastFrame || now);

    if (cameraTween) {
      const t = Math.min(1, (now - cameraTween.startedAt) / cameraTween.duration);
      const ease = 1 - (1 - t) ** 3;
      rotation = cameraTween.from.rotation + (cameraTween.to.rotation - cameraTween.from.rotation) * ease;
      tilt = cameraTween.from.tilt + (cameraTween.to.tilt - cameraTween.from.tilt) * ease;
      zoom = cameraTween.from.zoom + (cameraTween.to.zoom - cameraTween.from.zoom) * ease;
      setZoomLevel(zoom);
      if (t >= 1) {
        if (cameraTween.kind === 'return') savedView = null;
        cameraTween = null;
      }
    } else if (focusActive && now >= focusUntil) {
      focusActive = false;
      startViewTween(savedView ?? userView, 900, 'return');
    } else if (!dragging && !focusActive && autoRotate() && now - lastInteraction >= 5_000) {
      rotation += 0.000055 * dt;
    }

    const radius = Math.min(w * 0.34, h * 0.44) * zoom;
    lastFrame = now;

    if (!focusActive && !cameraTween && !dragging) {
      captureUserView();
      if (now - lastViewPersistAt >= 1000) {
        lastViewPersistAt = now;
        persistUserView();
      }
    }

    c.clearRect(0, 0, w, h);
    c.save();

    // Deep space backdrop.
    const bg = c.createRadialGradient(cx, cy, 10, cx, cy, Math.max(w, h) * 0.65);
    bg.addColorStop(0, 'rgba(0, 20, 32, 0.55)');
    bg.addColorStop(0.6, 'rgba(2, 5, 12, 0.92)');
    bg.addColorStop(1, 'rgba(1, 2, 7, 1)');
    c.fillStyle = bg;
    c.fillRect(0, 0, w, h);

    // Stars.
    for (const star of stars) {
      const twinkle = 0.45 + 0.35 * Math.sin(now * 0.001 + star.phase);
      c.fillStyle = `rgba(170, 235, 255, ${twinkle * 0.55})`;
      c.beginPath();
      c.arc(star.x, star.y, star.r, 0, Math.PI * 2);
      c.fill();
    }

    // Globe body and rim.
    c.save();
    c.shadowColor = 'rgba(0, 229, 255, 0.65)';
    c.shadowBlur = 22;
    c.beginPath();
    c.arc(cx, cy, radius, 0, Math.PI * 2);
    c.fillStyle = 'rgba(2, 10, 20, 0.88)';
    c.fill();
    c.strokeStyle = 'rgba(0, 229, 255, 0.75)';
    c.lineWidth = 1.2;
    c.stroke();
    c.restore();

    // Slight inner rim to sell the sphere.
    const rim = c.createRadialGradient(cx - radius * 0.25, cy - radius * 0.25, radius * 0.1, cx, cy, radius);
    rim.addColorStop(0, 'rgba(20, 80, 104, 0.16)');
    rim.addColorStop(0.7, 'rgba(0, 30, 52, 0.04)');
    rim.addColorStop(1, 'rgba(0, 0, 0, 0.35)');
    c.fillStyle = rim;
    c.beginPath();
    c.arc(cx, cy, radius - 1, 0, Math.PI * 2);
    c.fill();

    const line = (a: ScreenPoint, b: ScreenPoint, alpha: number) => {
      if (!a.visible || !b.visible) return;
      c.strokeStyle = `rgba(0, 229, 255, ${alpha})`;
      c.beginPath();
      c.moveTo(a.x, a.y);
      c.lineTo(b.x, b.y);
      c.stroke();
    };

    // Wireframe: meridians and parallels, front hemisphere only.
    c.save();
    c.lineWidth = 0.65;
    for (let lon = -180; lon < 180; lon += 15) {
      let previous: ScreenPoint | null = null;
      for (let lat = -90; lat <= 90; lat += 3) {
        const point = project(lat, lon, rotation, tilt, cx, cy, radius);
        if (previous) line(previous, point, 0.20 + 0.16 * Math.max(0, point.z));
        previous = point;
      }
    }
    for (let lat = -75; lat <= 75; lat += 15) {
      let previous: ScreenPoint | null = null;
      for (let lon = -180; lon <= 180; lon += 4) {
        const point = project(lat, lon, rotation, tilt, cx, cy, radius);
        if (previous) line(previous, point, 0.18 + 0.18 * Math.max(0, point.z));
        previous = point;
      }
    }
    c.restore();

    // Continents: a soft cyan glow under a bright wire outline. Only the
    // visible hemisphere is drawn, which keeps the sphere reading as 3D.
    c.save();
    c.lineJoin = 'round';
    c.lineCap = 'round';
    for (const pass of [0, 1]) {
      c.strokeStyle = pass === 0
        ? 'rgba(0, 229, 255, 0.10)'
        : 'rgba(105, 245, 255, 0.58)';
      c.lineWidth = pass === 0 ? 2.8 : 0.9;
      c.shadowColor = pass === 0 ? 'rgba(0, 229, 255, 0.55)' : 'transparent';
      c.shadowBlur = pass === 0 ? 8 : 0;
      for (const ring of CONTINENT_RINGS) {
        if (ring.length < 2) continue;
        c.beginPath();
        let drawing = false;
        let previous = project(ring[0][1], ring[0][0], rotation, tilt, cx, cy, radius);
        for (let i = 1; i < ring.length; i++) {
          const point = project(ring[i][1], ring[i][0], rotation, tilt, cx, cy, radius);
          if (previous.visible && point.visible) {
            if (!drawing) {
              c.moveTo(previous.x, previous.y);
              drawing = true;
            }
            c.lineTo(point.x, point.y);
          } else {
            drawing = false;
          }
          previous = point;
        }
        c.stroke();
      }
    }
    c.restore();

    // Coverage points from the selected analytics range: one dot per decode,
    // scattered inside the old cluster radius and coloured by its decoder.
    for (const row of props.grids) {
      const center = gridCenter(row.grid);
      if (!center) continue;
      const point = project(center.lat, center.lon, rotation, tilt, cx, cy, radius);
      if (!point.visible) continue;
      const modes = (row.modes && row.modes.length > 0
        ? row.modes
        : [{ mode: row.mode ?? '', count: row.count }])
        .slice()
        .sort((a, b) => b.count - a.count);
      for (const entry of modes) {
        if (modeHidden(entry.mode)) continue;
        const color = modeColor(entry.mode);
        const spread = (1.6 + Math.min(2.4, Math.log2(entry.count + 1) * 0.55)) * zoom;
        const dots = unitDots(`grid:${row.grid}:${entry.mode}`, entry.count);
        c.save();
        c.fillStyle = withAlpha(color, 0.88);
        c.shadowColor = color;
        c.shadowBlur = 4;
        for (let i = 0; i < entry.count; i++) {
          const dot = dots[i];
          c.beginPath();
          c.arc(point.x + dot.x * spread, point.y + dot.y * spread, 1.05, 0, Math.PI * 2);
          c.fill();
        }
        c.restore();
      }
    }
    for (const row of props.positions) {
      if (modeHidden(row.mode)) continue;
      const point = project(row.lat, row.lon, rotation, tilt, cx, cy, radius);
      if (!point.visible) continue;
      const color = modeColor(row.mode);
      const spread = (2.0 + Math.min(3.0, Math.log2(row.count + 1) * 0.8)) * zoom;
      const dots = unitDots(`pos:${row.lat.toFixed(2)}:${row.lon.toFixed(2)}:${row.mode}`, row.count);
      c.save();
      c.fillStyle = withAlpha(color, 0.9);
      c.shadowColor = color;
      c.shadowBlur = 5;
      for (let i = 0; i < row.count; i++) {
        const dot = dots[i];
        c.beginPath();
        c.arc(point.x + dot.x * spread, point.y + dot.y * spread, 1.15, 0, Math.PI * 2);
        c.fill();
      }
      c.restore();
    }

    // Station marker.
    if (props.station && Number.isFinite(props.station.lat) && Number.isFinite(props.station.lon)
      && !(props.station.lat === 0 && props.station.lon === 0)) {
      const station = project(props.station.lat, props.station.lon, rotation, tilt, cx, cy, radius);
      if (station.visible) {
        const pulse = 0.5 + 0.5 * Math.sin(now * 0.004);
        c.save();
        c.shadowColor = 'rgba(0, 229, 255, 0.9)';
        c.shadowBlur = 14;
        c.fillStyle = '#00e5ff';
        c.beginPath();
        c.arc(station.x, station.y, 4.2, 0, Math.PI * 2);
        c.fill();
        c.strokeStyle = `rgba(0, 229, 255, ${0.25 + pulse * 0.35})`;
        c.lineWidth = 1;
        c.beginPath();
        c.arc(station.x, station.y, 9 + pulse * 5, 0, Math.PI * 2);
        c.stroke();
        c.restore();
      }
    }

    // Active decode arcs, newest last. Burst arrivals wait their turn so each
    // arc's banner gets the stage for a moment.
    const nowMs = performance.now();
    if (
      pendingArcs.length > 0 &&
      (lastArcStartAt === 0 ||
        nowMs - lastArcStartAt >= (pendingArcs.length > 1 ? ARC_START_GAP_FAST_MS : ARC_START_GAP_MS))
    ) {
      startArc(pendingArcs.shift()!, nowMs);
      setQueuedCount(pendingArcs.length);
    }
    arcs = arcs.filter((arc) => nowMs - arc.startedAt < ARC_LIFETIME_MS);
    if (arcs.length !== lastArcCount) {
      lastArcCount = arcs.length;
      setArcCount(arcs.length);
    }
    const bubbleArcs: DecodeArc[] = [];
    for (const arc of arcs) {
      if (modeHidden(arc.mode)) continue;
      const age = nowMs - arc.startedAt;
      const progress = Math.min(1, age / ARC_TRAVEL_MS);
      const ease = 1 - (1 - progress) ** 3;
      const origin = project(arc.originLat, arc.originLon, rotation, tilt, cx, cy, radius);
      const station = project(arc.stationLat, arc.stationLon, rotation, tilt, cx, cy, radius);
      if (!origin.visible && !station.visible) continue;

      const dx = station.x - origin.x;
      const dy = station.y - origin.y;
      const px = -dy;
      const py = dx;
      const len = Math.hypot(px, py) || 1;
      const lift = Math.min(150, Math.max(34, Math.hypot(dx, dy) * 0.35));
      const c1x = origin.x + dx * 0.24 + (px / len) * lift;
      const c1y = origin.y + dy * 0.24 + (py / len) * lift;
      const c2x = origin.x + dx * 0.76 + (px / len) * lift;
      const c2y = origin.y + dy * 0.76 + (py / len) * lift;
      const points: Array<[number, number]> = [];
      for (let i = 0; i <= 36; i++) {
        const t = (i / 36) * ease;
        const u = 1 - t;
        points.push([
          u ** 3 * origin.x + 3 * u ** 2 * t * c1x + 3 * u * t ** 2 * c2x + t ** 3 * station.x,
          u ** 3 * origin.y + 3 * u ** 2 * t * c1y + 3 * u * t ** 2 * c2y + t ** 3 * station.y,
        ]);
      }

      const fade = progress < 1 ? 1 : Math.max(0, 1 - (age - ARC_TRAVEL_MS) / (ARC_LIFETIME_MS - ARC_TRAVEL_MS));
      const color = modeColor(arc.mode);
      const gradient = c.createLinearGradient(origin.x, origin.y, station.x, station.y);
      gradient.addColorStop(0, withAlpha(color, 0.9 * fade));
      gradient.addColorStop(0.55, withAlpha(color, 0.72 * fade));
      gradient.addColorStop(1, 'rgba(0, 229, 255, 0.95)');
      c.save();
      c.beginPath();
      points.forEach(([x, y], index) => {
        if (index === 0) c.moveTo(x, y);
        else c.lineTo(x, y);
      });
      // Wide neon halo under the crisp core stroke.
      c.shadowColor = color;
      c.shadowBlur = 18;
      c.strokeStyle = withAlpha(color, 0.20 * fade);
      c.lineWidth = 6;
      c.stroke();
      // Crisp gradient core.
      c.shadowBlur = 8;
      c.strokeStyle = gradient;
      c.lineWidth = 1.8;
      c.stroke();
      if (progress < 1) {
        const head = points[points.length - 1];
        c.fillStyle = '#ffffff';
        c.shadowBlur = 24;
        c.beginPath();
        c.arc(head[0], head[1], 2.6, 0, Math.PI * 2);
        c.fill();
      }
      c.restore();

      // Origin beacon.
      if (origin.visible) {
        c.save();
        c.shadowColor = color;
        c.shadowBlur = 12;
        c.fillStyle = withAlpha(color, 0.82 * fade);
        c.beginPath();
        c.arc(origin.x, origin.y, 2.4, 0, Math.PI * 2);
        c.fill();
        c.restore();
      }

      if (progress > 0.52) {
        bubbleArcs.push(arc);
      }
    }

    // One banner per live arc. Overlapping banners are nudged to the nearest
    // free vertical slot instead of competing for a single newest slot.
    if (bubbleArcs.length > 0) {
      interface BannerBox {
        arc: DecodeArc;
        label: string;
        detail: string;
        color: string;
        alpha: number;
        x: number;
        y: number;
        w: number;
        h: number;
      }

      const boxes: BannerBox[] = [];
      for (const arc of bubbleArcs) {
        const age = nowMs - arc.startedAt;
        const progress = Math.min(1, age / ARC_TRAVEL_MS);
        const bubbleProgress = Math.min(1, Math.max(0, (progress - 0.42) / 0.35));
        if (bubbleProgress <= 0) continue;
        const origin = project(arc.originLat, arc.originLon, rotation, tilt, cx, cy, radius);
        const station = project(arc.stationLat, arc.stationLon, rotation, tilt, cx, cy, radius);
        const mx = (origin.x + station.x) / 2;
        const my = (origin.y + station.y) / 2 - 34;
        const label = `${arc.callsign}  ·  ${arc.mode}`;
        const grid = arc.grid ? `${arc.grid}  ·  ` : '';
        const detail = `${grid}${formatDistance(arc.distanceKm)}`;
        const fade = progress < 1
          ? 1
          : Math.max(0, 1 - (age - ARC_TRAVEL_MS) / (ARC_LIFETIME_MS - ARC_TRAVEL_MS));
        c.font = '600 11px "JetBrains Mono", ui-monospace, monospace';
        const labelWidth = c.measureText(label).width;
        c.font = '10px "JetBrains Mono", ui-monospace, monospace';
        const detailWidth = c.measureText(detail).width;
        const boxWidth = Math.max(labelWidth, detailWidth) + 18;
        const boxHeight = 40;
        boxes.push({
          arc,
          label,
          detail,
          color: modeColor(arc.mode),
          alpha: bubbleProgress * fade,
          x: Math.max(8, Math.min(w - boxWidth - 8, mx - boxWidth / 2)),
          y: Math.max(8, Math.min(h - boxHeight - 8, my - boxHeight / 2)),
          w: boxWidth,
          h: boxHeight,
        });
      }

      const placed: BannerBox[] = [];
      for (const box of boxes) {
        const desired = box.y;
        const candidates = [desired, 8, Math.max(8, h - box.h - 8)];
        for (const other of placed) {
          candidates.push(other.y - box.h - 4, other.y + other.h + 4);
        }
        let best = desired;
        let bestDistance = Number.POSITIVE_INFINITY;
        for (const candidate of candidates) {
          const y = Math.max(8, Math.min(h - box.h - 8, candidate));
          const overlaps = placed.some((other) =>
            box.x < other.x + other.w &&
            box.x + box.w > other.x &&
            y < other.y + other.h &&
            y + box.h > other.y
          );
          if (!overlaps) {
            const distance = Math.abs(y - desired);
            if (distance < bestDistance) {
              best = y;
              bestDistance = distance;
            }
          }
        }
        box.y = best;
        placed.push(box);
      }

      for (const box of placed) {
        c.save();
        c.globalAlpha = box.alpha;
        c.fillStyle = 'rgba(2, 8, 19, 0.88)';
        c.strokeStyle = withAlpha(box.color, 0.78);
        c.lineWidth = 1;
        c.shadowColor = withAlpha(box.color, 0.6);
        c.shadowBlur = 12;
        roundRect(c, box.x, box.y, box.w, box.h, 4);
        c.fill();
        c.stroke();
        c.shadowBlur = 0;
        c.fillStyle = '#d9fbff';
        c.font = '600 11px "JetBrains Mono", ui-monospace, monospace';
        c.fillText(box.label, box.x + 9, box.y + 15);
        c.fillStyle = 'rgba(140, 220, 245, 0.78)';
        c.font = '10px "JetBrains Mono", ui-monospace, monospace';
        c.fillText(box.detail, box.x + 9, box.y + 29);
        c.restore();
      }
    }

    c.restore();
    raf = requestAnimationFrame(draw);
  };

  onMount(() => {
    if (!canvasEl) return;
    lastMs = props.serverTimeMs && props.serverTimeMs > 0
      ? props.serverTimeMs
      : Date.now();
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(canvasEl);
    canvasEl.addEventListener('wheel', onWheel, { passive: false });
    raf = requestAnimationFrame(draw);
    const pollTimer = setInterval(() => { void poll(); }, POLL_MS);
    void poll();
    // Hidden simulator trigger: /analytics?sim=1 (no visible control).
    if (new URLSearchParams(location.search).get('sim') === '1') toggleSimulation();
    onCleanup(() => {
      observer.disconnect();
      canvasEl?.removeEventListener('wheel', onWheel);
      clearInterval(pollTimer);
    });
  });

  onCleanup(() => {
    disposed = true;
    simulator?.stop();
    cancelAnimationFrame(raf);
  });

  const pointerDistance = (): number => {
    const points = [...pointers.values()];
    if (points.length < 2) return 0;
    return Math.hypot(points[1].x - points[0].x, points[1].y - points[0].y);
  };

  const applyZoom = (value: number) => {
    const next = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, value));
    if (next !== zoom) {
      zoom = next;
      setZoomLevel(next);
    }
  };

  const onPointerDown = (event: PointerEvent) => {
    if (!canvasEl) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    cancelFocus();
    lastInteraction = performance.now();
    if (pointers.size === 1) {
      dragging = true;
      lastPointerX = event.clientX;
      lastPointerY = event.clientY;
      pinchDistance = 0;
    } else if (pointers.size === 2) {
      // Second finger: rotation stops, pinch starts.
      dragging = false;
      pinchDistance = pointerDistance();
    }
    try {
      canvasEl.setPointerCapture(event.pointerId);
    } catch {
      /* synthetic/unsupported pointer */
    }
    event.preventDefault();
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!canvasEl || !pointers.has(event.pointerId)) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    lastInteraction = performance.now();

    if (pointers.size >= 2) {
      const distance = pointerDistance();
      if (pinchDistance > 0 && distance > 0) {
        applyZoom(zoom * (distance / pinchDistance));
      }
      pinchDistance = distance;
      event.preventDefault();
      return;
    }

    if (!dragging) return;
    const dx = event.clientX - lastPointerX;
    const dy = event.clientY - lastPointerY;
    lastPointerX = event.clientX;
    lastPointerY = event.clientY;
    rotation += dx * 0.006;
    tilt = Math.max(-1.1, Math.min(1.1, tilt + dy * 0.0025));
    event.preventDefault();
  };

  const onPointerUp = (event: PointerEvent) => {
    pointers.delete(event.pointerId);
    lastInteraction = performance.now();
    if (canvasEl?.hasPointerCapture(event.pointerId)) {
      canvasEl.releasePointerCapture(event.pointerId);
    }

    if (pointers.size === 0) {
      dragging = false;
      pinchDistance = 0;
      if (!focusActive && !cameraTween) {
        captureUserView();
        persistUserView();
      }
    } else if (pointers.size === 1) {
      // Lifted one finger of a pinch → resume rotating with the remaining one.
      const point = [...pointers.values()][0];
      dragging = true;
      lastPointerX = point.x;
      lastPointerY = point.y;
      pinchDistance = 0;
    }
  };

  const onPointerCancel = (event: PointerEvent) => {
    pointers.delete(event.pointerId);
    dragging = false;
    pinchDistance = 0;
    lastInteraction = performance.now();
    if (canvasEl?.hasPointerCapture(event.pointerId)) {
      canvasEl.releasePointerCapture(event.pointerId);
    }
  };

  const onWheel = (event: WheelEvent) => {
    event.preventDefault();
    cancelFocus();
    applyZoom(zoom * Math.exp(-event.deltaY * 0.0012));
    lastInteraction = performance.now();
    captureUserView();
    persistUserView();
  };

  return (
    <div class="relative w-full h-[460px] sm:h-[520px] overflow-hidden rounded-sm border border-cyan/20 bg-black">
      <canvas
        ref={canvasEl}
        class="absolute inset-0 w-full h-full touch-none cursor-grab active:cursor-grabbing"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
      />
      <div class="absolute left-2.5 top-2 text-[10px] font-mono uppercase tracking-[0.18em] text-cyan/80 pointer-events-none">
        Live decode globe
      </div>
      <div class="absolute left-2.5 bottom-2 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        drag / one finger to rotate · wheel / pinch to zoom ({zoomLevel().toFixed(1)}×) · auto-resumes after 5s
      </div>
      <div class="absolute right-2.5 top-2 flex items-center gap-1.5 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        <span class={`w-1.5 h-1.5 rounded-full ${live() ? 'bg-cyan shadow-[0_0_8px_#00e5ff]' : 'bg-text-dim'}`} />
        {live() ? 'live' : 'connecting'} · {arcCount()} arcs
        <Show when={queuedCount() > 0}> · {queuedCount()} queued</Show>
      </div>
      <Show when={legend().length > 0}>
        <div
          class="absolute right-2.5 top-9 max-h-[calc(100%-6rem)] overflow-y-auto rounded-sm border border-white/10 bg-black/45 px-1.5 py-1 backdrop-blur-sm select-none"
          title="Click a decoder to show or hide its spots"
        >
          <div class="mb-1 text-[8px] font-mono uppercase tracking-[0.16em] text-text-dim">Decoders</div>
          <For each={legend()}>
            {(row) => {
              const hidden = () => modeHidden(row.mode);
              return (
                <button
                  type="button"
                  class={`flex w-full cursor-pointer items-center gap-1.5 py-px text-left transition-colors ${
                    hidden()
                      ? 'opacity-35 hover:opacity-70 hover:bg-white/5'
                      : 'hover:bg-white/10'
                  }`}
                  onClick={() => toggleMode(row.mode)}
                  role="switch"
                  aria-checked={!hidden()}
                  aria-label={`Toggle ${row.mode.toUpperCase()} spots`}
                  title={`${row.mode.toUpperCase()} spots are ${hidden() ? 'hidden' : 'shown'} — click to ${hidden() ? 'show' : 'hide'} them`}
                >
                  <span
                    class="h-1.5 w-1.5 shrink-0 rounded-full"
                    style={{
                      background: row.color,
                      'box-shadow': hidden() ? 'none' : `0 0 6px ${row.color}`,
                    }}
                  />
                  <span class={`text-[8px] font-mono uppercase tracking-wider text-text-secondary ${hidden() ? 'line-through' : ''}`}>
                    {row.mode}
                  </span>
                  <Show when={row.count > 0}>
                    <span class="ml-auto pl-2 text-[8px] font-mono tabular-nums text-text-dim">
                      {row.count}
                    </span>
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
      </Show>
      <button
        type="button"
        class={`absolute right-2.5 bottom-2.5 z-10 inline-flex h-6 w-6 cursor-pointer items-center justify-center
                rounded-sm border bg-black/45 backdrop-blur-sm transition-colors ${
          autoRotate()
            ? 'border-cyan/40 text-cyan hover:bg-cyan/10 shadow-[0_0_8px_rgba(0,229,255,0.25)]'
            : 'border-white/15 text-text-dim hover:text-text-secondary hover:border-white/30'
        }`}
        onClick={toggleAutoRotate}
        aria-pressed={autoRotate()}
        aria-label={autoRotate() ? 'Pause globe auto-rotation' : 'Enable globe auto-rotation'}
        title={autoRotate() ? 'Auto-rotation on — click to pause' : 'Auto-rotation off — click to enable'}
      >
        <svg class="h-3.5 w-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
          <path d="M13 8a5 5 0 1 1-1.46-3.54" />
          <path d="M13 2v3h-3" />
          <Show when={!autoRotate()}>
            <line x1="2.5" y1="13.5" x2="13.5" y2="2.5" />
          </Show>
        </svg>
      </button>

      <Show when={arcCount() === 0}>
        <div class="absolute inset-x-0 bottom-3 text-center text-[9px] font-mono text-text-dim pointer-events-none">
          Listening for new grid-bearing decodes…
        </div>
      </Show>
      <div class="absolute inset-x-0 bottom-0 h-16 pointer-events-none bg-gradient-to-t from-black/60 to-transparent" />
    </div>
  );
};

export default DecodeGlobe;
