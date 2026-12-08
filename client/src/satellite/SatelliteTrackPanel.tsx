// ============================================================
// node-sdr — tracked satellite status in the main side panel
// ============================================================

import {
  Component,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from 'solid-js';
import { useNavigate } from '@solidjs/router';
import { store } from '../store/index.js';
import { usePanelState } from '../lib/panels.js';
import PanelDragHandle from '../components/PanelDragHandle.js';
import type { SatelliteSelection } from '~/shared';
import {
  makeSatrec,
  nextHorizonPass,
  trackSatellite,
  type SatelliteHorizonPass,
} from './satellite-tracking.js';
import {
  serverNowMs,
  startServerClockSync,
  syncServerClock,
} from '../lib/server-clock.js';

function fmtFreq(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(6)} GHz`;
  return `${(hz / 1e6).toFixed(5)} MHz`;
}

function fmtShift(hz: number): string {
  if (!Number.isFinite(hz)) return '—';
  return `${hz >= 0 ? '+' : ''}${Math.round(hz)} Hz`;
}

function fmtIn(ms: number, now: number): string {
  const d = Math.max(0, ms - now);
  const s = Math.round(d / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${(s / 3600).toFixed(1)}h`;
}

function modeName(mode: string): string {
  return (mode || '—').toUpperCase();
}

const SatelliteTrackPanel: Component = () => {
  const [open, setOpen] = usePanelState('satelliteTrack');
  const navigate = useNavigate();
  const [now, setNow] = createSignal(serverNowMs());
  const [pass, setPass] = createSignal<SatelliteHorizonPass | null>(null);

  const selection = (): SatelliteSelection | null => store.satelliteTrack();

  const rec = createMemo(() => {
    const sel = selection();
    return sel ? makeSatrec(sel) : null;
  });

  const live = createMemo(() => {
    const sel = selection();
    const satrec = rec();
    if (!sel || !satrec) return null;
    return trackSatellite(
      satrec,
      {
        callsign: '',
        location: '',
        lat: sel.stationLat,
        lon: sel.stationLon,
        altKm: sel.stationAltKm,
      },
      new Date(now()),
      sel.downlinkHz,
      sel.uplinkHz,
    );
  });

  const refreshPass = () => {
    const sel = selection();
    const satrec = rec();
    if (!sel || !satrec) {
      setPass(null);
      return;
    }
    setPass(nextHorizonPass(
      satrec,
      {
        callsign: '',
        location: '',
        lat: sel.stationLat,
        lon: sel.stationLon,
        altKm: sel.stationAltKm,
      },
      serverNowMs(),
      3 * 60 * 60_000,
    ));
  };

  createEffect(() => {
    // Recompute the pass whenever the selected satellite changes.
    selection()?.norad;
    selection()?.transmitterUuid;
    refreshPass();
  });

  onMount(() => {
    startServerClockSync();
    void syncServerClock().then(() => setNow(serverNowMs()));
    const tick = setInterval(() => setNow(serverNowMs()), 1000);
    const passTimer = setInterval(refreshPass, 30_000);
    onCleanup(() => {
      clearInterval(tick);
      clearInterval(passTimer);
    });
  });

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen((value) => !value)}
      >
        <PanelDragHandle id="satelliteTrack" />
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
        <span>Satellite Lock</span>
        <span class={`ml-auto text-[9px] font-mono uppercase tracking-wider ${
          !selection() ? 'text-text-dim' : store.satelliteFollow() ? 'text-cyan' : 'text-amber'
        }`}>
          {!selection() ? 'idle' : store.satelliteFollow() ? 'auto' : 'manual'}
        </span>
        <span class={`ml-2 text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-3 space-y-2">
          <Show when={selection()} fallback={
            <div class="space-y-2">
              <div class="text-[10px] font-mono font-bold text-text-secondary">
                No satellite locked
              </div>
              <div class="text-[9px] font-mono leading-relaxed text-text-dim">
                Track a satellite first from the passes below, or choose one on the Satellites page.
              </div>
              <button
                type="button"
                class="mil-btn text-[9px]"
                onClick={() => navigate('/satellites')}
              >
                Open Satellites
              </button>
            </div>
          }>
            {(sel) => (
              <>
                <div class="flex items-start gap-2">
                  <div class="min-w-0 flex-1">
                    <div class="truncate text-[11px] font-mono font-bold text-text-primary">
                      {sel().name}
                    </div>
                    <div class="truncate text-[8px] font-mono text-text-muted">
                      NORAD {sel().norad} · {modeName(sel().mode)}
                    </div>
                  </div>
                  <div class={`shrink-0 text-[8px] font-mono ${live()?.visible ? 'text-cyan' : 'text-text-dim'}`}>
                    {live()?.visible ? 'ABOVE' : 'BELOW'}
                  </div>
                </div>

                <div class="rounded-sm border border-border/40 bg-sdr-base/40 px-2 py-1.5">
                  <div class="text-[8px] font-mono uppercase tracking-wider text-text-muted">Corrected downlink</div>
                  <div class="mt-0.5 text-[12px] font-mono text-cyan">
                    {live() ? fmtFreq(live()!.correctedDownlinkHz) : '—'}
                  </div>
                  <div class="mt-0.5 flex justify-between gap-2 text-[8px] font-mono text-text-muted">
                    <span>nominal {fmtFreq(sel().downlinkHz)}</span>
                    <span>{live() ? fmtShift(live()!.dopplerHz) : '—'}</span>
                  </div>
                  <div class="text-[8px] font-mono text-text-dim">
                    Doppler rate {live() ? `${live()!.dopplerRateHzPerSec >= 0 ? '+' : ''}${live()!.dopplerRateHzPerSec.toFixed(1)} Hz/s` : '—'}
                  </div>
                  <div class="mt-0.5 text-[8px] font-mono text-text-muted">
                    dial <span class={store.satelliteFollow() ? 'text-cyan' : 'text-text-secondary'}>{fmtFreq(store.tunedFrequency())}</span>
                  </div>
                </div>

                <div class="grid grid-cols-2 gap-x-2 gap-y-1 text-[8px] font-mono">
                  <div class="text-text-muted">Range</div>
                  <div class="text-right text-text-secondary">{live() ? `${Math.round(live()!.rangeKm).toLocaleString()} km` : '—'}</div>
                  <div class="text-text-muted">Az / El</div>
                  <div class="text-right text-text-secondary">
                    {live() ? `${live()!.azimuth.toFixed(0)}° / ${live()!.elevation.toFixed(0)}°` : '—'}
                  </div>
                  <div class="text-text-muted">Range rate</div>
                  <div class="text-right text-text-secondary">{live() ? `${live()!.rangeRateMps.toFixed(0)} m/s` : '—'}</div>
                  <div class="text-text-muted">Pass</div>
                  <div class="text-right text-text-secondary">
                    {pass()?.visibleNow
                      ? `LOS in ${fmtIn(pass()!.losMs, now())}`
                      : pass() ? `AOS in ${fmtIn(pass()!.aosMs, now())}` : '—'}
                  </div>
                </div>

                <div class="truncate text-[8px] font-mono text-text-muted">
                  {sel().transmitterDescription || 'SatNOGS schedule'}
                </div>

                <div class="flex items-center gap-1.5 border-t border-border/40 pt-1.5">
                  <button
                    type="button"
                    class={`mil-btn flex-1 text-[9px] ${store.satelliteFollow() ? 'active' : ''}`}
                    onClick={() => store.setSatelliteFollow(!store.satelliteFollow())}
                    title={store.satelliteFollow()
                      ? 'Doppler follow is on — manual tuning unlocks it'
                      : 'Re-lock the dial to the satellite Doppler'}
                  >
                    {store.satelliteFollow() ? 'Auto' : 'Follow'}
                  </button>
                  <button
                    type="button"
                    class="mil-btn flex-1 text-[9px]"
                    onClick={() => {
                      store.setSatelliteTrack(null);
                      store.setSatelliteFollow(false);
                    }}
                    title="Stop tracking this satellite"
                  >
                    Stop
                  </button>
                </div>
                <span
                  class="block"
                  title="Rig control will steer an external tracking rotator or rig. Not implemented yet."
                >
                  <button
                    type="button"
                    class="mil-btn w-full text-[9px] opacity-50 cursor-not-allowed"
                    disabled
                    aria-disabled="true"
                    aria-label="Rig control — not implemented yet"
                  >
                    Rig Control
                  </button>
                </span>
                <Show when={live() && Math.abs(live()!.correctedDownlinkHz - store.centerFrequency()) > store.sampleRate() / 2}>
                  <div class="text-[8px] font-mono text-amber">
                    Outside the current dongle span. Choose a profile covering this downlink.
                  </div>
                </Show>
                <Show when={!store.satelliteFollow()}>
                  <div class="text-[8px] font-mono text-amber">
                    Manual tuning is active. Follow restores the satellite lock.
                  </div>
                </Show>
              </>
            )}
          </Show>
        </div>
      </Show>
    </div>
  );
};

export default SatelliteTrackPanel;
