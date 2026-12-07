// ============================================================
// node-sdr — Spectrum Worker (OffscreenCanvas)
// ============================================================
// Owns the SpectrumRenderer entirely inside a Worker.
// The main thread transfers OffscreenCanvas control once at init;
// after that all draw calls happen here, freeing the main thread
// from Canvas 2D work.
//
// Message protocol (main → worker):
//
//   { type: 'init', canvas: OffscreenCanvas,
//     width: number, height: number, dpr: number,
//     minDb: number, maxDb: number,
//     accentColor?: string,
//     peakHold?: boolean, signalFill?: 'off' | 'solid' | 'gradient',
//     noiseFloor?: boolean, smoothingAlpha?: number,
//     waterfallTheme?: string, gamma?: number }
//     (canvas is transferred)
//
//   { type: 'frame', fftData: Float32Array,
//     tuneOffset: number, bandwidth: number, sampleRate: number,
//     centerFrequency?: number, snr?: number,
//     sideband?: 'both' | 'upper' | 'lower' | 'none',
//     decoderStartOffset?: number | null, decoderEndOffset?: number | null }
//     (fftData transferred)
//
//   { type: 'set-range', minDb: number, maxDb: number }
//   { type: 'set-peak-hold', enabled: boolean }
//   { type: 'set-signal-fill', mode: 'off' | 'solid' | 'gradient' }
//   { type: 'set-pause', enabled: boolean }
//   { type: 'set-smoothing', alpha: number }
//   { type: 'set-noise-floor', enabled: boolean }
//   { type: 'set-accent-color', color: string }
//   { type: 'set-waterfall-theme', theme: string }
//   { type: 'set-gamma', gamma: number }
//   { type: 'set-zoom', start: number, end: number }
//   { type: 'reset-zoom' }
//   { type: 'resize', width: number, height: number, dpr: number }
//   { type: 'clear' }
//
//   { type: 'auto-tune', tuneOffset: number, bandwidth: number,
//     sampleRate: number, sideband?: 'both'|'upper'|'lower'|'none',
//     centerFrequency?: number }
//
// (worker → main) { type: 'auto-tune-peak', hz: number | null, snr: number }
// (worker → main) { type: 'passband-peak', hz: number | null, snr: number }
// ============================================================

import { SpectrumRenderer } from './spectrum.js';

// ---- Worker state ----

let renderer: SpectrumRenderer | null = null;
let dpr = 1;
let lastPeakPost = 0;

// ---- Message handler ----

self.onmessage = (e: MessageEvent) => {
  const msg = e.data;

  switch (msg.type) {
    case 'init': {
      const canvas = msg.canvas as OffscreenCanvas;
      dpr = msg.dpr ?? 1;
      canvas.width = msg.width * dpr;
      canvas.height = msg.height * dpr;
      renderer = new SpectrumRenderer(canvas, msg.minDb ?? -120, msg.maxDb ?? -40, msg.accentColor);
      if (msg.peakHold) renderer.setPeakHold(true);
      if (msg.signalFill) renderer.setSignalFill(msg.signalFill);
      if (msg.noiseFloor) renderer.setNoiseFloor(true);
      if (msg.smoothingAlpha) renderer.setSmoothing(msg.smoothingAlpha);
      if (msg.waterfallTheme) renderer.setWaterfallTheme(msg.waterfallTheme);
      if (typeof msg.gamma === 'number') renderer.setGamma(msg.gamma);
      renderer.resize(msg.width * dpr, msg.height * dpr);
      break;
    }

    case 'frame': {
      if (!renderer) break;
      const fftData = msg.fftData as Float32Array;
      if (!renderer.draw(fftData, msg.mobile === true)) break;
      // The passband/tag are DOM overlays now. Keep the renderer's peak
      // tracking (it owns the exact pixel mapping) and publish it a couple of
      // times a second so the tag stays cheap and shared with auto-tune.
      const peakNow = performance.now();
      if (peakNow - lastPeakPost >= 500) {
        lastPeakPost = peakNow;
        const peak = renderer.trackPassbandPeak(
          msg.tuneOffset as number,
          msg.bandwidth as number,
          msg.sampleRate as number,
          (msg.sideband as 'both' | 'upper' | 'lower' | 'none' | undefined) ?? 'both',
          msg.centerFrequency as number | undefined,
        );
        self.postMessage({
          type: 'passband-peak',
          hz: peak?.hz ?? null,
          snr: peak?.snr ?? 0,
        });
      }
      if (
        typeof msg.decoderStartOffset === 'number' &&
        typeof msg.decoderEndOffset === 'number'
      ) {
        renderer.drawDecoderIndicator(
          msg.decoderStartOffset as number,
          msg.decoderEndOffset as number,
          msg.sampleRate as number,
        );
      }
      break;
    }

    case 'set-range': {
      renderer?.setRange(msg.minDb, msg.maxDb);
      break;
    }

    case 'set-peak-hold': {
      renderer?.setPeakHold(msg.enabled);
      break;
    }

    case 'set-signal-fill': {
      renderer?.setSignalFill(msg.mode);
      break;
    }

    case 'set-pause': {
      renderer?.setPause(msg.enabled);
      break;
    }

    case 'set-smoothing': {
      renderer?.setSmoothing(msg.alpha);
      break;
    }

    case 'set-noise-floor': {
      renderer?.setNoiseFloor(msg.enabled);
      break;
    }

    case 'set-accent-color': {
      renderer?.setAccentColor(msg.color);
      break;
    }

    case 'set-waterfall-theme': {
      renderer?.setWaterfallTheme(msg.theme);
      break;
    }

    case 'set-gamma': {
      renderer?.setGamma(msg.gamma);
      break;
    }

    case 'set-zoom': {
      renderer?.setZoom(msg.start, msg.end);
      break;
    }

    case 'reset-zoom': {
      renderer?.resetZoom();
      break;
    }

    case 'resize': {
      dpr = msg.dpr ?? dpr;
      renderer?.resize(msg.width * dpr, msg.height * dpr);
      break;
    }

    case 'clear': {
      renderer?.clear();
      break;
    }

    case 'auto-tune': {
      const peak = renderer?.trackPassbandPeak(
        msg.tuneOffset as number,
        msg.bandwidth as number,
        msg.sampleRate as number,
        (msg.sideband as 'both' | 'upper' | 'lower' | 'none' | undefined) ?? 'both',
        msg.centerFrequency as number | undefined,
      );
      self.postMessage({
        type: 'auto-tune-peak',
        hz: peak?.hz ?? null,
        snr: peak?.snr ?? 0,
      });
      break;
    }
  }
};
