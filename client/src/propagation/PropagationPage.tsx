// ============================================================
// node-sdr — planetary weather and HF propagation
// ============================================================

import { Component, For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { useNavigate } from '@solidjs/router';
import PropagationGlobe from './PropagationGlobe.js';
import { setPageTitle } from '../lib/page-title.js';
import {
  BANDS,
  RINGS,
  bandReach,
  bandTable,
  contourIndex,
  contourLines,
  contourValue,
  distanceKm,
  gradeLabel,
  ionoAt,
  makeReachContext,
  pickIonosondes,
  parseIonosondes,
  solarElevation,
  subsolar,
  xrayClass,
  type BandGradeRow,
  type ContourLine,
  type GeoJson,
  type IonoProfile,
  type Ionosonde,
  type SpaceWeather,
  type StationInfo,
} from './propagation-model.js';

const REFRESH_MS = 10 * 60 * 1000;
const BAND_COLORS = ['#b04dff', '#7a5cff', '#ff4fd8', '#ff2a6d', '#ff3b30', '#ff9500',
  '#ffe600', '#34ff4a', '#00e5ff', '#4da3ff', '#e8e8e8'];

interface PropagationPayload {
  generatedAtMs: number;
  stations: unknown;
  mufd: GeoJson | null;
  fof2: GeoJson | null;
  station: StationInfo;
}

interface GaiaPayload {
  solarFlux?: number;
  kp?: number;
  solarWindBz?: number;
  solarWindSpeed?: number;
  xrayFlux?: number;
  sunspotNumber?: number | null;
  isDay?: boolean;
  forecast?: {
    summary?: string;
    geomagneticStorm?: string;
    radioBlackout?: string;
    solarRadiation?: string;
  };
}

interface PreparedData {
  station: StationInfo;
  generatedAtMs: number;
  all: Ionosonde[];
  local: IonoProfile | null;
  ctx: ReturnType<typeof makeReachContext> | null;
  sw: SpaceWeather;
  sun: { lat: number; lon: number };
  bandRows: BandGradeRow[];
  mufLines: ContourLine[];
  fof2Lines: ContourLine[];
}

function gradeClass(grade: number): string {
  switch (grade) {
    case 3: return 'bg-cyan/15 text-cyan border-cyan/30';
    case 2: return 'bg-amber/10 text-amber border-amber/25';
    case 1: return 'bg-[#ff9f1a]/10 text-[#ffad66] border-[#ff9f1a]/20';
    default: return 'bg-red/5 text-text-dim border-red/10';
  }
}

function bandRange(row: BandGradeRow): string {
  const open = row.grades.some((grade) => grade > 0);
  if (!open) return 'closed';
  const score = Math.max(...row.grades);
  return `${gradeLabel(score)} · MUF ${Math.max(...row.mufs).toFixed(1)} MHz`;
}

const Readout: Component<{
  label: string;
  value: string;
  sub?: string;
  tone?: 'good' | 'warn' | 'bad' | 'idle';
}> = (props) => (
  <div class="rounded-sm border border-border/50 bg-sdr-base/40 px-2.5 py-2 min-w-0">
    <div class="text-[8px] font-mono uppercase tracking-wider text-text-dim">{props.label}</div>
    <div class={`text-[17px] font-mono font-bold leading-tight ${
      props.tone === 'good' ? 'text-cyan'
        : props.tone === 'warn' ? 'text-amber'
          : props.tone === 'bad' ? 'text-red'
            : 'text-text-primary'
    }`}>{props.value}</div>
    <Show when={props.sub}>
      <div class="truncate text-[8px] font-mono text-text-dim">{props.sub}</div>
    </Show>
  </div>
);

const PropagationPage: Component = () => {
  const navigate = useNavigate();
  const [data, setData] = createSignal<PreparedData | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal('');

  createEffect(() => setPageTitle('Propagation', data()?.station.callsign));
  const [selectedBand, setSelectedBand] = createSignal(5);
  const [showNight, setShowNight] = createSignal(true);
  const [showMuf, setShowMuf] = createSignal(true);
  const [showFof2, setShowFof2] = createSignal(false);
  const [showIono, setShowIono] = createSignal(true);
  const [showReach, setShowReach] = createSignal(true);

  let disposed = false;
  let refreshTimer: ReturnType<typeof setInterval> | undefined;

  const load = async () => {
    setLoading(true);
    setError('');
    try {
      const [propRes, gaiaRes] = await Promise.all([
        fetch('/api/propagation.json'),
        fetch('/api/gaiaweather.json'),
      ]);
      if (!propRes.ok) {
        throw new Error(propRes.status === 204
          ? 'Propagation data is still warming up. Try Refresh in a moment.'
          : `Propagation data unavailable (HTTP ${propRes.status}).`);
      }
      const payload = await propRes.json() as PropagationPayload;
      const gaia = gaiaRes.ok && gaiaRes.status !== 204
        ? await gaiaRes.json() as GaiaPayload
        : null;
      const station = payload.station;
      if (!station || !Number.isFinite(station.lat) || !Number.isFinite(station.lon)) {
        throw new Error('The receiver location is not configured.');
      }

      const generatedAtMs = Number(payload.generatedAtMs) || Date.now();
      const all = parseIonosondes(payload.stations, generatedAtMs);
      const local = pickIonosondes(all, station);
      const mufIndex = contourIndex(payload.mufd);
      const fof2Index = contourIndex(payload.fof2);
      const mufAt = contourValue(station, mufIndex);
      const fof2At = contourValue(station, fof2Index);
      const contourProfile: IonoProfile | null = mufAt || fof2At
        ? {
          fof2: fof2At ?? (mufAt ?? 0) * 0.42,
          mufd: mufAt ?? (fof2At ?? 0) * 2.4,
          hmf2: 300,
          stations: [],
        }
        : null;
      const base = local ?? contourProfile;
      const sw: SpaceWeather = {
        sfi: Number(gaia?.solarFlux) || 100,
        kp: Number(gaia?.kp) || 0,
        xray: Number(gaia?.xrayFlux) || 0,
        solarWind: Number(gaia?.solarWindSpeed) || 0,
        bz: Number(gaia?.solarWindBz) || 0,
        ssn: Number.isFinite(Number(gaia?.sunspotNumber)) ? Number(gaia?.sunspotNumber) : null,
      };
      const sun = subsolar(new Date(generatedAtMs));
      const ctx = base
        ? makeReachContext(station, base, sw, payload.mufd, payload.fof2, all, generatedAtMs)
        : null;
      const here = ctx ? ionoAt(station, ctx) : null;
      const rows = here ? bandTable(here, sw, 90 - solarElevation(station, sun)) : [];

      setData({
        station,
        generatedAtMs,
        all,
        local: local ?? contourProfile,
        ctx,
        sw,
        sun,
        bandRows: rows,
        mufLines: contourLines(payload.mufd),
        fof2Lines: contourLines(payload.fof2),
      });
      if (rows.length > 0 && rows[selectedBand()]?.grades.every((g) => g === 0)) {
        const best = rows.reduce((acc, row, index) => row.best > rows[acc].best ? index : acc, 0);
        setSelectedBand(best);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not load propagation data.');
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  onMount(() => {
    void load();
    refreshTimer = setInterval(() => { void load(); }, REFRESH_MS);
    onCleanup(() => { if (refreshTimer) clearInterval(refreshTimer); });
  });

  onCleanup(() => { disposed = true; });

  const selected = createMemo(() => BANDS[selectedBand()] ?? BANDS[5]);
  const selectedColor = createMemo(() => BAND_COLORS[selectedBand() % BAND_COLORS.length]);
  const reach = createMemo(() => {
    const set = data();
    if (!set?.ctx) return null;
    return bandReach(selected().frequency, set.ctx);
  });
  const usedCodes = createMemo(() => new Set(data()?.local?.stations.map((s) => s.code) ?? []));
  const sunElevation = createMemo(() => {
    const set = data();
    return set ? solarElevation(set.station, set.sun) : 0;
  });
  const phase = createMemo(() => {
    const elevation = sunElevation();
    return elevation > -6 ? 'greyline' : 'night';
  });
  const forecast = createMemo(() => {
    const set = data();
    return set ? set.sw : null;
  });

  const toggle = (value: () => boolean, set: (value: boolean) => void) => set(!value());

  return (
    <div class="min-h-screen bg-sdr-base text-text-primary font-mono">
      <header class="border-b border-border bg-sdr-surface/80 sticky top-0 z-20">
        <div class="max-w-[1500px] mx-auto px-3 py-2 flex flex-wrap items-center gap-2">
          <button
            onClick={() => navigate('/')}
            class="p-1.5 border border-border rounded-sm text-text-dim hover:text-cyan hover:border-cyan transition-colors"
            title="Back to the SDR"
            aria-label="Back to the SDR"
          >
            <svg class="w-4 h-4" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
              <path d="M10 3 5 8l5 5" />
            </svg>
          </button>
          <div class="min-w-0">
            <div class="text-[13px] uppercase tracking-[0.18em] text-text-primary">Planetary Weather</div>
            <div class="text-[9px] text-text-dim">
              {data()?.station.callsign || 'NO-SDR'}
              {data()?.station.location ? ` · ${data()!.station.location}` : ''}
              {data()?.station ? ` · ${data()!.station.lat.toFixed(2)}°, ${data()!.station.lon.toFixed(2)}°` : ''}
            </div>
          </div>
          <div class="ml-auto flex items-center gap-1">
            <button
              onClick={() => void load()}
              disabled={loading()}
              class="px-2 py-1 text-[9px] uppercase tracking-wider rounded-sm border border-border/60 text-text-dim hover:text-text-primary disabled:opacity-40"
            >
              {loading() ? '…' : 'Refresh'}
            </button>
            <button
              onClick={() => navigate('/analytics')}
              class="px-2 py-1 text-[9px] uppercase tracking-wider rounded-sm border border-border/60 text-text-dim hover:text-cyan"
            >
              Decode analytics
            </button>
          </div>
        </div>
      </header>

      <main class="max-w-[1500px] mx-auto p-3 space-y-3">
        <Show when={error()}>
          <div class="border border-amber/40 bg-amber/5 text-amber text-[10px] p-2">{error()}</div>
        </Show>

        <div class="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-7 gap-2">
          <Readout label="Solar flux" value={String(Math.round(forecast()?.sfi ?? 0))} sub="10.7 cm · sfu"
            tone={(forecast()?.sfi ?? 0) >= 98 ? 'good' : 'warn'} />
          <Readout label="Sunspots" value={forecast()?.ssn == null ? '—' : String(Math.round(forecast()!.ssn!))} sub="SWPC observed" />
          <Readout label="Kp" value={(forecast()?.kp ?? 0).toFixed(1)} sub={(forecast()?.kp ?? 0) >= 5 ? 'storm' : (forecast()?.kp ?? 0) >= 4 ? 'active' : 'quiet'}
            tone={(forecast()?.kp ?? 0) >= 5 ? 'bad' : (forecast()?.kp ?? 0) >= 4 ? 'warn' : 'good'} />
          <Readout label="X-ray" value={xrayClass(forecast()?.xray ?? 0)} sub="GOES 0.1–0.8 nm"
            tone={(forecast()?.xray ?? 0) >= 1e-5 ? 'warn' : 'idle'} />
          <Readout label="Solar wind" value={Math.round(forecast()?.solarWind ?? 0) ? String(Math.round(forecast()!.solarWind!)) : '—'} sub="km/s"
            tone={(forecast()?.solarWind ?? 0) >= 600 ? 'warn' : 'idle'} />
          <Readout label="Bz" value={(forecast()?.bz ?? 0).toFixed(1)} sub="nT · south < 0"
            tone={(forecast()?.bz ?? 0) <= -10 ? 'bad' : (forecast()?.bz ?? 0) <= -5 ? 'warn' : 'good'} />
          <Readout label="Sun at station" value={`${sunElevation().toFixed(0)}°`}
            sub={sunElevation() > 0 ? 'day' : phase()} tone={sunElevation() > 0 ? 'good' : 'idle'} />
        </div>

        <div class="border border-cyan/20 rounded-sm bg-sdr-surface/30 p-2.5">
          <div class="flex flex-wrap items-baseline justify-between gap-2 mb-2">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary">Band conditions now</div>
            <div class="text-[9px] text-text-dim">
              {data()?.local ? `foF2 ${data()!.local!.fof2.toFixed(1)} MHz · MUF(3000) ${data()!.local!.mufd.toFixed(1)} MHz` : 'awaiting ionosphere'}
            </div>
          </div>
          <Show when={data()?.bandRows.length} fallback={<div class="text-[10px] text-text-dim">No ionosonde or contour data is available yet.</div>}>
            <div class="overflow-x-auto">
              <table class="w-full border-separate border-spacing-1 text-[9px]">
                <thead>
                  <tr>
                    <th class="text-left text-text-dim font-normal px-1">Band</th>
                    <For each={RINGS}>
                      {(ring) => <th class="text-center text-text-dim font-normal px-1 whitespace-nowrap">{ring.label}</th>}
                    </For>
                    <th class="text-left text-text-dim font-normal px-1">Overhead</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td class="px-1 text-amber">MUF</td>
                    <For each={RINGS}>
                      {(_, index) => (
                        <td class="text-center px-1 text-amber/80 whitespace-nowrap">
                          {data()!.bandRows[selectedBand()]?.mufs[index()]?.toFixed(1) ?? '—'} MHz
                        </td>
                      )}
                    </For>
                    <td />
                  </tr>
                  <For each={data()!.bandRows}>
                    {(row, index) => (
                      <tr
                        class={`cursor-pointer ${selectedBand() === index() ? 'bg-cyan/5' : ''}`}
                        onClick={() => setSelectedBand(index())}
                        title={`Show ${row.band.name} reach on the globe`}
                      >
                        <td class="px-1 whitespace-nowrap text-text-secondary">{row.band.name}</td>
                        <For each={row.grades}>
                          {(grade, ringIndex) => (
                            <td class={`text-center rounded-sm border px-1.5 py-1 whitespace-nowrap ${gradeClass(grade)}`}
                              title={`${RINGS[ringIndex()].label} · ${gradeLabel(grade)} · MUF ${row.mufs[ringIndex()].toFixed(1)} MHz`}>
                              {gradeLabel(grade)}
                            </td>
                          )}
                        </For>
                        <td class="px-1 text-[8px] text-text-dim whitespace-nowrap">{bandRange(row)}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
            <div class="flex flex-wrap gap-3 mt-2 text-[8px] text-text-dim">
              <span><b class="inline-block w-2 h-2 rounded-sm bg-cyan/50 mr-1" />Good</span>
              <span><b class="inline-block w-2 h-2 rounded-sm bg-amber/50 mr-1" />Fair</span>
              <span><b class="inline-block w-2 h-2 rounded-sm bg-[#ff9f1a]/50 mr-1" />Poor</span>
              <span><b class="inline-block w-2 h-2 rounded-sm bg-red/20 mr-1" />Closed</span>
              <span class="ml-auto">Click a band to plot its reach on the globe.</span>
            </div>
          </Show>
        </div>

        <div class="grid grid-cols-1 xl:grid-cols-[minmax(0,1.55fr)_minmax(0,1fr)] gap-3">
          <div class="border border-cyan/20 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="flex flex-wrap items-center gap-1.5 mb-2">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary mr-auto">
                Propagation globe
                <span class="ml-2 text-[8px] normal-case tracking-normal text-text-dim">{selected().name} · {reach()?.open ? `${reach()!.minKm}–${reach()!.maxKm} km` : 'closed from here'}</span>
              </div>
              <For each={[
                ['Night', showNight, setShowNight],
                ['MUF', showMuf, setShowMuf],
                ['foF2', showFof2, setShowFof2],
                ['Ionosondes', showIono, setShowIono],
                ['Reach', showReach, setShowReach],
              ] as const}>
                {([label, visible, setVisible]) => (
                  <button
                    class={`px-1.5 py-0.5 text-[8px] uppercase tracking-wider border rounded-sm transition-colors ${
                      visible() ? 'border-cyan/60 text-cyan bg-cyan/5' : 'border-border/50 text-text-dim hover:text-text-primary'
                    }`}
                    onClick={() => toggle(visible, setVisible)}
                  >
                    {label}
                  </button>
                )}
              </For>
            </div>
            <Show when={data()} fallback={<div class="h-[430px] sm:h-[520px] flex items-center justify-center text-[10px] text-text-dim">Loading globe…</div>}>
              {(prepared) => (
                <PropagationGlobe
                  station={prepared().station}
                  sun={prepared().sun}
                  ionosondes={prepared().all}
                  usedCodes={usedCodes()}
                  mufLines={prepared().mufLines}
                  fof2Lines={prepared().fof2Lines}
                  reach={reach()}
                  reachColor={selectedColor()}
                  selectedBand={selected().name}
                  showNight={showNight()}
                  showMuf={showMuf()}
                  showFof2={showFof2()}
                  showIono={showIono()}
                  showReach={showReach()}
                />
              )}
            </Show>
            <div class="mt-2 flex flex-wrap gap-x-3 gap-y-1 text-[8px] text-text-dim">
              <span><b class="inline-block w-3 h-0.5 bg-cyan mr-1 align-middle" />MUF(3000)</span>
              <span><b class="inline-block w-3 h-0.5 bg-[#ff2bd6] mr-1 align-middle" />foF2</span>
              <span><b class="inline-block w-2 h-2 rounded-full bg-cyan mr-1 align-middle" />station</span>
              <span><b class="inline-block w-2 h-2 rounded-full bg-[#00ff7a] mr-1 align-middle" />ionosonde</span>
              <span><b class="inline-block w-3 h-0.5 border-t border-dashed border-amber mr-1 align-middle" />greyline</span>
              <span class="ml-auto">KC2G / GIRO contours · NOAA SWPC space weather</span>
            </div>
          </div>

          <div class="space-y-3">
            <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Space weather</div>
              <Show when={forecast()} fallback={<div class="text-[10px] text-text-dim">Loading NOAA SWPC…</div>}>
                <div class="text-[9px] leading-relaxed text-text-secondary">
                  {forecast()!.xray >= 1e-5
                    ? `Solar flare background is ${xrayClass(forecast()!.xray)}; daylight paths may fade on the lower bands.`
                    : 'No significant X-ray background. Quiet solar conditions.'}
                  {(forecast()!.kp ?? 0) >= 5
                    ? ` Geomagnetic storm at Kp ${forecast()!.kp.toFixed(1)} — expect degraded polar and high-latitude paths.`
                    : ` Kp ${forecast()!.kp.toFixed(1)} — geomagnetic field is ${forecast()!.kp >= 4 ? 'active' : 'quiet'}.`}
                </div>
                <Show when={data()?.local}>
                  <div class="mt-2 text-[8px] text-text-dim">
                    Table uses the nearest {data()!.local!.stations.length || 'contour-derived'} ionosphere
                    {data()!.local!.stations.length ? ` (${data()!.local!.stations.map((s) => s.code).join(', ')})` : ''}.
                  </div>
                </Show>
              </Show>
            </div>

            <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Ionosondes</div>
              <Show when={data()?.local} fallback={<div class="text-[10px] text-text-dim">None within 2500 km reporting in the last two hours.</div>}>
                {(local) => (
                  <div class="space-y-1.5">
                    <For each={local().stations}>
                      {(s) => (
                        <div class="flex items-center gap-2 text-[9px]">
                          <span class="w-1.5 h-1.5 rounded-full bg-[#00ff7a] shrink-0" />
                          <span class="min-w-0 flex-1 truncate text-text-secondary">{s.name}</span>
                          <span class="text-text-dim">{Math.round(distanceKm(s, data()!.station))} km</span>
                          <span class="w-14 text-right text-cyan">{s.fof2.toFixed(1)} MHz</span>
                        </div>
                      )}
                    </For>
                  </div>
                )}
              </Show>
            </div>

            <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Model notes</div>
              <div class="text-[8px] leading-relaxed text-text-dim space-y-1">
                <p>One-hop F2 geometry at each distance, calibrated to the ionosonde MUF(3000); DX is two hops.</p>
                <p>D-layer absorption follows the ITU-R P.533 form, driven by solar zenith angle and 10.7 cm flux. Kp and X-ray flares lower the grade.</p>
                <p>This is an estimate for paths from this receiver. Sporadic-E, aurora and tropospheric propagation are not predicted.</p>
              </div>
            </div>
          </div>
        </div>

        <div class="text-[8px] text-text-dim flex flex-wrap justify-between gap-2 pb-2">
          <span>Updated {data() ? new Date(data()!.generatedAtMs).toISOString().slice(11, 16) + ' UTC' : '—'} · refreshes every 10 min</span>
          <span>KC2G / GIRO ionosonde data · NOAA SWPC space weather</span>
        </div>
      </main>
    </div>
  );
};

export default PropagationPage;
