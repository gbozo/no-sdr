// ============================================================
// Tuning HUD
// ============================================================
// Minimal, non-interactive tuning readout over the waterfall's lower-left
// corner when the left-hand panel is collapsed. White type, borders only.

import { Component, Show } from 'solid-js';
import { store } from '../store/index.js';
import { DEMOD_MODES, formatFrequency } from '~/shared';

function rangeLabel(low: number, high: number): string {
  if (!Number.isFinite(low) || !Number.isFinite(high) || high <= low) return '—';
  return `${(low / 1_000_000).toFixed(4)}–${(high / 1_000_000).toFixed(4)} MHz`;
}

const TuningHud: Component = () => {
  const mode = () => DEMOD_MODES[store.mode()];
  const stereo = () => store.mode() === 'wfm' && store.stereoDetected();
  const dongleName = () =>
    store.dongles().find((dongle) => dongle.id === store.activeDongleId())?.name ?? '—';

  const profileRange = () => {
    const center = store.centerFrequency();
    const rate = store.sampleRate();
    return rate > 0
      ? { low: center - rate / 2, high: center + rate / 2 }
      : { low: center, high: center };
  };

  const rdsVisible = () =>
    store.mode() === 'wfm' &&
    (store.rdsSynced() || !!store.rdsPs() || !!store.rdsRt() || !!store.rdsPi());

  return (
    <div
      class="hidden md:block pointer-events-none select-none absolute bottom-3 left-3 z-30 w-[300px] max-w-[calc(100%-1.5rem)] font-mono text-white/90 opacity-90"
      style={{ 'text-shadow': '0 1px 3px rgba(0,0,0,0.95), 0 0 8px rgba(0,0,0,0.55)' }}
    >
      <div class="rounded-lg border border-white/20 px-2.5 py-2 space-y-1.5">
        <div class="flex items-baseline justify-between gap-3 text-[9px] uppercase tracking-[0.12em]">
          <span class="shrink-0 text-white/45">Dongle</span>
          <span class="min-w-0 truncate text-white/75 normal-case tracking-normal">
            {dongleName()}
          </span>
        </div>

        <div class="flex items-baseline justify-between gap-2">
          <div class="flex items-baseline gap-2">
            <span class="text-[9px] uppercase tracking-[0.14em] text-white/45">Demod</span>
            <span class="text-[12px] uppercase tracking-[0.12em] text-white/90">
              {mode()?.shortName ?? store.mode().toUpperCase()}
            </span>
            <Show when={store.mode() === 'wfm'}>
              <span class="flex items-center gap-1 text-[8px] uppercase tracking-[0.12em] text-white/55">
                <span
                  class={`h-1.5 w-1.5 rounded-full ${stereo() ? 'bg-white shadow-[0_0_5px_rgba(255,255,255,0.8)]' : 'border border-white/40'}`}
                />
                {stereo() ? 'STEREO' : 'MONO'}
              </span>
            </Show>
          </div>
          <span class="text-[12px] tabular-nums text-white/90">
            {formatFrequency(store.displayTunedFrequency())}
          </span>
        </div>

        <div class="flex items-baseline justify-between gap-3 text-[9px] uppercase tracking-[0.12em]">
          <span class="text-white/45">Bandwidth</span>
          <span class="tabular-nums text-white/75">
            {(store.bandwidth() / 1000).toFixed(1)} kHz
          </span>
        </div>

        <div class="flex items-baseline justify-between gap-3 text-[9px] uppercase tracking-[0.12em]">
          <span class="text-white/45">Profile</span>
          <span class="tabular-nums text-white/75">
            {rangeLabel(profileRange().low, profileRange().high)}
          </span>
        </div>

        <Show when={rdsVisible()}>
          <div class="rounded-md border border-white/15 px-2 py-1 space-y-0.5">
            <div class="flex items-baseline gap-2">
              <span class="text-[9px] uppercase tracking-[0.14em] text-white/45">RDS</span>
              <Show when={store.rdsPs()}>
                <span class="text-[11px] font-bold tracking-[0.12em] text-white/90">
                  {store.rdsPs()}
                </span>
              </Show>
              <Show when={store.rdsPty()}>
                <span class="text-[8px] uppercase tracking-[0.1em] text-white/55">
                  {store.rdsPty()}
                </span>
              </Show>
              <span class="ml-auto text-[8px] text-white/40">
                {store.rdsSynced() ? 'LOCK' : 'WAIT'}
              </span>
            </div>
            <Show when={store.rdsRt()}>
              <div class="truncate text-[9px] text-white/70">{store.rdsRt()}</div>
            </Show>
            <div class="flex gap-3 text-[8px] text-white/45">
              <Show when={store.rdsPi()}>
                <span>PI {store.rdsPi()}</span>
              </Show>
              <Show when={store.rdsClock()}>
                <span class="ml-auto">{store.rdsClock()}</span>
              </Show>
            </div>
          </div>
        </Show>
      </div>
    </div>
  );
};

export default TuningHud;
