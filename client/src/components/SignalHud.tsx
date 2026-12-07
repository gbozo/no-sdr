// ============================================================
// Signal HUD
// ============================================================
// Minimal, non-interactive signal display drawn over the waterfall when the
// right-hand panel is collapsed. Borders only, no backdrop, white type.

import { Component, For, Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { store } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';

const MIN_DB = -120;
const MAX_DB = -13;
const DB_RANGE = MAX_DB - MIN_DB;
const S_TICKS = [7.1, 14.3, 21.4, 28.6, 35.7, 42.9, 50.0, 57.1, 66.7, 71.4, 78.6, 85.7, 92.9] as const;
const S_LABELS = [
  { pct: 0, label: 'S1' },
  { pct: 14.3, label: '3' },
  { pct: 28.6, label: '5' },
  { pct: 42.9, label: '7' },
  { pct: 57.1, label: '9' },
  { pct: 66.7, label: '+10' },
  { pct: 78.6, label: '+30' },
  { pct: 100, label: '+60' },
] as const;

export const SignalMeter: Component<{ framed?: boolean; compact?: boolean }> = (props) => {
  let peakValue = 0;
  let maxValue = 0;
  let maxExpiry = 0;
  let audioBuf: Float32Array<ArrayBuffer> | null = null;

  const [peak, setPeak] = createSignal(0);
  const [max, setMax] = createSignal(0);
  const [audioPct, setAudioPct] = createSignal<number | null>(null);

  const hasLevel = () => store.signalLevel() > -119;
  const noise = () => store.signalLevel() - Math.max(0, store.snr());
  const levelPct = () =>
    Math.max(0, Math.min(100, ((store.signalLevel() - MIN_DB) / DB_RANGE) * 100));
  const audioText = () => {
    const pct = audioPct();
    return pct === null ? '--' : String(Math.round(pct));
  };

  createEffect(() => {
    const pct = levelPct();
    if (pct > peakValue) {
      peakValue = pct;
      setPeak(pct);
    }
    const now = performance.now();
    if (pct >= maxValue) {
      maxValue = pct;
      setMax(pct);
      maxExpiry = now + 5_000;
    } else if (now > maxExpiry) {
      maxValue = pct;
      setMax(pct);
      maxExpiry = now + 5_000;
    }
  });

  const sampleAudio = () => {
    const [left, right] = engine.getAudioAnalysersLR();
    if (!left || !right) {
      setAudioPct(null);
      return;
    }
    const size = left.fftSize;
    if (!audioBuf || audioBuf.length !== size) audioBuf = new Float32Array(size);
    left.getFloatTimeDomainData(audioBuf);
    let sumL = 0;
    for (let i = 0; i < size; i += 1) sumL += audioBuf[i] * audioBuf[i];
    right.getFloatTimeDomainData(audioBuf);
    let sumR = 0;
    for (let i = 0; i < size; i += 1) sumR += audioBuf[i] * audioBuf[i];
    const rms = Math.max(Math.sqrt(sumL / size), Math.sqrt(sumR / size));
    const db = rms > 1e-6 ? 20 * Math.log10(rms) : -96;
    setAudioPct(Math.max(0, Math.min(100, ((db + 60) / 60) * 100)));
  };

  onMount(() => {
    const decay = setInterval(() => {
      if (peakValue > 0) {
        peakValue = Math.max(0, peakValue - 0.18);
        setPeak(peakValue);
      }
    }, 60);
    const audio = setInterval(sampleAudio, 100);
    onCleanup(() => {
      clearInterval(decay);
      clearInterval(audio);
    });
  });

  return (
    <div class={props.framed === false ? 'space-y-1.5' : 'rounded-lg border border-white/20 px-2.5 py-2 space-y-1.5'}>
        <div class="flex items-baseline justify-between text-[9px] uppercase tracking-[0.14em] text-white/55">
          <span>S-Meter</span>
          <span class="text-white/80 tabular-nums">
            {hasLevel() ? store.signalLevel().toFixed(0) : '--'} dBm
            <span class="ml-2 text-white/55">SNR {store.snr().toFixed(0)} dB</span>
          </span>
        </div>

        <div class="relative h-2.5 overflow-hidden rounded-sm border border-white/20 bg-white/5">
          <For each={S_TICKS}>
            {(pct) => (
              <div
                class="absolute inset-y-0 w-px bg-white/15"
                style={{ left: `${pct}%` }}
              />
            )}
          </For>
          <div
            class="absolute inset-y-0 left-0 rounded-sm bg-white/85 shadow-[0_0_7px_rgba(255,255,255,0.55)]"
            style={{ width: `${levelPct()}%` }}
          />
          <div
            class="absolute inset-y-0 w-px bg-white/45"
            style={{ left: `${max()}%`, 'box-shadow': '0 0 4px rgba(255,255,255,0.35)' }}
          />
          <div
            class="absolute inset-y-0 w-px bg-white/75"
            style={{ left: `${peak()}%` }}
          />
        </div>

        <div class="relative h-2.5 text-[7px] text-white/45">
          <For each={S_LABELS}>
            {(tick) => (
              <span
                class="absolute -translate-x-1/2 whitespace-nowrap"
                style={{
                  left: `${tick.pct}%`,
                  transform: tick.pct === 100 ? 'translateX(-100%)' : undefined,
                }}
              >
                {tick.label}
              </span>
            )}
          </For>
        </div>

        <Show when={!props.compact}>
        <div class="grid grid-cols-4 gap-1">
          <div class="rounded-md border border-white/15 px-1.5 py-1">
            <div class="text-[7px] uppercase tracking-[0.14em] text-white/45">Signal</div>
            <div class="text-[11px] tabular-nums text-white/90">
              {hasLevel() ? store.signalLevel().toFixed(1) : '--'}
            </div>
            <div class="text-[7px] text-white/40">dBm</div>
          </div>
          <div class="rounded-md border border-white/15 px-1.5 py-1">
            <div class="text-[7px] uppercase tracking-[0.14em] text-white/45">Noise</div>
            <div class="text-[11px] tabular-nums text-white/90">
              {hasLevel() ? noise().toFixed(1) : '--'}
            </div>
            <div class="text-[7px] text-white/40">dBm</div>
          </div>
          <div class="rounded-md border border-white/15 px-1.5 py-1">
            <div class="text-[7px] uppercase tracking-[0.14em] text-white/45">SNR</div>
            <div class="text-[11px] tabular-nums text-white/90">
              {store.snr().toFixed(1)}
            </div>
            <div class="text-[7px] text-white/40">dB</div>
          </div>
          <div class="rounded-md border border-white/15 px-1.5 py-1">
            <div class="text-[7px] uppercase tracking-[0.14em] text-white/45">Audio</div>
            <div class="text-[11px] tabular-nums text-white/90">{audioText()}</div>
            <div class="text-[7px] text-white/40">%</div>
          </div>
        </div>
        </Show>
    </div>
  );
};

const SignalHud: Component = () => (
  <div
    class="hidden md:block pointer-events-none select-none absolute bottom-3 right-3 z-30 w-[242px] max-w-[calc(100%-1.5rem)] font-mono text-white/90 opacity-90"
    style={{ 'text-shadow': '0 1px 3px rgba(0,0,0,0.95), 0 0 8px rgba(0,0,0,0.55)' }}
  >
    <SignalMeter />
  </div>
);

export default SignalHud;
