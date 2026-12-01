// ============================================================
// World clocks panel
// ============================================================
// Ported from ka9q_ubersdr's ClocksPanel (GPL-3.0): a grid of analogue faces
// with city names and 24-hour times, a city picker, per-clock remove, and a
// click-to-switch analogue/digital mode for the whole panel.
//
// SVG faces rather than canvas: one moving part per hand, theme-aware colours,
// and sharp at any sidebar width.

import { Component, For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import PanelDragHandle from './PanelDragHandle.js';
import { usePanelState } from '../lib/panels.js';
import {
  CLOCK_CITIES,
  MAX_CLOCKS,
  clockCity,
  formatClock,
  handAngles,
  isDaylight,
  saveClockMode,
  saveClocks,
  savedClockMode,
  savedClocks,
  zoneParts,
  type ClockCity,
  type ClockParts,
} from '../lib/clocks.js';

const R = 46;

const Hand: Component<{ angle: number; length: number; width: number; color: string }> = (props) => {
  return (
    <line
      x1="50"
      y1="50"
      x2={50 + Math.sin((props.angle * Math.PI) / 180) * props.length}
      y2={50 - Math.cos((props.angle * Math.PI) / 180) * props.length}
      stroke={props.color}
      stroke-width={props.width}
      stroke-linecap="round"
    />
  );
};

const ClockFace: Component<{ parts: ClockParts }> = (props) => {
  const day = () => isDaylight(props.parts);
  const face = () => (day() ? '#e6edf6' : '#0d1928');
  const border = () => (day() ? '#a9b7c9' : '#2a3c52');
  const tick = () => (day() ? 'rgba(35, 52, 70, 0.78)' : 'rgba(180, 198, 220, 0.72)');
  const hand = () => (day() ? '#111827' : '#d7e0ee');
  const second = '#e25d5d';
  const angles = () => handAngles(props.parts);

  return (
    <svg viewBox="0 0 100 100" class="w-full h-full" aria-hidden="true">
      <circle cx="50" cy="50" r={R} fill={face()} stroke={border()} stroke-width="1.5" />
      <For each={Array.from({ length: 12 }, (_, i) => i)}>
        {(i) => {
          const rad = (i / 12) * Math.PI * 2;
          const inner = R - (i % 3 === 0 ? 11 : 6);
          return (
            <line
              x1={50 + Math.sin(rad) * inner}
              y1={50 - Math.cos(rad) * inner}
              x2={50 + Math.sin(rad) * R}
              y2={50 - Math.cos(rad) * R}
              stroke={tick()}
              stroke-width={i % 3 === 0 ? 2.2 : 1.2}
              stroke-linecap="round"
            />
          );
        }}
      </For>
      <Hand angle={angles().hour} length={R * 0.5} width={3.4} color={hand()} />
      <Hand angle={angles().minute} length={R * 0.74} width={2.2} color={hand()} />
      <Hand angle={angles().second} length={R * 0.82} width={1.2} color={second} />
      <circle cx="50" cy="50" r="2.4" fill={second} />
    </svg>
  );
};

const WorldClocks: Component = () => {
  const [open, setOpen] = usePanelState('worldClocks');
  const [cities, setCities] = createSignal<ClockCity[]>(savedClocks());
  const [mode, setMode] = createSignal<'analogue' | 'digital'>(savedClockMode());
  const [now, setNow] = createSignal(new Date());

  onMount(() => {
    const id = setInterval(() => setNow(new Date()), 1000);
    onCleanup(() => clearInterval(id));
  });

  const digital = () => mode() === 'digital';

  const setList = (next: ClockCity[]) => {
    setCities(next);
    saveClocks(next.map((c) => c.id));
  };

  const addCity = (id: string) => {
    const city = clockCity(id);
    if (!city) return;
    const list = cities();
    if (list.length >= MAX_CLOCKS || list.some((c) => c.id === id)) return;
    setList([...list, city]);
  };

  const removeCity = (id: string) => {
    setList(cities().filter((c) => c.id !== id));
  };

  const unpicked = createMemo(() => CLOCK_CITIES.filter((c) => !cities().some((s) => s.id === c.id)));

  const toggleMode = () => {
    const next = digital() ? 'analogue' : 'digital';
    setMode(next);
    saveClockMode(next);
  };

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={(e) => {
          if ((e.target as HTMLElement).closest('button')) return;
          setOpen((o) => !o);
        }}
      >
        <PanelDragHandle id="worldClocks" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.4"
        >
          <circle cx="8" cy="8" r="6" />
          <path d="M8 4.5V8l2.5 1.5" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
        <span>World clocks</span>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>

      <Show when={open()}>
        <div class="p-2">
          <Show
            when={cities().length > 0}
            fallback={
              <div class="px-1 py-2 text-[10px] font-mono text-text-dim">
                No clocks — add a city below.
              </div>
            }
          >
            <div class="grid grid-cols-2 gap-x-2 gap-y-3">
              <For each={cities()}>
                {(city) => {
                  const parts = () => zoneParts(city.tz, now());
                  return (
                    <div class="group relative flex flex-col items-center min-w-0">
                      <button
                        class="w-full max-w-[96px] aspect-square p-0 bg-transparent"
                        onClick={toggleMode}
                        title={`${city.label} — ${city.tz}. Click to switch all clocks.`}
                        aria-label={`${city.label} clock`}
                      >
                        <Show
                          when={!digital() && parts()}
                          fallback={
                            <span class="flex h-full w-full items-center justify-center text-[12px] font-mono text-text-primary tabular-nums">
                              {formatClock(parts(), true)}
                            </span>
                          }
                        >
                          <ClockFace parts={parts()!} />
                        </Show>
                      </button>

                      <span class="mt-1 w-full text-center text-[9px] font-mono text-text-secondary truncate">
                        {city.label}
                      </span>
                      <Show when={!digital() && parts()}>
                        <span class="text-[10px] font-mono text-text-primary tabular-nums">
                          {formatClock(parts(), false)}
                        </span>
                      </Show>

                      <button
                        class="absolute right-0 top-0 w-4 h-4 flex items-center justify-center
                               text-[10px] leading-none rounded-sm
                               text-text-muted opacity-30 group-hover:opacity-100
                               hover:text-[var(--color-status-error)] transition-opacity"
                        onClick={() => removeCity(city.id)}
                        title={`Remove ${city.label}`}
                        aria-label={`Remove ${city.label}`}
                      >
                        ×
                      </button>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>

          <select
            class="mt-3 w-full h-7 bg-sdr-base border border-border rounded-sm px-2
                   text-[10px] font-mono text-text-secondary
                   focus:outline-none focus:border-[var(--sdr-accent)] cursor-pointer
                   disabled:opacity-60"
            value=""
            aria-label="Add a city"
            disabled={!unpicked().length || cities().length >= MAX_CLOCKS}
            onChange={(e) => {
              addCity(e.currentTarget.value);
              e.currentTarget.value = '';
            }}
          >
            <option value="">
              {cities().length >= MAX_CLOCKS
                ? `${MAX_CLOCKS} clocks is the most that fits`
                : unpicked().length
                  ? 'Add a city…'
                  : 'Every city is shown'}
            </option>
            <For each={unpicked()}>
              {(city) => <option value={city.id}>{city.label}</option>}
            </For>
          </select>
        </div>
      </Show>
    </div>
  );
};

export default WorldClocks;
