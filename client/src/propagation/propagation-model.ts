// ============================================================
// node-sdr — HF propagation model for the planetary-weather page
// ============================================================
// Port of the useful parts of PhantomSDR-Plus's propagation model:
// one-hop F2 geometry, nearest-ionosonde weighting, D-layer absorption
// after ITU-R P.533, and band grades / directional reach rings.
// The model is deliberately an estimate, not a prediction service.

export interface LatLon {
  lat: number;
  lon: number;
}

export interface StationInfo extends LatLon {
  callsign: string;
  location: string;
}

export interface IonosondeRaw {
  station?: {
    name?: string;
    code?: string;
    latitude?: string | number;
    longitude?: string | number;
  };
  time?: string;
  fof2?: number | string | null;
  mufd?: number | string | null;
  hmf2?: number | string | null;
  cs?: number | null;
}

export interface Ionosonde {
  name: string;
  code: string;
  lat: number;
  lon: number;
  fof2: number;
  mufd: number;
  hmf2: number;
  ageMin: number;
  fresh: boolean;
  weight: number;
}

export interface IonoProfile {
  fof2: number;
  mufd: number;
  hmf2: number;
  stations: Ionosonde[];
}

export interface SpaceWeather {
  sfi: number;
  kp: number;
  xray: number;
  solarWind: number;
  bz: number;
  ssn: number | null;
}

export interface BandDef {
  name: string;
  frequency: number;
}

export interface RingDef {
  label: string;
  hopKm: number;
  hops: number;
}

export interface BandGradeRow {
  band: BandDef;
  grades: number[];
  mufs: number[];
  best: number;
}

export interface ReachOutline {
  inner: LatLon[][];
  outer: LatLon[][];
  open: boolean;
  minKm: number;
  maxKm: number;
}

export interface ContourLine {
  level: number;
  points: [lon: number, lat: number][];
}

export interface ContourIndex {
  tiles: Map<string, number[]>;
  levels: number[];
}

export interface GeoJsonFeature {
  properties?: Record<string, unknown>;
  geometry?: {
    type?: string;
    coordinates?: unknown;
  };
}

export interface GeoJson {
  features?: GeoJsonFeature[];
}

export const BANDS: readonly BandDef[] = [
  { name: '160 m', frequency: 1.9 },
  { name: '80 m', frequency: 3.65 },
  { name: '60 m', frequency: 5.36 },
  { name: '40 m', frequency: 7.1 },
  { name: '30 m', frequency: 10.12 },
  { name: '20 m', frequency: 14.15 },
  { name: '17 m', frequency: 18.1 },
  { name: '15 m', frequency: 21.2 },
  { name: '12 m', frequency: 24.94 },
  { name: '10 m', frequency: 28.5 },
  { name: '6 m', frequency: 50.2 },
];

export const RINGS: readonly RingDef[] = [
  { label: '0–300 km', hopKm: 150, hops: 1 },
  { label: '300–1000 km', hopKm: 650, hops: 1 },
  { label: '1000–2000 km', hopKm: 1500, hops: 1 },
  { label: '2000–3000 km', hopKm: 2500, hops: 1 },
  { label: 'DX 3000+ km', hopKm: 3000, hops: 2 },
];

const RE = 6371;
const D2R = Math.PI / 180;
const R2D = 180 / Math.PI;
const FOF2_LAG_MIN = 90;
const REACH_BRG = 10;
const REACH_STEP = 200;
const REACH_MAX = 6000;

const GRADE_LABELS = ['Closed', 'Poor', 'Fair', 'Good'];
export const GRADE_LABELS_READONLY = GRADE_LABELS;

export function gradeLabel(grade: number): string {
  return GRADE_LABELS[Math.max(0, Math.min(3, grade))];
}

export function distanceKm(a: LatLon, b: LatLon): number {
  const p1 = a.lat * D2R;
  const p2 = b.lat * D2R;
  const dp = p2 - p1;
  const dl = (b.lon - a.lon) * D2R;
  const x = Math.sin(dp / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  return 2 * RE * Math.asin(Math.min(1, Math.sqrt(x)));
}

// ---- Sun geometry ----------------------------------------------------------

export function subsolar(date: Date): LatLon {
  const d = date.getTime() / 86400000 + 2440587.5 - 2451545.0;
  const g = (357.529 + 0.98560028 * d) * D2R;
  const q = 280.459 + 0.98564736 * d;
  const L = (q + 1.915 * Math.sin(g) + 0.020 * Math.sin(2 * g)) * D2R;
  const e = (23.439 - 0.00000036 * d) * D2R;
  const ra = Math.atan2(Math.cos(e) * Math.sin(L), Math.cos(L)) * R2D;
  const dec = Math.asin(Math.sin(e) * Math.sin(L)) * R2D;
  const gmst = (18.697374558 + 24.06570982441908 * d) % 24;
  const lon = ((ra - gmst * 15 + 540) % 360) - 180;
  return { lat: dec, lon };
}

export function zenithDeg(p: LatLon, sun: LatLon): number {
  const c = Math.sin(p.lat * D2R) * Math.sin(sun.lat * D2R)
    + Math.cos(p.lat * D2R) * Math.cos(sun.lat * D2R) * Math.cos((p.lon - sun.lon) * D2R);
  return Math.acos(Math.max(-1, Math.min(1, c))) * R2D;
}

export function solarElevation(p: LatLon, sun: LatLon): number {
  return 90 - zenithDeg(p, sun);
}

// ---- Ionosondes ------------------------------------------------------------

function parseTimeMs(value: string | undefined): number {
  if (!value) return NaN;
  const s = value.endsWith('Z') ? value : `${value}Z`;
  return Date.parse(s);
}

export function parseIonosondes(raw: unknown, nowMs: number): Ionosonde[] {
  const list = Array.isArray(raw) ? raw as IonosondeRaw[] : [];
  const out: Ionosonde[] = [];
  for (const e of list) {
    if (!e?.station) continue;
    const fof2 = Number(e.fof2);
    const lat = Number(e.station.latitude);
    let lon = Number(e.station.longitude);
    if (lon > 180) lon -= 360;
    if (!(fof2 > 0) || !Number.isFinite(lat) || !Number.isFinite(lon)) continue;
    const timeMs = parseTimeMs(e.time);
    if (!Number.isFinite(timeMs)) continue;
    const ageMin = (nowMs - timeMs) / 60_000;
    const cs = Number(e.cs);
    const fresh = ageMin >= -30 && ageMin <= 120 && (e.cs === -1 || e.cs === undefined || cs >= 25);
    out.push({
      name: e.station.name || e.station.code || 'Ionosonde',
      code: e.station.code || '',
      lat,
      lon,
      fof2,
      mufd: Number(e.mufd) || 0,
      hmf2: Number(e.hmf2) || 300,
      ageMin,
      fresh,
      weight: 0,
    });
  }
  return out;
}

export function worldIonosondes(raw: unknown, nowMs: number): Ionosonde[] {
  return parseIonosondes(raw, nowMs);
}

/**
 * Up to four fresh ionosondes within 2500 km, weighted by distance and age.
 * Duplicate instruments at the same site collapse to the freshest one.
 */
export function pickIonosondes(list: Ionosonde[], qth: LatLon): IonoProfile | null {
  const near = list
    .filter((e) => e.fresh)
    .map((e) => ({ e, d: distanceKm(qth, e) }))
    .filter((x) => x.d <= 2500)
    .sort((a, b) => a.d - b.d);

  const sites: Array<{ e: Ionosonde; d: number }> = [];
  for (const row of near) {
    const same = sites.find((s) => distanceKm(s.e, row.e) < 5);
    if (!same) sites.push(row);
    else if (row.e.ageMin < same.e.ageMin) same.e = row.e;
  }

  const use = sites.slice(0, 4);
  if (!use.length) return null;
  let weightTotal = 0;
  let fof2 = 0;
  let mufd = 0;
  let hmf2 = 0;
  for (const row of use) {
    const w = 1 / (row.d + 150) ** 2 / (1 + (Math.max(0, row.e.ageMin) / 30) ** 2);
    weightTotal += w;
    row.e.weight = w;
    fof2 += w * row.e.fof2;
    mufd += w * (row.e.mufd || row.e.fof2 * 3.3);
    hmf2 += w * row.e.hmf2;
  }
  use.forEach((row) => { row.e.weight /= weightTotal; });
  return {
    fof2: fof2 / weightTotal,
    mufd: mufd / weightTotal,
    hmf2: hmf2 / weightTotal,
    stations: use.map((row) => row.e),
  };
}

// ---- Contours --------------------------------------------------------------

export function contourIndex(gj: GeoJson | null | undefined): ContourIndex | null {
  if (!gj || !Array.isArray(gj.features)) return null;
  const tiles = new Map<string, number[]>();
  const levels = new Set<number>();
  for (const f of gj.features) {
    const level = Number(f.properties?.['level-value']);
    if (!Number.isFinite(level) || !f.geometry) continue;
    const geometry = f.geometry;
    const lines = geometry.type === 'LineString'
      ? [geometry.coordinates as unknown]
      : geometry.type === 'MultiLineString'
        ? geometry.coordinates as unknown[]
        : [];
    levels.add(level);
    for (const rawLine of lines) {
      if (!Array.isArray(rawLine)) continue;
      for (const point of rawLine as unknown[]) {
        if (!Array.isArray(point) || point.length < 2) continue;
        const lo = Number(point[0]);
        const la = Number(point[1]);
        if (!Number.isFinite(lo) || !Number.isFinite(la)) continue;
        const key = `${Math.floor(la / 5)},${Math.floor(((lo + 540) % 360 - 180) / 5)}`;
        let arr = tiles.get(key);
        if (!arr) { arr = []; tiles.set(key, arr); }
        arr.push(la, (lo + 540) % 360 - 180, level);
      }
    }
  }
  return levels.size ? { tiles, levels: [...levels].sort((a, b) => a - b) } : null;
}

/** Nearest contour level, interpolated between the two nearest levels. */
export function contourValue(p: LatLon, ci: ContourIndex | null): number | null {
  if (!ci) return null;
  const best = new Map<number, number>();
  const ty = Math.floor(p.lat / 5);
  const tx = Math.floor(p.lon / 5);
  const cl = Math.cos(p.lat * D2R);
  for (let dy = -3; dy <= 3; dy++) {
    for (let dx = -4; dx <= 4; dx++) {
      const key = `${ty + dy},${((tx + dx + 36) % 72 + 72) % 72 - 36}`;
      const arr = ci.tiles.get(key);
      if (!arr) continue;
      for (let i = 0; i < arr.length; i += 3) {
        let dl = Math.abs(arr[i + 1] - p.lon);
        if (dl > 180) dl = 360 - dl;
        const d = 111.2 * Math.hypot(arr[i] - p.lat, dl * cl);
        const level = arr[i + 2];
        const old = best.get(level);
        if (old === undefined || d < old) best.set(level, d);
      }
    }
  }
  if (!best.size) return null;
  const [v1, d1] = [...best.entries()].sort((a, b) => a[1] - b[1])[0];
  if (d1 > 1500) return null;
  if (d1 < 30) return v1;
  const idx = ci.levels.indexOf(v1);
  const neighbours = [ci.levels[idx - 1], ci.levels[idx + 1]]
    .filter((v): v is number => v !== undefined && best.has(v) && (best.get(v) ?? Infinity) < 1500);
  if (!neighbours.length) return null;
  const v2 = neighbours.sort((a, b) => (best.get(a) ?? 0) - (best.get(b) ?? 0))[0];
  const d2 = best.get(v2) ?? d1;
  return v1 + (v2 - v1) * d1 / (d1 + d2);
}

export function contourLines(gj: GeoJson | null | undefined): ContourLine[] {
  if (!gj || !Array.isArray(gj.features)) return [];
  const out: ContourLine[] = [];
  for (const f of gj.features) {
    const level = Number(f.properties?.['level-value']);
    if (!Number.isFinite(level) || !f.geometry) continue;
    const geometry = f.geometry;
    const lines = geometry.type === 'LineString'
      ? [geometry.coordinates as unknown]
      : geometry.type === 'MultiLineString'
        ? geometry.coordinates as unknown[]
        : [];
    for (const rawLine of lines) {
      if (!Array.isArray(rawLine)) continue;
      const points: [number, number][] = [];
      for (const point of rawLine as unknown[]) {
        if (!Array.isArray(point) || point.length < 2) continue;
        const lon = Number(point[0]);
        const lat = Number(point[1]);
        if (Number.isFinite(lon) && Number.isFinite(lat)) points.push([lon, lat]);
      }
      if (points.length > 1) out.push({ level, points });
    }
  }
  return out;
}

// ---- Ionosphere / path model ----------------------------------------------

export function geomagneticLat(p: LatLon): number {
  const pl = 80.7 * D2R;
  const po = -72.7 * D2R;
  const la = p.lat * D2R;
  const lo = p.lon * D2R;
  return Math.asin(Math.sin(la) * Math.sin(pl) + Math.cos(la) * Math.cos(pl) * Math.cos(lo - po)) * R2D;
}

function foF2Factor(p: LatLon, sunLag: LatLon): number {
  const day = Math.sqrt(Math.max(0, Math.cos(zenithDeg(p, sunLag) * D2R)));
  const a = Math.abs(geomagneticLat(p));
  const strong = Math.min(1, day * 2);
  let f = 0.42 + 0.58 * day;
  f *= 1 + 0.2 * strong * Math.exp(-(((a - 15) / 7) ** 2)) - 0.12 * strong * Math.exp(-((a / 5) ** 2));
  if (day === 0 && a > 55 && a < 70) f *= 0.85;
  return f;
}

function incidence(dKm: number, hKm: number): number {
  const th = Math.min(dKm, 4000) / (2 * RE);
  const lp = Math.sqrt(RE * RE + (RE + hKm) ** 2 - 2 * RE * (RE + hKm) * Math.cos(th));
  return Math.asin(Math.min(1, RE * Math.sin(th) / lp));
}

export function mufFor(dKm: number, iono: IonoProfile): number {
  const geo = (d: number) => iono.fof2 / Math.cos(incidence(d, iono.hmf2));
  let k = 1;
  if (iono.mufd > 0) k = Math.min(1.4, Math.max(0.8, iono.mufd / geo(3000)));
  const kd = 1 + (k - 1) * Math.min(dKm, 3000) / 3000;
  return geo(dKm) * kd;
}

export function absorptionDb(fMHz: number, hopKm: number, chiDeg: number, sfi: number): number {
  const r = Math.max(0, (sfi - 63.7) / 0.727);
  const day = chiDeg < 102 ? Math.max(0, Math.cos(0.881 * chiDeg * D2R)) ** 1.3 : 0;
  const i = (1 + 0.0037 * r) * Math.max(day, 0.1);
  const sec = Math.min(5, 1 / Math.cos(incidence(hopKm, 100)));
  return 677.2 * sec * i / ((fMHz + 1.0) ** 1.98 + 10.2);
}

function foE(chiDeg: number, sfi: number): number {
  const r = Math.max(0, (sfi - 63.7) / 0.727);
  const c = Math.cos(chiDeg * D2R);
  return c > 0 ? 0.9 * ((180 + 1.44 * r) * c) ** 0.25 : 0;
}

function grade(fMHz: number, ring: RingDef, iono: IonoProfile, chiDeg: number, sw: SpaceWeather): { grade: number; muf: number; why: string } {
  const muf = mufFor(ring.hopKm, iono);
  if (fMHz > muf) return { grade: 0, muf, why: 'above MUF' };
  let g = fMHz / muf > 0.9 ? 2 : 3;
  const loss = absorptionDb(fMHz, ring.hopKm, chiDeg, sw.sfi) * ring.hops;
  const limit = loss < 35 ? 3 : loss < 60 ? 2 : loss < 90 ? 1 : 0;
  let why = limit < g ? `absorption ${Math.round(loss)} dB` : (g === 2 ? 'near MUF' : '');
  g = Math.min(g, limit);
  if (sw.kp >= 7) { g -= 2; why = 'geomagnetic storm'; }
  else if (sw.kp >= 5) { g -= 1; why = 'geomagnetic storm'; }
  if (chiDeg < 90 && sw.xray >= 1e-4) { g -= 2; why = 'X flare'; }
  else if (chiDeg < 90 && sw.xray >= 5e-5) { g -= 1; why = 'flare'; }
  return { grade: Math.max(0, g), muf, why };
}

export function bandTable(iono: IonoProfile, sw: SpaceWeather, chiDeg: number): BandGradeRow[] {
  return BANDS.map((band) => {
    const cells = RINGS.map((ring) => grade(band.frequency, ring, iono, chiDeg, sw));
    return {
      band,
      grades: cells.map((cell) => cell.grade),
      mufs: cells.map((cell) => cell.muf),
      best: Math.max(...cells.map((cell) => cell.grade)),
    };
  });
}

export function geoPoint(p: LatLon, dKm: number, bearingDeg: number): LatLon {
  const d = dKm / RE;
  const la = p.lat * D2R;
  const lo = p.lon * D2R;
  const b = bearingDeg * D2R;
  const la2 = Math.asin(Math.sin(la) * Math.cos(d) + Math.cos(la) * Math.sin(d) * Math.cos(b));
  const lo2 = lo + Math.atan2(Math.sin(b) * Math.sin(d) * Math.cos(la), Math.cos(d) - Math.sin(la) * Math.sin(la2));
  return { lat: la2 * R2D, lon: ((lo2 * R2D + 540) % 360) - 180 };
}

export interface ReachContext {
  qth: StationInfo;
  iono: IonoProfile;
  sw: SpaceWeather;
  sun: LatLon;
  sunLag: LatLon;
  mufIndex: ContourIndex | null;
  fof2Index: ContourIndex | null;
  sondes: Ionosonde[];
  cache: Map<string, IonoProfile>;
}

export function makeReachContext(
  qth: StationInfo,
  iono: IonoProfile,
  sw: SpaceWeather,
  mufd: GeoJson | null,
  fof2: GeoJson | null,
  sondes: Ionosonde[],
  nowMs: number,
): ReachContext {
  const now = new Date(nowMs);
  return {
    qth,
    iono,
    sw,
    sun: subsolar(now),
    sunLag: subsolar(new Date(nowMs - FOF2_LAG_MIN * 60000)),
    mufIndex: contourIndex(mufd),
    fof2Index: contourIndex(fof2),
    sondes: sondes.filter((s) => s.fresh && s.fof2 > 0),
    cache: new Map(),
  };
}

export function ionoAt(p: LatLon, ctx: ReachContext): IonoProfile {
  const key = `${Math.round(p.lat * 2)},${Math.round(p.lon * 2)}`;
  const hit = ctx.cache.get(key);
  if (hit) return hit;

  let result: IonoProfile = ctx.iono;
  const near = ctx.sondes
    .map((s) => ({ s, d: distanceKm(p, s) }))
    .sort((a, b) => a.d - b.d);
  if (near.length) {
    const fP = foF2Factor(p, ctx.sunLag);
    let weight = 0;
    let fof2 = 0;
    let mufd = 0;
    let hmf2 = 0;
    for (const row of near.slice(0, 4)) {
      const k = fP / foF2Factor(row.s, ctx.sunLag);
      const w = 1 / (row.d + 150) ** 2 / (1 + (Math.max(0, row.s.ageMin) / 30) ** 2);
      weight += w;
      fof2 += w * row.s.fof2 * k;
      mufd += w * (row.s.mufd || row.s.fof2 * 3.3) * k;
      hmf2 += w * row.s.hmf2;
    }
    if (weight) {
      result = { fof2: fof2 / weight, mufd: mufd / weight, hmf2: hmf2 / weight, stations: [] };
      const wc = Math.min(1, Math.max(0, (near[0].d - 300) / 1200));
      const cm = wc > 0 ? contourValue(p, ctx.mufIndex) : null;
      if (cm) {
        const m = result.mufd * (1 - wc) + cm * wc;
        result = {
          fof2: result.fof2 * m / result.mufd,
          mufd: m,
          hmf2: result.hmf2,
          stations: [],
        };
      }
    }
  } else {
    const mufd = contourValue(p, ctx.mufIndex);
    const fof2 = contourValue(p, ctx.fof2Index);
    if (mufd || fof2) {
      result = {
        fof2: fof2 ?? (mufd ?? 0) * 0.42,
        mufd: mufd ?? (fof2 ?? 0) * 2.4,
        hmf2: 300,
        stations: [],
      };
    }
  }
  ctx.cache.set(key, result);
  return result;
}

function pathGrade(fMHz: number, dKm: number, bearing: number, ctx: ReachContext): number {
  const hops = Math.max(1, dKm / 3000);
  const hop = Math.max(100, Math.min(dKm, 3000));
  const point = (atKm: number) => geoPoint(ctx.qth, atKm, bearing);
  const fcp = (dKm <= 3000 ? [dKm / 2] : [1500, dKm - 1500]).map(point);
  let muf = Infinity;
  for (const p of fcp) muf = Math.min(muf, mufFor(hop, ionoAt(p, ctx)));
  if (fMHz > muf) return 0;

  const acp = (dKm <= 2000 ? [dKm / 2] : [1000, dKm - 1000]).map(point);
  let loss = 0;
  let daylight = false;
  let eScreen = false;
  for (const p of acp) {
    const chi = zenithDeg(p, ctx.sun);
    loss += absorptionDb(fMHz, hop, chi, ctx.sw.sfi) * hops / acp.length;
    if (chi < 90) daylight = true;
    if (hop > 2000 && fMHz < 4.5 * foE(chi, ctx.sw.sfi)) eScreen = true;
  }

  let g = fMHz / muf > 0.9 ? 2 : 3;
  g = Math.min(g, loss < 35 ? 3 : loss < 60 ? 2 : loss < 90 ? 1 : 0);
  if (eScreen) g -= 1;
  const edge = 67 - 2 * Math.max(0, ctx.sw.kp);
  if ([...fcp, ...acp].some((p) => Math.abs(geomagneticLat(p)) > edge)) g -= ctx.sw.kp >= 5 ? 2 : 1;
  if (ctx.sw.kp >= 7) g -= 2;
  else if (ctx.sw.kp >= 5) g -= 1;
  if (daylight && ctx.sw.xray >= 1e-4) g -= 2;
  else if (daylight && ctx.sw.xray >= 5e-5) g -= 1;
  return Math.max(0, g);
}

function buildOutline(qth: StationInfo, distances: Array<number | null>): LatLon[][] {
  const n = distances.length;
  const start = distances.findIndex((d) => d === null);
  const order = start < 0
    ? [...Array(n + 1).keys()].map((i) => i % n)
    : [...Array(n).keys()].map((i) => (start + 1 + i) % n);
  const parts: LatLon[][] = [];
  let run: LatLon[] = [];
  let previous: number | null = null;
  const flush = () => {
    if (run.length > 1) parts.push(run);
    run = [];
    previous = null;
  };
  for (const bearingIndex of order) {
    const d = distances[bearingIndex];
    if (d === null) { flush(); continue; }
    if (previous !== null && Math.abs(d - previous) > 600) flush();
    run.push(geoPoint(qth, d, bearingIndex * REACH_BRG));
    previous = d;
  }
  flush();
  return parts;
}

export function bandReach(fMHz: number, ctx: ReachContext): ReachOutline {
  const bearings = 360 / REACH_BRG;
  const distances = REACH_MAX / REACH_STEP;
  const low = new Array<number | null>(bearings).fill(null);
  const high = new Array<number | null>(bearings).fill(null);
  for (let bi = 0; bi < bearings; bi++) {
    for (let k = 0; k < distances; k++) {
      const d = (k + 0.5) * REACH_STEP;
      if (pathGrade(fMHz, d, bi * REACH_BRG, ctx) > 0) {
        if (low[bi] === null) low[bi] = k * REACH_STEP;
        high[bi] = (k + 1) * REACH_STEP;
      }
    }
  }
  const los = low.filter((x): x is number => x !== null);
  const his = high.filter((x): x is number => x !== null);
  const open = los.length > 0;
  return {
    inner: buildOutline(ctx.qth, low),
    outer: buildOutline(ctx.qth, high.map((x) => x !== null && x < REACH_MAX ? x : null)),
    open,
    minKm: open ? Math.min(...los) : 0,
    maxKm: open ? Math.max(...his) : 0,
  };
}

export function xrayClass(flux: number): string {
  if (!(flux > 0)) return '—';
  const classes: Array<[string, number]> = [['X', 1e-4], ['M', 1e-5], ['C', 1e-6], ['B', 1e-7], ['A', 1e-8]];
  for (const [name, base] of classes) {
    if (flux >= base) return name + (flux / base).toFixed(1);
  }
  return 'A0';
}
