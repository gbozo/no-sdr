// ============================================================
// node-sdr — Frequency Display Component
// ============================================================

import { Component, createMemo, For, Show, onMount, onCleanup } from 'solid-js';
import { store } from '../store/index.js';
import { formatFrequencyDotted } from '~/shared';

/** Common tuning step options in Hz */
const TUNING_STEPS = [
  { value: 0, label: 'Auto' },
  { value: 1, label: '1 Hz' },
  { value: 10, label: '10 Hz' },
  { value: 100, label: '100 Hz' },
  { value: 500, label: '500 Hz' },
  { value: 1000, label: '1 kHz' },
  { value: 2500, label: '2.5 kHz' },
  { value: 5000, label: '5 kHz' },
  { value: 6250, label: '6.25 kHz' },
  { value: 8330, label: '8.33 kHz' },
  { value: 9000, label: '9 kHz' },
  { value: 10000, label: '10 kHz' },
  { value: 12500, label: '12.5 kHz' },
  { value: 25000, label: '25 kHz' },
  { value: 50000, label: '50 kHz' },
  { value: 100000, label: '100 kHz' },
  { value: 200000, label: '200 kHz' },
];

/** Get the effective tuning step in Hz. 0 (auto) resolves to bandwidth. */
function getEffectiveStep(): number {
  const step = store.tuningStep();
  if (step > 0) return step;
  return store.bandwidth();
}

/** Format a step value for display */
function formatStep(hz: number): string {
  if (hz >= 1_000_000) return `${(hz / 1_000_000).toFixed(hz % 1_000_000 === 0 ? 0 : 2)} MHz`;
  if (hz >= 1000) return `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 2)} kHz`;
  return `${hz} Hz`;
}

/**
 * A flat entry for rendering: either a digit (with its position-from-right = Hz power)
 * or a separator dot.
 */
interface DigitEntry {
  kind: 'digit';
  char: string;
  posFromRight: number; // step = 10^posFromRight
}
interface DotEntry {
  kind: 'dot';
}
type FreqEntry = DigitEntry | DotEntry;

/**
 * Parse a dot-formatted frequency string into flat entries with per-digit step power.
 * e.g. "98.765.432" → [{kind:'digit',char:'9',posFromRight:7}, ..., {kind:'dot'}, ...]
 */
function parseFreqEntries(dotStr: string): FreqEntry[] {
  // Remove dots to get digit count
  const digits = dotStr.replace(/\./g, '');
  const totalDigits = digits.length;
  const result: FreqEntry[] = [];
  let digitIndex = 0;
  for (let i = 0; i < dotStr.length; i++) {
    const ch = dotStr[i];
    if (ch === '.') {
      result.push({ kind: 'dot' });
    } else {
      const posFromRight = totalDigits - 1 - digitIndex;
      result.push({ kind: 'digit', char: ch, posFromRight });
      digitIndex++;
    }
  }
  return result;
}

const FrequencyDisplay: Component<{ embedded?: boolean }> = (props) => {
  const freqStr = createMemo(() => formatFrequencyDotted(store.tunedFrequency()));

  // Flat entries: digits + dots with per-digit step information
  const freqEntries = createMemo(() => parseFreqEntries(freqStr()));

  // ── Scroll wheel — per digit (capped at 1 MHz for leftmost digits) ──────────
  const handleDigitWheel = (posFromRight: number, e: WheelEvent) => {
    e.preventDefault();
    const step = Math.pow(10, Math.min(posFromRight, 6));
    const delta = e.deltaY > 0 ? -step : step;
    engine_tune_raw(delta);
  };

  // ── Mouse move — update cursor to show up/down intent ─────────────────────
  const handleDigitMouseMove = (e: MouseEvent) => {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const relY = e.clientY - rect.top;
    const cursor = relY < rect.height / 2 ? 'n-resize' : 's-resize';
    (e.currentTarget as HTMLElement).style.cursor = cursor;
  };

  const handleDigitMouseLeave = (e: MouseEvent) => {
    (e.currentTarget as HTMLElement).style.cursor = 'ns-resize';
  };

  // ── Click — top half = +step, bottom half = −step ────────────────────────
  const handleDigitClick = (posFromRight: number, e: MouseEvent) => {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const relY = e.clientY - rect.top;
    const step = Math.pow(10, Math.min(posFromRight, 6));
    const delta = relY < rect.height / 2 ? step : -step;
    engine_tune_raw(delta);
  };

  // ── Touch tuning (group-level, kept for mobile) ───────────────────────────
  const touchTuneStart: Map<number, { y: number; posFromRight: number }> = new Map();

  const handleDigitTouchStart = (posFromRight: number, e: TouchEvent) => {
    e.preventDefault();
    for (let i = 0; i < e.changedTouches.length; i++) {
      const t = e.changedTouches[i];
      touchTuneStart.set(t.identifier, { y: t.clientY, posFromRight });
    }
  };

  const handleDigitTouchMove = (posFromRight: number, e: TouchEvent) => {
    e.preventDefault();
    const step = Math.pow(10, Math.min(posFromRight, 6));
    for (let i = 0; i < e.changedTouches.length; i++) {
      const t = e.changedTouches[i];
      const start = touchTuneStart.get(t.identifier);
      if (!start || start.posFromRight !== posFromRight) continue;
      const dy = start.y - t.clientY; // positive = swiped up = tune up
      const steps = Math.trunc(dy / 40); // 40px per step
      if (steps !== 0) {
        engine_tune_raw(steps * step);
        touchTuneStart.set(t.identifier, { y: t.clientY, posFromRight });
      }
    }
  };

  const handleDigitTouchEnd = (e: TouchEvent) => {
    for (let i = 0; i < e.changedTouches.length; i++) {
      touchTuneStart.delete(e.changedTouches[i].identifier);
    }
  };

  // ── Keyboard ──────────────────────────────────────────────────────────────
  const handleKeyDown = (e: KeyboardEvent) => {
    const tag = (e.target as HTMLElement)?.tagName;
    if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return;
    if (e.ctrlKey || e.metaKey || e.altKey) return;

    const step = getEffectiveStep();
    let delta = 0;

    switch (e.key) {
      case 'ArrowRight': delta = step; break;
      case 'ArrowLeft':  delta = -step; break;
      case 'ArrowUp':    delta = step * 10; break;
      case 'ArrowDown':  delta = -step * 10; break;
      default: return;
    }

    e.preventDefault();
    engine_tune_stepped(delta);
  };

  onMount(() => {
    document.addEventListener('keydown', handleKeyDown);
  });

  onCleanup(() => {
    document.removeEventListener('keydown', handleKeyDown);
  });

  return (
    <div class={`relative overflow-hidden ${props.embedded ? '' : 'sdr-panel'}`}>
      <div class="sdr-scanlines" />
      <div class="sdr-dot-grid" />

      {/* RDS info — absolute bottom-right (the waterfall shows it in the sidebar) */}
      {(() => {
        if (props.embedded) return null;
        const clean = (s: string) => s.replace(/[\x00-\x1f]/g, '').trim();
        const label = () => clean(store.rdsPs()) || clean(store.rdsRt()) || clean(store.rdsPty());
        return (
          <Show when={label()}>
            <div class="absolute bottom-2 right-3 z-10 pointer-events-none select-none max-w-[55%]">
              <span
                class="font-mono text-[11px] tracking-[0.15em] uppercase truncate block"
                style={{
                  color: 'var(--sdr-accent)',
                  opacity: '0.85',
                  'text-shadow': '0 0 6px var(--sdr-accent)',
                }}
              >
                {label()}
              </span>
            </div>
          </Show>
        );
      })()}

      <div class="p-2">
        <div class="flex items-center gap-2 mb-1 flex-wrap justify-center">
          <div class="text-[9px] font-mono uppercase tracking-[0.15em] text-text-dim shrink-0">
            VFO Frequency
          </div>
          <span class="text-border text-[9px]">|</span>
          <span class="text-[9px] font-mono text-text-dim shrink-0">
            {formatFrequencyDotted(store.centerFrequency())} Hz
          </span>
          <span class="text-border text-[9px]">|</span>
          <span class="text-[9px] font-mono text-text-dim shrink-0">
            {store.tuneOffset() >= 0 ? '+' : ''}{(store.tuneOffset() / 1000).toFixed(1)} kHz
          </span>
        </div>

        {/* Frequency digits — centred in the panel */}
        <div class="flex flex-col items-center">
          {/* Frequency digits — one <span> per character */}
          <div
            class={`font-display ${props.embedded ? 'text-3xl' : 'text-4xl'} tracking-tight leading-none select-none`}
            style={{ color: 'var(--sdr-freq-color)' }}
          >
            <For each={freqEntries()}>
              {(entry) => (
                <Show
                  when={entry.kind === 'digit'}
                  fallback={
                    /* dot separator */
                    <span class="text-text-dim mx-px">.</span>
                  }
                >
                  {/* individual digit */}
                  <span
                    class="inline-block touch-none hover:text-white transition-colors duration-75"
                    style={{
                      cursor: 'ns-resize',
                      'text-shadow': '0 0 8px var(--sdr-accent-dim)',
                    }}
                    onWheel={(e) => handleDigitWheel((entry as DigitEntry).posFromRight, e)}
                    onMouseMove={handleDigitMouseMove}
                    onMouseLeave={handleDigitMouseLeave}
                    onClick={(e) => handleDigitClick((entry as DigitEntry).posFromRight, e)}
                    onTouchStart={(e) => handleDigitTouchStart((entry as DigitEntry).posFromRight, e)}
                    onTouchMove={(e) => handleDigitTouchMove((entry as DigitEntry).posFromRight, e)}
                    onTouchEnd={handleDigitTouchEnd}
                  >
                    {(entry as DigitEntry).char}
                  </span>
                </Show>
              )}
            </For>

            <span class="relative inline-block text-sm text-text-secondary ml-2 font-mono">
              Hz
              <Show when={store.stereoDetected() && (store.mode() === 'wfm' || store.mode() === 'am' || store.mode() === 'am-stereo')}>
                <span
                  class="absolute bottom-full left-0 mb-0.5 text-[9px] font-mono font-bold tracking-wider
                         px-1 py-px rounded whitespace-nowrap
                         text-green border border-green/40 bg-green-dim shadow-[0_0_4px_rgba(56,193,128,0.3)]"
                >
                  STEREO
                </span>
              </Show>
            </span>
          </div>
        </div>

          {/* Tuning step: − [dropdown] + quick dials, centred under the digits */}
          <div class="mt-2 flex w-full items-center justify-center gap-2">
            <button
              class="w-7 h-7 flex items-center justify-center rounded-sm border border-border
                     text-text-dim hover:text-cyan hover:border-cyan transition-colors
                     text-[14px] font-mono leading-none"
              onClick={() => engine_tune_stepped(-getEffectiveStep())}
              title="Step frequency down"
              aria-label="Step frequency down"
            >
              −
            </button>
            <select
              class="h-7 min-w-[86px] bg-transparent border border-border rounded-sm px-1
                     text-[9px] font-mono text-text-secondary uppercase tracking-[0.06em]
                     hover:text-cyan hover:border-cyan focus:text-cyan focus:outline-none
                     cursor-pointer text-center"
              value={store.tuningStep()}
              onChange={(e) => {
                store.setTuningStep(parseInt(e.currentTarget.value) || 0);
                e.currentTarget.blur();
              }}
              title="Tuning step"
              aria-label="Tuning step"
            >
              <For each={TUNING_STEPS}>
                {(opt) => (
                  <option value={opt.value}>
                    {opt.value === 0 ? `Auto (${formatStep(store.bandwidth())})` : opt.label}
                  </option>
                )}
              </For>
            </select>
            <button
              class="w-7 h-7 flex items-center justify-center rounded-sm border border-border
                     text-text-dim hover:text-cyan hover:border-cyan transition-colors
                     text-[14px] font-mono leading-none"
              onClick={() => engine_tune_stepped(getEffectiveStep())}
              title="Step frequency up"
              aria-label="Step frequency up"
            >
              +
            </button>
          </div>

      </div>
    </div>
  );
};

// Helper to tune relative from current offset, snapping to the tuning step
// (keyboard arrows and the ± quick-step buttons).
function engine_tune_stepped(deltaHz: number): void {
  const { engine } = await_engine();
  const step = getEffectiveStep();
  const currentOffset = store.tuneOffset();
  let newOffset = currentOffset + deltaHz;

  if (step > 1) {
    newOffset = Math.round(newOffset / step) * step;
  }

  const halfBw = store.sampleRate() / 2;
  const clamped = Math.max(-halfBw, Math.min(halfBw, newOffset));
  engine.tune(Math.round(clamped));
}

// Helper to tune relative without step snapping (scroll wheel + click on digits)
function engine_tune_raw(deltaHz: number): void {
  const { engine } = await_engine();
  const currentOffset = store.tuneOffset();
  const newOffset = currentOffset + deltaHz;
  const halfBw = store.sampleRate() / 2;
  const clamped = Math.max(-halfBw, Math.min(halfBw, newOffset));
  engine.tune(Math.round(clamped));
}

function await_engine() {
  return { engine: (globalThis as any).__sdrEngine };
}

export default FrequencyDisplay;
