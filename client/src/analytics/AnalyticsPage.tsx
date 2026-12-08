// ============================================================
// node-sdr — Decode & activity analytics
// ============================================================

import { Component, For, Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { useNavigate } from '@solidjs/router';
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import { gridCenter } from '~/shared';
import DecodeGlobe from './DecodeGlobe.js';
import { setPageTitle } from '../lib/page-title.js';

interface DecoderRow { mode: string; decoderId: string; count: number; latestMs: number }
interface ModeRow { mode: string; count: number; latestMs?: number }
interface HourRow { startMs: number; count: number }
interface FrequencyRow { frequencyHz: number; count: number; modes: string[]; decoders: string[] }
interface CallsignRow { callsign: string; count: number; lastMs: number; frequencyHz: number }
interface CountryRow { country: string; count: number; mode: string }
interface GridRow {
  grid: string;
  count: number;
  mode?: string;
  modes?: Array<{ mode: string; count: number }>;
}
interface PositionRow { lat: number; lon: number; count: number; mode: string }
interface StationRow { callsign: string; location: string; lat: number; lon: number }

interface AnalyticsData {
  generatedAtMs: number;
  sinceMs: number;
  hours: number;
  station?: StationRow;
  totals: {
    messages: number;
    decoders: number;
    modes: number;
    entities: number;
    oldestMs: number | null;
    newestMs: number | null;
  };
  decoders: DecoderRow[];
  demods: ModeRow[];
  modes: ModeRow[];
  hourly: HourRow[];
  frequencies: FrequencyRow[];
  callsigns: CallsignRow[];
  countries: CountryRow[];
  grids: GridRow[];
  positions: PositionRow[];
}

type RangeId = '24' | '168' | '720' | 'all';

const RANGES: Array<{ id: RangeId; hours: number; label: string }> = [
  { id: '24', hours: 24, label: '24h' },
  { id: '168', hours: 168, label: '7d' },
  { id: '720', hours: 720, label: '30d' },
  { id: 'all', hours: 0, label: 'All' },
];

function formatFrequency(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1_000_000_000) return `${(hz / 1_000_000_000).toFixed(4)} GHz`;
  if (hz >= 1_000_000) return `${(hz / 1_000_000).toFixed(4)} MHz`;
  if (hz >= 1_000) return `${(hz / 1_000).toFixed(1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

function countryFlag(country: string): string {
  const code = country.trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(code)) return '';
  return String.fromCodePoint(...code.split('').map((c) => 127397 + c.charCodeAt(0)));
}

function compactNumber(value: number): string {
  if (!Number.isFinite(value)) return '—';
  if (Math.abs(value) >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (Math.abs(value) >= 10_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(Math.round(value));
}

function heatColor(count: number, max: number): string {
  const ratio = max > 0 ? Math.min(1, count / max) : 0;
  const hue = 188 + ratio * 124; // cyan → violet → magenta
  return `hsl(${hue} 92% 58%)`;
}

const Stat: Component<{ label: string; value: string; sub?: string }> = (props) => (
  <div class="border border-border/50 rounded-sm bg-sdr-surface/40 p-2.5">
    <div class="text-[9px] font-mono uppercase tracking-wider text-text-dim">{props.label}</div>
    <div class="text-[20px] font-mono text-text-primary leading-tight">{props.value}</div>
    <Show when={props.sub}>
      <div class="text-[9px] font-mono text-text-muted">{props.sub}</div>
    </Show>
  </div>
);

const BarList: Component<{
  title: string;
  empty: string;
  rows: Array<{ label: string; count: number; note?: string }>;
}> = (props) => {
  const max = () => props.rows.length > 0 ? props.rows[0].count : 1;
  return (
    <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
      <div class="text-[10px] font-mono uppercase tracking-wider text-text-secondary mb-2">{props.title}</div>
      <Show when={props.rows.length > 0} fallback={<div class="text-[10px] font-mono text-text-dim">{props.empty}</div>}>
        <div class="space-y-1.5">
          <For each={props.rows}>
            {(row) => (
              <div class="flex items-center gap-2 text-[10px] font-mono">
                <span class="w-24 shrink-0 truncate text-text-secondary" title={row.label}>{row.label}</span>
                <div class="flex-1 h-1.5 rounded-sm bg-border/20 overflow-hidden">
                  <div
                    class="h-full rounded-sm bg-cyan/70"
                    style={{ width: `${Math.max(2, (row.count / Math.max(1, max())) * 100)}%` }}
                  />
                </div>
                <span class="w-10 shrink-0 text-right text-text-dim">{compactNumber(row.count)}</span>
              </div>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
};

const AnalyticsPage: Component = () => {
  const navigate = useNavigate();
  const [range, setRange] = createSignal<RangeId>('all');
  const [data, setData] = createSignal<AnalyticsData | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal('');

  createEffect(() =>
    setPageTitle('Decode Analytics', data()?.station?.callsign),
  );

  let mapEl: HTMLDivElement | undefined;
  let map: L.Map | undefined;
  let layer: L.LayerGroup | undefined;
  let disposed = false;

  const setupMap = () => {
    if (!mapEl || map) return;
    map = L.map(mapEl, { worldCopyJump: true, zoomControl: true }).setView([20, 0], 2);
    L.tileLayer('https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png', {
      maxZoom: 19,
      subdomains: 'abc',
      className: 'map-tiles-dark',
      attribution: '&copy; OpenStreetMap contributors',
    }).addTo(map);
    layer = L.layerGroup().addTo(map);
    setTimeout(() => map?.invalidateSize(), 0);
  };

  const drawMap = (payload: AnalyticsData) => {
    if (!map || !layer) return;
    layer.clearLayers();
    const bounds: L.LatLngTuple[] = [];
    const gridMax = payload.grids.reduce((max, row) => Math.max(max, row.count), 0);
    for (const row of payload.grids) {
      const center = gridCenter(row.grid);
      if (!center) continue;
      const color = heatColor(row.count, gridMax);
      const marker = L.circleMarker([center.lat, center.lon], {
        radius: 3 + Math.min(9, Math.log2(row.count + 1) * 2),
        color,
        fillColor: color,
        fillOpacity: 0.35,
        weight: 1.2,
      });
      marker.bindPopup(
        `<div class="map-popup"><div class="map-popup-title">${row.grid}</div>` +
        `<div class="map-popup-sub">${row.count} decodes${row.modes?.length
          ? ` · ${row.modes.map((m) => `${m.mode.toUpperCase()} ${m.count}`).join(' · ')}`
          : row.mode ? ` · ${row.mode.toUpperCase()}` : ''}</div></div>`,
        { className: 'sdr-map-popup', maxWidth: 220 },
      );
      marker.addTo(layer);
      bounds.push([center.lat, center.lon]);
    }

    for (const row of payload.positions) {
      const marker = L.circleMarker([row.lat, row.lon], {
        radius: 2.5,
        color: '#ff2bd6',
        fillColor: '#ff2bd6',
        fillOpacity: 0.5,
        weight: 1,
      });
      marker.bindPopup(
        `<div class="map-popup"><div class="map-popup-title">${row.mode.toUpperCase()}</div>` +
        `<div class="map-popup-sub">${row.count} position report${row.count === 1 ? '' : 's'}</div></div>`,
        { className: 'sdr-map-popup', maxWidth: 220 },
      );
      marker.addTo(layer);
      bounds.push([row.lat, row.lon]);
    }

    const station = payload.station;
    if (station && Number.isFinite(station.lat) && Number.isFinite(station.lon)
      && !(station.lat === 0 && station.lon === 0)) {
      const marker = L.circleMarker([station.lat, station.lon], {
        radius: 6,
        color: '#ffffff',
        fillColor: '#00e5ff',
        fillOpacity: 0.9,
        weight: 2,
      });
      marker.bindPopup(
        `<div class="map-popup"><div class="map-popup-title">${station.callsign || 'NO-SDR'}</div>` +
        `<div class="map-popup-sub">${station.location || 'Receiver'}</div></div>`,
        { className: 'sdr-map-popup', maxWidth: 220 },
      );
      marker.addTo(layer);
      bounds.push([station.lat, station.lon]);
    }

    if (bounds.length > 1) {
      map.fitBounds(bounds, { padding: [24, 24], maxZoom: 5 });
    } else if (bounds.length === 1) {
      map.setView(bounds[0], 4);
    }
  };

  const load = async () => {
    const selected = RANGES.find((row) => row.id === range()) ?? RANGES[0];
    setLoading(true);
    setError('');
    try {
      const response = await fetch(`/api/analytics?hours=${selected.hours}`, { cache: 'no-store' });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const payload = (await response.json()) as AnalyticsData;
      if (disposed) return;
      setData(payload);
      drawMap(payload);
    } catch (cause) {
      if (!disposed) setError(cause instanceof Error ? cause.message : 'Analytics request failed');
    } finally {
      if (!disposed) setLoading(false);
    }
  };

  onMount(() => {
    setupMap();
    void load();
    const timer = setInterval(() => {
      if (document.visibilityState === 'visible') void load();
    }, 60_000);
    onCleanup(() => clearInterval(timer));
  });
  onCleanup(() => {
    disposed = true;
    map?.remove();
    map = undefined;
  });

  const maxHourly = () => Math.max(1, ...(data()?.hourly.map((row) => row.count) ?? [0]));
  const topModeCount = (rows: ModeRow[]) => Math.max(1, ...rows.map((row) => row.count));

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
            <div class="text-[13px] uppercase tracking-[0.18em] text-text-primary">Decode Analytics</div>
            <div class="text-[9px] text-text-dim">
              {data()?.station?.callsign || 'NO-SDR'}
              {data()?.station?.location ? ` · ${data()!.station!.location}` : ''}
            </div>
          </div>
          <div class="ml-auto flex items-center gap-1">
            <For each={RANGES}>
              {(item) => (
                <button
                  class={`px-2 py-1 text-[9px] uppercase tracking-wider rounded-sm border transition-colors ${
                    range() === item.id
                      ? 'border-cyan text-cyan bg-cyan/10'
                      : 'border-border/60 text-text-dim hover:text-text-primary'
                  }`}
                  onClick={() => {
                    setRange(item.id);
                    void load();
                  }}
                >
                  {item.label}
                </button>
              )}
            </For>
            <button
              onClick={() => void load()}
              disabled={loading()}
              class="ml-1 px-2 py-1 text-[9px] uppercase tracking-wider rounded-sm border border-border/60 text-text-dim hover:text-text-primary disabled:opacity-40"
            >
              {loading() ? '…' : 'Refresh'}
            </button>
            <button
              onClick={() => navigate('/map')}
              class="px-2 py-1 text-[9px] uppercase tracking-wider rounded-sm border border-border/60 text-text-dim hover:text-cyan"
            >
              Live map
            </button>
          </div>
        </div>
      </header>

      <main class="max-w-[1500px] mx-auto p-3 space-y-3">
        <Show when={error()}>
          <div class="border border-amber/40 bg-amber/5 text-amber text-[10px] p-2">{error()}</div>
        </Show>

        <div class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2">
          <Stat label="Decodes" value={compactNumber(data()?.totals.messages ?? 0)} sub="in selected range" />
          <Stat label="Demod selections" value={compactNumber(data()?.demods.reduce((sum, row) => sum + row.count, 0) ?? 0)} sub="recorded client modes" />
          <Stat label="Decoder modes" value={String(data()?.totals.modes ?? 0)} sub={`${data()?.totals.decoders ?? 0} decoder instances`} />
          <Stat label="Callsigns" value={String(data()?.callsigns.length ?? 0)} sub="top unique identifiers" />
          <Stat label="Countries" value={String(data()?.countries.length ?? 0)} sub="reported in payloads" />
          <Stat label="Grid squares" value={String(data()?.grids.length ?? 0)} sub="planetary coverage" />
        </div>

        <div class="border border-cyan/20 rounded-sm bg-sdr-surface/30 p-2.5">
          <div class="flex items-baseline justify-between mb-2">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary">Decode globe</div>
            <div class="text-[9px] text-text-dim">
              new grid-bearing decodes arc to {data()?.station?.callsign || 'the station'}
            </div>
          </div>
          <Show when={data()} fallback={<div class="h-[460px] sm:h-[520px] flex items-center justify-center text-[10px] font-mono text-text-dim">Loading globe…</div>}>
            {(payload) => (
              <DecodeGlobe
                station={payload().station}
                grids={payload().grids}
                positions={payload().positions}
                serverTimeMs={payload().generatedAtMs}
              />
            )}
          </Show>
        </div>

        <div class="grid grid-cols-1 lg:grid-cols-2 gap-3">
          <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="flex items-baseline justify-between mb-2">
              <div class="text-[10px] uppercase tracking-wider text-text-secondary">24-hour activity</div>
              <div class="text-[9px] text-text-dim">UTC hours · decodes</div>
            </div>
            <div class="flex items-end gap-px h-28 border-b border-border/30">
              <For each={data()?.hourly ?? []}>
                {(row) => (
                  <div
                    class="flex-1 min-w-px rounded-t-[1px] bg-cyan/50 hover:bg-cyan"
                    style={{ height: `${Math.max(row.count ? 2 : 0, (row.count / maxHourly()) * 100)}%` }}
                    title={`${new Date(row.startMs).toLocaleString()} · ${row.count} decodes`}
                  />
                )}
              </For>
            </div>
            <div class="flex justify-between text-[8px] text-text-dim mt-1">
              <span>{data()?.hourly[0] ? new Date(data()!.hourly[0].startMs).getUTCHours().toString().padStart(2, '0') + ':00' : '—'}</span>
              <span>now</span>
            </div>
          </div>

          <BarList
            title="Demodulator selections"
            empty="No demodulator selections recorded yet. They are counted as listeners choose a mode."
            rows={(data()?.demods ?? []).slice(0, 10).map((row) => ({
              label: row.mode.toUpperCase(),
              count: row.count,
            }))}
          />
        </div>

        <div class="grid grid-cols-1 lg:grid-cols-2 gap-3">
          <BarList
            title="Decoder activity"
            empty="No decodes in this range."
            rows={(data()?.modes ?? []).slice(0, 12).map((row) => ({
              label: row.mode.toUpperCase(),
              count: row.count,
            }))}
          />
          <BarList
            title="Decoder instances"
            empty="No decoder history in this range."
            rows={(data()?.decoders ?? []).slice(0, 12).map((row) => ({
              label: row.decoderId.startsWith('client-')
                ? `Client ${row.mode.toUpperCase()}`
                : row.decoderId,
              count: row.count,
            }))}
          />
        </div>

        <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
          <div class="flex items-baseline justify-between mb-2">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary">Planetary coverage</div>
            <div class="text-[9px] text-text-dim">
              grid cells {data()?.grids.length ?? 0} · position reports {data()?.positions.length ?? 0}
            </div>
          </div>
          <div ref={mapEl} class="w-full h-[420px] rounded-sm border border-border/40 bg-sdr-base" />
          <div class="mt-1 text-[8px] text-text-dim">
            Cyan cells are decode grids; magenta dots are reported positions. Circle size and colour follow activity.
          </div>
        </div>

        <div class="grid grid-cols-1 xl:grid-cols-2 gap-3">
          <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Popular frequencies</div>
            <Show when={(data()?.frequencies.length ?? 0) > 0} fallback={<div class="text-[10px] text-text-dim">No decode frequencies in this range.</div>}>
              <div class="space-y-1">
                <For each={data()!.frequencies}>
                  {(row) => (
                    <div class="flex items-center gap-2 text-[10px]">
                      <span class="w-24 shrink-0 text-text-secondary">{formatFrequency(row.frequencyHz)}</span>
                      <div class="flex-1 h-2 bg-border/20 rounded-sm overflow-hidden">
                        <div class="h-full bg-amber/60" style={{ width: `${(row.count / Math.max(1, data()!.frequencies[0]?.count ?? 1)) * 100}%` }} />
                      </div>
                      <span class="w-9 text-right text-text-dim">{compactNumber(row.count)}</span>
                      <span class="w-28 truncate text-[8px] text-text-muted" title={row.modes.join(', ')}>{row.modes.join(' · ').toUpperCase()}</span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>

          <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Most heard callsigns</div>
            <Show when={(data()?.callsigns.length ?? 0) > 0} fallback={<div class="text-[10px] text-text-dim">No callsigns extracted in this range.</div>}>
              <div class="space-y-1">
                <For each={data()!.callsigns}>
                  {(row, index) => (
                    <div class="flex items-center gap-2 text-[10px]">
                      <span class="w-4 text-right text-text-muted">{index() + 1}</span>
                      <span class="w-24 shrink-0 truncate text-cyan" title={row.callsign}>{row.callsign}</span>
                      <span class="w-24 shrink-0 text-text-dim">{formatFrequency(row.frequencyHz)}</span>
                      <div class="flex-1 h-1.5 bg-border/20 rounded-sm overflow-hidden">
                        <div class="h-full bg-purple/60" style={{ width: `${(row.count / Math.max(1, data()!.callsigns[0]?.count ?? 1)) * 100}%` }} />
                      </div>
                      <span class="w-9 text-right text-text-dim">{compactNumber(row.count)}</span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </div>

        <div class="grid grid-cols-1 xl:grid-cols-2 gap-3">
          <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Countries reported</div>
            <Show when={(data()?.countries.length ?? 0) > 0} fallback={<div class="text-[10px] text-text-dim">No country fields in decode payloads in this range.</div>}>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-x-4 gap-y-1">
                <For each={data()!.countries}>
                  {(row) => (
                    <div class="flex items-center gap-2 text-[10px]">
                      <span class="w-5 text-center">{countryFlag(row.country) || '·'}</span>
                      <span class="flex-1 truncate text-text-secondary">{row.country}</span>
                      <span class="text-text-muted uppercase text-[8px]">{row.mode}</span>
                      <span class="w-9 text-right text-text-dim">{row.count}</span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>

          <div class="border border-border/50 rounded-sm bg-sdr-surface/30 p-2.5">
            <div class="text-[10px] uppercase tracking-wider text-text-secondary mb-2">Top grid squares</div>
            <Show when={(data()?.grids.length ?? 0) > 0} fallback={<div class="text-[10px] text-text-dim">No Maidenhead grids in this range.</div>}>
              <div class="grid grid-cols-2 sm:grid-cols-3 gap-x-3 gap-y-1">
                <For each={data()!.grids.slice(0, 18)}>
                  {(row) => (
                    <div class="flex items-center justify-between gap-2 text-[10px]">
                      <span class="text-cyan">{row.grid}</span>
                      <span class="text-text-dim">{compactNumber(row.count)}</span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </div>

        <div class="text-[8px] text-text-dim text-right">
          Generated {data() ? new Date(data()!.generatedAtMs).toLocaleString() : '—'}
          {data()?.hours ? ` · last ${data()!.hours}h` : ' · all retained history'}
          · top callsigns/grids sampled from recent rows
        </div>
      </main>
    </div>
  );
};

export default AnalyticsPage;
