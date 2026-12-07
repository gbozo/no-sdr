// ============================================================
// node-sdr — tracked satellite HUD over the waterfall
// ============================================================
// A compact, non-interactive overlay: station-centred polar sky map with the
// current pass trajectory, live satellite position, and the telemetry that
// matters while tracking. Rendered only while a satellite is locked.
// ============================================================

import { Component, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { store } from '../store/index.js';
import type { SatelliteStation } from '~/shared';
import {
  makeSatrec,
  nextHorizonPass,
  passTrack,
  trackSatellite,
  type PassTrackPoint,
} from './satellite-tracking.js';
import { serverNowMs } from '../lib/server-clock.js';
import { SignalMeter } from '../components/SignalHud.js';

const MAP = 128;
const CX = MAP / 2;
const CY = MAP / 2;
const R = 56;

function fmtIn(ms: number, now: number): string {
  const d = Math.max(0, ms - now);
  const s = Math.round(d / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${(s / 3600).toFixed(1)}h`;
}

function fmtClock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], {
    hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
  });
}

function fmtFreq(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(6)} GHz`;
  return `${(hz / 1e6).toFixed(5)} MHz`;
}

function fmtShift(hz: number): string {
  if (!Number.isFinite(hz)) return '—';
  return `${hz >= 0 ? '+' : ''}${Math.round(hz)} Hz`;
}

/** Azimuth/elevation to polar map pixels. North is up, east is right. */
function project(azimuthDeg: number, elevationDeg: number): { x: number; y: number } {
  const az = (azimuthDeg * Math.PI) / 180;
  const elevation = Math.max(0, Math.min(90, elevationDeg));
  const radius = ((90 - elevation) / 90) * R;
  return {
    x: CX + radius * Math.sin(az),
    y: CY - radius * Math.cos(az),
  };
}

const SatelliteGlyph3D: Component<{
  x: number;
  y: number;
  scale: number;
  opacity: number;
}> = (props) => (
  <g
    transform={`translate(${props.x} ${props.y}) rotate(-24) scale(${props.scale})`}
    opacity={props.opacity}
  >
    <circle r="19" fill="url(#sat-hud-glow)" />
    {/* Solar wings */}
    <rect x="-20" y="-5" width="14" height="10" rx="0.8" fill="url(#sat-hud-panel)" stroke="#58d8ff" stroke-width="0.55" />
    <rect x="6" y="-5" width="14" height="10" rx="0.8" fill="url(#sat-hud-panel)" stroke="#58d8ff" stroke-width="0.55" />
    <path d="M-19 -2.5h12M-19 0h12M-19 2.5h12M7 -2.5h12M7 0h12M7 2.5h12" stroke="#9beeff" stroke-width="0.3" opacity="0.65" />
    {/* Bus */}
    <rect x="-5" y="-7" width="10" height="14" rx="1.6" fill="url(#sat-hud-body)" stroke="#e2fbff" stroke-width="0.7" />
    <path d="M-5 0h-1M6 0h1" stroke="#c9f8ff" stroke-width="0.9" />
    <circle cx="0" cy="-3" r="1.4" fill="#ff2bd6" />
    <circle cx="0" cy="2.5" r="1.1" fill="#8ff6ff" />
    {/* Dish + mast */}
    <path d="M0 -7v-6" stroke="#d9fbff" stroke-width="0.75" stroke-linecap="round" />
    <path d="M-3.2 -13.5a4.2 4.2 0 0 0 6.4 0" stroke="#bff7ff" stroke-width="0.75" fill="none" stroke-linecap="round" />
    <circle cx="0" cy="-14" r="0.9" fill="#ffffff" />
  </g>
);

const SatelliteHud: Component = () => {
  const [now, setNow] = createSignal(serverNowMs());
  const [passTick, setPassTick] = createSignal(0);

  const selection = () => store.satelliteTrack();
  const rec = createMemo(() => {
    const sel = selection();
    return sel ? makeSatrec(sel) : null;
  });
  const station = createMemo<SatelliteStation | null>(() => {
    const sel = selection();
    if (!sel) return null;
    return {
      callsign: '',
      location: '',
      lat: sel.stationLat,
      lon: sel.stationLon,
      altKm: sel.stationAltKm,
    };
  });

  const live = createMemo(() => {
    const sel = selection();
    const satrec = rec();
    const st = station();
    if (!sel || !satrec || !st) return null;
    return trackSatellite(satrec, st, new Date(now()), sel.downlinkHz, sel.uplinkHz);
  });

  const pass = createMemo(() => {
    passTick();
    const satrec = rec();
    const st = station();
    if (!satrec || !st) return null;
    return nextHorizonPass(
      satrec,
      st,
      serverNowMs(),
      3 * 60 * 60_000,
      120_000,
    );
  });

  const trajectory = createMemo<PassTrackPoint[]>(() => {
    const satrec = rec();
    const st = station();
    const p = pass();
    if (!satrec || !st || !p) return [];
    // When the satellite is already up, include the last 15 minutes of the arc
    // so the map shows where it came from; an upcoming pass is drawn from AOS.
    const startMs = p.visibleNow ? serverNowMs() - 15 * 60_000 : p.aosMs;
    return passTrack(
      satrec,
      st,
      {
        startMs,
        endMs: p.losMs,
        culminationMs: p.aosMs,
        maxElevation: p.maxElevation,
        startAzimuth: 0,
        endAzimuth: 0,
        durationMs: p.losMs - startMs,
      },
      90,
    );
  });

  const trajectoryPath = createMemo(() => {
    let d = '';
    let drawing = false;
    for (const point of trajectory()) {
      if (point.elevation < 0) {
        drawing = false;
        continue;
      }
      const { x, y } = project(point.azimuth, point.elevation);
      d += `${drawing ? 'L' : 'M'}${x.toFixed(1)} ${y.toFixed(1)} `;
      drawing = true;
    }
    return d.trim();
  });

  const satellitePoint = createMemo(() => {
    const l = live();
    if (!l) return null;
    return {
      ...project(l.azimuth, l.elevation),
      below: !l.visible,
    };
  });

  const nextBoundary = createMemo(() => {
    const p = pass();
    if (!p) return null;
    return p.visibleNow
      ? { label: 'LOS', ms: p.losMs }
      : { label: 'AOS', ms: p.aosMs };
  });

  // A decoder / analysis (or STT) workspace shrinks the waterfall pane, so the
  // HUD drops its secondary rows and map size to stay inside the shorter pane.
  const compact = () =>
    store.decoderPanelOpen() || store.analysisPanelOpen() || store.sttPanelOpen();

  // When the right sidebar is collapsed and the signal meter is enabled, the
  // meter is folded into this panel instead of stacking a second overlay.
  const signalHudVisible = () => !store.rightSidebarOpen() && store.signalHudVisible();

  onMount(() => {
    const tick = setInterval(() => setNow(serverNowMs()), 1000);
    const passTimer = setInterval(() => setPassTick((v) => v + 1), 30_000);
    onCleanup(() => {
      clearInterval(tick);
      clearInterval(passTimer);
    });
  });

  return (
    <Show when={selection()}>
      {(sel) => (
        <div
          class={`satellite-hud hidden md:flex absolute right-2 bottom-4 z-10 pointer-events-none
                    flex-col overflow-hidden rounded-sm
                    border border-[var(--sdr-accent)]/25 bg-black/30 backdrop-blur-[5px]
                    shadow-[0_0_22px_rgba(0,229,255,0.14)] font-mono
                    ${compact() ? 'w-[252px]' : 'w-[282px]'}`}
        >
          {/* Header */}
          <div class={`flex items-center gap-1.5 border-b border-[var(--sdr-accent)]/20 bg-[var(--sdr-accent)]/10 px-2 ${compact() ? 'py-1' : 'py-1.5'}`}>
            <svg viewBox="0 0 16 16" class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <circle cx="8" cy="8" r="2" />
              <path d="M2.5 2.5 5 5M13.5 13.5 11 11M11 5l2.5-2.5M5 11l-2.5 2.5" />
            </svg>
            <div class="min-w-0 flex-1">
              <div class="truncate text-[11px] font-bold uppercase tracking-[0.12em] text-text-primary">
                {sel().name}
              </div>
              <div class="flex items-center gap-1 text-[8px] uppercase tracking-wider text-text-muted">
                <span>NORAD {sel().norad}</span>
                <span class="opacity-60">·</span>
                <span class={live()?.visible ? 'text-cyan' : 'text-text-dim'}>
                  {live()?.visible ? 'Above' : 'Below'}
                </span>
              </div>
            </div>
            <span class={`shrink-0 rounded-[2px] border px-1 py-[1px] text-[8px] uppercase tracking-wider ${
              store.satelliteFollow()
                ? 'border-cyan/50 text-cyan'
                : 'border-amber/50 text-amber'
            }`}>
              {store.satelliteFollow() ? 'Locked' : 'Manual'}
            </span>
            <button
              type="button"
              class="pointer-events-auto shrink-0 rounded-[2px] border border-border px-1.5 py-[1px] text-[8px] uppercase tracking-wider text-text-dim transition-colors hover:border-amber hover:text-amber"
              onClick={() => {
                store.setSatelliteTrack(null);
                store.setSatelliteFollow(false);
              }}
              title="Stop tracking this satellite"
            >
              Stop
            </button>
          </div>

          <div class={`flex gap-2 ${compact() ? 'p-1.5' : 'p-2'}`}>
            {/* Station-centred polar sky map */}
            <Show when={!compact()}>
            <div class="relative shrink-0 rounded-sm border border-border/60 bg-black/30">
              <svg
                width={compact() ? 104 : MAP}
                height={compact() ? 104 : MAP}
                viewBox={`0 0 ${MAP} ${MAP}`}
                aria-label="Satellite sky map"
                role="img"
              >
                <defs>
                  <radialGradient id="sat-hud-glow" cx="0.5" cy="0.5" r="0.5">
                    <stop offset="0%" stop-color="#00e5ff" stop-opacity="0.5" />
                    <stop offset="55%" stop-color="#00e5ff" stop-opacity="0.14" />
                    <stop offset="100%" stop-color="#00e5ff" stop-opacity="0" />
                  </radialGradient>
                  <linearGradient id="sat-hud-panel" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stop-color="#1b6fa8" />
                    <stop offset="45%" stop-color="#0a3f66" />
                    <stop offset="100%" stop-color="#062238" />
                  </linearGradient>
                  <linearGradient id="sat-hud-body" x1="0" y1="0" x2="1" y2="1">
                    <stop offset="0%" stop-color="#d8f7ff" />
                    <stop offset="45%" stop-color="#7aa9bd" />
                    <stop offset="100%" stop-color="#2a4d5e" />
                  </linearGradient>
                  <radialGradient id="sat-hud-horizon" cx="0.5" cy="0.5" r="0.5">
                    <stop offset="0%" stop-color="#02060a" stop-opacity="0" />
                    <stop offset="78%" stop-color="#02060a" stop-opacity="0.15" />
                    <stop offset="100%" stop-color="#02060a" stop-opacity="0.55" />
                  </radialGradient>
                </defs>

                {/* Elevation rings and crosshair */}
                <circle cx={CX} cy={CY} r={R} fill="url(#sat-hud-horizon)" stroke="rgba(0,229,255,0.35)" stroke-width="0.7" />
                <circle cx={CX} cy={CY} r={R * 0.66} fill="none" stroke="rgba(120,190,220,0.22)" stroke-width="0.5" stroke-dasharray="2 2" />
                <circle cx={CX} cy={CY} r={R * 0.33} fill="none" stroke="rgba(120,190,220,0.22)" stroke-width="0.5" stroke-dasharray="2 2" />
                <path d={`M${CX} ${CY - R}V${CY + R}M${CX - R} ${CY}H${CX + R}`} stroke="rgba(120,190,220,0.16)" stroke-width="0.5" />
                <text x={CX} y={CY - R + 7} text-anchor="middle" font-size="5.5" fill="rgba(190,235,255,0.7)">N</text>
                <text x={CX + R - 5} y={CY + 2} text-anchor="middle" font-size="5.5" fill="rgba(190,235,255,0.55)">E</text>
                <text x={CX} y={CY + R - 2} text-anchor="middle" font-size="5.5" fill="rgba(190,235,255,0.55)">S</text>
                <text x={CX - R + 5} y={CY + 2} text-anchor="middle" font-size="5.5" fill="rgba(190,235,255,0.55)">W</text>
                <text x={CX + 2} y={CY - R * 0.66 - 2} font-size="4.5" fill="rgba(160,210,230,0.45)">30°</text>
                <text x={CX + 2} y={CY - R * 0.33 - 2} font-size="4.5" fill="rgba(160,210,230,0.45)">60°</text>

                {/* Pass trajectory */}
                <Show when={trajectoryPath()}>
                  <path
                    d={trajectoryPath()}
                    fill="none"
                    stroke={pass()?.visibleNow ? '#00e5ff' : '#ff2bd6'}
                    stroke-width="1.2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    stroke-dasharray={pass()?.visibleNow ? undefined : '2.5 2'}
                    opacity="0.9"
                  />
                </Show>

                {/* Station */}
                <circle cx={CX} cy={CY} r="3.2" fill="none" stroke="#8ff6ff" stroke-width="0.8" />
                <circle cx={CX} cy={CY} r="1.1" fill="#e7fdff" />
                <path d={`M${CX - 6} ${CY}h12M${CX} ${CY - 6}v12`} stroke="rgba(143,246,255,0.45)" stroke-width="0.45" />

                {/* Current satellite position */}
                <Show when={satellitePoint()}>
                  {(point) => (
                    <>
                      <Show when={!point().below}>
                        <circle cx={point().x} cy={point().y} r="10" fill="none" stroke="rgba(0,229,255,0.35)" stroke-width="0.6" />
                        <line x1={CX} y1={CY} x2={point().x} y2={point().y} stroke="rgba(0,229,255,0.28)" stroke-width="0.5" stroke-dasharray="1.5 1.5" />
                      </Show>
                      <SatelliteGlyph3D
                        x={point().x}
                        y={point().y}
                        scale={point().below ? 0.55 : 0.72}
                        opacity={point().below ? 0.45 : 1}
                      />
                    </>
                  )}
                </Show>
              </svg>
              <div class="absolute bottom-0.5 left-0 right-0 text-center text-[7px] uppercase tracking-[0.18em] text-text-muted">
                Sky · {pass()?.visibleNow ? 'live pass' : 'next pass'}
              </div>
            </div>
            </Show>

            {/* Telemetry */}
            <div class="min-w-0 flex-1 space-y-1 text-[9px]">
              <div class="grid grid-cols-[auto_1fr] gap-x-1.5 gap-y-0.5">
                <span class="text-text-muted">AZ/EL</span>
                <span class="text-right text-text-secondary tabular-nums">
                  {live() ? `${live()!.azimuth.toFixed(0)}° / ${live()!.elevation.toFixed(0)}°` : '—'}
                </span>
                <span class="text-text-muted">Range</span>
                <span class="text-right text-text-secondary tabular-nums">
                  {live() ? `${Math.round(live()!.rangeKm).toLocaleString()} km` : '—'}
                </span>
                <Show when={!compact()}>
                  <span class="text-text-muted">Rate</span>
                  <span class="text-right text-text-secondary tabular-nums">
                    {live() ? `${live()!.rangeRateMps.toFixed(0)} m/s` : '—'}
                  </span>
                </Show>
                <Show when={!compact()}>
                  <span class="text-text-muted">Doppler</span>
                  <span class="text-right text-text-secondary tabular-nums">
                    {live() ? fmtShift(live()!.dopplerHz) : '—'}
                  </span>
                </Show>
                <span class="text-text-muted">{nextBoundary()?.label ?? 'Pass'}</span>
                <span class="text-right text-cyan tabular-nums">
                  {nextBoundary() && pass()
                    ? `${fmtIn(nextBoundary()!.ms, now())} · ${fmtClock(nextBoundary()!.ms)}`
                    : '—'}
                </span>
                <Show when={!compact()}>
                  <span class="text-text-muted">Max el</span>
                  <span class="text-right text-text-secondary tabular-nums">
                    {pass() ? `${pass()!.maxElevation.toFixed(0)}°` : '—'}
                  </span>
                </Show>
              </div>

              <div class="rounded-[2px] border border-border/50 bg-black/20 px-1.5 py-1">
                <div class="flex items-baseline justify-between gap-1">
                  <span class="text-[8px] uppercase tracking-wider text-text-muted">Downlink</span>
                  <span class="text-[8px] text-text-muted">{sel().mode.toUpperCase() || '—'}</span>
                </div>
                <div class="text-[12px] leading-tight text-cyan tabular-nums">
                  {live() ? fmtFreq(live()!.correctedDownlinkHz) : fmtFreq(sel().downlinkHz)}
                </div>
                <Show when={!compact()}>
                  <div class="flex justify-between gap-1 text-[8px] text-text-muted tabular-nums">
                    <span>{fmtFreq(sel().downlinkHz)}</span>
                    <span>{live() ? fmtShift(live()!.dopplerHz) : ''}</span>
                  </div>
                </Show>
              </div>

              <Show when={!compact()}>
                <div class="truncate text-[8px] text-text-muted" title={sel().transmitterDescription}>
                  {sel().transmitterDescription || 'SatNOGS schedule'}
                </div>
              </Show>
            </div>
          </div>

          {/* Progress across the current/next pass */}
          <Show when={pass() && live()}>
            <div class="h-[2px] w-full bg-white/10">
              <div
                class="h-full bg-[var(--sdr-accent)]"
                style={{
                  width: `${Math.max(0, Math.min(100,
                    ((now() - (pass()!.visibleNow ? now() - 15 * 60_000 : pass()!.aosMs))
                      / Math.max(1, pass()!.losMs - (pass()!.visibleNow ? now() - 15 * 60_000 : pass()!.aosMs))) * 100,
                  ))}%`,
                  opacity: 0.8,
                }}
              />
            </div>
          </Show>

          {/* Fold in the signal meter when the right sidebar's HUD is enabled. */}
          <Show when={signalHudVisible()}>
            <div class="border-t border-[var(--sdr-accent)]/20 bg-black/20 px-2 py-1.5">
              <SignalMeter framed={false} compact={compact()} />
            </div>
          </Show>
        </div>
      )}
    </Show>
  );
};

export default SatelliteHud;
