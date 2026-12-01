// ============================================================
// node-sdr — Markers panel
// ============================================================
// Navigate the markers currently visible in the receiver span. The prev/next
// buttons step between the selected kinds; the current line names whatever the
// dial is sitting on. Adapted from ka9q_ubersdr's MarkerNavPanel/NavTypes.

import { Component, For, Show, createMemo } from 'solid-js';
import {
  store,
  type AdminBookmark,
  type Bookmark,
  type MarkerFilter,
} from '../store/index.js';
import { bands, type BandEntry } from '../store/bandplan.js';
import { engine } from '../engine/sdr-engine.js';
import {
  formatFrequencyDotted,
  isDecoderMode,
  normalizeBookmarkMode,
} from '~/shared';
import type { DemodMode } from '~/shared';
import { usePanelState } from '../lib/panels.js';
import PanelDragHandle from './PanelDragHandle.js';

const FILTERS: Array<{ id: MarkerFilter; label: string }> = [
  { id: 'bookmarks', label: 'Bookmarks' },
  { id: 'local', label: 'Local' },
  { id: 'decoder', label: 'Decoders' },
  { id: 'band', label: 'Bands' },
];

const TYPE_LABEL: Record<MarkerFilter, string> = {
  bookmarks: 'Bookmarks',
  local: 'Local',
  decoder: 'Decoder',
  band: 'Band',
};

const MARKER_TOLERANCE_HZ = 100;

interface NavMarker {
  key: string;
  freq: number;
  name: string;
  type: MarkerFilter;
  priority: number;
  admin?: AdminBookmark;
  local?: Bookmark;
  band?: BandEntry;
}

const markerName = (marker: NavMarker): string =>
  marker.name || formatFrequencyDotted(marker.freq);

const MarkersPanel: Component = () => {
  const [open, setOpen] = usePanelState('markers');
  const filters = () => store.markerFilters();

  const viewRange = () => {
    const [zs, ze] = store.spectrumZoom();
    const sr = store.sampleRate();
    const center = store.centerFrequency();
    return {
      lo: center + (zs - 0.5) * sr,
      hi: center + (ze - 0.5) * sr,
    };
  };

  const allMarkers = createMemo<NavMarker[]>(() => {
    const { lo, hi } = viewRange();
    if (!(hi > lo)) return [];
    const out: NavMarker[] = [];

    for (const b of store.adminBookmarks()) {
      if (!(b.frequency > 0) || b.implemented === false) continue;
      out.push({
        key: `admin:${b.id}`,
        freq: b.frequency,
        name: b.name || '',
        type: b.source === 'decoder' ? 'decoder' : 'bookmarks',
        priority: 2,
        admin: b,
      });
    }

    for (const b of store.bookmarks()) {
      if (!(b.hz > 0)) continue;
      out.push({
        key: `local:${b.id}`,
        freq: b.hz,
        name: b.label || '',
        type: 'local',
        priority: 1,
        local: b,
      });
    }

    for (const b of bands()) {
      const freq = (b.lower_bound + b.upper_bound) / 2;
      if (!(freq > 0) || !b.name) continue;
      out.push({
        key: `band:${b.name}:${b.lower_bound}`,
        freq,
        name: b.name,
        type: 'band',
        priority: 0,
        band: b,
      });
    }

    return out.filter((m) => m.freq >= lo && m.freq <= hi);
  });

  const active = (id: MarkerFilter) => filters().includes(id);

  const toggleFilter = (id: MarkerFilter) => {
    const current = filters();
    store.setMarkerFilters(
      current.includes(id)
        ? current.filter((f) => f !== id)
        : [...current, id],
    );
  };

  const current = createMemo<NavMarker | null>(() => {
    const dial = store.tunedFrequency();
    let best: NavMarker | null = null;
    let bestDist = Infinity;
    for (const marker of allMarkers()) {
      const distance = Math.abs(marker.freq - dial);
      if (distance > MARKER_TOLERANCE_HZ) continue;
      if (
        !best ||
        distance < bestDist ||
        (distance === bestDist && marker.priority > best.priority)
      ) {
        best = marker;
        bestDist = distance;
      }
    }
    return best;
  });

  const navMarkers = () =>
    allMarkers().filter((marker) => filters().includes(marker.type));

  const prev = createMemo<NavMarker | null>(() => {
    const dial = store.tunedFrequency();
    let best: NavMarker | null = null;
    for (const marker of navMarkers()) {
      if (Math.abs(marker.freq - dial) <= MARKER_TOLERANCE_HZ) continue;
      if (marker.freq >= dial) continue;
      if (
        !best ||
        marker.freq > best.freq ||
        (marker.freq === best.freq && marker.priority > best.priority)
      ) {
        best = marker;
      }
    }
    return best;
  });

  const next = createMemo<NavMarker | null>(() => {
    const dial = store.tunedFrequency();
    let best: NavMarker | null = null;
    for (const marker of navMarkers()) {
      if (Math.abs(marker.freq - dial) <= MARKER_TOLERANCE_HZ) continue;
      if (marker.freq <= dial) continue;
      if (
        !best ||
        marker.freq < best.freq ||
        (marker.freq === best.freq && marker.priority > best.priority)
      ) {
        best = marker;
      }
    }
    return best;
  });

  const stepTo = async (marker: NavMarker | null) => {
    if (!marker) return;
    if (marker.type === 'band') {
      engine.tune(Math.round(marker.freq - store.centerFrequency()));
      return;
    }
    if (marker.local) {
      await engine.recallBookmark(marker.local);
      return;
    }
    const bookmark = marker.admin;
    if (!bookmark) return;
    if (bookmark.mode) {
      const mode = normalizeBookmarkMode(bookmark.mode);
      if (isDecoderMode(mode)) {
        engine.setDecoder(mode);
      } else {
        engine.setDecoder('');
        engine.setMode(mode as DemodMode);
      }
    }
    if (bookmark.bandwidth) engine.setBandwidth(bookmark.bandwidth);
    engine.tune(Math.round(marker.freq - store.centerFrequency()));
  };

  const why = (marker: NavMarker | null, below: boolean): string => {
    if (marker) return `${markerName(marker)} — ${formatFrequencyDotted(marker.freq)} Hz`;
    if (!filters().length) return 'No marker kinds selected to step between';
    return below ? 'Nothing below the dial' : 'Nothing above the dial';
  };

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen((o) => !o)}
      >
        <PanelDragHandle id="markers" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <circle cx="8" cy="8" r="5.5" />
          <circle cx="8" cy="8" r="1.5" />
          <path d="M8 0.5v3M8 12.5v3M0.5 8h3M12.5 8h3" />
        </svg>
        <span>Markers</span>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>

      <Show when={open()}>
        <div class="p-3 space-y-2.5">
          <div class="flex gap-1.5">
            <button
              class={`flex-1 min-w-0 flex items-center gap-1 px-2 py-1.5 rounded-sm border
                      text-[9px] font-mono transition-colors
                      ${prev()
                        ? 'border-border text-text-secondary hover:text-cyan hover:border-cyan'
                        : 'border-border/40 text-text-dim/40 cursor-default'}`}
              disabled={!prev()}
              title={why(prev(), true)}
              onClick={() => { void stepTo(prev()); }}
            >
              <span class="text-[12px] leading-none shrink-0">‹</span>
              <span class="truncate">{prev() ? markerName(prev()!) : '—'}</span>
            </button>
            <button
              class={`flex-1 min-w-0 flex items-center justify-end gap-1 px-2 py-1.5 rounded-sm border
                      text-[9px] font-mono transition-colors
                      ${next()
                        ? 'border-border text-text-secondary hover:text-cyan hover:border-cyan'
                        : 'border-border/40 text-text-dim/40 cursor-default'}`}
              disabled={!next()}
              title={why(next(), false)}
              onClick={() => { void stepTo(next()); }}
            >
              <span class="truncate">{next() ? markerName(next()!) : '—'}</span>
              <span class="text-[12px] leading-none shrink-0">›</span>
            </button>
          </div>

          <Show
            when={current()}
            fallback={
              <div class="text-[9px] font-mono text-text-dim px-0.5">
                {filters().length ? 'Nothing at this frequency' : 'No marker kinds selected'}
              </div>
            }
          >
            {(marker) => (
              <div class="space-y-0.5">
                <div class="flex items-center gap-1.5 min-w-0">
                  <span class="shrink-0 rounded-sm border border-cyan/30 px-1 py-px
                               text-[8px] font-mono uppercase tracking-wider text-cyan/80">
                    {TYPE_LABEL[marker().type]}
                  </span>
                  <span class="truncate text-[10px] font-mono font-bold text-text-primary">
                    {markerName(marker())}
                  </span>
                </div>
                <div class="text-[9px] font-mono text-text-dim tabular-nums">
                  {formatFrequencyDotted(marker().freq)} Hz
                </div>
              </div>
            )}
          </Show>

          <div>
            <div class="text-[8px] font-mono uppercase tracking-[0.14em] text-text-dim">
              Skip between
            </div>
            <div class="mt-1 flex flex-wrap gap-1">
              <For each={FILTERS}>
                {(filter) => (
                  <button
                    class={`rounded-full border px-2 py-1 text-[9px] font-mono uppercase tracking-wider
                            transition-colors
                            ${active(filter.id)
                              ? 'border-[var(--sdr-accent)]/60 bg-[var(--sdr-accent)]/15 text-[var(--sdr-accent)]'
                              : 'border-border text-text-dim hover:text-text-secondary'}`}
                    onClick={() => toggleFilter(filter.id)}
                    aria-pressed={active(filter.id)}
                  >
                    {filter.label}
                  </button>
                )}
              </For>
            </div>
          </div>

          <Show when={!filters().length}>
            <div class="text-[8px] font-mono text-text-dim/70">
              Stepping is off — select at least one marker kind.
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
};

export default MarkersPanel;
