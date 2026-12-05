// ============================================================
// Profile frequency ribbon
// ============================================================
// A compact map of the profile's RF span: band-plan segments, centre dial,
// sample-rate edges, a drag handle for each, and a rotary span control. The
// component only emits edits; the profile editor owns persistence.

import { Component, For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';

export interface ProfileBand {
  name: string;
  lower_bound: number;
  upper_bound: number;
  tags?: string[];
}

export interface ProfileFrequencyRibbonProps {
  centerHz: number;
  sampleRate: number;
  maxSampleRate: number;
  supportedRates: number[];
  bandwidth?: number;
  bands?: ProfileBand[];
  onChange: (patch: { centerFrequency?: number; sampleRate?: number }) => void;
}

type DragKind = 'center' | 'edge-left' | 'edge-right' | 'dial';

interface DragState {
  kind: DragKind;
  startX: number;
  startCenter: number;
  startRate: number;
  viewSpan: number;
  width: number;
}

const MIN_VIEW_SPAN = 50_000;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function formatFrequency(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1_000_000_000) return `${(hz / 1_000_000_000).toFixed(4)} GHz`;
  if (hz >= 1_000_000) return `${(hz / 1_000_000).toFixed(4)} MHz`;
  if (hz >= 1_000) return `${(hz / 1_000).toFixed(2)} kHz`;
  return `${Math.round(hz)} Hz`;
}

function formatRate(hz: number): string {
  if (!Number.isFinite(hz) || hz <= 0) return '—';
  if (hz >= 1_000_000) return `${(hz / 1_000_000).toFixed(3).replace(/\.?0+$/, '')} MSPS`;
  if (hz >= 1_000) return `${(hz / 1_000).toFixed(1).replace(/\.0$/, '')} kSPS`;
  return `${Math.round(hz)} SPS`;
}

function niceStep(span: number): number {
  const raw = span / 9;
  if (!(raw > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(raw));
  const scaled = raw / power;
  const nice = scaled < 2 ? 1 : scaled < 5 ? 2 : 5;
  return nice * power;
}

function nearestRate(rates: number[], hz: number): number {
  if (rates.length === 0) return Math.max(1, Math.round(hz / 1_000) * 1_000);
  let best = rates[0];
  let bestDistance = Math.abs(best - hz);
  for (const rate of rates.slice(1)) {
    const distance = Math.abs(rate - hz);
    if (distance < bestDistance) {
      best = rate;
      bestDistance = distance;
    }
  }
  return best;
}

function bandColor(tags?: string[]): { background: string; border: string; text: string } {
  const tag = tags?.join(' ').toLowerCase() ?? '';
  if (tag.includes('ham')) {
    return { background: 'rgba(34,211,238,0.16)', border: 'rgba(34,211,238,0.55)', text: '#67e8f9' };
  }
  if (tag.includes('broadcast')) {
    return { background: 'rgba(251,191,36,0.14)', border: 'rgba(251,191,36,0.5)', text: '#fcd34d' };
  }
  if (tag.includes('marine')) {
    return { background: 'rgba(96,165,250,0.15)', border: 'rgba(96,165,250,0.5)', text: '#93c5fd' };
  }
  if (tag.includes('aviation') || tag.includes('aero')) {
    return { background: 'rgba(192,132,252,0.14)', border: 'rgba(192,132,252,0.5)', text: '#d8b4fe' };
  }
  if (tag.includes('satellite') || tag.includes('space')) {
    return { background: 'rgba(74,222,128,0.13)', border: 'rgba(74,222,128,0.5)', text: '#86efac' };
  }
  return { background: 'rgba(148,163,184,0.12)', border: 'rgba(148,163,184,0.4)', text: '#cbd5e1' };
}

export const ProfileFrequencyRibbon: Component<ProfileFrequencyRibbonProps> = (props) => {
  let ribbonRef: HTMLDivElement | undefined;
  const [drag, setDrag] = createSignal<DragState | null>(null);

  const maxRate = () => {
    if (props.maxSampleRate > 0) return props.maxSampleRate;
    return Math.max(props.sampleRate || 0, ...props.supportedRates, 1);
  };

  const rateOptions = createMemo(() => {
    const max = maxRate();
    const options = props.supportedRates
      .filter((rate) => rate > 0 && rate <= max)
      .slice()
      .sort((a, b) => a - b);
    if (props.sampleRate > 0 && props.sampleRate <= max && !options.includes(props.sampleRate)) {
      options.push(props.sampleRate);
      options.sort((a, b) => a - b);
    }
    return [...new Set(options)];
  });

  const minRate = () => rateOptions()[0] ?? Math.min(48_000, maxRate());

  const effectiveRate = () => {
    const max = maxRate();
    const min = Math.min(minRate(), max);
    return clamp(props.sampleRate || rateOptions()[0] || min, min, max);
  };

  // The view is deliberately a little wider than the largest permitted span:
  // the profile's edges then move inward/outward in screen space as the rate
  // changes instead of staying pinned to the same two pixels.
  const viewSpan = () => Math.max(maxRate() * 1.2, MIN_VIEW_SPAN);
  const viewLow = () => (props.centerHz || 0) - viewSpan() / 2;
  const viewHigh = () => (props.centerHz || 0) + viewSpan() / 2;
  const edgeOffsetPct = () => (effectiveRate() / 2 / viewSpan()) * 100;
  const leftPct = () => 50 - edgeOffsetPct();
  const rightPct = () => 50 + edgeOffsetPct();
  const leftEdgeHz = () => (props.centerHz || 0) - effectiveRate() / 2;
  const rightEdgeHz = () => (props.centerHz || 0) + effectiveRate() / 2;

  const percent = (hz: number): number => ((hz - viewLow()) / viewSpan()) * 100;

  const ticks = createMemo(() => {
    const span = viewSpan();
    const step = niceStep(span);
    const first = Math.ceil(viewLow() / step) * step;
    const items: { hz: number; pct: number; label: string }[] = [];
    for (let hz = first; hz <= viewHigh() && items.length < 24; hz += step) {
      if (hz < 0) continue;
      items.push({ hz, pct: percent(hz), label: formatFrequency(hz) });
    }
    return items;
  });

  const visibleBands = createMemo(() => {
    const low = viewLow();
    const high = viewHigh();
    return (props.bands ?? [])
      .filter((band) => band.upper_bound > low && band.lower_bound < high)
      .map((band) => {
        const left = Math.max(band.lower_bound, low);
        const right = Math.min(band.upper_bound, high);
        return {
          band,
          leftPct: percent(left),
          widthPct: Math.max(0.25, percent(right) - percent(left)),
          colors: bandColor(band.tags),
        };
      });
  });

  const rateIndex = createMemo(() => {
    const options = rateOptions();
    if (options.length === 0) return 0;
    let index = 0;
    let distance = Infinity;
    for (let i = 0; i < options.length; i += 1) {
      const candidate = Math.abs(options[i] - effectiveRate());
      if (candidate < distance) {
        index = i;
        distance = candidate;
      }
    }
    return index;
  });

  const dialAngle = () => {
    const min = minRate();
    const max = maxRate();
    const ratio = max > min ? (effectiveRate() - min) / (max - min) : 0.5;
    return -135 + clamp(ratio, 0, 1) * 270;
  };

  const commitCenter = (hz: number) => {
    if (!Number.isFinite(hz)) return;
    const next = Math.max(0, Math.round(hz));
    if (next !== props.centerHz) props.onChange({ centerFrequency: next });
  };

  const commitRate = (hz: number) => {
    if (!Number.isFinite(hz)) return;
    const max = maxRate();
    const min = Math.min(minRate(), max);
    const next = nearestRate(
      rateOptions().filter((rate) => rate >= min && rate <= max),
      clamp(hz, min, max),
    );
    if (next !== props.sampleRate) props.onChange({ sampleRate: next });
  };

  const beginDrag = (kind: DragKind, event: PointerEvent) => {
    const rect = ribbonRef?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return;
    event.preventDefault();
    event.stopPropagation();
    setDrag({
      kind,
      startX: event.clientX,
      startCenter: props.centerHz || 0,
      startRate: effectiveRate(),
      viewSpan: viewSpan(),
      width: rect.width,
    });
  };

  const onPointerMove = (event: PointerEvent) => {
    const state = drag();
    if (!state) return;
    const dx = event.clientX - state.startX;
    const hzPerPx = state.viewSpan / state.width;

    if (state.kind === 'center') {
      commitCenter(state.startCenter + dx * hzPerPx);
      return;
    }
    if (state.kind === 'edge-right') {
      commitRate((state.startRate / 2 + dx * hzPerPx) * 2);
      return;
    }
    if (state.kind === 'edge-left') {
      commitRate((state.startRate / 2 - dx * hzPerPx) * 2);
      return;
    }
    // Span dial: horizontal travel is deliberately more sensitive than the
    // edge handles because it changes both edges at once.
    const range = maxRate() - minRate();
    commitRate(state.startRate + (dx / state.width) * range * 1.6);
  };

  const onPointerUp = () => setDrag(null);

  onMount(() => {
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onPointerUp);
    onCleanup(() => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onPointerUp);
    });
  });

  return (
    <div class="rounded-md border border-border/50 bg-[#060a10]/90 p-3 space-y-2 select-none">
      <div class="flex items-center justify-between gap-3">
        <div class="flex items-center gap-2">
          <span class="text-[10px] font-mono uppercase tracking-[0.16em] text-cyan">
            Frequency Ribbon
          </span>
          <span class="text-[9px] font-mono text-text-dim">
            drag centre, edges or span dial
          </span>
        </div>
        <span class="text-[9px] font-mono text-text-dim">
          max {formatRate(maxRate())}
        </span>
      </div>

      <div
        ref={ribbonRef}
        class="relative h-[128px] overflow-hidden rounded-sm border border-border/40"
        style={{
          'touch-action': 'none',
          background:
            'linear-gradient(180deg, rgba(8,14,24,0.98) 0%, rgba(5,9,16,0.98) 100%)',
        }}
        onPointerDown={(event) => beginDrag('center', event)}
      >
        {/* graticule */}
        <For each={ticks()}>
          {(tick) => (
            <div
              class="absolute top-0 bottom-0 border-l border-white/[0.07] pointer-events-none"
              style={{ left: `${tick.pct}%` }}
            >
              <span class="absolute bottom-1 left-1 whitespace-nowrap text-[8px] font-mono text-text-dim/60">
                {tick.label}
              </span>
            </div>
          )}
        </For>

        {/* band-plan segments */}
        <For each={visibleBands()}>
          {(entry) => (
            <div
              class="absolute top-2 h-7 overflow-hidden border-l border-r px-1.5 flex items-center"
              style={{
                left: `${entry.leftPct}%`,
                width: `${entry.widthPct}%`,
                'background-color': entry.colors.background,
                'border-color': entry.colors.border,
              }}
              title={`${entry.band.name} — ${formatFrequency(entry.band.lower_bound)} – ${formatFrequency(entry.band.upper_bound)}`}
            >
              <Show when={entry.widthPct > 2.5}>
                <span
                  class="truncate text-[9px] font-mono uppercase tracking-wider"
                  style={{ color: entry.colors.text }}
                >
                  {entry.band.name}
                </span>
              </Show>
            </div>
          )}
        </For>

        {/* profile span */}
        <div
          class="absolute top-[42px] bottom-6 border-t border-b pointer-events-none"
          style={{
            left: `${leftPct()}%`,
            width: `${rightPct() - leftPct()}%`,
            'background-color': 'rgba(34,211,238,0.06)',
            'border-color': 'rgba(34,211,238,0.35)',
          }}
        />

        {/* centre line and handle */}
        <div class="absolute top-0 bottom-0 w-px bg-cyan/80 pointer-events-none" style={{ left: '50%' }} />
        <div
          class="absolute top-0 -translate-x-1/2 h-4 w-7 rounded-b-sm border border-cyan/70 bg-cyan/20 cursor-ew-resize flex items-center justify-center"
          style={{ left: '50%' }}
          onPointerDown={(event) => beginDrag('center', event)}
          title={`Centre ${formatFrequency(props.centerHz)} — drag to tune`}
        >
          <span class="text-[8px] font-mono text-cyan">C</span>
        </div>

        {/* lower edge */}
        <div
          class="absolute top-0 bottom-0 w-px bg-fuchsia-400/80 pointer-events-none"
          style={{ left: `${leftPct()}%` }}
        />
        <div
          class="absolute top-[42px] -translate-x-1/2 h-5 w-3 rounded-sm border border-fuchsia-400/80 bg-fuchsia-400/20 cursor-ew-resize"
          style={{ left: `${leftPct()}%` }}
          onPointerDown={(event) => beginDrag('edge-left', event)}
          title={`Lower edge ${formatFrequency(leftEdgeHz())} — drag to change span`}
        />
        <span
          class="absolute bottom-0 -translate-x-1/2 text-[8px] font-mono text-fuchsia-300/80 whitespace-nowrap pointer-events-none"
          style={{ left: `${leftPct()}%` }}
        >
          {formatFrequency(leftEdgeHz())}
        </span>

        {/* upper edge */}
        <div
          class="absolute top-0 bottom-0 w-px bg-fuchsia-400/80 pointer-events-none"
          style={{ left: `${rightPct()}%` }}
        />
        <div
          class="absolute top-[42px] -translate-x-1/2 h-5 w-3 rounded-sm border border-fuchsia-400/80 bg-fuchsia-400/20 cursor-ew-resize"
          style={{ left: `${rightPct()}%` }}
          onPointerDown={(event) => beginDrag('edge-right', event)}
          title={`Upper edge ${formatFrequency(rightEdgeHz())} — drag to change span`}
        />
        <span
          class="absolute bottom-0 -translate-x-1/2 text-[8px] font-mono text-fuchsia-300/80 whitespace-nowrap pointer-events-none"
          style={{ left: `${rightPct()}%` }}
        >
          {formatFrequency(rightEdgeHz())}
        </span>

        {/* span dial */}
        <div
          class="absolute left-1/2 bottom-2 -translate-x-1/2 h-11 w-11 rounded-full border border-cyan/40 bg-black/60 cursor-ew-resize"
          onPointerDown={(event) => beginDrag('dial', event)}
          title={`Span dial — drag horizontally to change sample rate (${formatRate(effectiveRate())})`}
        >
          <div class="absolute inset-1 rounded-full border border-white/10" />
          <div
            class="absolute left-1/2 top-1/2 h-[14px] w-px origin-bottom bg-cyan"
            style={{ transform: `translate(-50%, -100%) rotate(${dialAngle()}deg)` }}
          />
          <div class="absolute left-1/2 top-1/2 h-1.5 w-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-cyan" />
        </div>
      </div>

      <div class="flex items-center gap-3">
        <div class="min-w-0">
          <div class="text-[10px] font-mono text-text-secondary tabular-nums">
            {formatRate(effectiveRate())}
          </div>
          <div class="text-[8px] font-mono text-text-dim">
            span {formatFrequency(effectiveRate())}
          </div>
        </div>
        <input
          type="range"
          class="sdr-range flex-1 min-w-0"
          min="0"
          max={Math.max(0, rateOptions().length - 1)}
          step="1"
          value={rateIndex()}
          disabled={rateOptions().length < 2}
          onInput={(event) => {
            const options = rateOptions();
            const index = Number.parseInt(event.currentTarget.value, 10);
            if (Number.isFinite(index) && options[index]) {
              props.onChange({ sampleRate: options[index] });
            }
          }}
          aria-label="Profile sample rate"
        />
        <div class="text-right shrink-0">
          <div class="text-[9px] font-mono text-text-dim tabular-nums">
            {formatRate(minRate())} — {formatRate(maxRate())}
          </div>
          <div class="text-[8px] font-mono text-text-dim/70">supported range</div>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-[9px] font-mono text-text-dim">
        <span>
          centre <span class="text-cyan">{formatFrequency(props.centerHz)}</span>
        </span>
        <span>
          edges <span class="text-fuchsia-300">{formatFrequency(leftEdgeHz())}</span>
          {' / '}
          <span class="text-fuchsia-300">{formatFrequency(rightEdgeHz())}</span>
        </span>
        <span>
          dongle cap <span class="text-text-secondary">{formatRate(maxRate())}</span>
        </span>
        <Show when={props.sampleRate > maxRate()}>
          <span class="text-amber">
            profile rate exceeds dongle cap; saving will cap it
          </span>
        </Show>
      </div>
    </div>
  );
};

export default ProfileFrequencyRibbon;
