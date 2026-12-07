// ============================================================
// node-sdr — tuning passband / dial overlay (DOM)
// ============================================================
// One absolutely-positioned HTML layer spans the spectrum and waterfall. HTML
// elements cannot live inside a <canvas> (it is a bitmap), so this sits above
// both canvases as a sibling. The frequency-tick ribbon is a later sibling
// with a higher z-index, so the passband lines pass underneath its opaque
// background instead of through the labels.
// ============================================================

import { Component, Show, createMemo } from 'solid-js';
import { DEMOD_MODES } from '~/shared';
import { store } from '../store/index.js';

interface Props {
  /** Height of the spectrum plot, in CSS px (top of the combined overlay). */
  spectrumHeight: number;
  /** Height of the frequency-tick ribbon between the two canvases, in CSS px. */
  scaleHeight: number;
}

function fmtTune(hz: number): string {
  if (hz >= 1e9) return `${(hz / 1e9).toFixed(4)} GHz`;
  if (hz >= 1e6) return `${(hz / 1e6).toFixed(4)} MHz`;
  if (hz >= 1e3) return `${(hz / 1e3).toFixed(1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

const TuningOverlay: Component<Props> = (props) => {
  const geometry = createMemo(() => {
    const [zs, ze] = store.spectrumZoom();
    const sampleRate = store.sampleRate();
    const viewSpan = ze - zs;
    if (!(sampleRate > 0) || !(viewSpan > 0)) return null;

    const norm = store.displayTuneOffset() / sampleRate + 0.5;
    const center = ((norm - zs) / viewSpan) * 100;
    const bandwidthPct = ((store.bandwidth() / sampleRate) / viewSpan) * 100;
    const sideband = DEMOD_MODES[store.mode()]?.sideband ?? 'both';

    let left: number;
    let right: number;
    if (sideband === 'upper') {
      left = center;
      right = center + bandwidthPct;
    } else if (sideband === 'lower') {
      left = center - bandwidthPct;
      right = center;
    } else {
      left = center - bandwidthPct / 2;
      right = center + bandwidthPct / 2;
    }

    const visibleLeft = Math.max(0, Math.min(100, left));
    const visibleRight = Math.max(0, Math.min(100, right));
    return {
      center,
      left,
      right,
      visibleLeft,
      visibleWidth: Math.max(0, visibleRight - visibleLeft),
      viewSpan,
      zs,
      sampleRate,
    };
  });

  const tag = createMemo(() => {
    const g = geometry();
    if (!g) return null;

    const peak = store.tuningPeak();
    if (!peak) {
      // Quiet passband: still show the dial frequency at the centre, exactly
      // as the old canvas tag did when no peak cleared the SNR gate.
      return { pct: g.center, text: fmtTune(store.displayTunedFrequency()) };
    }

    const centerFrequency = store.centerFrequency();
    const frac = (peak.hz - centerFrequency) / g.sampleRate + 0.5;
    const pct = ((frac - g.zs) / g.viewSpan) * 100;
    const onScreen = pct >= 0 && pct <= 100;
    const tagPct = onScreen ? pct : g.center;
    const hz = onScreen ? peak.hz : store.displayTunedFrequency();
    const snr = onScreen && peak.snr > 0 ? ` +${Math.round(peak.snr)}` : '';
    return { pct: tagPct, text: `${fmtTune(hz)}${snr}` };
  });

  const decoder = createMemo(() => {
    const g = geometry();
    const mode = store.decoderMode();
    const win = store.decoderWindow();
    if (!g || !mode || !win) return null;

    const centerFrequency = store.centerFrequency();
    const afc = mode === 'acars' ? (store.acarsStatus().afcHz ?? 0) : 0;
    const pctOfOffset = (offsetHz: number) =>
      (((offsetHz / g.sampleRate) + 0.5 - g.zs) / g.viewSpan) * 100;

    const pair = (aHz: number, bHz: number) => {
      const a = pctOfOffset(aHz - centerFrequency);
      const b = pctOfOffset(bHz - centerFrequency);
      return { left: Math.min(a, b), right: Math.max(a, b) };
    };

    const captureBw = win.captureBandwidthHz ?? 0;
    const capture = captureBw > 0
      ? pair(win.dialHz + afc - captureBw / 2, win.dialHz + afc + captureBw / 2)
      : null;
    const window = pair(win.window.startHz + afc, win.window.endHz + afc);
    return { capture, window, captureBw };
  });

  return (
    <div class="tuning-overlay pointer-events-none absolute inset-0 z-[2] overflow-hidden select-none">
      <Show when={geometry()}>
        {(g) => (
          <>
            {/* Passband fill — spectrum-only, so the waterfall keeps its detail. */}
            <Show when={g().visibleWidth > 0}>
              <div
                class="absolute top-0 left-0 w-full"
                style={{
                  height: `${props.spectrumHeight}px`,
                  transform: `translateX(${g().visibleLeft}%) scaleX(${g().visibleWidth / 100})`,
                  'transform-origin': '0 0',
                  'will-change': 'transform',
                }}
              >
                <div class="h-full w-full" style={{ background: 'rgba(255, 255, 255, 0.15)' }} />
              </div>
            </Show>

            {/* Passband edges — full height, under the frequency ribbon.
                Position is a transform on a full-width wrapper, so a fine-tune
                never triggers layout of the canvases behind it. */}
            <div
              class="absolute inset-y-0 left-0 w-full"
              style={{ transform: `translateX(${g().left}%)`, 'will-change': 'transform' }}
            >
              <div class="h-full w-px" style={{ background: 'rgba(255, 0, 255, 0.8)' }} />
            </div>
            <div
              class="absolute inset-y-0 left-0 w-full"
              style={{ transform: `translateX(${g().right}%)`, 'will-change': 'transform' }}
            >
              <div class="h-full w-px" style={{ background: 'rgba(255, 0, 255, 0.8)' }} />
            </div>

            {/* Dial / centre line */}
            <div
              class="absolute inset-y-0 left-0 w-full"
              style={{ transform: `translateX(${g().center}%)`, 'will-change': 'transform' }}
            >
              <div
                class="h-full w-px"
                style={{
                  'background-image':
                    'repeating-linear-gradient(to bottom, rgb(0 0 0) 2px 4px, #ffffffa6 0px 7px)',
                }}
              />
            </div>
          </>
        )}
      </Show>

      {/* Decoder capture / RF window — waterfall area only, below the scale. */}
      <Show when={decoder()}>
        {(d) => (
          <div
            class="absolute inset-x-0 bottom-0"
            style={{ top: `${props.spectrumHeight + props.scaleHeight}px` }}
          >
            <Show when={d().capture}>
              {(capture) => (
                <div
                  class="absolute inset-y-0 border border-dashed"
                  style={{
                    left: `${capture().left}%`,
                    width: `${Math.max(0, capture().right - capture().left)}%`,
                    background: 'rgba(74, 163, 255, 0.05)',
                    'border-color': 'rgba(120, 205, 255, 0.5)',
                  }}
                >
                  <span class="absolute left-1 top-0.5 font-mono text-[9px] text-[rgba(150,215,255,0.85)] whitespace-nowrap">
                    CAPTURE {(d().captureBw / 1000).toFixed(0)} kHz
                  </span>
                </div>
              )}
            </Show>

            <div
              class="absolute inset-y-0 border-x"
              style={{
                left: `${d().window.left}%`,
                width: `${Math.max(0, d().window.right - d().window.left)}%`,
                background: 'rgba(74, 163, 255, 0.13)',
                'border-color': 'rgba(120, 205, 255, 0.9)',
              }}
            />
            <div
              class="absolute inset-y-0 w-px"
              style={{
                left: `${(d().window.left + d().window.right) / 2}%`,
                'background-image':
                  'repeating-linear-gradient(to bottom, rgba(74,163,255,0.7) 0 2px, transparent 2px 8px)',
              }}
            />
          </div>
        )}
      </Show>

      {/* Frequency tag + peak arrow */}
      <Show when={tag()}>
        {(t) => (
          <div
            class="absolute top-0 left-0 w-full"
            style={{
              transform: `translateX(${Math.max(10, Math.min(90, t().pct))}%)`,
              'will-change': 'transform',
            }}
          >
            <div class="absolute left-0 top-0 -translate-x-1/2">
              <div class="whitespace-nowrap rounded-[2px] bg-transparent px-1.5 py-0.5 font-mono text-[10px] font-bold text-[#08a2fb]">
                {t().text}
              </div>
              <div class="mx-auto h-0 w-0 border-x-[4px] border-x-transparent border-t-[5px] border-t-[#08a2fb]" />
            </div>
          </div>
        )}
      </Show>
    </div>
  );
};

export default TuningOverlay;
