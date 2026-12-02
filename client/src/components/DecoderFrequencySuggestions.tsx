// ============================================================
// Decoder frequency suggestions
// ============================================================
// A compact strip of the mode's published frequencies that fall inside the
// receiver's current span. Clicking one tunes the dial to it. Used by the
// specialized decoder workspaces that do not render DecoderDetails.

import { Component, For, Show } from 'solid-js';
import { engine } from '../engine/sdr-engine.js';
import { store } from '../store/index.js';

function fmtShortHz(hz: number): string {
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(3)} MHz`;
  if (hz >= 1e3) return `${(hz / 1e3).toFixed(1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

const DecoderFrequencySuggestions: Component<{ mode: string }> = (props) => {
  const inRangeFrequencies = () => {
    const half = store.sampleRate() / 2;
    const center = store.centerFrequency();
    if (half <= 0) return [];
    return store.decoderFrequenciesFor(props.mode).filter(
      (f) => f.hz >= center - half && f.hz <= center + half,
    );
  };
  const tuneTo = (hz: number) =>
    engine.tune(Math.round(hz - store.centerFrequency()));

  return (
    <Show when={inRangeFrequencies().length > 0}>
      <div class="shrink-0 flex flex-wrap items-center gap-1 px-2 py-1 border-b border-border/30 bg-sdr-surface/20">
        <span class="text-[8px] font-mono uppercase tracking-wider text-text-dim/70">Tune</span>
        <For each={inRangeFrequencies()}>
          {(f) => (
            <button
              type="button"
              onClick={() => tuneTo(f.hz)}
              class="text-[8px] font-mono uppercase tracking-wider text-cyan/90 border border-cyan/30 rounded px-1 py-0.5 hover:border-cyan/60 hover:text-cyan hover:bg-cyan/10 transition-colors"
              title={`Tune to ${f.label} — ${fmtShortHz(f.hz)}`}
            >
              {f.label} {fmtShortHz(f.hz)}
            </button>
          )}
        </For>
      </div>
    </Show>
  );
};

export default DecoderFrequencySuggestions;
