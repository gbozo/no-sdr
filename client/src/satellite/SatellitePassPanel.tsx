// ============================================================
// node-sdr — upcoming satellite passes in the side panel
// ============================================================

import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from 'solid-js';
import { store } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';
import { usePanelState } from '../lib/panels.js';
import PanelDragHandle from '../components/PanelDragHandle.js';
import { FREQUENCY_BANDS } from '~/shared';
import type {
  SatelliteCatalogue,
  SatelliteInfo,
  SatelliteSelection,
  SatelliteStation,
  SatelliteTle,
  SatelliteTransmitter,
} from '~/shared';
import {
  makeSatrec,
  nextHorizonPass,
  satelliteDemodMode,
  trackSatellite,
  transmitterBandwidth,
  transmitterLabel,
  type SatelliteHorizonPass,
} from './satellite-tracking.js';
import type { SatRec } from 'satellite.js';

const REFRESH_MS = 10 * 60 * 1000;
const PASS_WINDOW_MS = 3 * 60 * 60 * 1000;
const PASS_STEP_MS = 120_000;
const MAX_ROWS = 12;

const SAT_BANDS: Array<[name: string, lo: number, hi: number]> = [
  ['10m', 28_000_000, 29_700_000],
  ['6m', 50_000_000, 54_000_000],
  ['Weather', 137_000_000, 138_000_000],
  ['2m', 144_000_000, 148_000_000],
  ['70cm', 430_000_000, 440_000_000],
  ['23cm', 1_240_000_000, 1_300_000_000],
  ['13cm', 2_300_000_000, 2_450_000_000],
  ['5cm', 5_725_000_000, 5_850_000_000],
  ['3cm', 10_400_000_000, 10_500_000_000],
  ['Ku', 10_700_000_000, 12_750_000_000],
];

const AMATEUR_RANGES: Array<[number, number]> = [
  [1.8e6, 30e6],
  [50e6, 54e6],
  [144e6, 148e6],
  [430e6, 440e6],
  [1240e6, 1300e6],
  [2300e6, 2450e6],
];

interface BaseRow {
  sat: SatelliteInfo;
  tle: SatelliteTle;
  rec: SatRec;
  txs: SatelliteTransmitter[];
  pass: SatelliteHorizonPass;
}

interface DisplayRow extends BaseRow {
  tx: SatelliteTransmitter;
  band: string;
  inBand: boolean;
}

interface CatalogueCache {
  data: SatelliteCatalogue;
  fetchedAt: number;
}

let catalogueCache: CatalogueCache | null = null;
let catalogueInflight: Promise<SatelliteCatalogue> | null = null;

async function loadCatalogue(force: boolean): Promise<SatelliteCatalogue> {
  if (!force && catalogueCache && Date.now() - catalogueCache.fetchedAt < REFRESH_MS) {
    return catalogueCache.data;
  }
  if (catalogueInflight) return catalogueInflight;
  catalogueInflight = fetch('/api/satellites')
    .then(async (r) => {
      if (r.status === 204) throw new Error('Satellite catalogue is still warming.');
      if (!r.ok) throw new Error(`Satellite catalogue returned HTTP ${r.status}.`);
      const data = (await r.json()) as SatelliteCatalogue;
      catalogueCache = { data, fetchedAt: Date.now() };
      return data;
    })
    .finally(() => { catalogueInflight = null; });
  return catalogueInflight;
}

function fmtFreq(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(5)} GHz`;
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(4)} MHz`;
  return `${(hz / 1e3).toFixed(2)} kHz`;
}

function fmtClock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], {
    hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
  });
}

function fmtIn(ms: number, now: number): string {
  const d = ms - now;
  if (d <= 0) return 'now';
  const s = Math.round(d / 1000);
  if (s < 60) return `in ${s}s`;
  const m = Math.round(s / 60);
  if (m < 60) return `in ${m}m`;
  return `in ${(m / 60).toFixed(1)}h`;
}

function bandOf(hz: number): string {
  for (const [name, lo, hi] of SAT_BANDS) {
    if (hz >= lo && hz <= hi) return name;
  }
  const generic = FREQUENCY_BANDS.find((b) => hz >= b.startHz && hz <= b.endHz);
  return generic?.name ?? `${(hz / 1e6).toFixed(0)} MHz`;
}

function usableTx(tx: SatelliteTransmitter): boolean {
  const hz = Number(tx.downlinkLow) || 0;
  return hz >= 100_000;
}

function preferredTx(list: SatelliteTransmitter[]): SatelliteTransmitter | null {
  const usable = list.filter(usableTx);
  const amateur = usable.find((tx) => {
    const hz = Number(tx.downlinkLow) || 0;
    return /fm|usb|lsb|cw/i.test(tx.mode ?? '')
      && AMATEUR_RANGES.some(([lo, hi]) => hz >= lo && hz <= hi);
  });
  return amateur ?? usable[0] ?? list[0] ?? null;
}

function selectionFor(
  row: DisplayRow,
  station: SatelliteStation,
): SatelliteSelection {
  return {
    norad: row.sat.norad,
    name: row.sat.name,
    tle0: row.tle.tle0,
    tle1: row.tle.tle1,
    tle2: row.tle.tle2,
    transmitterUuid: row.tx.uuid,
    transmitterDescription: row.tx.description ?? '',
    downlinkHz: Number(row.tx.downlinkLow) || 0,
    uplinkHz: Number(row.tx.uplinkLow) || 0,
    bandwidthHz: transmitterBandwidth(row.tx),
    mode: row.tx.mode ?? '',
    invert: !!row.tx.invert,
    stationLat: station.lat,
    stationLon: station.lon,
    stationAltKm: station.altKm ?? 0,
    updatedAtMs: Date.now(),
  };
}

function computeRows(catalogue: SatelliteCatalogue, nowMs: number): BaseRow[] {
  const station = catalogue.station;
  if (!station) return [];
  const satByNorad = new Map(catalogue.satellites.map((sat) => [sat.norad, sat]));
  const txByNorad = new Map<number, SatelliteTransmitter[]>();
  for (const tx of catalogue.transmitters) {
    const list = txByNorad.get(tx.norad) ?? [];
    list.push(tx);
    txByNorad.set(tx.norad, list);
  }

  const rows: BaseRow[] = [];
  for (const tle of catalogue.tles) {
    const sat = satByNorad.get(tle.norad);
    const txs = txByNorad.get(tle.norad) ?? [];
    if (!sat || !txs.some(usableTx)) continue;
    const rec = makeSatrec(tle);
    if (!rec) continue;
    const pass = nextHorizonPass(rec, station, nowMs, PASS_WINDOW_MS, PASS_STEP_MS);
    if (!pass) continue;
    if (!pass.visibleNow && pass.maxElevation < 4) continue;
    rows.push({ sat, tle, rec, txs, pass });
  }

  rows.sort((a, b) => {
    if (a.pass.visibleNow !== b.pass.visibleNow) return a.pass.visibleNow ? -1 : 1;
    return a.pass.aosMs - b.pass.aosMs;
  });
  return rows;
}

const SatellitePassPanel: Component = () => {
  const [open, setOpen] = usePanelState('satellitePasses');
  const [catalogue, setCatalogue] = createSignal<SatelliteCatalogue | null>(catalogueCache?.data ?? null);
  const [rows, setRows] = createSignal<BaseRow[]>([]);
  const [passTick, setPassTick] = createSignal(0);
  const [now, setNow] = createSignal(Date.now());
  const [loading, setLoading] = createSignal(false);
  const [computing, setComputing] = createSignal(false);
  const [error, setError] = createSignal('');
  const [action, setAction] = createSignal('');

  let disposed = false;
  let refreshTimer: ReturnType<typeof setInterval> | undefined;
  let tickTimer: ReturnType<typeof setInterval> | undefined;

  const currentBand = createMemo(() => bandOf(store.tunedFrequency()));

  const displayRows = createMemo<DisplayRow[]>(() => {
    const band = currentBand();
    const mapped = rows()
      .map((row) => {
        const inBand = row.txs.some((tx) => usableTx(tx) && bandOf(Number(tx.downlinkLow) || 0) === band);
        const tx = (inBand
          ? row.txs.find((candidate) => usableTx(candidate) && bandOf(Number(candidate.downlinkLow) || 0) === band)
          : preferredTx(row.txs));
        if (!tx) return null;
        return { ...row, tx, band: bandOf(Number(tx.downlinkLow) || 0), inBand };
      })
      .filter((row): row is DisplayRow => row !== null);
    const visible = mapped.filter((row) => row.pass.visibleNow);
    const upcoming = mapped.filter((row) => !row.pass.visibleNow);
    const visibleCap = upcoming.length ? Math.min(6, MAX_ROWS - 1) : MAX_ROWS;
    const takeVisible = Math.min(visible.length, visibleCap);
    return [
      ...visible.slice(0, takeVisible),
      ...upcoming.slice(0, MAX_ROWS - takeVisible),
    ];
  });

  const active = createMemo(() => store.satelliteTrack());
  const trackedName = createMemo(() => active()?.name ?? '');

  const load = async (force = false) => {
    setLoading(true);
    setError('');
    try {
      const data = await loadCatalogue(force);
      if (!disposed) setCatalogue(data);
    } catch (e) {
      if (!disposed) setError(e instanceof Error ? e.message : 'Could not load satellites.');
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  createEffect(() => {
    if (!open()) return;
    if (!catalogue()) void load();
  });

  createEffect(() => {
    if (!open()) return;
    const data = catalogue();
    if (!data) return;
    passTick();
    let timer: ReturnType<typeof setTimeout> | undefined;
    setComputing(true);
    timer = setTimeout(() => {
      if (disposed) return;
      const next = computeRows(data, Date.now());
      if (!disposed) {
        setRows(next);
        setComputing(false);
      }
    }, 30);
    onCleanup(() => {
      clearTimeout(timer);
    });
  });

  const track = (row: DisplayRow) => {
    const station = catalogue()?.station;
    if (!station) return;
    const targetMs = row.pass.visibleNow ? Date.now() : row.pass.aosMs;
    const live = trackSatellite(
      row.rec,
      station,
      new Date(targetMs),
      Number(row.tx.downlinkLow) || 0,
      Number(row.tx.uplinkLow) || 0,
    );
    store.setSatelliteTrack(selectionFor(row, station));
    store.setSatelliteFollow(true);

    setAction('');
    const tuneHz = Math.round(live?.correctedDownlinkHz ?? (Number(row.tx.downlinkLow) || 0));
    if (tuneHz <= 0) {
      setAction('This schedule has no downlink frequency.');
      return;
    }
    if (Math.abs(tuneHz - store.centerFrequency()) > store.sampleRate() / 2) {
      setAction(`${fmtFreq(tuneHz)} is outside the current dongle span. Tracking is set; choose a profile covering ${row.band}.`);
      return;
    }

    engine.setDecoder('');
    engine.setMode(satelliteDemodMode(row.tx.mode));
    engine.setBandwidth(transmitterBandwidth(row.tx));
    engine.tune(Math.round(tuneHz - store.centerFrequency()), true);
    setAction(`Tracking ${row.sat.name} · ${fmtFreq(tuneHz)}${row.pass.visibleNow ? ' · above horizon' : ` · AOS ${fmtClock(row.pass.aosMs)}`}`);
  };

  onMount(() => {
    refreshTimer = setInterval(() => {
      if (open()) void load(true);
    }, REFRESH_MS);
    tickTimer = setInterval(() => setNow(Date.now()), 1000);
    const passTimer = setInterval(() => setPassTick((v) => v + 1), 60_000);
    onCleanup(() => {
      disposed = true;
      clearInterval(refreshTimer);
      clearInterval(tickTimer);
      clearInterval(passTimer);
    });
  });

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen((value) => !value)}
      >
        <PanelDragHandle id="satellitePasses" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <circle cx="8" cy="8" r="2.2" />
          <ellipse cx="8" cy="8" rx="6.6" ry="2.8" transform="rotate(-28 8 8)" />
          <path d="M3 3l1.4 1.4M13 13l-1.4-1.4" />
        </svg>
        <span>Satellite Passes</span>
        <Show when={!open()}>
          <span class="ml-auto text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {displayRows().length ? `${displayRows().length} · ${currentBand()}` : 'next 3h'}
          </span>
        </Show>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-3 space-y-2">
          <div class="flex items-center justify-between gap-2">
            <span class="text-[9px] font-mono text-text-muted">
              Next {PASS_WINDOW_MS / 3_600_000}h above station
            </span>
            <span class="text-[9px] font-mono text-[var(--sdr-accent)] uppercase tracking-wider">
              {currentBand()} band
            </span>
          </div>

          <Show when={loading()}>
            <div class="text-[9px] font-mono text-text-dim">Loading satellite catalogue…</div>
          </Show>
          <Show when={error()}>
            <div class="text-[9px] font-mono text-amber">{error()}</div>
          </Show>
          <Show when={computing() && !rows().length}>
            <div class="text-[9px] font-mono text-text-dim">Scanning passes…</div>
          </Show>

          <For each={displayRows()}>
            {(row) => {
              const tracked = () => active()?.norad === row.sat.norad;
              return (
                <button
                  type="button"
                  class={`w-full text-left rounded-sm border px-2 py-1.5 transition-colors ${
                    tracked()
                      ? 'border-cyan/60 bg-cyan/10'
                      : row.inBand
                        ? 'border-cyan/35 bg-cyan/5'
                        : 'border-border/50 bg-sdr-base/40 hover:border-border-light'
                  }`}
                  onClick={() => track(row)}
                  title={[
                    row.sat.name,
                    `${row.band} · ${fmtFreq(Number(row.tx.downlinkLow) || 0)} · ${transmitterLabel(row.tx)}`,
                    row.pass.visibleNow
                      ? `above horizon · El ${row.pass.elevationNow.toFixed(0)}° · LOS ${fmtClock(row.pass.losMs)}`
                      : `AOS ${fmtClock(row.pass.aosMs)} · max ${row.pass.maxElevation.toFixed(0)}°`,
                  ].join('\n')}
                >
                  <div class="flex items-center gap-1.5">
                    <span class="text-[10px] font-mono font-bold text-text-primary truncate">
                      {row.sat.name}
                    </span>
                    <Show when={tracked()}>
                      <span class="ml-auto text-[8px] font-mono text-cyan">TRACKING</span>
                    </Show>
                    <span class={`${tracked() ? '' : 'ml-auto'} text-[9px] font-mono shrink-0 ${
                      row.pass.visibleNow ? 'text-cyan' : 'text-text-dim'
                    }`}>
                      {row.pass.visibleNow ? 'NOW' : fmtIn(row.pass.aosMs, now())}
                    </span>
                  </div>
                  <div class="mt-1 flex items-center gap-1.5 text-[8px] font-mono">
                    <span class={`shrink-0 rounded-[1px] px-1 py-[1px] ${
                      row.inBand ? 'bg-cyan/20 text-cyan' : 'bg-sdr-elevated text-text-muted'
                    }`}>{row.band}</span>
                    <span class="text-text-secondary">{fmtFreq(Number(row.tx.downlinkLow) || 0)}</span>
                    <span class="ml-auto shrink-0 uppercase text-text-dim">{row.tx.mode || '—'}</span>
                  </div>
                  <div class="mt-0.5 truncate text-[8px] font-mono text-text-muted">
                    {row.tx.description || row.tx.service || 'SatNOGS schedule'}
                  </div>
                </button>
              );
            }}
          </For>

          <Show when={!loading() && !error() && !computing() && displayRows().length === 0}>
            <div class="text-[9px] font-mono text-text-dim">
              No catalogue passes in the next 3 hours.
            </div>
          </Show>

          <Show when={active()}>
            <div class="flex items-center justify-between gap-2 border-t border-border/40 pt-1.5">
              <span class="truncate text-[8px] font-mono text-text-muted">
                Marker: {trackedName()}
              </span>
              <button
                type="button"
                class="shrink-0 text-[8px] font-mono text-text-dim hover:text-amber"
                onClick={() => {
                  store.setSatelliteTrack(null);
                  store.setSatelliteFollow(false);
                  setAction('');
                }}
              >
                Stop
              </button>
            </div>
          </Show>
          <Show when={action()}>
            <div class="text-[8px] font-mono text-text-muted">{action()}</div>
          </Show>
          <div class="text-[8px] font-mono text-text-dim">
            Highlighted passes are in the current {currentBand()} band. Click a pass to set Doppler-corrected tuning and demod.
          </div>
        </div>
      </Show>
    </div>
  );
};

export default SatellitePassPanel;
