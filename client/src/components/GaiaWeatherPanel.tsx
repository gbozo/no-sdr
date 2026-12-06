// ============================================================
// node-sdr — Gaia Weather panel
// ============================================================
// NOAA SWPC space weather, fetched by the server every five minutes and
// cached at /api/gaiaweather.json. This panel only polls while it is open.
// Layout and grade colours follow ka9q_ubersdr's SpaceWeatherPanel.

import { Component, For, Show, createEffect, createMemo, createSignal, onCleanup } from 'solid-js';
import { usePanelState } from '../lib/panels.js';
import PanelDragHandle from './PanelDragHandle.js';

interface GaiaForecast {
  geomagneticStorm: string;
  radioBlackout: string;
  solarRadiation: string;
  summary: string;
  gScale?: string;
  gText?: string;
  rScale?: string;
  rText?: string;
  rMinorProb?: string;
  rMajorProb?: string;
  sScale?: string;
  sText?: string;
  sProb?: string;
}

interface GaiaWeather {
  solarFlux: number;
  kIndex: number;
  kp: number;
  kIndexStatus: string;
  aIndex: number;
  solarWindBz: number;
  observedRScale: number;
  bandConditionsDay: Record<string, string>;
  bandConditionsNight: Record<string, string>;
  propagationQuality: string;
  forecast?: GaiaForecast;
  lastUpdate: string;
  timestamp?: string;
  stale?: string[];
  isDay?: boolean;
}

type Tone = 'good' | 'warn' | 'bad' | 'idle';

const toneText = (tone: Tone): string =>
  tone === 'good' ? 'text-green'
    : tone === 'warn' ? 'text-amber'
      : tone === 'bad' ? 'text-red'
        : 'text-text-dim';

const toneCard = (tone: Tone): string =>
  tone === 'good' ? 'border-green/40 bg-green-dim'
    : tone === 'warn' ? 'border-amber/40 bg-amber-dim'
      : tone === 'bad' ? 'border-red/40 bg-red-dim'
        : 'border-border/50 bg-sdr-base/40';

const gradeTone = (quality: string): Tone => {
  switch (quality) {
    case 'Excellent':
    case 'Good':
      return 'good';
    case 'Fair':
      return 'warn';
    case 'Poor':
      return 'bad';
    default:
      return 'idle';
  }
};

const fluxTone = (sfi: number): Tone => (sfi >= 98 ? 'good' : sfi >= 65 ? 'warn' : 'bad');
const fluxLabel = (sfi: number): string =>
  sfi >= 160 ? 'Very high' : sfi >= 98 ? 'High' : sfi >= 65 ? 'Moderate' : 'Low';
const kTone = (k: number): Tone => (k <= 2 ? 'good' : k <= 4 ? 'warn' : 'bad');
const aTone = (a: number): Tone => (a < 8 ? 'good' : a < 30 ? 'warn' : 'bad');
const kStatus = (k: number): string =>
  k <= 2 ? 'Quiet' : k <= 4 ? 'Unsettled' : k <= 6 ? 'Active' : 'Storm';
const bzLabel = (bz: number): string =>
  bz <= -10 ? 'Strongly south' : bz <= -5 ? 'Southward' : bz < 0 ? 'Slightly south' : 'Northward';
const bzTone = (bz: number): Tone => (bz <= -10 ? 'bad' : bz <= -5 ? 'warn' : 'good');

const scaleLevel = (value?: string): number | null => {
  if (value == null || value === '') return null;
  const n = Number(value);
  if (!Number.isFinite(n)) return null;
  return Math.max(0, Math.min(5, Math.round(n)));
};

const scaleTone = (level: number | null): Tone => {
  if (level == null) return 'idle';
  if (level === 0) return 'good';
  return level <= 2 ? 'warn' : 'bad';
};

const scaleLabel = (letter: string, level: number | null): string => {
  if (level == null) return '—';
  return level === 0 ? 'None' : `${letter}${level}`;
};

const probPercent = (value?: string): number | null => {
  if (value == null || value === '') return null;
  const n = Number(value);
  if (!Number.isFinite(n)) return null;
  return Math.max(0, Math.min(100, Math.round(n)));
};

const probTone = (pct: number | null): Tone => {
  if (pct == null) return 'idle';
  return pct < 20 ? 'good' : pct < 50 ? 'warn' : 'bad';
};

const gradeColor = (quality: string): string => toneText(gradeTone(quality));

const AGE_TICK_MS = 30_000;
const POLL_MS = 300_000;
const BAND_ORDER = ['160m', '80m', '60m', '40m', '30m', '20m', '17m', '15m', '12m', '10m'];

const ageLabel = (atMs: number | null, nowMs: number): string => {
  if (!atMs) return 'time unknown';
  const secs = Math.max(0, Math.floor((nowMs - atMs) / 1000));
  if (secs < 90) return 'just now';
  if (secs < 3600) return `${Math.round(secs / 60)} min ago`;
  const hours = Math.floor(secs / 3600);
  if (hours < 24) return `${hours} h ago`;
  return `${Math.floor(hours / 24)} d ago`;
};

const updatedAt = (data: GaiaWeather): number | null => {
  const ms = Date.parse(data.lastUpdate);
  return Number.isFinite(ms) ? ms : null;
};

const Readout: Component<{
  label: string;
  value: string | number;
  unit?: string;
  note?: string;
  tone?: Tone;
}> = (props) => (
  <div class="rounded-sm border border-border/50 bg-sdr-base/40 px-2 py-1.5 min-w-0">
    <div class="text-[8px] font-mono uppercase tracking-wider text-text-dim">{props.label}</div>
    <div class={`text-[15px] font-mono font-bold leading-tight ${props.tone ? toneText(props.tone) : 'text-text-primary'}`}>
      {props.value}
      <Show when={props.unit}>
        <span class="ml-0.5 text-[8px] font-normal text-text-dim">{props.unit}</span>
      </Show>
    </div>
    <Show when={props.note}>
      <div class="truncate text-[8px] font-mono text-text-dim" title={props.note}>{props.note}</div>
    </Show>
  </div>
);

const ScaleBadge: Component<{ value: string; tone: Tone; label: string; title: string }> = (props) => (
  <div class={`rounded-sm border px-2 py-1 min-w-0 ${toneCard(props.tone)}`} title={props.title}>
    <div class={`text-[13px] font-mono font-bold leading-tight ${toneText(props.tone)}`}>{props.value}</div>
    <div class="truncate text-[8px] font-mono uppercase tracking-wider text-text-dim">{props.label}</div>
  </div>
);

const GaiaWeatherPanel: Component = () => {
  const [open, setOpen] = usePanelState('gaiaWeather');
  const [data, setData] = createSignal<GaiaWeather | null>(null);
  const [error, setError] = createSignal('');
  const [now, setNow] = createSignal(Date.now());

  createEffect(() => {
    if (!open()) return;

    let disposed = false;
    let controller: AbortController | null = null;

    const load = async () => {
      controller?.abort();
      controller = new AbortController();
      try {
        const response = await fetch('/api/gaiaweather.json', {
          signal: controller.signal,
        });
        if (response.status === 204) {
          if (!disposed) setError('The receiver has not fetched Gaia Weather yet.');
          return;
        }
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const next = (await response.json()) as GaiaWeather;
        if (!disposed) {
          setData(next);
          setError('');
        }
      } catch (err) {
        if (!disposed && (err as Error).name !== 'AbortError') {
          setError((err as Error).message || String(err));
        }
      }
    };

    void load();
    const poll = window.setInterval(() => { void load(); }, POLL_MS);
    const tick = window.setInterval(() => setNow(Date.now()), AGE_TICK_MS);

    onCleanup(() => {
      disposed = true;
      window.clearInterval(poll);
      window.clearInterval(tick);
      controller?.abort();
    });
  });

  const sw = () => data();
  const forecast = () => sw()?.forecast ?? ({} as GaiaForecast);
  const rows = createMemo(() => {
    const d = sw();
    if (!d) return [];
    const names = new Set([
      ...Object.keys(d.bandConditionsDay ?? {}),
      ...Object.keys(d.bandConditionsNight ?? {}),
    ]);
    const rank = (band: string) => {
      const index = BAND_ORDER.indexOf(band);
      return index < 0 ? 99 : index;
    };
    return [...names]
      .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b))
      .map((band) => ({
        band,
        day: d.bandConditionsDay?.[band] ?? '',
        night: d.bandConditionsNight?.[band] ?? '',
      }));
  });

  const quality = () => sw()?.propagationQuality || '';
  const updated = () => {
    const d = sw();
    return d ? updatedAt(d) : null;
  };
  const forecastHasRows = () => {
    const f = forecast();
    return !!(f.geomagneticStorm || f.radioBlackout || f.solarRadiation);
  };

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen((o) => !o)}
      >
        <PanelDragHandle id="gaiaWeather" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
        >
          <circle cx="8" cy="8" r="3" />
          <path d="M8 1v2M8 13v2M1 8h2M13 8h2M3 3l1.4 1.4M11.6 11.6L13 13M13 3l-1.4 1.4M4.4 11.6L3 13" />
        </svg>
        <span>Gaia Weather</span>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>

      <Show when={open()}>
        <Show
          when={sw()}
          fallback={
            <div class="p-3 text-[9px] font-mono text-text-dim">
              {error() ? `Gaia Weather unavailable: ${error()}` : 'Loading Gaia Weather…'}
            </div>
          }
        >
          {(d) => (
            <div class="space-y-2.5 p-3">
              <div class={`rounded-sm border px-2.5 py-2 ${toneCard(gradeTone(quality()))}`}>
                <div class="text-[8px] font-mono uppercase tracking-[0.14em] text-text-dim">
                  HF propagation
                </div>
                <div class={`text-[17px] font-mono font-bold leading-tight ${toneText(gradeTone(quality()))}`}>
                  {quality() || '—'}
                </div>
                <div class="text-[8px] font-mono text-text-dim">
                  Updated {ageLabel(updated(), now())}
                </div>
              </div>

              <Show when={Array.isArray(d().stale) && d().stale!.length > 0}>
                <div class="rounded-sm border border-amber/30 bg-amber-dim px-2 py-1 text-[8px] font-mono text-amber">
                  Carried over: {d().stale!.join(', ')}
                </div>
              </Show>

              <Show when={error()}>
                <div class="rounded-sm border border-amber/30 bg-amber-dim px-2 py-1 text-[8px] font-mono text-amber">
                  Last refresh failed ({error()}) — showing previous reading.
                </div>
              </Show>

              <div class="grid grid-cols-2 gap-1.5">
                <Readout
                  label="Solar flux"
                  value={Math.round(d().solarFlux)}
                  unit="SFU"
                  note={fluxLabel(d().solarFlux)}
                  tone={fluxTone(d().solarFlux)}
                />
                <Readout
                  label="K-index"
                  value={d().kIndex}
                  note={`${d().kIndexStatus || kStatus(d().kIndex)} · Kp ${d().kp.toFixed(2)}`}
                  tone={kTone(d().kIndex)}
                />
                <Readout
                  label="A-index"
                  value={d().aIndex}
                  note="24 h average"
                  tone={aTone(d().aIndex)}
                />
                <Readout
                  label="Solar wind Bz"
                  value={d().solarWindBz.toFixed(1)}
                  unit="nT"
                  note={bzLabel(d().solarWindBz)}
                  tone={bzTone(d().solarWindBz)}
                />
              </div>

              <div class="grid grid-cols-2 gap-1.5">
                <ScaleBadge
                  value={scaleLabel('R', d().observedRScale)}
                  tone={scaleTone(d().observedRScale)}
                  label="Blackout now"
                  title={d().observedRScale === 0
                    ? 'No radio blackout in progress'
                    : `NOAA R${d().observedRScale}: HF absorption on the sunlit side`}
                />
                <ScaleBadge
                  value={scaleLabel('G', scaleLevel(forecast().gScale))}
                  tone={scaleTone(scaleLevel(forecast().gScale))}
                  label="Storm 24 h"
                  title={`Geomagnetic storm forecast: ${forecast().geomagneticStorm || 'unknown'}`}
                />
                <ScaleBadge
                  value={scaleLevel(forecast().rScale) != null
                    ? scaleLabel('R', scaleLevel(forecast().rScale))
                    : probPercent(forecast().rMinorProb) == null
                      ? '—'
                      : `${probPercent(forecast().rMinorProb)}%`}
                  tone={scaleLevel(forecast().rScale) != null
                    ? scaleTone(scaleLevel(forecast().rScale))
                    : probTone(probPercent(forecast().rMinorProb))}
                  label="R1+ 24 h"
                  title={[
                    probPercent(forecast().rMinorProb) == null ? '' : `${probPercent(forecast().rMinorProb)}% chance of R1+`,
                    probPercent(forecast().rMajorProb) == null ? '' : `${probPercent(forecast().rMajorProb)}% chance of R3+`,
                  ].filter(Boolean).join('\n') || 'No blackout forecast issued'}
                />
                <ScaleBadge
                  value={scaleLevel(forecast().sScale) != null
                    ? scaleLabel('S', scaleLevel(forecast().sScale))
                    : probPercent(forecast().sProb) == null
                      ? '—'
                      : `${probPercent(forecast().sProb)}%`}
                  tone={scaleLevel(forecast().sScale) != null
                    ? scaleTone(scaleLevel(forecast().sScale))
                    : probTone(probPercent(forecast().sProb))}
                  label="S1+ 24 h"
                  title={probPercent(forecast().sProb) == null
                    ? 'No radiation storm forecast issued'
                    : `${probPercent(forecast().sProb)}% chance of an S1+ radiation storm`}
                />
              </div>

              <div class="rounded-sm border border-border/50 overflow-hidden">
                <div class="grid grid-cols-[1fr_1fr_1fr] gap-1 bg-sdr-base/50 px-2 py-1 text-[8px] font-mono uppercase tracking-wider text-text-dim">
                  <span>Band</span>
                  <span class={`text-center ${d().isDay === true ? 'text-cyan' : ''}`}>Day</span>
                  <span class={`text-center ${d().isDay === false ? 'text-cyan' : ''}`}>Night</span>
                </div>
                <For each={rows()}>
                  {(row) => (
                    <div class="grid grid-cols-[1fr_1fr_1fr] gap-1 border-t border-border/30 px-2 py-1 text-[9px] font-mono">
                      <span class="text-text-secondary">{row.band}</span>
                      <span class={`text-center ${gradeColor(row.day)} ${d().isDay === false ? 'opacity-40' : ''}`}>
                        {row.day || '—'}
                      </span>
                      <span class={`text-center ${gradeColor(row.night)} ${d().isDay === true ? 'opacity-40' : ''}`}>
                        {row.night || '—'}
                      </span>
                    </div>
                  )}
                </For>
                <Show when={rows().length === 0}>
                  <div class="px-2 py-2 text-[9px] font-mono text-text-dim">
                    No band conditions reported.
                  </div>
                </Show>
              </div>

              <Show when={forecastHasRows()}>
                <div class="border-t border-border/40 pt-2">
                  <div class="text-[8px] font-mono uppercase tracking-[0.14em] text-text-dim">
                    Next 24 hours
                  </div>
                  <div class="mt-1 space-y-0.5 text-[9px] font-mono" title={forecast().summary || undefined}>
                    <Show when={forecast().geomagneticStorm}>
                      <div class="flex gap-2">
                        <span class="w-20 shrink-0 text-text-dim">Geomagnetic</span>
                        <span class="text-text-secondary">{forecast().geomagneticStorm}</span>
                      </div>
                    </Show>
                    <Show when={forecast().radioBlackout}>
                      <div class="flex gap-2">
                        <span class="w-20 shrink-0 text-text-dim">Blackout</span>
                        <span class="text-text-secondary">{forecast().radioBlackout}</span>
                      </div>
                    </Show>
                    <Show when={forecast().solarRadiation}>
                      <div class="flex gap-2">
                        <span class="w-20 shrink-0 text-text-dim">Radiation</span>
                        <span class="text-text-secondary">{forecast().solarRadiation}</span>
                      </div>
                    </Show>
                  </div>
                </div>
              </Show>
            </div>
          )}
        </Show>
      </Show>
    </div>
  );
};

export default GaiaWeatherPanel;
