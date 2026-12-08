// ============================================================
// node-sdr — satellite tracking, passes and transponder schedules
// ============================================================

import { Component, For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { useNavigate } from '@solidjs/router';
import { store } from '../store/index.js';
import {
  groundTrack,
  makeSatrec,
  passTrack,
  predictPasses,
  SATELLITE_BANDS,
  footprintKm,
  horizonRangeKm,
  trackSatellite,
  transmitterBandwidth,
  transmitterLabel,
} from './satellite-tracking.js';
import SatelliteSkyPlot from './SatelliteSkyPlot.js';
import SatelliteMap from './SatelliteMap.js';
import SatelliteIcon, { satelliteIconKind } from './SatelliteIcon.js';
import SatelliteInfoPanel from './SatelliteInfoPanel.js';
import { setPageTitle } from '../lib/page-title.js';
import {
  serverNowMs,
  startServerClockSync,
  syncServerClock,
} from '../lib/server-clock.js';
import type {
  SatelliteCatalogue,
  SatelliteInfo,
  SatelliteLiveState,
  SatellitePass,
  SatelliteSelection,
  SatelliteStation,
  SatelliteTle,
  SatelliteTransmitter,
} from '~/shared';

type GroupId = 'all' | 'amateur' | 'weather' | 'iss' | 'fm';

const GROUP_LABELS: Array<{ id: GroupId; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'amateur', label: 'Amateur' },
  { id: 'weather', label: 'Weather' },
  { id: 'iss', label: 'ISS' },
  { id: 'fm', label: 'FM' },
];

const NORAD_KEY = 'sdr.satellite.norad';
const TX_KEY = 'sdr.satellite.tx';
const REFRESH_MS = 10 * 60 * 1000;

const AMATEUR_RANGES: Array<[number, number]> = [
  [1.8e6, 30e6],
  [50e6, 54e6],
  [144e6, 148e6],
  [430e6, 440e6],
  [1240e6, 1300e6],
  [2300e6, 2450e6],
];

function read(key: string): string {
  try { return localStorage.getItem(key) ?? ''; } catch { return ''; }
}
function write(key: string, value: string): void {
  try { localStorage.setItem(key, value); } catch { /* ignore */ }
}

function fmtFreq(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(5)} GHz`;
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(4)} MHz`;
  return `${(hz / 1e3).toFixed(2)} kHz`;
}

function fmtTime(ms: number): string {
  return new Date(ms).toLocaleTimeString([], {
    hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
  });
}

function fmtUtc(ms: number): string {
  const d = new Date(ms);
  return `${d.toISOString().slice(11, 19)} UTC`;
}

function fmtLocalClock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], {
    hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
  });
}

function fmtDuration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}

function fmtBandRange(lo: number, hi: number): string {
  if (lo >= 1e9) {
    return `${Number((lo / 1e9).toFixed(3))}–${Number((hi / 1e9).toFixed(3))} GHz`;
  }
  return `${Number((lo / 1e6).toFixed(3))}–${Number((hi / 1e6).toFixed(3))} MHz`;
}

function relative(ms: number): string {
  const d = ms - serverNowMs();
  const a = Math.abs(d);
  if (a < 60_000) return d >= 0 ? `${Math.round(a / 1000)}s` : `${Math.round(a / 1000)}s ago`;
  if (a < 3600_000) return d >= 0 ? `${Math.round(a / 60_000)}m` : `${Math.round(a / 60_000)}m ago`;
  if (a < 86400_000) return d >= 0 ? `${(a / 3600_000).toFixed(1)}h` : `${(a / 3600_000).toFixed(1)}h ago`;
  return d >= 0 ? `${(a / 86400_000).toFixed(1)}d` : `${(a / 86400_000).toFixed(1)}d ago`;
}

function isAmateur(txs: SatelliteTransmitter[]): boolean {
  return txs.some((tx) => {
    const hz = Number(tx.downlinkLow);
    return Number.isFinite(hz) && AMATEUR_RANGES.some(([lo, hi]) => hz >= lo && hz <= hi);
  });
}

function isWeather(sat: SatelliteInfo, txs: SatelliteTransmitter[]): boolean {
  const n = sat.name.toLowerCase();
  if (/\b(noaa|meteor|goes|weather|fy-|fengyun|suomi|npp|jpss|dmc|sarsat)\b/.test(n)) return true;
  return txs.some((tx) => {
    const hz = Number(tx.downlinkLow);
    return (hz >= 137e6 && hz <= 138e6) || (hz >= 1690e6 && hz <= 1710e6);
  });
}

function modeLabel(tx: SatelliteTransmitter): string {
  return (tx.mode ?? '—').toUpperCase();
}

/** Prefer a conventional amateur-band voice/data schedule, then any VHF+
 *  downlink. SatNOGS also carries a few obviously bad 1–2 kHz entries. */
function preferredTransmitter(list: SatelliteTransmitter[]): SatelliteTransmitter | null {
  const usable = list.filter((tx) => (Number(tx.downlinkLow) || 0) >= 100_000);
  const amateur = usable.find((tx) => {
    const hz = Number(tx.downlinkLow) || 0;
    return /fm|usb|lsb|cw/i.test(tx.mode ?? '')
      && AMATEUR_RANGES.some(([lo, hi]) => hz >= lo && hz <= hi);
  });
  return amateur ?? usable[0] ?? list[0] ?? null;
}

const Readout: Component<{ label: string; value: string; sub?: string; tone?: 'accent' | 'warn' | 'muted' }> = (props) => (
  <div class="rounded-sm border border-border/50 bg-sdr-base/45 px-2.5 py-2 min-w-0">
    <div class="text-[8px] font-mono uppercase tracking-wider text-text-dim">{props.label}</div>
    <div class={`text-[16px] font-mono font-bold leading-tight truncate ${
      props.tone === 'accent' ? 'text-cyan' : props.tone === 'warn' ? 'text-amber' : props.tone === 'muted' ? 'text-text-muted' : 'text-text-primary'
    }`}>{props.value}</div>
    <Show when={props.sub}><div class="truncate text-[8px] font-mono text-text-dim">{props.sub}</div></Show>
  </div>
);

const SatellitePage: Component = () => {
  const navigate = useNavigate();
  const [catalogue, setCatalogue] = createSignal<SatelliteCatalogue | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal('');
  const [query, setQuery] = createSignal('');
  const [group, setGroup] = createSignal<GroupId>('all');
  const [freqBand, setFreqBand] = createSignal('all');
  const [freqMinText, setFreqMinText] = createSignal('');
  const [freqMaxText, setFreqMaxText] = createSignal('');
  const [selectedNorad, setSelectedNorad] = createSignal(Number(read(NORAD_KEY)) || 25544);
  const [selectedTxUuid, setSelectedTxUuid] = createSignal(read(TX_KEY));
  const [now, setNow] = createSignal(serverNowMs());
  const [passTick, setPassTick] = createSignal(0);
  const [aosTick, setAosTick] = createSignal(0);
  const [inViewOnly, setInViewOnly] = createSignal(false);
  const [selectedPassStart, setSelectedPassStart] = createSignal<number | null>(null);

  let disposed = false;
  let liveTimer: ReturnType<typeof setInterval> | undefined;
  let passTimer: ReturnType<typeof setInterval> | undefined;
  let refreshTimer: ReturnType<typeof setInterval> | undefined;
  let aosTimer: ReturnType<typeof setInterval> | undefined;

  const station = createMemo<SatelliteStation | null>(() => catalogue()?.station ?? null);

  createEffect(() =>
    setPageTitle('Satellite Tracker', station()?.callsign),
  );

  const tleByNorad = createMemo(() => {
    const map = new Map<number, SatelliteTle>();
    for (const tle of catalogue()?.tles ?? []) map.set(tle.norad, tle);
    return map;
  });

  const satrecByNorad = createMemo(() => {
    const map = new Map<number, NonNullable<ReturnType<typeof makeSatrec>>>();
    for (const tle of catalogue()?.tles ?? []) {
      const rec = makeSatrec(tle);
      if (rec) map.set(tle.norad, rec);
    }
    return map;
  });

  const txByNorad = createMemo(() => {
    const map = new Map<number, SatelliteTransmitter[]>();
    for (const tx of catalogue()?.transmitters ?? []) {
      const list = map.get(tx.norad) ?? [];
      list.push(tx);
      map.set(tx.norad, list);
    }
    for (const list of map.values()) {
      list.sort((a, b) => (Number(a.downlinkLow) || 0) - (Number(b.downlinkLow) || 0));
    }
    return map;
  });

  const satellites = createMemo(() => {
    const all = catalogue()?.satellites ?? [];
    return all
      .filter((sat) => tleByNorad().has(sat.norad))
      .map((sat) => ({
        sat,
        txs: txByNorad().get(sat.norad) ?? [],
      }))
      .sort((a, b) => a.sat.name.localeCompare(b.sat.name));
  });

  const visibleNorads = createMemo<Set<number> | null>(() => {
    if (!inViewOnly()) return null;
    void aosTick();
    const st = station();
    if (!st) return new Set<number>();
    const date = new Date(serverNowMs());
    const out = new Set<number>();
    for (const [norad, rec] of satrecByNorad()) {
      const live = trackSatellite(rec, st, date, 0, 0);
      if (live?.visible) out.add(norad);
    }
    return out;
  });

  const filtered = createMemo(() => {
    const q = query().trim().toLowerCase();
    const g = group();
    const bandId = freqBand();
    const visible = visibleNorads();
    let freqLo = 0;
    let freqHi = Infinity;
    if (bandId === 'custom') {
      const min = Number.parseFloat(freqMinText());
      const max = Number.parseFloat(freqMaxText());
      if (Number.isFinite(min)) freqLo = min * 1e6;
      if (Number.isFinite(max)) freqHi = max * 1e6;
      if (freqHi < freqLo) [freqLo, freqHi] = [freqHi, freqLo];
    } else if (bandId !== 'all') {
      const band = SATELLITE_BANDS.find((candidate) => candidate.id === bandId);
      if (band) {
        freqLo = band.lo;
        freqHi = band.hi;
      }
    }
    const rows = satellites().filter(({ sat, txs }) => {
      if (visible && !visible.has(sat.norad)) return false;
      if (g === 'iss' && sat.norad !== 25544) return false;
      if (g === 'amateur' && !isAmateur(txs)) return false;
      if (g === 'weather' && !isWeather(sat, txs)) return false;
      if (g === 'fm' && !txs.some((tx) => /fm/i.test(tx.mode ?? ''))) return false;
      if (bandId !== 'all') {
        const inRange = txs.some((tx) => {
          const lo = Number(tx.downlinkLow) || 0;
          const hi = Number(tx.downlinkHigh) || lo;
          return lo > 0 && hi >= freqLo && lo <= freqHi;
        });
        if (!inRange) return false;
      }
      if (!q) return true;
      const hay = [
        sat.name, sat.names, sat.norad, sat.countries, sat.operator,
        ...txs.slice(0, 8).map((tx) => `${tx.mode ?? ''} ${tx.description ?? ''}`),
      ].join(' ').toLowerCase();
      return hay.includes(q);
    });
    return rows;
  });

  const selected = createMemo(() => {
    const list = satellites();
    return list.find((row) => row.sat.norad === selectedNorad())
      ?? list.find((row) => row.sat.norad === 25544)
      ?? list[0]
      ?? null;
  });

  const selectedTle = createMemo(() => {
    const sat = selected();
    return sat ? tleByNorad().get(sat.sat.norad) ?? null : null;
  });

  const selectedTransmitters = createMemo(() => selected()?.txs ?? []);

  const selectedTx = createMemo(() => {
    const list = selectedTransmitters();
    return list.find((tx) => tx.uuid === selectedTxUuid()) ?? list[0] ?? null;
  });

  const satrec = createMemo(() => {
    const tle = selectedTle();
    return tle ? makeSatrec(tle) : null;
  });

  const tracked = createMemo(() => {
    const t = store.satelliteTrack();
    const sat = selected();
    const tx = selectedTx();
    return !!t && !!sat && !!tx && t.norad === sat.sat.norad && t.transmitterUuid === tx.uuid;
  });

  const live = createMemo<SatelliteLiveState | null>(() => {
    now();
    const rec = satrec();
    const st = station();
    const tx = selectedTx();
    if (!rec || !st) return null;
    return trackSatellite(rec, st, new Date(now()), Number(tx?.downlinkLow) || 0, Number(tx?.uplinkLow) || 0);
  });

  const passes = createMemo<SatellitePass[]>(() => {
    passTick();
    const rec = satrec();
    const st = station();
    if (!rec || !st) return [];
    return predictPasses(rec, st, serverNowMs());
  });

  const nextPass = createMemo(() => {
    const nowMs = now();
    return passes().find((p) => p.endMs >= nowMs) ?? null;
  });

  const selectedPass = createMemo(() => {
    const start = selectedPassStart();
    if (start != null) {
      const found = passes().find((p) => Math.abs(p.startMs - start) < 1000);
      if (found) return found;
    }
    return nextPass();
  });

  const selectedTrack = createMemo(() => {
    const rec = satrec();
    const st = station();
    const pass = selectedPass();
    return rec && st && pass ? passTrack(rec, st, pass) : [];
  });

  // Ground track around the current instant. Refresh once a minute like passes
  // rather than every second; the whole track is used as the map trajectory.
  const groundTrackPoints = createMemo(() => {
    void passTick();
    const rec = satrec();
    if (!rec) return [];
    const anchor = serverNowMs();
    return groundTrack(rec, anchor - 45 * 60_000, anchor + 45 * 60_000, 30_000);
  });

  createEffect(() => {
    const row = selected();
    if (!row) return;
    if (selectedNorad() !== row.sat.norad) setSelectedNorad(row.sat.norad);
    const list = row.txs;
    if (!list.some((tx) => tx.uuid === selectedTxUuid())) {
      const preferred = preferredTransmitter(list);
      setSelectedTxUuid(preferred?.uuid ?? '');
    }
  });

  createEffect(() => {
    const p = nextPass();
    const current = selectedPassStart();
    if (p && (current == null || !passes().some((x) => Math.abs(x.startMs - current) < 1000))) {
      setSelectedPassStart(p.startMs);
    }
  });

  const load = async () => {
    setLoading(true);
    setError('');
    try {
      await syncServerClock();
      if (!disposed) setNow(serverNowMs());
      // Let the browser/CDN honor the endpoint's max-age and s-maxage.
      const response = await fetch('/api/satellites.json');
      if (!response.ok) {
        throw new Error(response.status === 204
          ? 'Satellite catalogue is still warming up. Try Refresh in a moment.'
          : `Satellite catalogue unavailable (HTTP ${response.status}).`);
      }
      const data = await response.json() as SatelliteCatalogue;
      if (disposed) return;
      setCatalogue(data);
      const rows = data.satellites;
      const stored = selectedNorad();
      if (!rows.some((s) => s.norad === stored)) {
        const iss = rows.find((s) => s.norad === 25544);
        setSelectedNorad(iss?.norad ?? rows[0]?.norad ?? 25544);
      }
    } catch (e) {
      if (!disposed) setError(e instanceof Error ? e.message : 'Could not load satellite data.');
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  const chooseSatellite = (sat: SatelliteInfo) => {
    setSelectedNorad(sat.norad);
    write(NORAD_KEY, String(sat.norad));
    const txs = txByNorad().get(sat.norad) ?? [];
    const preferred = preferredTransmitter(txs);
    setSelectedTxUuid(preferred?.uuid ?? '');
    write(TX_KEY, preferred?.uuid ?? '');
    setSelectedPassStart(null);
  };

  const chooseTx = (tx: SatelliteTransmitter) => {
    setSelectedTxUuid(tx.uuid);
    write(TX_KEY, tx.uuid);
  };

  const trackOnWaterfall = () => {
    const row = selected();
    const tle = selectedTle();
    const tx = selectedTx();
    const st = station();
    if (!row || !tle || !tx || !st) return;
    store.setSatelliteFollow(true);
    store.setSatelliteTrack({
      norad: row.sat.norad,
      name: row.sat.name,
      tle0: tle.tle0,
      tle1: tle.tle1,
      tle2: tle.tle2,
      transmitterUuid: tx.uuid,
      transmitterDescription: tx.description ?? '',
      downlinkHz: Number(tx.downlinkLow) || 0,
      uplinkHz: Number(tx.uplinkLow) || 0,
      bandwidthHz: transmitterBandwidth(tx),
      mode: tx.mode ?? '',
      invert: !!tx.invert,
      stationLat: st.lat,
      stationLon: st.lon,
      stationAltKm: st.altKm ?? 0,
      updatedAtMs: serverNowMs(),
    });
  };

  const toggleTracking = () => {
    if (tracked()) {
      store.setSatelliteTrack(null);
      store.setSatelliteFollow(false);
    } else trackOnWaterfall();
  };

  onMount(() => {
    startServerClockSync();
    void load();
    liveTimer = setInterval(() => setNow(serverNowMs()), 1000);
    passTimer = setInterval(() => setPassTick((v) => v + 1), 60_000);
    aosTimer = setInterval(() => setAosTick((v) => v + 1), 5_000);
    refreshTimer = setInterval(() => { void load(); }, REFRESH_MS);
    onCleanup(() => {
      disposed = true;
      clearInterval(liveTimer);
      clearInterval(passTimer);
      clearInterval(aosTimer);
      clearInterval(refreshTimer);
    });
  });

  const currentPass = createMemo(() => {
    const n = now();
    return passes().find((p) => p.startMs <= n && p.endMs >= n) ?? null;
  });

  return (
    <div class="min-h-dvh bg-sdr-base text-text-primary font-mono">
      <header class="sticky top-0 z-30 border-b border-border/70 bg-sdr-surface/95 backdrop-blur px-3 md:px-6 py-2.5 flex flex-wrap items-center gap-2.5">
        <button
          class="p-1.5 border border-border rounded-sm text-text-dim hover:text-cyan hover:border-cyan transition-colors"
          onClick={() => navigate('/')}
          title="Back to the SDR"
          aria-label="Back to the SDR"
        >
          <svg class="w-4 h-4" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
            <path d="M10 3 5 8l5 5" />
          </svg>
        </button>
        <div class="min-w-0">
          <div class="text-[15px] md:text-[17px] font-bold tracking-[0.16em] uppercase text-cyan">Satellite Tracker</div>
          <div class="text-[9px] text-text-dim truncate">
            {station()?.callsign || 'NO-SDR'} · {station()?.location || 'receiver location'} · SGP4 live tracking and pass schedule
          </div>
        </div>
        <div class="flex items-center gap-3 ml-2 pl-3 border-l border-border/40">
          <div>
            <div class="text-[7px] uppercase tracking-[0.18em] text-text-muted">UTC</div>
            <div class="text-[10px] text-cyan whitespace-nowrap">{fmtUtc(now())}</div>
          </div>
          <div>
            <div class="text-[7px] uppercase tracking-[0.18em] text-text-muted">Local</div>
            <div class="text-[10px] text-text-secondary whitespace-nowrap">{fmtLocalClock(now())}</div>
          </div>
        </div>
        <div class="ml-auto flex items-center gap-2">
          <span class="hidden sm:block text-[9px] text-text-dim">
            {catalogue() ? `${satellites().length} satellites · ${catalogue()!.transmitters.length} schedules` : 'loading catalogue'}
          </span>
          <button class="mil-btn text-[9px]" onClick={() => { void load(); }} title="Refresh satellite catalogue and TLEs">Refresh</button>
        </div>
      </header>

      <main class="p-3 md:p-5 grid gap-3 md:gap-4 xl:grid-cols-[18rem_minmax(0,1fr)_22rem]">
        <section class="sdr-panel min-h-0 xl:max-h-[calc(100dvh-7rem)] flex flex-col">
          <div class="p-2.5 border-b border-border/50 space-y-2">
            <input
              class="w-full h-8 bg-sdr-base border border-border rounded-sm px-2 text-[10px] text-text-primary focus:outline-none focus:border-[var(--sdr-accent)]"
              placeholder="Search satellite, NORAD, mode…"
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
              aria-label="Search satellites"
            />
            <div class="flex flex-wrap gap-1">
              <For each={GROUP_LABELS}>
                {(g) => (
                  <button
                    class={`mil-btn text-[8px] px-1.5 py-0.5 ${group() === g.id ? 'active' : ''}`}
                    onClick={() => setGroup(g.id)}
                  >{g.label}</button>
                )}
              </For>
              <button
                class={`mil-btn text-[8px] px-1.5 py-0.5 ${inViewOnly() ? 'active' : ''}`}
                onClick={() => setInViewOnly((value) => !value)}
                title="Only satellites currently above the horizon (AOS/LOS)"
                aria-pressed={inViewOnly()}
              >AOS/LOS</button>
            </div>
            <div class="flex items-center gap-1.5">
              <label
                for="sat-freq-band"
                class="shrink-0 text-[8px] uppercase tracking-wider text-text-muted"
              >Freq</label>
              <select
                id="sat-freq-band"
                class="h-7 min-w-0 flex-1 bg-sdr-base border border-border rounded-sm px-1.5 text-[9px] text-text-primary focus:outline-none focus:border-[var(--sdr-accent)]"
                value={freqBand()}
                onChange={(e) => setFreqBand(e.currentTarget.value)}
                aria-label="Satellite frequency filter"
              >
                <option value="all">All frequencies</option>
                <For each={SATELLITE_BANDS}>
                  {(band) => (
                    <option value={band.id}>
                      {band.label} · {fmtBandRange(band.lo, band.hi)}
                    </option>
                  )}
                </For>
                <option value="custom">Custom MHz…</option>
              </select>
            </div>
            <Show when={freqBand() === 'custom'}>
              <div class="flex items-center gap-1">
                <input
                  type="number"
                  inputmode="decimal"
                  min="0"
                  step="any"
                  placeholder="From MHz"
                  aria-label="Minimum downlink frequency in MHz"
                  class="h-7 min-w-0 flex-1 bg-sdr-base border border-border rounded-sm px-1.5 text-[9px] text-text-primary placeholder-text-dim focus:outline-none focus:border-[var(--sdr-accent)]"
                  value={freqMinText()}
                  onInput={(e) => setFreqMinText(e.currentTarget.value)}
                />
                <span class="shrink-0 text-[9px] text-text-dim">–</span>
                <input
                  type="number"
                  inputmode="decimal"
                  min="0"
                  step="any"
                  placeholder="To MHz"
                  aria-label="Maximum downlink frequency in MHz"
                  class="h-7 min-w-0 flex-1 bg-sdr-base border border-border rounded-sm px-1.5 text-[9px] text-text-primary placeholder-text-dim focus:outline-none focus:border-[var(--sdr-accent)]"
                  value={freqMaxText()}
                  onInput={(e) => setFreqMaxText(e.currentTarget.value)}
                />
              </div>
            </Show>
          </div>
          <div class="flex-1 min-h-0 overflow-y-auto">
            <Show when={!loading() && filtered().length === 0}>
              <div class="p-3 text-[10px] text-text-dim">No satellites match this filter.</div>
            </Show>
            <For each={filtered().slice(0, 300)}>
              {({ sat, txs }) => (
                <button
                  class={`w-full text-left px-2.5 py-2 border-b border-border/30 hover:bg-sdr-hover transition-colors ${
                    selected()?.sat.norad === sat.norad ? 'bg-sdr-active' : ''
                  }`}
                  onClick={() => chooseSatellite(sat)}
                >
                  <div class="flex items-center gap-1.5 min-w-0">
                    <span class={`shrink-0 ${selected()?.sat.norad === sat.norad ? 'text-cyan' : 'text-text-dim'}`}>▸</span>
                    <SatelliteIcon
                      kind={satelliteIconKind(sat.name, sat.norad, isAmateur(txs))}
                      size={16}
                      class={`shrink-0 ${selected()?.sat.norad === sat.norad ? 'text-cyan' : 'text-text-dim'}`}
                    />
                    <span class="truncate text-[10px] font-bold">{sat.name}</span>
                  </div>
                  <div class="flex items-center gap-1.5 mt-0.5 text-[8px] text-text-dim">
                    <span>#{sat.norad}</span>
                    <span>·</span>
                    <span>{txs.length ? `${txs.length} tx` : 'no schedule'}</span>
                    <Show when={sat.countries}><span class="truncate">· {sat.countries}</span></Show>
                  </div>
                </button>
              )}
            </For>
            <Show when={filtered().length > 300}>
              <div class="p-2 text-[8px] text-text-dim">Showing first 300 of {filtered().length}; refine the search.</div>
            </Show>
          </div>
        </section>

        <section class="flex flex-col gap-3 min-w-0">
          <Show when={error()}>
            <div class="sdr-panel p-3 text-[10px] text-amber">{error()}</div>
          </Show>
          <Show when={selected()} fallback={<div class="sdr-panel p-3 text-[10px] text-text-dim">Loading satellite catalogue…</div>}>
            {(row) => (
              <>
                <div class="sdr-panel p-3">
                  <div class="flex flex-wrap items-start gap-2">
                    <SatelliteIcon
                      kind={satelliteIconKind(row().sat.name, row().sat.norad, isAmateur(row().txs))}
                      size={30}
                      class="mt-0.5 shrink-0 text-cyan"
                    />
                    <div class="min-w-0">
                      <div class="text-[17px] font-bold text-cyan truncate">{row().sat.name}</div>
                      <div class="text-[9px] text-text-dim mt-0.5">
                        NORAD {row().sat.norad} · {row().sat.status || 'unknown status'}
                        <Show when={row().sat.launched}> · launched {row().sat.launched?.slice(0, 10)}</Show>
                        <Show when={row().sat.countries}> · {row().sat.countries}</Show>
                      </div>
                    </div>
                    <div class="ml-auto flex gap-1.5">
                      <button
                        class={`mil-btn text-[9px] ${tracked() ? 'active' : ''}`}
                        onClick={toggleTracking}
                        disabled={!selectedTx()}
                        title={selectedTx() ? 'Show this satellite as a moving bookmark on the main waterfall' : 'No transmitter schedule for this satellite'}
                      >
                        {tracked() ? 'Tracking ✓' : 'Track on waterfall'}
                      </button>
                      <button class="mil-btn text-[9px]" onClick={() => setSelectedPassStart(nextPass()?.startMs ?? null)}>Next pass</button>
                    </div>
                  </div>
                  <div class="grid grid-cols-2 sm:grid-cols-4 gap-1.5 mt-3">
                    <Readout label="Range" value={live() ? `${Math.round(live()!.rangeKm)} km` : '—'} sub={live()?.visible ? 'above horizon' : 'below horizon'} tone={live()?.visible ? 'accent' : 'muted'} />
                    <Readout label="Az / El" value={live() ? `${live()!.azimuth.toFixed(1)}° / ${live()!.elevation.toFixed(1)}°` : '—'} sub="from station" />
                    <Readout label="Range rate" value={live() ? `${(live()!.rangeRateMps / 1000).toFixed(3)} km/s` : '—'} sub={live() ? (live()!.rangeRateMps < 0 ? 'approaching' : 'receding') : ''} tone={live() && live()!.rangeRateMps < 0 ? 'accent' : undefined} />
                    <Readout label="Doppler" value={live() && selectedTx() ? `${(live()!.dopplerHz / 1000).toFixed(3)} kHz` : '—'} sub={live() ? `${live()!.dopplerRateHzPerSec.toFixed(1)} Hz/s` : ''} tone={Math.abs(live()?.dopplerHz ?? 0) > 1000 ? 'warn' : undefined} />
                  </div>
                  <div class="grid grid-cols-2 gap-1.5 mt-1.5">
                    <Readout
                      label="Max range"
                      value={live() ? `${Math.round(horizonRangeKm(live()!.heightKm)).toLocaleString()} km` : '—'}
                      sub="geometric horizon"
                    />
                    <Readout
                      label="Footprint"
                      value={live() ? `${Math.round(footprintKm(live()!.heightKm)).toLocaleString()} km` : '—'}
                      sub="ground radius"
                    />
                  </div>
                  <div class="grid grid-cols-1 sm:grid-cols-3 gap-1.5 mt-1.5">
                    <Readout label="Downlink" value={selectedTx() ? fmtFreq(Number(selectedTx()!.downlinkLow) || 0) : 'no tx'} sub={selectedTx()?.mode ?? ''} />
                    <Readout label="Corrected tune" value={live() && selectedTx() ? fmtFreq(live()!.correctedDownlinkHz) : '—'} sub="Doppler-corrected downlink" tone="accent" />
                    <Readout label="Pass" value={nextPass() ? relative(nextPass()!.startMs) : '—'} sub={nextPass() ? `${fmtTime(nextPass()!.startMs)} · max ${nextPass()!.maxElevation.toFixed(0)}°` : 'no pass in 24h'} />
                  </div>
                  <Show when={currentPass()}>
                    <div class="mt-2 text-[9px] text-cyan">
                      IN PASS · {currentPass()!.maxElevation.toFixed(0)}° max · LOS in {relative(currentPass()!.endMs)}
                    </div>
                  </Show>
                </div>

                <div class="sdr-panel p-3 min-h-[22rem] flex flex-col">
                  <div class="flex items-center justify-between mb-2">
                    <div>
                      <div class="text-[10px] font-mono uppercase tracking-wider text-text-secondary">Sky view</div>
                      <div class="text-[8px] text-text-dim">current position and selected pass · N / E / S / W</div>
                    </div>
                    <div class="text-[9px] text-text-dim">{live() ? `${live()!.lat.toFixed(2)}°, ${live()!.lon.toFixed(2)}° · ${Math.round(live()!.heightKm)} km` : ''}</div>
                  </div>
                  <div class="flex-1 min-h-[17rem] rounded-sm border border-border/40 overflow-hidden">
                    <SatelliteSkyPlot
                      live={live()}
                      pass={selectedPass()}
                      track={selectedTrack()}
                      name={row().sat.name}
                      kind={satelliteIconKind(row().sat.name, row().sat.norad, isAmateur(row().txs))}
                    />
                  </div>
                </div>

                <div class="sdr-panel p-3 min-h-[32rem] flex flex-col">
                  <div class="flex items-center justify-between mb-2">
                    <div>
                      <div class="text-[10px] font-mono uppercase tracking-wider text-text-secondary">Ground map</div>
                      <div class="text-[8px] text-text-dim">receiver centred · target sub-point · 90 min track · day / night</div>
                    </div>
                    <div class="flex items-center gap-2.5 text-[8px] text-text-dim">
                      <span class="inline-flex items-center gap-1">
                        <span class="w-2 h-2 rounded-full bg-[#38e8ff]"></span>RX
                      </span>
                      <span class="inline-flex items-center gap-1">
                        <span class="w-2 h-2 rotate-45 bg-[#ff2bd6]"></span>TARGET
                      </span>
                    </div>
                  </div>
                  <div class="flex-1 min-h-[29rem] rounded-sm border border-border/40 overflow-hidden">
                    <SatelliteMap
                      station={station()}
                      live={live()}
                      track={groundTrackPoints()}
                      name={row().sat.name}
                    />
                  </div>
                </div>
              </>
            )}
          </Show>
        </section>

        <section class="flex flex-col gap-3 min-w-0">
          <Show when={selected()}>
            {(row) => (
              <SatelliteInfoPanel
                sat={row().sat}
                txs={row().txs}
                amateur={isAmateur(row().txs)}
              />
            )}
          </Show>

          <div class="sdr-panel p-3">
            <div class="flex items-center justify-between mb-2">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary">Upcoming passes</div>
              <span class="text-[8px] text-text-dim">next 24h · ≥0°</span>
            </div>
            <div class="max-h-64 overflow-y-auto">
              <Show when={passes().length === 0}><div class="text-[9px] text-text-dim">No passes predicted.</div></Show>
              <For each={passes().slice(0, 8)}>
                {(p) => (
                  <button
                    class={`w-full grid grid-cols-[1fr_auto_auto] gap-2 items-center text-left px-1.5 py-1.5 border-b border-border/30 hover:bg-sdr-hover ${
                      selectedPass()?.startMs === p.startMs ? 'bg-sdr-active text-cyan' : ''
                    }`}
                    onClick={() => setSelectedPassStart(p.startMs)}
                  >
                    <span class="text-[9px]">
                      {new Date(p.startMs).toLocaleDateString([], { month: 'short', day: '2-digit' })} {fmtTime(p.startMs)}
                    </span>
                    <span class="text-[9px] text-text-dim">{fmtDuration(p.durationMs)}</span>
                    <span class="text-[9px] font-bold text-amber">{p.maxElevation.toFixed(0)}°</span>
                  </button>
                )}
              </For>
            </div>
            <Show when={selectedPass()}>
              {(p) => (
                <div class="mt-2 text-[8px] text-text-dim leading-relaxed">
                  AOS {fmtUtc(p().startMs)} at {p().startAzimuth.toFixed(0)}° · culmination {fmtUtc(p().culminationMs)} · LOS {fmtUtc(p().endMs)} at {p().endAzimuth.toFixed(0)}°
                </div>
              )}
            </Show>
          </div>

          <div class="sdr-panel p-3 min-h-0">
            <div class="flex items-center justify-between mb-2">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary">Transponder schedule</div>
              <span class="text-[8px] text-text-dim">SatNOGS DB</span>
            </div>
            <div class="max-h-[24rem] overflow-y-auto">
              <Show when={selectedTransmitters().length === 0}>
                <div class="text-[9px] text-text-dim">No active transmitter schedule for this satellite.</div>
              </Show>
              <For each={selectedTransmitters()}>
                {(tx) => (
                  <button
                    class={`w-full text-left px-1.5 py-1.5 border-b border-border/30 hover:bg-sdr-hover ${
                      selectedTx()?.uuid === tx.uuid ? 'bg-sdr-active' : ''
                    }`}
                    onClick={() => chooseTx(tx)}
                  >
                    <div class="flex items-center gap-1.5">
                      <span class={`text-[9px] ${selectedTx()?.uuid === tx.uuid ? 'text-cyan' : 'text-text-secondary'}`}>{transmitterLabel(tx)}</span>
                      <span class="ml-auto text-[8px] text-text-dim">{modeLabel(tx)}</span>
                    </div>
                    <div class="text-[8px] text-text-dim mt-0.5 truncate">{tx.description || 'No description'}{tx.invert ? ' · inverting' : ''}</div>
                  </button>
                )}
              </For>
            </div>
          </div>

          <div class="sdr-panel p-3 text-[8px] leading-relaxed text-text-dim">
            <div class="text-[9px] uppercase tracking-wider text-text-secondary mb-1">About this tracker</div>
            Satellite catalogue, active transponders and TLEs come from SatNOGS DB. Orbits and Doppler are computed in your browser with SGP4 from the receiver location. The moving waterfall bookmark follows the selected downlink; click it to tune to the current Doppler-corrected frequency.
          </div>
        </section>
      </main>
    </div>
  );
};

export default SatellitePage;
