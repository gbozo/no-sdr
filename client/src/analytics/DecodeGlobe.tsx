// ============================================================
// node-sdr — live neon decode globe
// ============================================================
// Canvas orthographic globe with a rotating wireframe, decode-origin
// markers and animated Bezier arcs from each new grid-bearing decode
// to the receiver. New decodes are fetched incrementally so the globe
// can live alongside the static analytics page.

import { Component, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { extractGridFromText, gridCenter } from '~/shared';
import { CONTINENT_RINGS } from './continents.js';

interface GlobeStation {
  callsign: string;
  location: string;
  lat: number;
  lon: number;
}

interface GridRow {
  grid: string;
  count: number;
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
const POLL_MS = 2_500;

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
    return { lat, lon, grid };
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
  let lastArcCount = 0;
  let rotation = 0;
  let tilt = -0.24;
  let lastFrame = 0;
  let dragging = false;
  let lastPointerX = 0;
  let lastPointerY = 0;
  let lastInteraction = performance.now() - 6_000;
  let targetRotation: number | null = null;
  let focusUntil = 0;
  let stars: Array<{ x: number; y: number; r: number; phase: number }> = [];
  const [arcCount, setArcCount] = createSignal(0);
  const [live, setLive] = createSignal(false);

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

  const pushDecode = (row: DecodeRow) => {
    if (!props.station || !Number.isFinite(props.station.lat) || !Number.isFinite(props.station.lon)) return;
    const origin = originFrom(row);
    if (!origin) return;
    const distanceKm = haversineKm(
      origin.lat, origin.lon,
      props.station.lat, props.station.lon,
    );
    if (distanceKm < 20) return; // local reception, not a globe arc
    const midLon = ((origin.lon + props.station.lon) / 2) * RAD;
    targetRotation = -midLon;
    focusUntil = performance.now() + 4_500;
    arcs.push({
      id: row.id,
      startedAt: performance.now(),
      originLat: origin.lat,
      originLon: origin.lon,
      stationLat: props.station.lat,
      stationLon: props.station.lon,
      callsign: callsignFrom(row) || origin.grid || row.mode.toUpperCase(),
      mode: row.mode.toUpperCase(),
      grid: origin.grid,
      distanceKm,
    });
    if (arcs.length > 10) arcs.splice(0, arcs.length - 10);
    setArcCount(arcs.length);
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
    const radius = Math.min(w * 0.34, h * 0.44);
    const dt = now - (lastFrame || now);

    if (!dragging && targetRotation !== null && now < focusUntil) {
      rotation += normalizeAngle(targetRotation - rotation) * Math.min(1, dt / 360);
    } else if (!dragging && now - lastInteraction >= 5_000) {
      rotation += 0.000055 * dt;
      targetRotation = null;
    }
    lastFrame = now;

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

    // Coverage points from the selected analytics range.
    for (const row of props.grids) {
      const center = gridCenter(row.grid);
      if (!center) continue;
      const point = project(center.lat, center.lon, rotation, tilt, cx, cy, radius);
      if (!point.visible) continue;
      const alpha = 0.22 + Math.min(0.65, Math.log2(row.count + 1) * 0.15);
      c.fillStyle = `rgba(0, 229, 255, ${alpha})`;
      c.beginPath();
      c.arc(point.x, point.y, 1.5 + Math.min(2.2, Math.log2(row.count + 1) * 0.55), 0, Math.PI * 2);
      c.fill();
    }
    for (const row of props.positions) {
      const point = project(row.lat, row.lon, rotation, tilt, cx, cy, radius);
      if (!point.visible) continue;
      c.fillStyle = 'rgba(255, 43, 214, 0.62)';
      c.beginPath();
      c.arc(point.x, point.y, 1.4, 0, Math.PI * 2);
      c.fill();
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

    // Active decode arcs, newest last.
    const nowMs = performance.now();
    arcs = arcs.filter((arc) => nowMs - arc.startedAt < ARC_LIFETIME_MS);
    if (arcs.length !== lastArcCount) {
      lastArcCount = arcs.length;
      setArcCount(arcs.length);
    }
    let bubbleArc: DecodeArc | null = null;
    for (const arc of arcs) {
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
      const gradient = c.createLinearGradient(origin.x, origin.y, station.x, station.y);
      gradient.addColorStop(0, `rgba(255, 43, 214, ${0.82 * fade})`);
      gradient.addColorStop(0.55, `rgba(120, 160, 255, ${0.9 * fade})`);
      gradient.addColorStop(1, `rgba(0, 229, 255, ${0.95 * fade})`);
      c.save();
      c.shadowColor = 'rgba(0, 229, 255, 0.8)';
      c.shadowBlur = 10;
      c.strokeStyle = gradient;
      c.lineWidth = 1.5;
      c.beginPath();
      points.forEach(([x, y], index) => {
        if (index === 0) c.moveTo(x, y);
        else c.lineTo(x, y);
      });
      c.stroke();
      if (progress < 1) {
        const head = points[points.length - 1];
        c.fillStyle = '#ffffff';
        c.shadowBlur = 18;
        c.beginPath();
        c.arc(head[0], head[1], 2.4, 0, Math.PI * 2);
        c.fill();
      }
      c.restore();

      // Origin beacon.
      if (origin.visible) {
        c.fillStyle = `rgba(255, 43, 214, ${0.65 * fade})`;
        c.beginPath();
        c.arc(origin.x, origin.y, 2.2, 0, Math.PI * 2);
        c.fill();
      }

      if (progress > 0.52) {
        if (!bubbleArc || arc.startedAt > bubbleArc.startedAt) bubbleArc = arc;
      }
    }

    // Info bubble for the newest arc, riding above the midpoint.
    if (bubbleArc) {
      const age = nowMs - bubbleArc.startedAt;
      const progress = Math.min(1, age / ARC_TRAVEL_MS);
      const bubbleProgress = Math.min(1, Math.max(0, (progress - 0.42) / 0.35));
      const origin = project(bubbleArc.originLat, bubbleArc.originLon, rotation, tilt, cx, cy, radius);
      const station = project(bubbleArc.stationLat, bubbleArc.stationLon, rotation, tilt, cx, cy, radius);
      const mx = (origin.x + station.x) / 2;
      const my = (origin.y + station.y) / 2 - 34;
      const label = `${bubbleArc.callsign}  ·  ${bubbleArc.mode}`;
      const grid = bubbleArc.grid ? `${bubbleArc.grid}  ·  ` : '';
      const bubbleFade = progress < 1
        ? 1
        : Math.max(0, 1 - (age - ARC_TRAVEL_MS) / (ARC_LIFETIME_MS - ARC_TRAVEL_MS));
      c.save();
      c.globalAlpha = bubbleProgress * bubbleFade;
      c.font = '600 11px "JetBrains Mono", ui-monospace, monospace';
      const labelWidth = c.measureText(label).width;
      c.font = '10px "JetBrains Mono", ui-monospace, monospace';
      const detailWidth = c.measureText(`${grid}${formatDistance(bubbleArc.distanceKm)}`).width;
      const boxWidth = Math.max(labelWidth, detailWidth) + 18;
      const boxHeight = 40;
      const bx = Math.max(8, Math.min(w - boxWidth - 8, mx - boxWidth / 2));
      const by = Math.max(8, Math.min(h - boxHeight - 8, my - boxHeight / 2));
      c.fillStyle = 'rgba(2, 8, 19, 0.88)';
      c.strokeStyle = 'rgba(0, 229, 255, 0.72)';
      c.lineWidth = 1;
      c.shadowColor = 'rgba(0, 229, 255, 0.55)';
      c.shadowBlur = 12;
      roundRect(c, bx, by, boxWidth, boxHeight, 4);
      c.fill();
      c.stroke();
      c.shadowBlur = 0;
      c.fillStyle = '#d9fbff';
      c.font = '600 11px "JetBrains Mono", ui-monospace, monospace';
      c.fillText(label, bx + 9, by + 15);
      c.fillStyle = 'rgba(140, 220, 245, 0.78)';
      c.font = '10px "JetBrains Mono", ui-monospace, monospace';
      c.fillText(`${grid}${formatDistance(bubbleArc.distanceKm)}`, bx + 9, by + 29);
      c.restore();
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
    raf = requestAnimationFrame(draw);
    const pollTimer = setInterval(() => { void poll(); }, POLL_MS);
    void poll();
    onCleanup(() => {
      observer.disconnect();
      clearInterval(pollTimer);
    });
  });

  onCleanup(() => {
    disposed = true;
    cancelAnimationFrame(raf);
  });

  const onPointerDown = (event: PointerEvent) => {
    if (!canvasEl) return;
    dragging = true;
    targetRotation = null;
    focusUntil = 0;
    lastPointerX = event.clientX;
    lastPointerY = event.clientY;
    lastInteraction = performance.now();
    canvasEl.setPointerCapture(event.pointerId);
    event.preventDefault();
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!dragging) return;
    const dx = event.clientX - lastPointerX;
    const dy = event.clientY - lastPointerY;
    lastPointerX = event.clientX;
    lastPointerY = event.clientY;
    rotation += dx * 0.006;
    tilt = Math.max(-1.1, Math.min(1.1, tilt + dy * 0.0025));
    lastInteraction = performance.now();
    event.preventDefault();
  };

  const onPointerUp = (event: PointerEvent) => {
    dragging = false;
    lastInteraction = performance.now();
    if (canvasEl?.hasPointerCapture(event.pointerId)) {
      canvasEl.releasePointerCapture(event.pointerId);
    }
  };

  return (
    <div class="relative w-full h-[460px] sm:h-[520px] overflow-hidden rounded-sm border border-cyan/20 bg-black">
      <canvas
        ref={canvasEl}
        class="absolute inset-0 w-full h-full touch-none cursor-grab active:cursor-grabbing"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
      />
      <div class="absolute left-2.5 top-2 text-[10px] font-mono uppercase tracking-[0.18em] text-cyan/80 pointer-events-none">
        Live decode globe
      </div>
      <div class="absolute left-2.5 bottom-2 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        drag to rotate · auto-resumes after 5s
      </div>
      <div class="absolute right-2.5 top-2 flex items-center gap-1.5 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        <span class={`w-1.5 h-1.5 rounded-full ${live() ? 'bg-cyan shadow-[0_0_8px_#00e5ff]' : 'bg-text-dim'}`} />
        {live() ? 'live' : 'connecting'} · {arcCount()} arcs
      </div>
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
