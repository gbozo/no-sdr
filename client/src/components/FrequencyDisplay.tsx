// ============================================================
// node-sdr — Frequency Display Component
// ============================================================

import { Component, createMemo, createSignal, For, Index, Show, onMount, onCleanup } from 'solid-js';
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
  // Use the drag preview when present so the dial follows at pointer rate while
  // the engine/store offset commits at its own (lower) cadence.
  const freqStr = createMemo(() => formatFrequencyDotted(store.displayTunedFrequency()));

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
            <Index each={freqEntries()}>
              {(entry) => (
                <Show
                  when={entry().kind === 'digit'}
                  fallback={
                    /* dot separator */
                    <span class="text-text-dim mx-px">.</span>
                  }
                >
                  {/* individual digit — Index reuses the span, so a fine-tune
                      only changes its text node instead of rebuilding nine
                      keyed nodes (and their listeners) every frame. */}
                  <span
                    class="inline-block touch-none hover:text-white transition-colors duration-75"
                    style={{
                      cursor: 'ns-resize',
                      'text-shadow': '0 0 8px var(--sdr-accent-dim)',
                    }}
                    onWheel={(e) => handleDigitWheel((entry() as DigitEntry).posFromRight, e)}
                    onMouseMove={handleDigitMouseMove}
                    onMouseLeave={handleDigitMouseLeave}
                    onClick={(e) => handleDigitClick((entry() as DigitEntry).posFromRight, e)}
                    onTouchStart={(e) => handleDigitTouchStart((entry() as DigitEntry).posFromRight, e)}
                    onTouchMove={(e) => handleDigitTouchMove((entry() as DigitEntry).posFromRight, e)}
                    onTouchEnd={handleDigitTouchEnd}
                  >
                    {(entry() as DigitEntry).char}
                  </span>
                </Show>
              )}
            </Index>

            <span class="relative inline-block text-sm text-text-secondary ml-2 font-mono">
              Hz
              <Show when={store.stereoDetected() && (store.mode() === 'wfm' || store.mode() === 'am' || store.mode() === 'am-stereo')}>
                <span
                  class="absolute bottom-full left-0 mb-0 text-[8px] font-mono font-bold tracking-wider
                         px-0.5 py-px rounded whitespace-nowrap
                         text-green border border-green/40 bg-green-dim shadow-[0_0_4px_rgba(56,193,128,0.3)]"
                >
                  STEREO
                </span>
              </Show>
            </span>
          </div>

          <div class="mt-1 flex items-center justify-center gap-2">
            <button
              type="button"
              class="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-sm border
                     border-[var(--sdr-accent)]/40 bg-[var(--sdr-accent)]/5 text-[var(--sdr-accent)]
                     hover:bg-[var(--sdr-accent)]/15 hover:border-[var(--sdr-accent)] transition-colors"
              onClick={() => await_engine().engine.autoTunePeak()}
              title="Auto tune: move the dial to the strongest signal peak inside the current filter passband"
              aria-label="Auto tune to the strongest peak in the passband"
            >
              <svg class="w-3 h-3" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round">
                <circle cx="7" cy="9" r="3.1" />
                <path d="M7 4.4V3M7 15v-1.4M2.4 9H1M13 9h-1.4" />
                <path d="M12.6 2.3l.55 1.45 1.45.55-1.45.55-.55 1.45-.55-1.45L10.6 4.3l1.45-.55z" fill="currentColor" stroke="none" />
              </svg>
            </button>

            <Show when={store.satelliteTrack()}>
              <div
                class={`inline-flex items-center gap-1 rounded-sm border px-1.5 py-0.5
                        text-[8px] font-mono uppercase tracking-wider ${
                  store.satelliteFollow()
                    ? 'border-cyan/45 text-cyan bg-cyan/5'
                    : 'border-amber/35 text-amber bg-amber/5'
                }`}
                title={store.satelliteFollow()
                  ? 'Doppler lock active — the dial follows the satellite'
                  : 'Satellite selected — manual tuning has released the lock'}
              >
                <svg class="w-2.5 h-2.5" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round">
                  <rect x="2.2" y="5.4" width="7.6" height="5.3" rx="1" />
                  <Show
                    when={store.satelliteFollow()}
                    fallback={<path d="M6 5.4V3.9a2 2 0 0 1 3.5-1.2" />}
                  >
                    <path d="M4 5.4V3.9a2 2 0 0 1 4 0v1.5" />
                  </Show>
                </svg>
                <span>{store.satelliteFollow() ? 'Lock' : 'Manual'}</span>
                <span class="max-w-[120px] truncate normal-case tracking-normal text-text-secondary">
                  {store.satelliteTrack()?.name}
                </span>
              </div>
            </Show>
          </div>
        </div>

        <MobileTuningDial />

          {/* Tuning step: −×10 [−] [dropdown] [+] [+×10], centred under the digits */}
          <div class="mt-2 flex w-full items-center justify-center gap-2">
            <button
              class="w-7 h-7 flex items-center justify-center rounded-sm border border-border
                     text-text-dim hover:text-cyan hover:border-cyan transition-colors
                     text-[9px] font-mono leading-none"
              onClick={() => engine_tune_stepped(-getEffectiveStep() * 10)}
              title={`Step down 10× (${formatStep(getEffectiveStep() * 10)})`}
              aria-label="Step frequency down 10 steps"
            >
              −×10
            </button>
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
            <button
              class="w-7 h-7 flex items-center justify-center rounded-sm border border-border
                     text-text-dim hover:text-cyan hover:border-cyan transition-colors
                     text-[9px] font-mono leading-none"
              onClick={() => engine_tune_stepped(getEffectiveStep() * 10)}
              title={`Step up 10× (${formatStep(getEffectiveStep() * 10)})`}
              aria-label="Step frequency up 10 steps"
            >
              +×10
            </button>
          </div>

      </div>
    </div>
  );
};


/**
 * Mobile-only touch tuning dial. A horizontal knurled drum under the frequency
 * readout: drag to tune, release to coast with friction. Mouse input is ignored.
 */
const MobileTuningDial: Component = () => {
  const [spin, setSpin] = createSignal(0);
  const [active, setActive] = createSignal(false);

  let raf = 0;
  let frameT = 0;
  let activePointer: number | null = null;
  let lastX = 0;
  let lastT = 0;
  let lastMoveAt = 0;
  let velocity = 0; // px/ms

  const hzPerPx = () => Math.max(0.1, store.bandwidth() / 220);
  const wrapSpin = (v: number) => ((v % 1000) + 1000) % 1000;

  const cancelMomentum = () => {
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
    frameT = 0;
  };

  const applyDelta = (dx: number) => {
    if (Math.abs(dx) < 0.0001) return;
    engine_tune_raw(dx * hzPerPx());
    setSpin((s) => wrapSpin(s - dx));
  };

  const coast = (ts: number) => {
    if (!frameT) frameT = ts;
    const dt = Math.min(48, ts - frameT);
    frameT = ts;
    velocity *= Math.pow(0.93, dt / 16.667);
    applyDelta(velocity * dt);
    if (Math.abs(velocity) > 0.012) {
      raf = requestAnimationFrame(coast);
    } else {
      raf = 0;
      frameT = 0;
    }
  };

  const onDown = (e: PointerEvent) => {
    if (e.pointerType !== 'touch') return;
    e.preventDefault();
    cancelMomentum();
    activePointer = e.pointerId;
    setActive(true);
    lastX = e.clientX;
    lastT = performance.now();
    lastMoveAt = lastT;
    velocity = 0;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  };

  const onMove = (e: PointerEvent) => {
    if (activePointer !== e.pointerId) return;
    e.preventDefault();
    const now = performance.now();
    const dx = e.clientX - lastX;
    const dt = Math.max(1, now - lastT);
    velocity = velocity * 0.65 + (dx / dt) * 0.35;
    lastX = e.clientX;
    lastT = now;
    lastMoveAt = now;
    applyDelta(dx);
  };

  const onUp = (e: PointerEvent) => {
    if (activePointer !== e.pointerId) return;
    activePointer = null;
    setActive(false);
    try {
      (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    } catch {
      /* already released */
    }
    if (performance.now() - lastMoveAt > 80) velocity = 0;
    if (Math.abs(velocity) > 0.012) {
      frameT = 0;
      raf = requestAnimationFrame(coast);
    }
  };

  onCleanup(cancelMomentum);

  return (
    <div class="mt-3 md:hidden">
      <div
        class={`relative h-12 overflow-hidden rounded-sm border bg-sdr-base/60
                touch-none select-none transition-colors
                ${active() ? 'border-[var(--sdr-accent)]' : 'border-border'}`}
        title="Touch and drag to tune"
        aria-label="Touch tuning dial"
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
      >
        <div
          class="absolute inset-0 opacity-70"
          style={{
            'background-image':
              'repeating-linear-gradient(90deg, rgba(255,255,255,0.38) 0 1px, transparent 1px 40px), repeating-linear-gradient(90deg, rgba(255,255,255,0.16) 0 1px, transparent 1px 8px)',
            'background-position-x': `${spin()}px`,
          }}
        />
        <div class="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-[var(--sdr-accent)]/90" />
        <div class="absolute top-0 left-1/2 -translate-x-1/2 border-x-[4px] border-x-transparent border-t-[5px] border-t-[var(--sdr-accent)]" />
        <div class="absolute bottom-0.5 left-1/2 -translate-x-1/2 rounded-sm bg-sdr-base/70 px-1
                    text-[7px] font-mono uppercase tracking-[0.15em] text-text-dim">
          Tune
        </div>
        <div class="pointer-events-none absolute inset-y-0 left-0 w-6 bg-gradient-to-r from-sdr-base/90 to-transparent" />
        <div class="pointer-events-none absolute inset-y-0 right-0 w-6 bg-gradient-to-l from-sdr-base/90 to-transparent" />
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
