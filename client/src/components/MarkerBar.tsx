// ============================================================
// Marker bar above the spectrum
// ============================================================
// Adapted from ka9q_ubersdr (GPL-3.0) static/v2/src/components/MarkerBar.jsx.
//
// Band allocations fill the whole bar, with their labels along the top;
// bookmarks are translucent rounded pills on two stacked rows; listeners are
// white dots in the top strip. Everything is painted to one canvas and only
// redrawn when the view or the data changes — never per FFT frame — because
// laying out hundreds of markers is far more expensive than painting the
// spectrum trace.
//
// VFO markers (the "B" / "C" circles in the reference) are not wired up yet.
// They will slot in as a layer that claims rows before the bookmarks, exactly
// as `occupied` is used below.

import { Component, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { engine } from '../engine/sdr-engine.js';
import { store, type AdminBookmark, type Bookmark } from '../store/index.js';
import { bands as bandPlan, type BandEntry } from '../store/bandplan.js';
import { isDecoderMode, normalizeBookmarkMode, DEMOD_MODES, MIN_SPECTRUM_ZOOM_SPAN } from '~/shared';
import type { DemodMode, SatelliteLiveState, SatelliteSelection, UserLocation } from '~/shared';
import {
  makeSatrec,
  nextHorizonPass,
  satelliteDemodMode,
  trackSatellite,
  transmitterBandwidth,
} from '../satellite/satellite-tracking.js';
import {
  PASS_STEP_MS,
  PASS_WINDOW_MS,
  bandOf,
  preferredBandTx,
  selectionFor,
  type SatellitePassRow,
} from '../satellite/satellite-pass-data.js';
import {
  ensureSatelliteRibbonRows,
  satelliteRibbonRows,
  satelliteRibbonStation,
  seedSatelliteRibbonRows,
} from '../satellite/satellite-ribbon.js';
import { serverNowMs } from '../lib/server-clock.js';
import {
  bandColors,
  bandLabelPositions,
  layoutBands,
  layoutBookmarks,
  offscreenArrows,
  type RowItem,
} from '../lib/marker-layout.js';

// ---- Geometry ---------------------------------------------------------------

const BAND_H = 17;        // band strip along the top
const ROWS = 2;           // stacked bookmark rows
const ROW_TOP_GAP = 1;    // space between the band strip and the first row
const ROW_H = 14;         // one row
const PILL_H = 12;        // bookmark pill height
const BOTTOM_PAD = 3;
export const MARKER_BAR_HEIGHT = BAND_H + ROWS * ROW_H + BOTTOM_PAD; // 48px

// Height of the darker band-body tint. It is exactly the bookmark area below
// the band strip and is anchored to the bottom of the ribbon.
const BAND_BODY_ALPHA_HEIGHT = MARKER_BAR_HEIGHT - BAND_H;

// The band colour fills the whole bar height exactly as ka9q_ubersdr draws it:
// the top strip (band labels and listener dots) at full strength, and the pill
// rows behind it at 40% of the colour's alpha. That darkens the area behind the
// pills without painting a separate black overlay.
const BAND_BODY_ALPHA = 0.85;
const BAND_INTENSITY = 0.5;

// Reference colours: the receiver's published bookmarks are gold, the ones you
// saved in this browser are blue. Opaque fills with a thin white outline.
const SERVER_PILL = 'rgba(255, 215, 0, 1)';
const SERVER_INK = '#000000';
const LOCAL_PILL = 'rgba(52, 152, 219, 1)';
const LOCAL_INK = '#ffffff';
const SAT_PILL = 'rgba(0, 229, 255, 0.96)';
const SAT_INK = '#041018';

// Listeners are the one layer that is not a pill and never takes a row. A
// single listener is a round dot; several sharing a frequency become a capsule
// wide enough for the count.
const LSN_R = 5;
const LSN_MIN_W = 15;
const LSN_LABEL_PAD = 5;

// Off-screen indicators for the dial and passband edges.
const ARROW_W = 7;
const ARROW_H = 11;
const ARROW_PAD = 2;
const ARROW_GAP = 3;
const ARROW_HALO = 'rgba(0, 0, 0, 0.72)';

// ---- Data shapes ------------------------------------------------------------

interface Mark {
  frequency: number;
  name: string;
  mode: string;
  bandwidth: number;
  source: 'server' | 'local' | 'satellite';
  /** True for read-only decoder calling frequencies. */
  decoder: boolean;
  implemented: boolean;
  admin?: AdminBookmark;
  local?: Bookmark;
  satellite?: SatelliteSelection;
  satelliteLive?: SatelliteLiveState;
  /** The actively tracked satellite — laid out before all other markers. */
  tracked?: boolean;
}

interface BandInput {
  name: string;
  start: number;
  end: number;
}

interface ListenerSpot {
  users: UserLocation[];
  x: number;
  width: number;
}

interface BookmarkHit {
  kind: 'bookmark';
  x: number;
  y: number;
  w: number;
  h: number;
  mark: Mark;
}

interface BandHit {
  kind: 'band';
  x0: number;
  x1: number;
  band: BandInput;
}

interface ListenerHit {
  kind: 'listener';
  cx: number;
  y: number;
  w: number;
  h: number;
  users: UserLocation[];
}

type Hit = BookmarkHit | BandHit | ListenerHit;

// ---- Helpers ----------------------------------------------------------------

const formatFreq = (hz: number): string => {
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(4)} GHz`;
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(4)} MHz`;
  if (hz >= 1e3) return `${(hz / 1e3).toFixed(2)} kHz`;
  return `${Math.round(hz)} Hz`;
};

const formatBandRange = (start: number, end: number): string => {
  if (start >= 1e6) return `${(start / 1e6).toFixed(3)}–${(end / 1e6).toFixed(3)} MHz`;
  if (start >= 1e3) return `${(start / 1e3).toFixed(1)}–${(end / 1e3).toFixed(1)} kHz`;
  return `${Math.round(start)}–${Math.round(end)} Hz`;
};

const formatAosClock = (ms: number): string =>
  new Date(ms).toLocaleTimeString([], {
    hour: '2-digit', minute: '2-digit', hour12: false,
  });

const countryFlag = (code?: string): string => {
  const cc = (code ?? '').trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(cc)) return '';
  return String.fromCodePoint(...cc.split('').map((c) => 127397 + c.charCodeAt(0)));
};

const roundRect = (
  c: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void => {
  const rad = Math.min(r, h / 2, w / 2);
  c.beginPath();
  c.moveTo(x + rad, y);
  c.arcTo(x + w, y, x + w, y + h, rad);
  c.arcTo(x + w, y + h, x, y + h, rad);
  c.arcTo(x, y + h, x, y, rad);
  c.arcTo(x, y, x + w, y, rad);
  c.closePath();
};

const clipText = (
  c: CanvasRenderingContext2D,
  text: string,
  x: number,
  y: number,
  maxWidth: number,
): void => {
  if (c.measureText(text).width <= maxWidth) {
    c.fillText(text, x, y);
    return;
  }
  let s = text;
  while (s.length > 1 && c.measureText(s + '…').width > maxWidth) s = s.slice(0, -1);
  c.fillText(s + '…', x, y);
};

/** Tiny vector satellite glyph drawn inside the moving bookmark. */
const drawSatelliteGlyph = (c: CanvasRenderingContext2D, x: number, y: number): void => {
  c.save();
  c.translate(x, y);
  c.fillStyle = SAT_INK;
  c.strokeStyle = SAT_INK;
  c.lineWidth = 0.8;
  c.fillRect(-2, -1.2, 4, 2.4);
  c.fillRect(-6, -1, 2.4, 2);
  c.fillRect(3.6, -1, 2.4, 2);
  c.beginPath();
  c.moveTo(0, -1.2);
  c.lineTo(0, -4.2);
  c.stroke();
  c.beginPath();
  c.arc(0, -4.5, 1.1, 0, Math.PI * 2);
  c.fill();
  c.restore();
};

const drawArrow = (
  c: CanvasRenderingContext2D,
  x: number,
  cy: number,
  dir: -1 | 1,
  fill: string,
): void => {
  c.beginPath();
  c.moveTo(x, cy);
  c.lineTo(x - dir * ARROW_W, cy - ARROW_H / 2);
  c.lineTo(x - dir * ARROW_W, cy + ARROW_H / 2);
  c.closePath();
  c.lineJoin = 'round';
  c.lineWidth = 2;
  c.strokeStyle = ARROW_HALO;
  c.stroke();
  c.fillStyle = fill;
  c.fill();
};

/** Cluster listeners that would otherwise overlap: one dot, count capsule. */
const clusterListeners = (
  users: UserLocation[],
  startFreq: number,
  endFreq: number,
  width: number,
): ListenerSpot[] => {
  const span = endFreq - startFreq;
  if (!(span > 0)) return [];
  const threshold = Math.max(0.5, Math.min(25, (15 / width) * 100));

  const sorted = users
    .filter((u) => u.frequencyHz >= startFreq && u.frequencyHz <= endFreq)
    .slice()
    .sort((a, b) => a.frequencyHz - b.frequencyHz);

  const groups: Array<{ anchorPct: number; sum: number; users: UserLocation[] }> = [];
  for (const user of sorted) {
    const pct = ((user.frequencyHz - startFreq) / span) * 100;
    const last = groups[groups.length - 1];
    if (last && pct - last.anchorPct <= threshold) {
      last.users.push(user);
      last.sum += pct;
    } else {
      groups.push({ anchorPct: pct, sum: pct, users: [user] });
    }
  }

  return groups.map((g) => ({
    users: g.users,
    x: ((g.sum / g.users.length) / 100) * width,
    width: g.users.length > 1 ? Math.max(LSN_MIN_W, 8 + `${g.users.length}`.length * 5) : LSN_R * 2,
  }));
};

// ---- Component --------------------------------------------------------------

const MarkerBar: Component = () => {
  let wrapRef: HTMLDivElement | undefined;
  let canvasRef: HTMLCanvasElement | undefined;
  let tipRef: HTMLDivElement | undefined;

  const [width, setWidth] = createSignal(0);
  const [tip, setTip] = createSignal<string | null>(null);
  const [tipWidth, setTipWidth] = createSignal(0);
  const [cursor, setCursor] = createSignal({ x: 0, y: 0, barTop: 0 });

  // The ribbon's "is this bookmark tuned?" highlight is cosmetic. Reading the
  // live dial from the full-canvas repaint effect made every fine-tune step
  // (once per animation frame) repaint bands, bookmarks and listeners. Keep a
  // slow copy instead; the spectrum/waterfall overlays still follow at rAF.
  const [tunedDisplay, setTunedDisplay] = createSignal(store.tunedFrequency());

  let hits: { bookmarks: BookmarkHit[]; bands: BandHit[]; listeners: ListenerHit[] } = {
    bookmarks: [],
    bands: [],
    listeners: [],
  };

  // Live satellite bookmark — follows the Doppler-corrected downlink while
  // the satellite is above the local horizon.
  const [satTick, setSatTick] = createSignal(0);
  onMount(() => {
    const id = setInterval(() => setSatTick((v) => v + 1), 1000);
    onCleanup(() => clearInterval(id));
  });

  // Delay the tuned-bookmark highlight until the dial has settled. Tuning
  // itself must not repaint the ribbon; the highlight is cosmetic and can wait
  // until the user stops turning.
  let dialSettleTimer: ReturnType<typeof setTimeout> | undefined;
  createEffect(() => {
    const hz = store.displayTunedFrequency();
    if (dialSettleTimer) clearTimeout(dialSettleTimer);
    dialSettleTimer = setTimeout(() => {
      dialSettleTimer = undefined;
      setTunedDisplay(hz);
    }, 300);
  });
  onCleanup(() => {
    if (dialSettleTimer) clearTimeout(dialSettleTimer);
  });

  const satelliteMark = createMemo<Mark | null>(() => {
    const selection = store.satelliteTrack();
    if (!selection) return null;
    satTick();
    const satrec = makeSatrec({
      tle1: selection.tle1,
      tle2: selection.tle2,
    });
    if (!satrec) return null;
    const station = {
      callsign: '',
      location: '',
      lat: selection.stationLat,
      lon: selection.stationLon,
      altKm: selection.stationAltKm,
    };
    const nowMs = serverNowMs();
    const live = trackSatellite(
      satrec,
      station,
      new Date(nowMs),
      selection.downlinkHz,
      selection.uplinkHz,
    );
    if (!live || !(live.correctedDownlinkHz > 0)) return null;
    // Above the horizon show the live range; while waiting for AOS show the
    // next predicted rise time instead of a meaningless distance.
    const pass = live.visible
      ? null
      : nextHorizonPass(satrec, station, nowMs, PASS_WINDOW_MS, PASS_STEP_MS);
    const name = live.visible
      ? `${selection.name} ${Math.round(live.rangeKm)} km`
      : pass
        ? `${selection.name} AOS ${formatAosClock(pass.aosMs)}`
        : selection.name;
    return {
      frequency: live.correctedDownlinkHz,
      name,
      mode: satelliteDemodMode(selection.mode),
      bandwidth: selection.bandwidthHz,
      source: 'satellite',
      decoder: false,
      implemented: true,
      satellite: selection,
      satelliteLive: live,
      tracked: true,
    };
  });

  // Optional roster: every satellite currently in AOS/LOS, or every satellite
  // in the Satellite Passes list, added to the ribbon alongside the tracked one.
  createEffect(() => {
    if (store.satelliteRibbonMode() === 'off') return;
    seedSatelliteRibbonRows();
    satTick();
    void ensureSatelliteRibbonRows();
  });

  const satelliteRosterMarks = createMemo<Mark[]>(() => {
    const mode = store.satelliteRibbonMode();
    if (mode === 'off') return [];
    satTick();
    const station = satelliteRibbonStation();
    if (!station) return [];

    const trackedNorad = store.satelliteTrack()?.norad;
    const band = bandOf(tunedDisplay());
    const now = new Date(serverNowMs());
    const rows: SatellitePassRow[] = satelliteRibbonRows();
    const chosen = mode === 'aos' ? rows.filter((row) => row.pass.visibleNow) : rows;

    const out: Mark[] = [];
    const seen = new Set<number>();
    for (const row of chosen) {
      if (row.sat.norad === trackedNorad || seen.has(row.sat.norad)) continue;
      seen.add(row.sat.norad);
      const tx =
        preferredBandTx(row.txs, band) ??
        row.txs.find((candidate) => (Number(candidate.downlinkLow) || 0) >= 100_000);
      if (!tx) continue;
      const live = trackSatellite(
        row.rec,
        station,
        now,
        Number(tx.downlinkLow) || 0,
        Number(tx.uplinkLow) || 0,
      );
      if (!live || !(live.correctedDownlinkHz > 0)) continue;
      out.push({
        frequency: live.correctedDownlinkHz,
        name: live.visible
          ? `${row.sat.name} ${Math.round(live.rangeKm)} km`
          : `${row.sat.name} AOS ${formatAosClock(row.pass.aosMs)}`,
        mode: satelliteDemodMode(tx.mode ?? ''),
        bandwidth: transmitterBandwidth(tx),
        source: 'satellite',
        decoder: false,
        implemented: true,
        satellite: selectionFor({ ...row, tx, band }, station),
        satelliteLive: live,
      });
    }
    return out;
  });

  // Server + local bookmarks in one frequency-sorted list.
  const marks = createMemo<Mark[]>(() => {
    const admin: Mark[] = store.adminBookmarks().map((b) => ({
      frequency: b.frequency,
      name: b.name,
      mode: b.mode,
      bandwidth: b.bandwidth ?? 0,
      source: 'server',
      decoder: b.source === 'decoder',
      implemented: b.implemented !== false,
      admin: b,
    }));
    const local: Mark[] = store.bookmarks().map((b) => ({
      frequency: b.hz,
      name: b.label,
      mode: b.decoder || b.mode,
      bandwidth: b.bandwidth,
      source: 'local',
      decoder: !!b.decoder,
      implemented: true,
      local: b,
    }));
    const sat = satelliteMark();
    const all = admin.concat(local);
    if (sat) all.push(sat);
    all.push(...satelliteRosterMarks());
    return all.sort((a, b) => a.frequency - b.frequency);
  });

  // Listeners on this profile, never yourself: the dial already says where you
  // are pointed, and a dot for yourself would be the one redundant mark.
  const listeners = createMemo<UserLocation[]>(() => {
    const mode = store.pushServerConfig()?.usersRibbon ?? 'users';
    if (mode === 'off') return [];
    return store
      .userLocations()
      .filter((u) => !u.profileId || u.profileId === store.activeProfileId())
      .filter((u) => !(u.clientId === store.clientId() && u.connIndex === store.connIndex()));
  });

  onMount(() => {
    if (!wrapRef) return;
    const observer = new ResizeObserver((entries) => {
      setWidth(entries[0]?.contentRect.width ?? wrapRef?.clientWidth ?? 0);
    });
    observer.observe(wrapRef);
    setWidth(wrapRef.clientWidth);
    onCleanup(() => observer.disconnect());
  });

  createEffect(() => {
    const w = width();
    const canvas = canvasRef;
    if (!canvas || w < 1) return;

    // Read the theme signal so a theme switch repaints the canvas.
    void store.uiTheme();
    // Read the tracking signal explicitly: a satellite added from the dedicated
    // page (possibly in another tab) must appear without a page reload.
    void store.satelliteTrack();

    const [zs, ze] = store.spectrumZoom();
    const sampleRate = store.sampleRate();
    const centerFrequency = store.centerFrequency();
    const span = (ze - zs) * sampleRate;
    if (!(span > 0)) return;

    const startFreq = centerFrequency + (zs - 0.5) * sampleRate;
    const endFreq = centerFrequency + (ze - 0.5) * sampleRate;

    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const pw = Math.max(1, Math.round(w * dpr));
    const ph = Math.max(1, Math.round(MARKER_BAR_HEIGHT * dpr));
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    canvas.style.width = `${w}px`;
    canvas.style.height = `${MARKER_BAR_HEIGHT}px`;

    const c = canvas.getContext('2d');
    if (!c) return;
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.clearRect(0, 0, w, MARKER_BAR_HEIGHT);

    hits = { bookmarks: [], bands: [], listeners: [] };

    const css = getComputedStyle(document.documentElement);
    const accent = css.getPropertyValue('--sdr-accent').trim() || '#4aa3ff';
    const ink = css.getPropertyValue('--color-text-primary').trim() || '#d7e0ee';
    const dim = css.getPropertyValue('--color-text-dim').trim() || '#6f7f94';
    const paper = css.getPropertyValue('--color-sdr-base').trim() || '#07090e';

    // ---- listeners: clustered first so band labels can make room ----------
    const spots = clusterListeners(listeners(), startFreq, endFreq, w);
    c.font = '700 8px ui-monospace, SFMono-Regular, monospace';
    const dots = spots.map((spot) => ({
      spot,
      x: spot.x,
      w: spot.users.length > 1
        ? Math.max(LSN_MIN_W, c.measureText(String(spot.users.length)).width + 8)
        : LSN_R * 2,
    }));

    // ---- band allocations -------------------------------------------------
    const bandInputs: BandInput[] = bandPlan().map((b: BandEntry) => ({
      name: b.name,
      start: b.lower_bound,
      end: b.upper_bound,
    }));
    const spans = layoutBands({ bands: bandInputs, startFreq, endFreq, width: w });
    const colors = bandColors(BAND_INTENSITY);

    if (spans.length) {
      c.font = '600 8px ui-monospace, SFMono-Regular, monospace';
      c.textBaseline = 'middle';
      c.textAlign = 'center';

      for (const s of spans) {
        c.fillStyle = colors[s.index % colors.length];
        // Body behind the pills at 40% alpha, then the top strip at full
        // strength — the reference's two-tone allocation.
        c.globalAlpha = BAND_BODY_ALPHA;
        c.fillRect(s.x0, MARKER_BAR_HEIGHT - BAND_BODY_ALPHA_HEIGHT, s.width, BAND_BODY_ALPHA_HEIGHT);
        c.globalAlpha = 1;
        c.fillRect(s.x0, 0, s.width, BAND_H);
        // A brighter top edge reads as a boundary even where similar colours meet.
        c.fillStyle = 'rgba(255,255,255,0.18)';
        c.fillRect(s.x0, 0, Math.max(1, s.width), 1);
        if (s.width > 2) {
          c.fillStyle = 'rgba(255,255,255,0.10)';
          c.fillRect(s.x0, 0, 1, MARKER_BAR_HEIGHT);
        }
        hits.bands.push({ kind: 'band', x0: s.x0, x1: s.x1, band: s.band });
      }

      for (const s of spans) {
        const name = s.band.name;
        if (!name) continue;
        const labelWidth = c.measureText(name).width + 6;
        for (const x of bandLabelPositions({ x0: s.x0, x1: s.x1, labelWidth })) {
          // A label under a listener dot is dropped rather than moved — losing
          // one repeated band name costs nothing, moving it breaks the spacing.
          if (dots.some((d) => Math.abs(d.x - x) < (d.w + labelWidth) / 2 + LSN_LABEL_PAD)) continue;
          c.fillStyle = 'rgba(255,255,255,0.92)';
          c.fillText(name, x, BAND_H / 2 + 0.5);
        }
      }
    }

    // ---- listener dots ----------------------------------------------------
    if (dots.length) {
      const cy = BAND_H / 2;
      for (const d of dots) {
        c.strokeStyle = 'rgba(255,255,255,0.28)';
        c.lineWidth = 1;
        c.beginPath();
        c.moveTo(Math.round(d.x) + 0.5, cy + LSN_R);
        c.lineTo(Math.round(d.x) + 0.5, MARKER_BAR_HEIGHT);
        c.stroke();

        c.fillStyle = ink;
        roundRect(c, d.x - d.w / 2, cy - LSN_R, d.w, LSN_R * 2, LSN_R);
        c.fill();
        c.strokeStyle = 'rgba(0,0,0,0.55)';
        c.stroke();

        if (d.spot.users.length > 1) {
          c.font = '700 8px ui-monospace, SFMono-Regular, monospace';
          c.textBaseline = 'middle';
          c.textAlign = 'center';
          c.fillStyle = paper;
          c.fillText(String(d.spot.users.length), d.x, cy + 0.5);
        }

        hits.listeners.push({
          kind: 'listener',
          cx: d.x,
          y: cy - LSN_R,
          w: d.w,
          h: LSN_R * 2,
          users: d.spot.users,
        });
      }
    }

    // ---- bookmarks --------------------------------------------------------
    const occupied: RowItem[] = [];
    c.font = '600 10px ui-sans-serif, system-ui, sans-serif';
    c.textBaseline = 'middle';
    c.textAlign = 'center';

    const cache = new Map<string, number>();
    const measure = (b: Mark): number => {
      let mw = cache.get(b.name);
      if (mw === undefined) {
        mw = Math.min(160, c.measureText(b.name).width + 10 + (b.source === 'satellite' ? 12 : 0));
        cache.set(b.name, mw);
      }
      return mw;
    };

    const placed = layoutBookmarks({
      sorted: marks(),
      startFreq,
      endFreq,
      width: w,
      measure,
      occupied,
    });

    const tunedFreq = tunedDisplay();
    for (const p of placed) {
      const y = BAND_H + ROW_TOP_GAP + (ROWS - 1 - (p.row ?? 0)) * ROW_H;
      const x = p.x;
      const bw = p.width;
      const isSatellite = p.item.source === 'satellite';
      const isTuned = Math.abs(p.item.frequency - tunedFreq) < (isSatellite ? 500 : 1);
      const unimplemented = !p.item.implemented;

      // Stem down to the common baseline so a pill on the upper row still
      // visibly points at its frequency.
      c.strokeStyle = isTuned ? accent : 'rgba(255,255,255,0.30)';
      c.lineWidth = 1;
      c.beginPath();
      c.moveTo(Math.round(x) + 0.5, y + PILL_H);
      c.lineTo(Math.round(x) + 0.5, MARKER_BAR_HEIGHT);
      c.stroke();

      c.save();
      if (unimplemented) c.globalAlpha = 0.45;
      else if (isSatellite && !p.item.satelliteLive?.visible) c.globalAlpha = 0.58;
      c.fillStyle = isTuned
        ? accent
        : isSatellite
          ? SAT_PILL
          : p.item.source === 'local'
            ? LOCAL_PILL
            : SERVER_PILL;
      roundRect(c, x - bw / 2, y, bw, PILL_H, 3);
      c.fill();
      if (!isTuned) {
        c.strokeStyle = isSatellite ? 'rgba(255,43,214,0.9)' : 'rgba(255,255,255,0.55)';
        c.stroke();
      }

      c.fillStyle = isTuned ? '#04141a' : isSatellite ? SAT_INK : p.item.source === 'local' ? LOCAL_INK : SERVER_INK;
      if (isSatellite) {
        c.textAlign = 'left';
        drawSatelliteGlyph(c, x - bw / 2 + 6, y + PILL_H / 2);
        clipText(c, p.item.name, x - bw / 2 + 14, y + PILL_H / 2, bw - 18);
        c.textAlign = 'center';
      } else {
        clipText(c, p.item.name, x, y + PILL_H / 2, bw - 6);
      }
      c.restore();

      hits.bookmarks.push({
        kind: 'bookmark',
        x,
        y,
        w: bw,
        h: PILL_H,
        mark: p.item,
      });
    }

    // ---- baseline the stems land on --------------------------------------
    c.fillStyle = dim;
    c.globalAlpha = 0.35;
    c.fillRect(0, MARKER_BAR_HEIGHT - 1, w, 1);
    c.globalAlpha = 1;

    // ---- off-screen dial / passband arrows --------------------------------
    const bandwidth = store.bandwidth();
    const sideband = DEMOD_MODES[store.mode()]?.sideband ?? 'both';
    const lowEdge = sideband === 'upper'
      ? tunedFreq
      : sideband === 'lower'
        ? tunedFreq - bandwidth
        : tunedFreq - bandwidth / 2;
    const highEdge = sideband === 'upper'
      ? tunedFreq + bandwidth
      : sideband === 'lower'
        ? tunedFreq
        : tunedFreq + bandwidth / 2;

    const arrows = offscreenArrows({
      dialHz: tunedFreq,
      edgeHz: [lowEdge, highEdge],
      startFreq,
      endFreq,
    });
    const arrowCy = BAND_H + ROW_TOP_GAP + (ROWS - 1) * ROW_H + PILL_H / 2;
    const edgeColor = 'rgba(255,252,98,0.65)';
    arrows.left.forEach((kind, i) => {
      drawArrow(c, ARROW_PAD + i * (ARROW_W + ARROW_GAP), arrowCy, -1, kind === 'dial' ? accent : edgeColor);
    });
    arrows.right.forEach((kind, i) => {
      drawArrow(c, w - ARROW_PAD - i * (ARROW_W + ARROW_GAP), arrowCy, 1, kind === 'dial' ? accent : edgeColor);
    });
  });

  // ---- Hit testing --------------------------------------------------------

  const locate = (e: MouseEvent): Hit | null => {
    const canvas = canvasRef;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;

    const ls = hits.listeners.find(
      (b) => y >= b.y && y <= b.y + b.h && Math.abs(x - b.cx) <= b.w / 2,
    );
    if (ls) return ls;

    const bm = hits.bookmarks.find(
      (b) => y >= b.y && y <= b.y + b.h && Math.abs(x - b.x) <= b.w / 2,
    );
    if (bm) return bm;

    if (y <= BAND_H) {
      // Narrow allocations are drawn last (on top), so search backwards.
      for (let i = hits.bands.length - 1; i >= 0; i--) {
        const s = hits.bands[i];
        if (x >= s.x0 && x <= s.x1) return s;
      }
    }
    return null;
  };

  const listenerTip = (users: UserLocation[]): string => {
    const mode = store.pushServerConfig()?.usersRibbon ?? 'users';
    const lines = users.slice(0, 6).map((u) => {
      const who = mode === 'ip' && u.ip ? u.ip : [u.country, u.region].filter(Boolean).join(' · ') || 'Listener';
      const flag = countryFlag(u.countryCode);
      return `${flag ? flag + ' ' : ''}${who} · ${formatFreq(u.frequencyHz)} ${u.mode.toUpperCase()}`;
    });
    if (users.length > 6) lines.push(`+${users.length - 6} more`);
    lines.push('click to tune');
    return lines.join('\n');
  };

  const hitTip = (hit: Hit): string => {
    if (hit.kind === 'listener') return listenerTip(hit.users);
    if (hit.kind === 'band') {
      return `${hit.band.name} · ${formatBandRange(hit.band.start, hit.band.end)}`;
    }
    const b = hit.mark;
    if (b.satellite) {
      const live = b.satelliteLive;
      return [
        `${b.satellite.name} · NORAD ${b.satellite.norad}`,
        `${formatFreq(b.frequency)} corrected downlink · ${b.mode.toUpperCase()}`,
        live ? `Range ${Math.round(live.rangeKm)} km · Az ${live.azimuth.toFixed(0)}° El ${live.elevation.toFixed(0)}°${live.visible ? '' : ' · below horizon'}` : '',
        live ? `Doppler ${(live.dopplerHz / 1000).toFixed(3)} kHz · ${live.dopplerRateHzPerSec.toFixed(1)} Hz/s` : '',
        b.satellite.transmitterDescription || b.satellite.transmitterUuid,
      ].filter(Boolean).join('\n');
    }
    const parts = [
      b.name,
      formatFreq(b.frequency),
      b.mode.toUpperCase(),
      b.bandwidth ? `${(b.bandwidth / 1000).toFixed(1)} kHz` : '',
      b.decoder ? 'decoder calling frequency' : '',
      b.source === 'local' ? 'local bookmark' : '',
      !b.implemented ? 'mode not supported' : '',
    ].filter(Boolean);
    return parts.join(' · ');
  };

  const onPointerMove = (e: MouseEvent) => {
    if (panAnchorX !== null) {
      handleRibbonPointerMove(e);
      setTip(null);
      return;
    }
    const rect = canvasRef?.getBoundingClientRect();
    setCursor({ x: e.clientX, y: e.clientY, barTop: rect?.top ?? 0 });
    const hit = locate(e);
    const nextTip = hit ? hitTip(hit) : null;
    // A new tooltip must be measured again before the edge clamp can rely on its
    // width; until then the default maximum half-width keeps it on screen.
    if (nextTip !== tip()) setTipWidth(0);
    setTip(nextTip);
  };

  // ── Spectrum-style zoom/pan on the band/bookmark ribbon ────────────────
  let panAnchorX: number | null = null;
  let suppressClick = false;

  const ribbonRelX = (e: MouseEvent | PointerEvent): number => {
    const rect = canvasRef?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return 0;
    return Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
  };

  const panViewport = (delta: number) => {
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    let ns = zs + delta;
    let ne = ze + delta;
    if (ns < 0) { ns = 0; ne = span; }
    if (ne > 1) { ne = 1; ns = 1 - span; }
    if (ns === zs && ne === ze) return;
    engine.setSpectrumZoom(ns, ne);
  };

  const handleRibbonWheel = (e: WheelEvent) => {
    e.preventDefault();
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    const rawDelta = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaY;
    const rawDeltaX = e.deltaMode === 1 ? e.deltaX * 40 : e.deltaX;

    if (e.shiftKey || Math.abs(rawDeltaX) > Math.abs(rawDelta)) {
      panViewport((e.shiftKey ? rawDelta : rawDeltaX) * 0.001 * span);
      return;
    }

    const pivot = ribbonRelX(e);
    const newSpan = Math.min(1, Math.max(MIN_SPECTRUM_ZOOM_SPAN, span * Math.pow(1.002, rawDelta)));
    const pivotFrac = zs + pivot * span;
    let newStart = pivotFrac - pivot * newSpan;
    let newEnd = newStart + newSpan;
    if (newStart < 0) { newEnd -= newStart; newStart = 0; }
    if (newEnd > 1) { newStart -= (newEnd - 1); newEnd = 1; }
    newStart = Math.max(0, newStart);
    newEnd = Math.min(1, newEnd);
    const finalSpan = newEnd - newStart;
    if (finalSpan < MIN_SPECTRUM_ZOOM_SPAN) return;
    if (finalSpan > 0.999) { newStart = 0; newEnd = 1; }
    if (zs === newStart && ze === newEnd) return;
    engine.setSpectrumZoom(newStart, newEnd);
  };

  const handleRibbonPointerDown = (e: PointerEvent) => {
    if (e.button === 1 || (e.button === 0 && e.shiftKey)) {
      e.preventDefault();
      e.stopPropagation();
      panAnchorX = ribbonRelX(e);
      suppressClick = e.button === 0;
      canvasRef?.setPointerCapture(e.pointerId);
      engine.beginWaterfallPan();
      setTip(null);
    }
  };

  const handleRibbonPointerMove = (e: MouseEvent) => {
    if (panAnchorX === null) return;
    const rx = ribbonRelX(e);
    const [zs, ze] = store.spectrumZoom();
    panViewport((panAnchorX - rx) * (ze - zs));
    panAnchorX = rx;
    engine.drawWaterfallPan();
    setTip(null);
  };

  const handleRibbonPointerUp = (e: PointerEvent) => {
    if (panAnchorX === null) return;
    panAnchorX = null;
    canvasRef?.releasePointerCapture(e.pointerId);
    engine.endWaterfallPan();
    if (e.button === 1) {
      suppressClick = false;
    } else {
      // Let a click that already followed the pointerup consume the flag; clear
      // it afterwards if the drag ended outside the canvas and no click arrived.
      window.setTimeout(() => { suppressClick = false; }, 0);
    }
  };

  // Suppress the click that follows a Shift+drag pan; an un-dragged Shift-click
  // is still a no-op (the spectrum behaves the same way).
  const consumeRibbonClick = (): boolean => {
    if (!suppressClick) return false;
    suppressClick = false;
    return true;
  };

  // Keep the tooltip centred on the pointer, but shift it on the X axis at the
  // viewport edges so it always shows in full, flush with the screen edge.
  createEffect(() => {
    if (tip() && tipRef) setTipWidth(tipRef.offsetWidth);
  });

  const tipLeft = () => {
    const half = (tipWidth() || 170) / 2;
    return Math.max(half, Math.min(window.innerWidth - half, cursor().x));
  };

  const onClick = async (e: MouseEvent) => {
    if (consumeRibbonClick()) return;
    const hit = locate(e);
    if (!hit) return;
    if (hit.kind === 'bookmark' && !hit.mark.implemented) return;
    const centerFrequency = store.centerFrequency();

    if (!engine.isAudioInitialized) {
      try {
        await engine.initAudio();
        store.setAudioStarted(true);
      } catch {
        // Audio can wait for the explicit Enable Audio button.
      }
    }

    if (hit.kind === 'listener') {
      const target = hit.users[0];
      if (target) engine.tune(Math.round(target.frequencyHz - centerFrequency));
      return;
    }

    if (hit.kind === 'band') {
      engine.tune(Math.round((hit.band.start + hit.band.end) / 2 - centerFrequency));
      return;
    }

    const b = hit.mark;
    if (!b.implemented) return;
    if (b.source === 'satellite') {
      if (b.satellite) store.setSatelliteTrack(b.satellite);
      engine.setDecoder('');
      engine.setMode(b.mode as DemodMode);
      if (b.bandwidth) engine.setBandwidth(b.bandwidth);
      store.setSatelliteFollow(true);
      engine.tune(Math.round(b.frequency - centerFrequency), true);
      return;
    }
    if (b.source === 'local' && b.local) {
      await engine.recallBookmark(b.local);
      return;
    }
    if (b.admin?.mode) {
      const mode = normalizeBookmarkMode(b.admin.mode);
      if (isDecoderMode(mode)) {
        engine.setDecoder(mode);
      } else {
        engine.setDecoder('');
        engine.setMode(mode as DemodMode);
      }
    }
    if (b.admin?.bandwidth) engine.setBandwidth(b.admin.bandwidth);
    engine.tune(Math.round(b.frequency - centerFrequency));
  };

  return (
    <div
      ref={wrapRef}
      class="relative w-full shrink-0 select-none bg-black border-b border-border"
      style={{ height: `${MARKER_BAR_HEIGHT}px` }}
    >
      <canvas
        ref={canvasRef}
        class="block cursor-pointer"
        style={{ width: '100%', height: `${MARKER_BAR_HEIGHT}px` }}
        onPointerMove={onPointerMove}
        onPointerDown={handleRibbonPointerDown}
        onPointerUp={handleRibbonPointerUp}
        onPointerCancel={handleRibbonPointerUp}
        onPointerLeave={() => setTip(null)}
        onWheel={handleRibbonWheel}
        onClick={onClick}
      />
      <Show when={tip()}>
        <div
          ref={tipRef}
          class="fixed z-50 pointer-events-none px-2 py-1 rounded-[6px]
                 bg-[#222] border border-white/15
                 font-mono text-[10px] leading-relaxed text-white/90
                 whitespace-pre-line max-w-[340px]"
          style={{
            left: `${tipLeft()}px`,
            top: `${cursor().barTop - 4}px`,
            transform: 'translate(-50%, -100%)',
          }}
        >
          {tip()}
        </div>
      </Show>
    </div>
  );
};

export default MarkerBar;
