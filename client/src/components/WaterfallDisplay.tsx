// ============================================================
// node-sdr — Waterfall + Spectrum Component
// ============================================================

import { Component, onMount, onCleanup, Show, createSignal, For, createMemo, createEffect } from 'solid-js';
import { engine, WATERFALL_CSS_ZOOM } from '../engine/sdr-engine.js';
import { store } from '../store/index.js';
import { DEMOD_MODES, MIN_SPECTRUM_ZOOM_SPAN } from '~/shared';
import MarkerBar, { MARKER_BAR_HEIGHT } from './MarkerBar.js';
import TuningOverlay from './TuningOverlay.js';

const SignalFillIcon: Component<{ mode: 'off' | 'solid' | 'gradient' }> = (props) => {
  if (props.mode === 'off') {
    return (
      <svg viewBox="0 0 14 10" fill="none" class="w-3.5 h-2.5">
        <rect x="0.5" y="5.5" width="2" height="4" rx="0.3" stroke="currentColor" stroke-width="0.8" />
        <rect x="4"   y="2.5" width="2" height="7" rx="0.3" stroke="currentColor" stroke-width="0.8" />
        <rect x="7.5" y="4"   width="2" height="5.5" rx="0.3" stroke="currentColor" stroke-width="0.8" />
        <rect x="11"  y="1.5" width="2" height="8" rx="0.3" stroke="currentColor" stroke-width="0.8" />
      </svg>
    );
  }

  if (props.mode === 'gradient') {
    return (
      <svg viewBox="0 0 14 10" fill="none" class="w-3.5 h-2.5">
        <defs>
          <linearGradient id="signal-fill-icon-gradient" x1="0" y1="1" x2="0" y2="0">
            <stop offset="0" stop-color="#000000" />
            <stop offset="0.35" stop-color="#00a2ff" />
            <stop offset="0.6" stop-color="#00ff88" />
            <stop offset="0.82" stop-color="#ffcc00" />
            <stop offset="1" stop-color="#ff5a00" />
          </linearGradient>
        </defs>
        <rect x="0"    y="5"   width="2.5" height="5"   fill="url(#signal-fill-icon-gradient)" rx="0.3" />
        <rect x="3.5"  y="2"   width="2.5" height="8"   fill="url(#signal-fill-icon-gradient)" rx="0.3" />
        <rect x="7"    y="3.5" width="2.5" height="6.5" fill="url(#signal-fill-icon-gradient)" rx="0.3" />
        <rect x="10.5" y="1"   width="2.5" height="9"   fill="url(#signal-fill-icon-gradient)" rx="0.3" />
      </svg>
    );
  }

  return (
    <svg viewBox="0 0 14 10" fill="none" class="w-3.5 h-2.5">
      <polyline
        points="0,7 2,5 4,6.5 6,3 8,4.5 10,2 12,5 14,4"
        stroke="currentColor"
        stroke-width="1.2"
        stroke-linejoin="round"
        stroke-linecap="round"
      />
      <line x1="0" y1="9" x2="14" y2="9" stroke="currentColor" stroke-width="0.8" opacity="0.5" />
    </svg>
  );
};

const WaterfallDisplay: Component = () => {
  let waterfallRef!: HTMLCanvasElement;
  let waterfallDetailRef!: HTMLCanvasElement;
  let waterfallViewportRef!: HTMLDivElement;
  let spectrumRef!: HTMLCanvasElement;
  let containerRef!: HTMLDivElement;
  const [detailActive, setDetailActive] = createSignal(false);

  // Full-span waterfall bitmap + CSS zoom/pan. Keeping the worker at 0..1 means
  // the canvas never has to be cleared and re-prefilled when the view moves.
  const waterfallTransform = () => {
    const [zs, ze] = store.spectrumZoom();
    const span = Math.max(1e-6, ze - zs);
    const scale = 1 / span;
    return `translateX(${(-zs * scale * 100).toFixed(6)}%) scaleX(${scale.toFixed(6)})`;
  };

  // While the view is moving, show only the CSS-transformed full-span bitmap.
  // Once it has been still for a moment, let the worker overlay a canvas
  // rendered at display resolution for the settled window.
  createEffect(() => {
    const [zs, ze] = store.spectrumZoom();
    engine.setWaterfallDetail(false);
    setDetailActive(false);
    if (!WATERFALL_CSS_ZOOM) return;

    const timer = window.setTimeout(() => {
      engine.setWaterfallDetail(true, zs, ze);
      setDetailActive(true);
    }, 180);
    onCleanup(() => clearTimeout(timer));
  });
  onCleanup(() => engine.setWaterfallDetail(false));

  // Spectrum plot height is user-resizable by dragging the frequency ruler.
  const SCALE_H = 26;
  const MIN_PLOT_H = 50;
  const MIN_WATERFALL_H = 240;
  const [plotHeight, setPlotHeight] = createSignal(
    Number.isFinite(Number(store.spectrumPlotHeight())) ? Number(store.spectrumPlotHeight()) : 120,
  );
  const [scaleDragging, setScaleDragging] = createSignal(false);
  let plotResizeTimer: number | null = null;

  const maxPlotHeight = () => {
    const total = containerRef?.clientHeight ?? 0;
    return Math.max(MIN_PLOT_H, total - MARKER_BAR_HEIGHT - SCALE_H - MIN_WATERFALL_H);
  };
  const clampPlotHeight = (h: number) => Math.max(MIN_PLOT_H, Math.min(maxPlotHeight(), h));

  const scheduleResize = () => {
    if (plotResizeTimer !== null) return;
    plotResizeTimer = window.setTimeout(() => {
      plotResizeTimer = null;
      engine.handleResize();
    }, 60);
  };

  const startScaleDrag = (e: PointerEvent) => {
    e.preventDefault();
    const startY = e.clientY;
    const startH = plotHeight();
    setScaleDragging(true);

    const onMove = (ev: PointerEvent) => {
      const next = clampPlotHeight(startH + (ev.clientY - startY));
      if (next === plotHeight()) return;
      setPlotHeight(next);
      scheduleResize();
    };
    const onUp = () => {
      setScaleDragging(false);
      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.removeEventListener('pointercancel', onUp);
      store.setSpectrumPlotHeight(plotHeight());
      if (plotResizeTimer !== null) {
        clearTimeout(plotResizeTimer);
        plotResizeTimer = null;
      }
      engine.handleResize();
    };

    document.addEventListener('pointermove', onMove);
    document.addEventListener('pointerup', onUp);
    document.addEventListener('pointercancel', onUp);
  };

  // Tooltip state (frequency only — no dB readout, spectrum is in worker)
  const [hoverFreq, setHoverFreq] = createSignal<string | null>(null);
  const [cursorX,   setCursorX]   = createSignal(0);
  const [cursorY,   setCursorY]   = createSignal(0);
  // Shared vertical guide line across the spectrum and waterfall.
  const [hoverActive, setHoverActive] = createSignal(false);
  const [hoverFrac,   setHoverFrac]   = createSignal(0);

  // Zoom drag state (range select mode)
  const [dragStart,  setDragStart]  = createSignal<number | null>(null);
  const [dragEnd,    setDragEnd]    = createSignal<number | null>(null);
  const [isDragging, setIsDragging] = createSignal(false);

  // Pan drag state (middle-click or Shift+left-click)
  const [panAnchor, setPanAnchor] = createSignal<number | null>(null);

  // ---- Click-to-tune fine tuning state ----
  // 'finetune': drag inside the passband adjusts frequency from the base offset
  // 'outside': press outside the passband; release tunes, drag starts panning
  const [tuneMode,        setTuneMode]        = createSignal<'finetune' | 'outside' | null>(null);
  // Offset (Hz from center) at the moment the mouse button went down
  const [tuneBaseOffset,  setTuneBaseOffset]  = createSignal(0);
  // clientX at the moment the mouse button went down (for delta computation)
  const [tuneBaseX,       setTuneBaseX]       = createSignal(0);
  // Whether the mousedown landed inside the filter passband (for nudge-on-click)
  const [tuneInsideBand,  setTuneInsideBand]  = createSignal(false);
  // Clicked Hz at mousedown (for inside-band nudge direction)
  const [tuneClickHz,     setTuneClickHz]     = createSignal(0);
  // Press position for an outside-band press that may turn into a pan drag.
  let pendingOutsideRx = 0;
  const PAN_DRAG_THRESHOLD_PX = 5;

  // Fine-tune sensitivity: Hz of frequency change per pixel of mouse movement.
  // This is computed from the current zoom so that the feel is consistent
  // regardless of how far the user is zoomed in.
  const fineTuneHzPerPx = (): number => {
    const [zs, ze] = store.spectrumZoom();
    const rect = spectrumRef?.getBoundingClientRect();
    if (!rect || rect.width === 0) return 50;
    // How many Hz per pixel in the current zoom view
    const hzPerPx = (ze - zs) * store.sampleRate() / rect.width;
    // Fine-tune uses 15% of that so movement feels deliberate but precise
    return hzPerPx * 0.15;
  };

  // Returns true if the given relative X position falls within the current filter passband
  const isInsideFilterBand = (relX: number): boolean => {
    const [zs, ze] = store.spectrumZoom();
    const sr = store.sampleRate();
    const offset = store.tuneOffset();
    const bw = store.bandwidth();
    const sideband = DEMOD_MODES[store.mode()]?.sideband ?? 'both';
    // Convert current tuned offset to normalised zoom-space position
    const normFull = (offset / sr) + 0.5;
    const normZoomed = (normFull - zs) / (ze - zs);
    const bwZoom = (bw / sr) / (ze - zs);
    const lo =
      sideband === 'upper'
        ? normZoomed
        : sideband === 'lower'
          ? normZoomed - bwZoom
          : normZoomed - bwZoom / 2;
    const hi =
      sideband === 'upper'
        ? normZoomed + bwZoom
        : sideband === 'lower'
          ? normZoomed
          : normZoomed + bwZoom / 2;
    return relX >= lo && relX <= hi;
  };

  onMount(() => {
    engine.attachCanvases(waterfallRef, spectrumRef, waterfallDetailRef);

    // Apply persisted spectrum/display settings to the renderers immediately
    // after canvases are attached — without this the engine uses its own defaults
    // until the user clicks a button, ignoring whatever was saved in localStorage.
    engine.setWaterfallTheme(store.waterfallTheme());
    engine.setWaterfallGamma(store.waterfallGamma());
    engine.setSpectrumPeakHold(store.spectrumPeakHold());
    engine.setSpectrumSignalFill(store.spectrumSignalFill());
    engine.setSpectrumNoiseFloor(store.spectrumNoiseFloor());
    engine.setSpectrumAveraging(store.spectrumAveraging());
    // Make the container scrollable when content overflows viewport.
    // This is critical on mobile landscape where the viewport is too short
    // to show both spectrum and waterfall simultaneously.
    const updateScrollable = () => {
      const top = containerRef.getBoundingClientRect().top;
      const availHeight = window.innerHeight - top - 4;
      if (containerRef.scrollHeight > availHeight) {
        containerRef.style.maxHeight = `${availHeight}px`;
        containerRef.style.overflowY = 'auto';
      } else {
        containerRef.style.maxHeight = '';
        containerRef.style.overflowY = '';
      }
    };

    let resizeTimer: number | null = null;
    const observer = new ResizeObserver(() => {
      // Throttle resize events — Android Chrome/Firefox fire on every pixel of
      // URL-bar animation (up to 60×/sec), which would clear both canvases
      // and cause severe flicker. Collapse into a single handleResize per 150ms.
      if (resizeTimer !== null) return;
      resizeTimer = window.setTimeout(() => {
        resizeTimer = null;
        const total = containerRef.clientHeight;
        if (total > 0) {
          const max = Math.max(MIN_PLOT_H, total - MARKER_BAR_HEIGHT - SCALE_H - MIN_WATERFALL_H);
          if (plotHeight() > max) {
            setPlotHeight(max);
            store.setSpectrumPlotHeight(max);
          }
        }
        engine.handleResize();
        updateScrollable();
      }, 150);
    });
    observer.observe(containerRef);
    requestAnimationFrame(() => {
      if (containerRef.clientHeight > 0) {
        const clamped = clampPlotHeight(plotHeight());
        if (clamped !== plotHeight()) {
          setPlotHeight(clamped);
          store.setSpectrumPlotHeight(clamped);
        }
      }
      engine.handleResize();
      // Now the worker has real canvas dimensions.
      updateScrollable();
    });

    // Attach passive:false for wheel events — touch is handled via JSX + touch-action CSS
    const wheelOpts = { passive: false } as AddEventListenerOptions;
    spectrumRef.addEventListener('wheel', handleSpectrumWheel as EventListener, wheelOpts);
    waterfallRef.addEventListener('wheel', handleWaterfallWheel as EventListener, wheelOpts);

    onCleanup(() => {
      observer.disconnect();
      if (plotResizeTimer !== null) {
        clearTimeout(plotResizeTimer);
        plotResizeTimer = null;
      }
      spectrumRef.removeEventListener('wheel', handleSpectrumWheel as EventListener, wheelOpts);
      waterfallRef.removeEventListener('wheel', handleWaterfallWheel as EventListener, wheelOpts);
    });
  });

  // ---- Frequency helpers ----

  const xFracToHz = (relX: number): number => {
    const [zs, ze] = store.spectrumZoom();
    return store.centerFrequency() + (zs + relX * (ze - zs) - 0.5) * store.sampleRate();
  };

  const freqFromPoint = (clientX: number, el: HTMLElement, cached?: DOMRect | null): string => {
    const rect = cached ?? el.getBoundingClientRect();
    const hz   = xFracToHz((clientX - rect.left) / rect.width);
    const mhz  = hz / 1e6;
    if (mhz >= 1000) return `${(mhz / 1000).toFixed(4)} GHz`;
    if (mhz >= 1)    return `${mhz.toFixed(4)} MHz`;
    return `${(hz / 1000).toFixed(2)} kHz`;
  };

  // ---- Pan helper ----
  // Shift the zoom viewport by `delta` (fraction of full band), clamped to [0,1]
  const pan = (delta: number) => {
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    let ns = zs + delta, ne = ze + delta;
    if (ns < 0) { ns = 0; ne = span; }
    if (ne > 1) { ne = 1; ns = 1 - span; }
    if (zs === ns && ze === ne) return;
    engine.setSpectrumZoom(ns, ne);
  };

  // Coalesce continuous drag tuning to one NCO update per animation frame.
  // Sending a full tune (and retuning audio) on every pointermove floods the
  // main thread, stutters the waterfall and breaks up sound.
  let pendingFineTuneHz: number | null = null;
  let lastFineTuneHz: number | null = null;
  let fineTuneRaf: number | null = null;
  const scheduleFineTune = (offset: number) => {
    pendingFineTuneHz = offset;
    lastFineTuneHz = offset;
    if (fineTuneRaf !== null) return;
    fineTuneRaf = requestAnimationFrame(() => {
      fineTuneRaf = null;
      const hz = pendingFineTuneHz;
      pendingFineTuneHz = null;
      if (hz !== null) {
        // Only the preview changes per frame; engine.fineTune commits the
        // store/NCO at its own ~20 Hz cadence.
        store.setTuningPreview(hz);
        engine.fineTune(hz);
      }
    });
  };
  const flushFineTune = () => {
    if (fineTuneRaf !== null) {
      cancelAnimationFrame(fineTuneRaf);
      fineTuneRaf = null;
    }
    // Use the last requested offset as well as a still-pending one: the rAF
    // may already have applied a move whose wire send was throttled.
    const hz = pendingFineTuneHz ?? lastFineTuneHz;
    pendingFineTuneHz = null;
    lastFineTuneHz = null;
    if (hz !== null) engine.fineTune(hz, true);
    store.setTuningPreview(null);
  };
  const cancelFineTune = () => {
    if (fineTuneRaf !== null) {
      cancelAnimationFrame(fineTuneRaf);
      fineTuneRaf = null;
    }
    pendingFineTuneHz = null;
    lastFineTuneHz = null;
    store.setTuningPreview(null);
  };

  // ---- Shared surface interactions (spectrum + waterfall) ----

  const surfaceRelX = (e: MouseEvent, el: HTMLElement, cached?: DOMRect | null): number => {
    const rect = cached ?? el.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
  };

  // The pointer stays inside one surface for the whole gesture, so its rect is
  // stable. Cache it on mousedown and reuse it: re-reading layout after the
  // dial digits changed forces a synchronous reflow on every pointer move.
  let activeSurface: HTMLElement | null = null;
  let activeRect: DOMRect | null = null;

  const surfaceMouseDown = (e: MouseEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    e.preventDefault();
    activeSurface = el;
    activeRect = geomEl.getBoundingClientRect();
    const rx = surfaceRelX(e, el, activeRect);
    // Middle-click or Shift+left-click → pan
    if (e.button === 1 || (e.button === 0 && e.shiftKey)) {
      setPanAnchor(rx);
      engine.beginWaterfallPan();
      return;
    }
    // Left-click + range select → zoom drag
    if (e.button === 0 && store.spectrumRangeSelect()) {
      setDragStart(rx);
      setDragEnd(rx);
      setIsDragging(true);
      return;
    }
    // Left-click tuning logic
    if (e.button === 0 && !e.shiftKey && !store.spectrumRangeSelect()) {
      const clickedHz = xFracToHz(rx);
      if (isInsideFilterBand(rx)) {
        // --- Inside band: fine-tune from current position (no jump) ---
        setTuneMode('finetune');
        setTuneBaseOffset(store.tuneOffset());
        setTuneBaseX(e.clientX);
        setTuneInsideBand(true);
        setTuneClickHz(clickedHz);
      } else {
        // --- Outside band: defer tuning until release; a drag pans instead ---
        setTuneMode('outside');
        setTuneBaseX(e.clientX);
        setTuneInsideBand(false);
        setTuneClickHz(clickedHz);
        pendingOutsideRx = rx;
      }
    }
  };

  const surfaceMouseMove = (e: MouseEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    setCursorX(e.clientX);
    setCursorY(e.clientY);
    const rect = activeSurface === el && activeRect ? activeRect : geomEl.getBoundingClientRect();
    setHoverFreq(freqFromPoint(e.clientX, el, rect));
    if (rect.width > 0) {
      setHoverFrac((e.clientX - rect.left) / rect.width);
      setHoverActive(true);
    }
    if (isDragging()) {
      setDragEnd(surfaceRelX(e, el, rect));
    } else if (panAnchor() !== null) {
      const rx = surfaceRelX(e, el, rect);
      const [zs, ze] = store.spectrumZoom();
      const span = ze - zs;
      // Pan by the fraction moved (in viewport space → band space)
      pan((panAnchor()! - rx) * span);
      setPanAnchor(rx); // update anchor so pan is incremental
      engine.drawWaterfallPan();
    } else if (tuneMode() === 'outside') {
      // Pressed outside the passband: once dragged past the threshold this
      // becomes a pan gesture (same as middle-click drag), never fine-tune.
      if (Math.abs(e.clientX - tuneBaseX()) >= PAN_DRAG_THRESHOLD_PX) {
        setTuneMode(null);
        const rx = surfaceRelX(e, el, rect);
        const [zs, ze] = store.spectrumZoom();
        const span = ze - zs;
        engine.beginWaterfallPan();
        pan((pendingOutsideRx - rx) * span);
        setPanAnchor(rx);
        engine.drawWaterfallPan();
      }
    } else if (tuneMode() === 'finetune') {
      // Fine-tune: mouse delta * hz-per-px * fine factor = frequency nudge
      const dxPx = e.clientX - tuneBaseX();
      const deltaHz = Math.round(dxPx * fineTuneHzPerPx());
      scheduleFineTune(tuneBaseOffset() + deltaHz);
    }
  };

  const surfaceMouseUp = async (e: MouseEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    const rect = activeRect ?? geomEl.getBoundingClientRect();
    activeSurface = null;
    activeRect = null;
    // End pan
    if (panAnchor() !== null) {
      setPanAnchor(null);
      engine.endWaterfallPan();
      return;
    }
    if (isDragging()) {
      // Range-select drag → zoom
      setIsDragging(false);
      const ds = dragStart()!;
      const de = surfaceRelX(e, el, rect);
      const lo = Math.min(ds, de);
      const hi = Math.max(ds, de);
      if (hi - lo > 0.01) {
        const [zs, ze] = store.spectrumZoom();
        const span = ze - zs;
        engine.setSpectrumZoom(zs + lo * span, zs + hi * span);
      }
      setDragStart(null);
      setDragEnd(null);
      return;
    }

    const mode = tuneMode();
    if (mode !== null && e.button === 0) {
      if (mode === 'finetune') {
        flushFineTune();
        // Pure click inside band (no drag) → nudge toward clicked position,
        // scaled by how far from center the click landed (0 = center → tiny step,
        // 1 = band edge → full step equal to half the bandwidth).
        const dxPx = Math.abs(e.clientX - tuneBaseX());
        if (tuneInsideBand() && dxPx < 3) {
          const targetOffset  = Math.round(tuneClickHz() - store.centerFrequency());
          const currentOffset = store.tuneOffset();
          const diff = targetOffset - currentOffset;
          if (Math.abs(diff) > 1) {
            // t: 0 at center, 1 at band edge
            const halfBw = store.bandwidth() / 2;
            const t = Math.min(1, Math.abs(diff) / halfBw);
            // Step scales from ~5% of halfBw near center to ~25% near the edge
            const step = halfBw * (0.05 + t * 0.20);
            engine.tune(Math.round(currentOffset + Math.sign(diff) * Math.min(step, Math.abs(diff))));
          }
        }
      } else if (mode === 'outside') {
        // Released without dragging: commit the tune to the release location.
        const clickedHz = xFracToHz(surfaceRelX(e, el, rect));
        engine.tune(Math.round(clickedHz - store.centerFrequency()));
      }

      setTuneMode(null);
      setTuneInsideBand(false);

      // Start audio on first click if not running
      if (!engine.isAudioInitialized) {
        try {
          await engine.initAudio();
          store.setAudioStarted(true);
        } catch (err) {
          alert((err as Error).message);
        }
      }
    }
  };

  // Mouse wheel — zoom (vertical) or pan (Shift+wheel or horizontal)
  const surfaceWheel = (e: WheelEvent, el: HTMLElement) => {
    e.preventDefault();
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    const rawDelta = e.deltaMode === 1 ? e.deltaY * 40 : e.deltaY;
    const rawDeltaX = e.deltaMode === 1 ? e.deltaX * 40 : e.deltaX;

    // Horizontal scroll or Shift+wheel → pan
    if (e.shiftKey || Math.abs(rawDeltaX) > Math.abs(rawDelta)) {
      const panDelta = (e.shiftKey ? rawDelta : rawDeltaX) * 0.001 * span;
      pan(panDelta);
      return;
    }

    // Vertical scroll → zoom centred on cursor
    const rect   = el.getBoundingClientRect();
    const pivot  = (e.clientX - rect.left) / rect.width;
    const zoom   = Math.pow(1.002, rawDelta);
    const newSpan = Math.min(1, Math.max(MIN_SPECTRUM_ZOOM_SPAN, span * zoom));
    const pivotFrac = zs + pivot * span;
    let newStart = pivotFrac - pivot * newSpan;
    let newEnd   = newStart + newSpan;
    if (newStart < 0) { newEnd -= newStart; newStart = 0; }
    if (newEnd   > 1) { newStart -= (newEnd - 1); newEnd = 1; }
    newStart = Math.max(0, newStart);
    newEnd   = Math.min(1, newEnd);
    const finalSpan = newEnd - newStart;
    if (finalSpan < MIN_SPECTRUM_ZOOM_SPAN) return;
    if (finalSpan > 0.999) newStart = 0, newEnd = 1;
    if (zs === newStart && ze === newEnd) return;
    engine.setSpectrumZoom(newStart, newEnd);
  };

  const handleSpectrumMouseDown = (e: MouseEvent) => surfaceMouseDown(e, spectrumRef);
  const handleWaterfallMouseDown = (e: MouseEvent) => surfaceMouseDown(e, waterfallRef, waterfallViewportRef);
  const handleSpectrumMouseMove = (e: MouseEvent) => surfaceMouseMove(e, spectrumRef);
  const handleWaterfallMouseMove = (e: MouseEvent) => surfaceMouseMove(e, waterfallRef, waterfallViewportRef);
  const handleSpectrumMouseUp = (e: MouseEvent) => surfaceMouseUp(e, spectrumRef);
  const handleWaterfallMouseUp = (e: MouseEvent) => surfaceMouseUp(e, waterfallRef, waterfallViewportRef);
  const handleSpectrumWheel = (e: WheelEvent) => surfaceWheel(e, spectrumRef);
  const handleWaterfallWheel = (e: WheelEvent) => surfaceWheel(e, waterfallRef);

  const handleMouseLeave = () => {
    activeSurface = null;
    activeRect = null;
    setHoverFreq(null);
    setHoverActive(false);
    if (panAnchor() !== null) {
      setPanAnchor(null);
      engine.endWaterfallPan();
    }
    if (isDragging()) {
      setIsDragging(false);
      setDragStart(null);
      setDragEnd(null);
    }
    // Cancel any in-progress fine-tune drag if pointer leaves the canvas
    if (tuneMode() !== null) {
      cancelFineTune();
      setTuneMode(null);
    }
  };

  // ---- Touch handlers ----
  // Both spectrum and waterfall: 1-finger tune inside the passband or pan
  // elsewhere, 2-finger pinch-to-zoom.

  let touchPanAnchor: number | null = null;       // last touch X (0-1) for 1-finger pan
  let touchPinchDist: number | null = null;       // last pinch distance in px
  let touchPinchMid:  number | null = null;       // last pinch midpoint (0-1)
  let touchTune = false;                          // touch began on the tuner dial
  let touchOutsidePending = false;                // touch outside: tap tunes, drag pans
  let touchOutsideStartX = 0;
  let touchOutsideRx = 0;

  const touchRelX = (t: Touch, el: HTMLElement, cached?: DOMRect | null): number => {
    const r = cached ?? el.getBoundingClientRect();
    return Math.max(0, Math.min(1, (t.clientX - r.left) / r.width));
  };

  const pinchDist = (t0: Touch, t1: Touch) =>
    Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);

  const surfaceTouchStart = (e: TouchEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    if (e.touches.length === 1) {
      activeSurface = el;
      activeRect = geomEl.getBoundingClientRect();
      const relX = touchRelX(e.touches[0], el, activeRect);
      touchPinchDist = null;
      touchPinchMid  = null;
      touchOutsidePending = false;

      // A touch that starts on the tuner passband adjusts the dial; a touch
      // outside defers: a tap tunes on release, a drag pans.
      if (isInsideFilterBand(relX)) {
        touchTune = true;
        touchPanAnchor = null;
        setTuneMode('finetune');
        setTuneBaseOffset(store.tuneOffset());
        setTuneBaseX(e.touches[0].clientX);
        setTuneInsideBand(true);
        setTuneClickHz(xFracToHz(relX));
        return;
      }

      touchTune = false;
      touchOutsidePending = true;
      touchOutsideStartX = e.touches[0].clientX;
      touchOutsideRx = relX;
      touchPanAnchor = null;
    } else if (e.touches.length === 2) {
      if (touchTune) {
        touchTune = false;
        setTuneMode(null);
        setTuneInsideBand(false);
      }
      touchOutsidePending = false;
      touchPanAnchor = null;
      touchPinchDist = pinchDist(e.touches[0], e.touches[1]);
      const r = el.getBoundingClientRect();
      touchPinchMid = ((e.touches[0].clientX + e.touches[1].clientX) / 2 - r.left) / r.width;
    }
  };

  const surfaceTouchMove = (e: TouchEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    if (touchTune && e.touches.length === 1) {
      const dxPx = e.touches[0].clientX - tuneBaseX();
      scheduleFineTune(tuneBaseOffset() + Math.round(dxPx * fineTuneHzPerPx()));
      return;
    }
    if (touchOutsidePending && e.touches.length === 1) {
      if (Math.abs(e.touches[0].clientX - touchOutsideStartX) < PAN_DRAG_THRESHOLD_PX) return;
      touchOutsidePending = false;
      touchPanAnchor = touchOutsideRx;
      engine.beginWaterfallPan();
    }
    if (e.touches.length === 1 && touchPanAnchor !== null) {
      const rx = touchRelX(e.touches[0], el, activeSurface === el ? activeRect : geomEl.getBoundingClientRect());
      pan((touchPanAnchor - rx) * span);
      touchPanAnchor = rx;
      engine.drawWaterfallPan();
    } else if (e.touches.length === 2 && touchPinchDist !== null && touchPinchMid !== null) {
      e.preventDefault();
      const newDist = pinchDist(e.touches[0], e.touches[1]);
      const scale = touchPinchDist / newDist; // >1 = zoom out, <1 = zoom in
      touchPinchDist = newDist;
      const newSpan = Math.min(1, Math.max(MIN_SPECTRUM_ZOOM_SPAN, span * scale));
      const pivot = touchPinchMid;
      const pivotFrac = zs + pivot * span;
      let ns = pivotFrac - pivot * newSpan;
      let ne = ns + newSpan;
      if (ns < 0) { ne -= ns; ns = 0; }
      if (ne > 1) { ns -= (ne - 1); ne = 1; }
      ns = Math.max(0, ns); ne = Math.min(1, ne);
      if (Math.abs(ne - ns - newSpan) < 0.001) engine.setSpectrumZoom(ns, ne);
    }
  };

  const surfaceTouchEnd = (e: TouchEvent, el: HTMLElement, geomEl: HTMLElement = el) => {
    if (e.touches.length === 0) {
      const rect = activeRect ?? geomEl.getBoundingClientRect();
      activeSurface = null;
      activeRect = null;
      const wasTuning = touchTune;
      const wasOutsideTap = touchOutsidePending && touchPanAnchor === null;
      touchTune = false;
      touchOutsidePending = false;
      touchPanAnchor = null;
      touchPinchDist = null;
      touchPinchMid  = null;
      if (wasTuning) {
        flushFineTune();
        // A tap (rather than a drag) nudges toward the touched point, using
        // the same step curve as the mouse click-to-tune path.
        const touch = e.changedTouches[0];
        if (touch && Math.abs(touch.clientX - tuneBaseX()) < 3) {
          const targetOffset = Math.round(tuneClickHz() - store.centerFrequency());
          const currentOffset = store.tuneOffset();
          const diff = targetOffset - currentOffset;
          if (Math.abs(diff) > 1) {
            const halfBw = store.bandwidth() / 2;
            const t = Math.min(1, Math.abs(diff) / halfBw);
            const step = halfBw * (0.05 + t * 0.20);
            engine.tune(Math.round(currentOffset + Math.sign(diff) * Math.min(step, Math.abs(diff))));
          }
        }
        setTuneMode(null);
        setTuneInsideBand(false);
      } else if (wasOutsideTap) {
        const touch = e.changedTouches[0];
        if (touch) {
          const clickedHz = xFracToHz(touchRelX(touch, el, rect));
          engine.tune(Math.round(clickedHz - store.centerFrequency()));
        }
      } else {
        engine.endWaterfallPan();
      }
    } else if (e.touches.length === 1) {
      // Lifted one finger during pinch → switch to pan
      touchTune = false;
      touchOutsidePending = false;
      touchPinchDist = null;
      touchPinchMid  = null;
      touchPanAnchor = touchRelX(e.touches[0], el, activeSurface === el ? activeRect : geomEl.getBoundingClientRect());
    }
  };

  const handleSpectrumTouchStart = (e: TouchEvent) => surfaceTouchStart(e, spectrumRef);
  const handleWaterfallTouchStart = (e: TouchEvent) => surfaceTouchStart(e, waterfallRef, waterfallViewportRef);
  const handleSpectrumTouchMove = (e: TouchEvent) => surfaceTouchMove(e, spectrumRef);
  const handleWaterfallTouchMove = (e: TouchEvent) => surfaceTouchMove(e, waterfallRef, waterfallViewportRef);
  const handleSpectrumTouchEnd = (e: TouchEvent) => surfaceTouchEnd(e, spectrumRef);
  const handleWaterfallTouchEnd = (e: TouchEvent) => surfaceTouchEnd(e, waterfallRef, waterfallViewportRef);

  // ---- Toolbar helpers ----

  const btnClass = (active: boolean) =>
    `absolute z-10 w-6 h-6 flex items-center justify-center rounded-sm border transition-colors
     ${active
       ? 'border-[var(--sdr-accent)] text-[var(--sdr-accent)]'
       : 'border-border text-text-muted hover:text-text-dim hover:border-border-active'}`;

  const mobileBtnClass = (active: boolean) =>
    `flex-1 min-w-0 h-10 flex flex-col items-center justify-center gap-0.5 rounded-sm border
     text-[8px] font-mono uppercase tracking-wider transition-colors
     ${active
       ? 'border-[var(--sdr-accent)]/70 bg-[var(--sdr-accent)]/10 text-[var(--sdr-accent)]'
       : 'border-border/60 bg-sdr-base/40 text-text-muted active:bg-sdr-hover'}`;

  const AVG_STEPS: Array<'fast' | 'med' | 'slow'> = ['fast', 'med', 'slow'];
  const nextAvg = () => {
    engine.setSpectrumAveraging(AVG_STEPS[(AVG_STEPS.indexOf(store.spectrumAveraging()) + 1) % 3]);
  };

  const FILL_MODES: Array<'off' | 'solid' | 'gradient'> = ['off', 'solid', 'gradient'];
  const nextFill = () => {
    const next = FILL_MODES[(FILL_MODES.indexOf(store.spectrumSignalFill()) + 1) % FILL_MODES.length];
    engine.setSpectrumSignalFill(next);
  };

  const dragRect = () => {
    const ds = dragStart(), de = dragEnd();
    if (ds === null || de === null || !isDragging()) return null;
    const lo = Math.min(ds, de), hi = Math.max(ds, de);
    return { left: `${lo * 100}%`, width: `${(hi - lo) * 100}%` };
  };

  const zoomed = () => store.spectrumZoom()[0] > 0 || store.spectrumZoom()[1] < 1;

  // Cursor: pan overrides everything when panning; range-select mode uses cell cursor
  const surfaceCursor = () => {
    if (panAnchor() !== null) return 'cursor-grabbing';
    if (store.spectrumRangeSelect()) return isDragging() ? 'cursor-col-resize' : 'cursor-cell';
    return 'cursor-crosshair';
  };

  return (
    <div ref={containerRef!} class="flex flex-col flex-1 min-h-0 relative">

      {/* Frequency tooltip (dB readout removed — spectrum is in worker) */}
      <Show when={hoverFreq() !== null}>
        <div
          class="fixed z-50 pointer-events-none
                 px-2 py-0.5 rounded
                 bg-black/80 border border-white/10
                 text-[11px] font-mono text-white/90
                 whitespace-nowrap"
          style={{ left: `${cursorX() + 14}px`, top: `${cursorY() - 10}px` }}
        >
          {hoverFreq()}
        </div>
      </Show>


      {/* Marker bar — band allocations, bookmarks and listeners */}
      <MarkerBar />

      {/* Shared interaction area: spectrum + tick ribbon + waterfall */}
      <div class="relative flex flex-col flex-1 min-h-0">

      {/* Spectrum */}
      <div
        class="relative border-b border-border flex flex-col"
        style={{ height: `${plotHeight() + SCALE_H}px`, 'min-height': `${plotHeight() + SCALE_H}px` }}
      >
        <div class="relative shrink-0" style={{ height: `${plotHeight()}px` }}>
        <canvas
          ref={spectrumRef!}
          class={`absolute inset-0 w-full h-full ${surfaceCursor()}`}
          style={{ 'touch-action': 'pan-y' }}
          onMouseDown={handleSpectrumMouseDown}
          onMouseMove={handleSpectrumMouseMove}
          onMouseUp={handleSpectrumMouseUp}
          onMouseLeave={handleMouseLeave}
          // onDblClick={handleSpectrumDblClick}
          onTouchStart={handleSpectrumTouchStart}
          onTouchMove={handleSpectrumTouchMove}
          onTouchEnd={handleSpectrumTouchEnd}
        />

        {/* Range-select drag overlay */}
        <Show when={dragRect() !== null}>
          <div
            class="absolute top-0 bottom-0 pointer-events-none z-20
                   bg-[var(--sdr-accent)]/10 border-x border-[var(--sdr-accent)]/40"
            style={dragRect()!}
          />
        </Show>

        {/* Zoom reset badge */}
        <Show when={store.spectrumZoom()[0] > 0 || store.spectrumZoom()[1] < 1}>
          <button
            class="absolute top-1.5 right-2 z-10 px-1.5 h-5
                   hidden md:flex items-center text-[9px] font-mono rounded-sm
                   border border-[var(--sdr-accent)] text-[var(--sdr-accent)]
                   hover:bg-[var(--sdr-accent)]/10 transition-colors"
            title="Reset zoom"
            onClick={() => engine.resetSpectrumZoom()}
          >
            ×zoom
          </button>
        </Show>

        {/* ── Toolbar buttons ───────────────────────────────────── */}
        <div class="hidden md:contents">

        {/* Peak hold */}
        <button class={btnClass(store.spectrumPeakHold())}
          style={{ top: '6px', left: '28px' }} title="Peak hold"
          onClick={() => engine.setSpectrumPeakHold(!store.spectrumPeakHold())}>
          <svg viewBox="0 0 14 10" fill="none" class="w-3.5 h-2.5">
            <polyline points="0,9 3,5 5,7 7,2 9,6 11,4 14,9"
              stroke="currentColor" stroke-width="1.2"
              stroke-linejoin="round" stroke-linecap="round"/>
            <line x1="0" y1="1" x2="14" y2="1"
              stroke="currentColor" stroke-width="1"
              stroke-dasharray="2 1.5" opacity="0.7"/>
          </svg>
        </button>

        {/* Signal fill: off → solid → palette gradient (default, unhighlighted) */}
        <button
          class={btnClass(store.spectrumSignalFill() === 'solid')}
          style={{ top: '6px', left: '60px' }}
          title={`Signal fill: ${store.spectrumSignalFill()}${store.spectrumSignalFill() === 'gradient' ? ' (default)' : ''} — click to cycle`}
          onClick={nextFill}>
          <SignalFillIcon mode={store.spectrumSignalFill()} />
        </button>

        {/* Pause */}
        <button class={btnClass(store.spectrumPaused())}
          style={{ top: '6px', left: '92px' }}
          title={store.spectrumPaused() ? 'Resume' : 'Freeze spectrum'}
          onClick={() => engine.setSpectrumPaused(!store.spectrumPaused())}>
          <svg viewBox="0 0 14 14" fill="none" class="w-3.5 h-3.5">
            <rect x="2"   y="2" width="3.5" height="10" rx="0.8" fill="currentColor"/>
            <rect x="8.5" y="2" width="3.5" height="10" rx="0.8" fill="currentColor"/>
          </svg>
        </button>

        {/* Averaging */}
        <button class={btnClass(store.spectrumAveraging() !== 'fast')}
          style={{ top: '6px', left: '124px' }}
          title={`Averaging: ${store.spectrumAveraging()} — click to cycle`}
          onClick={nextAvg}>
          <span class="text-[10px] font-mono font-bold leading-none">
            {store.spectrumAveraging()[0].toUpperCase()}
          </span>
        </button>

        {/* Noise floor */}
        <button class={btnClass(store.spectrumNoiseFloor())}
          style={{ top: '6px', left: '156px' }} title="Noise floor"
          onClick={() => engine.setSpectrumNoiseFloor(!store.spectrumNoiseFloor())}>
          <svg viewBox="0 0 14 10" fill="none" class="w-3.5 h-2.5">
            <polyline points="0,7 2,8 4,6.5 6,7.5 8,6 10,7 12,6.5 14,7"
              stroke="currentColor" stroke-width="1.2"
              stroke-linecap="round" stroke-linejoin="round"/>
            <line x1="0" y1="9" x2="14" y2="9"
              stroke="currentColor" stroke-width="1"
              stroke-dasharray="2 1.5" opacity="0.6"/>
          </svg>
        </button>

        {/* Range select — drag to zoom */}
        <button class={btnClass(store.spectrumRangeSelect())}
          style={{ top: '6px', left: '188px' }}
          title={store.spectrumRangeSelect() ? 'Range select: on — drag to zoom' : 'Range select: off'}
          onClick={() => store.setSpectrumRangeSelect(!store.spectrumRangeSelect())}>
          {/* Icon: bracket-style selection region with arrows pointing inward */}
          <svg viewBox="0 0 14 12" fill="none" class="w-3.5 h-3">
            <rect x="3" y="1" width="8" height="10" rx="0.5"
              stroke="currentColor" stroke-width="1.1"
              stroke-dasharray="2 1" fill="currentColor" fill-opacity="0.1"/>
            <line x1="3"  y1="6" x2="0"  y2="6" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>
            <line x1="11" y1="6" x2="14" y2="6" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>
            <polyline points="1.5,4.5 0,6 1.5,7.5" stroke="currentColor" stroke-width="1.1"
              stroke-linecap="round" stroke-linejoin="round" fill="none"/>
            <polyline points="12.5,4.5 14,6 12.5,7.5" stroke="currentColor" stroke-width="1.1"
              stroke-linecap="round" stroke-linejoin="round" fill="none"/>
          </svg>
        </button>
        </div>

        </div>

        <FrequencyScale
          resizing={scaleDragging()}
          onResizeStart={startScaleDrag}
        />
      </div>

      {/* Waterfall */}
      <div class="relative flex-1 min-h-[240px] overflow-hidden">
        <div ref={waterfallViewportRef!} class="absolute inset-0 overflow-hidden">
          <canvas
            ref={waterfallRef!}
            class={`absolute inset-0 w-full h-full ${surfaceCursor()}`}
            style={{
              'touch-action': 'pan-y',
              transform: WATERFALL_CSS_ZOOM ? waterfallTransform() : undefined,
              'transform-origin': '0 0',
              'will-change': WATERFALL_CSS_ZOOM ? 'transform' : undefined,
            }}
            onMouseDown={handleWaterfallMouseDown}
            onMouseMove={handleWaterfallMouseMove}
            onMouseUp={handleWaterfallMouseUp}
            onMouseLeave={handleMouseLeave}
            onTouchStart={handleWaterfallTouchStart}
            onTouchMove={handleWaterfallTouchMove}
            onTouchEnd={handleWaterfallTouchEnd}
          />
          {/* Sharp settled-view overlay. Unscaled, display resolution, fed by
              the worker once the CSS zoom stops moving. */}
          <canvas
            ref={waterfallDetailRef!}
            class={`absolute inset-0 w-full h-full pointer-events-none ${
              detailActive() ? 'opacity-100 transition-opacity duration-150' : 'opacity-0'
            }`}
          />
        </div>
        {/* <div class="sdr-scanlines" /> */}
        <RdsOverlay />

      </div>

      <TuningOverlay spectrumHeight={plotHeight()} scaleHeight={SCALE_H} />

      {/* One hover guide spans both canvases; the tick ribbon (z-10) covers it.
          Transform on a full-width wrapper — no layout on pointer moves. */}
      <Show when={hoverActive()}>
        <div
          class="pointer-events-none absolute inset-y-0 left-0 z-[1] w-full"
          style={{ transform: `translateX(${hoverFrac() * 100}%)`, 'will-change': 'transform' }}
        >
          <div class="h-full w-px" style={{ background: 'var(--sdr-accent)', opacity: 0.35 }} />
        </div>
      </Show>
      </div>

      {/* Mobile spectrum controls — under the waterfall on mobile */}
      <div class="md:hidden shrink-0 flex items-stretch gap-1 px-1 py-1 bg-sdr-surface border-t border-border/40">
        <button
          class={mobileBtnClass(store.spectrumPeakHold())}
          onClick={() => engine.setSpectrumPeakHold(!store.spectrumPeakHold())}
          title="Peak hold"
          aria-pressed={store.spectrumPeakHold()}
        >
          <svg viewBox="0 0 14 10" fill="none" class="w-4 h-4">
            <polyline points="0,9 3,5 5,7 7,2 9,6 11,4 14,9"
              stroke="currentColor" stroke-width="1.2"
              stroke-linejoin="round" stroke-linecap="round"/>
            <line x1="0" y1="1" x2="14" y2="1"
              stroke="currentColor" stroke-width="1"
              stroke-dasharray="2 1.5" opacity="0.7"/>
          </svg>
          <span>Peak</span>
        </button>

        <button
          class={mobileBtnClass(store.spectrumSignalFill() === 'solid')}
          onClick={nextFill}
          title={`Signal fill: ${store.spectrumSignalFill()} — tap to cycle`}
          aria-pressed={store.spectrumSignalFill() === 'solid'}
        >
          <span class="flex items-center justify-center h-4">
            <SignalFillIcon mode={store.spectrumSignalFill()} />
          </span>
          <span>Fill</span>
        </button>

        <button
          class={mobileBtnClass(store.spectrumPaused())}
          onClick={() => engine.setSpectrumPaused(!store.spectrumPaused())}
          title={store.spectrumPaused() ? 'Resume' : 'Freeze spectrum'}
          aria-pressed={store.spectrumPaused()}
        >
          <svg viewBox="0 0 14 14" fill="none" class="w-4 h-4">
            <rect x="2" y="2" width="3.5" height="10" rx="0.8" fill="currentColor"/>
            <rect x="8.5" y="2" width="3.5" height="10" rx="0.8" fill="currentColor"/>
          </svg>
          <span>{store.spectrumPaused() ? 'Resume' : 'Pause'}</span>
        </button>

        <button
          class={mobileBtnClass(store.spectrumAveraging() !== 'fast')}
          onClick={nextAvg}
          title={`Averaging: ${store.spectrumAveraging()} — tap to cycle`}
        >
          <span class="text-[13px] font-mono font-bold leading-none">
            {store.spectrumAveraging()[0].toUpperCase()}
          </span>
          <span>Avg</span>
        </button>

        <button
          class={mobileBtnClass(store.spectrumNoiseFloor())}
          onClick={() => engine.setSpectrumNoiseFloor(!store.spectrumNoiseFloor())}
          title="Noise floor"
          aria-pressed={store.spectrumNoiseFloor()}
        >
          <svg viewBox="0 0 14 10" fill="none" class="w-4 h-4">
            <polyline points="0,7 2,8 4,6.5 6,7.5 8,6 10,7 12,6.5 14,7"
              stroke="currentColor" stroke-width="1.2"
              stroke-linecap="round" stroke-linejoin="round"/>
            <line x1="0" y1="9" x2="14" y2="9"
              stroke="currentColor" stroke-width="1"
              stroke-dasharray="2 1.5" opacity="0.6"/>
          </svg>
          <span>Floor</span>
        </button>

        <button
          class={mobileBtnClass(store.spectrumRangeSelect())}
          onClick={() => store.setSpectrumRangeSelect(!store.spectrumRangeSelect())}
          title={store.spectrumRangeSelect() ? 'Range select: on — drag to zoom' : 'Range select: off'}
          aria-pressed={store.spectrumRangeSelect()}
        >
          <svg viewBox="0 0 14 12" fill="none" class="w-4 h-4">
            <rect x="3" y="1" width="8" height="10" rx="0.5"
              stroke="currentColor" stroke-width="1.1"
              stroke-dasharray="2 1" fill="currentColor" fill-opacity="0.1"/>
            <line x1="3" y1="6" x2="0" y2="6" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>
            <line x1="11" y1="6" x2="14" y2="6" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>
            <polyline points="1.5,4.5 0,6 1.5,7.5" stroke="currentColor" stroke-width="1.1"
              stroke-linecap="round" stroke-linejoin="round" fill="none"/>
            <polyline points="12.5,4.5 14,6 12.5,7.5" stroke="currentColor" stroke-width="1.1"
              stroke-linecap="round" stroke-linejoin="round" fill="none"/>
          </svg>
          <span>Range</span>
        </button>

        <Show when={zoomed()}>
          <button
            class={mobileBtnClass(false)}
            onClick={() => engine.resetSpectrumZoom()}
            title="Reset zoom"
          >
            <span class="text-[15px] leading-none">↺</span>
            <span>Reset</span>
          </button>
        </Show>
      </div>

    </div>
  );
};

// Frequency scale — zoom-aware, with signal markers and band plan overlay
const FrequencyScale: Component<{
  resizing: boolean;
  onResizeStart: (e: PointerEvent) => void;
}> = (props) => {
  let scaleBarRef!: HTMLDivElement;
  const [scaleWidth, setScaleWidth] = createSignal(0);

  onMount(() => {
    const ro = new ResizeObserver(entries => {
      setScaleWidth(entries[0]?.contentRect.width ?? scaleBarRef.offsetWidth);
    });
    ro.observe(scaleBarRef);
    setScaleWidth(scaleBarRef.offsetWidth);
    onCleanup(() => ro.disconnect());
  });

  const viewRange = () => {
    const [zs, ze] = store.spectrumZoom();
    const sr = store.sampleRate();
    const cf = store.centerFrequency();
    return {
      lo: cf + (zs - 0.5) * sr,
      hi: cf + (ze - 0.5) * sr,
      span: (ze - zs) * sr,
    };
  };

  // Round-frequency ticks: a 1 / 2 / 2.5 / 5 × 10^n major step chosen for about
  // one label per 110 px, with four minor divisions between majors. This is the
  // same algorithm ka9q_ubersdr uses, so labels land on readable frequencies
  // rather than arbitrary fractions of the viewport.
  const ticks = createMemo(() => {
    const { lo, hi, span } = viewRange();
    const width = scaleWidth();
    if (!(span > 0) || !(width > 0)) return [];

    const target = Math.max(2, Math.floor(width / 110));
    const rough = span / target;
    const power = Math.pow(10, Math.floor(Math.log10(rough)));
    const mult = [1, 2, 2.5, 5, 10].find(m => power * m >= rough) ?? 10;
    const step = power * mult;
    const minor = step / 5;

    const first = Math.ceil(lo / minor);
    const last = Math.floor(hi / minor);
    const out: Array<{ hz: number; pct: number; major: boolean; step: number }> = [];
    for (let i = first; i <= last; i++) {
      const hz = i * minor;
      out.push({
        hz,
        pct: ((hz - lo) / span) * 100,
        major: i % 5 === 0,
        step,
      });
    }
    return out;
  });

  // Pick the unit from the frequency and the decimals from the major step, so a
  // 2.5 kHz step shows 132.0025 MHz rather than repeating a rounded label.
  const formatScaleFreq = (hz: number, step: number): string => {
    const abs = Math.abs(hz);
    const unit = abs >= 1e9 ? 1e9 : abs >= 1e6 ? 1e6 : abs >= 1e3 ? 1e3 : 1;
    const unitName = unit === 1e9 ? 'GHz' : unit === 1e6 ? 'MHz' : unit === 1e3 ? 'kHz' : 'Hz';
    const unitStep = step / unit;
    let decimals = 0;
    while (decimals < 4 && Math.abs(Number(unitStep.toFixed(decimals)) - unitStep) > 1e-9) {
      decimals++;
    }
    return `${(hz / unit).toFixed(decimals)} ${unitName}`;
  };

  // Bookmark signal markers visible within the zoom viewport.
  const visibleMarkers = () => {
    const { lo, hi, span } = viewRange();
    if (!(span > 0)) return [];
    return store.signalMarkers()
      .filter(hz => hz >= lo && hz <= hi)
      .map(hz => ({ hz, pct: ((hz - lo) / span) * 100 }));
  };

  const tunedPct = () => {
    const { lo, hi, span } = viewRange();
    const hz = store.displayTunedFrequency();
    if (!(span > 0) || hz < lo || hz > hi) return null;
    return ((hz - lo) / span) * 100;
  };

  const labelShift = (pct: number) =>
    pct < 4 ? 'translateX(0)' : pct > 96 ? 'translateX(-100%)' : 'translateX(-50%)';

  return (
    <div
      ref={scaleBarRef!}
      class={`group relative z-10 h-[26px] shrink-0 bg-sdr-base border-t
              select-none touch-none cursor-ns-resize pointer-events-auto
              transition-colors
              ${props.resizing
                ? 'bg-sdr-active border-t-[var(--sdr-accent)]'
                : 'border-border/50 hover:bg-sdr-hover hover:border-t-[var(--sdr-accent)]'}`}
      onPointerDown={props.onResizeStart}
      title="Drag to resize the spectrum"
    >
      {/* Splitter grip on the boundary line. */}
      <div
        class={`absolute left-1/2 top-0 -translate-x-1/2 -translate-y-1/2
                w-10 h-[3px] rounded-full pointer-events-none transition-colors
                ${props.resizing ? 'bg-[var(--sdr-accent)]' : 'bg-border group-hover:bg-[var(--sdr-accent)]'}`}
      />

      {/* Bookmark signal markers under the ticks and labels. */}
      <For each={visibleMarkers()}>
        {(m) => (
          <div
            class="absolute top-0 bottom-0 w-px bg-amber opacity-50"
            style={{ left: `${m.pct}%` }}
            title={formatScaleFreq(m.hz, 1)}
          />
        )}
      </For>

      <For each={ticks()}>
        {(t) => (
          <>
            <div
              class="absolute top-0 w-px"
              style={{
                left: `${t.pct}%`,
                height: t.major ? '9px' : '5px',
                background: t.major
                  ? 'var(--color-text-secondary, rgba(200,200,200,0.9))'
                  : 'rgba(150,150,150,0.5)',
              }}
            />
            <Show when={t.major}>
              <span
                class="absolute top-[12px] text-[10px] font-mono leading-none whitespace-nowrap"
                style={{
                  left: `${t.pct}%`,
                  transform: labelShift(t.pct),
                  color: 'var(--color-text-secondary, rgba(200,200,200,0.9))',
                }}
              >
                {formatScaleFreq(t.hz, t.step)}
              </span>
            </Show>
          </>
        )}
      </For>

      {/* Tuned-frequency pip, matching the magenta tuner dial. */}
      <Show when={tunedPct() !== null}>
        <div
          class="absolute top-0 left-0 w-full"
          style={{ transform: `translateX(${tunedPct()}%)`, 'will-change': 'transform' }}
        >
          <div
            class="absolute top-0 left-0 w-0 h-0 -translate-x-1/2"
            style={{
              'border-left': '4px solid transparent',
              'border-right': '4px solid transparent',
              'border-top': '7px solid #ff00ff',
            }}
          />
        </div>
      </Show>
    </div>
  );
};

// RDS data overlay — shown in WFM mode when RDS data is available
const RdsOverlay: Component = () => {
  const isWfm = () => store.mode() === 'wfm';
  const hasData = () => store.rdsPs() || store.rdsRt();
  const synced = () => store.rdsSynced();

  return (
    <Show when={isWfm()}>
      <div class={`absolute bottom-2 left-2 pointer-events-none z-10
                  bg-black/40 border border-white/10 rounded px-2 py-1.5
                  max-w-[340px] flex items-start gap-2 ${!store.sidebarOpen() ? 'md:hidden' : ''}`}>
        <div class={`text-[12px] font-bold font-mono leading-none mt-px select-none shrink-0
                     ${synced() ? 'text-white opacity-90' : 'text-text-muted opacity-40'}`}
             style={{ "letter-spacing": "0.5px" }}>
          RDS
        </div>
        <Show when={hasData() || synced()}>
          <div class="min-w-0">
            <Show when={store.rdsPs()}>
              <div class="text-[14px] font-mono font-bold text-white tracking-wider leading-tight">
                {store.rdsPs()}
              </div>
            </Show>
            <Show when={store.rdsRt()}>
              <div class="text-[10px] font-mono text-white/80 leading-tight mt-0.5 truncate">
                {store.rdsRt()}
              </div>
            </Show>
            <Show when={store.rdsPty() || store.rdsPi() || synced()}>
              <div class="text-[9px] font-mono text-white/60 mt-0.5 flex gap-2">
                <Show when={store.rdsPty()}>
                  <span>{store.rdsPty()}</span>
                </Show>
                <Show when={store.rdsPi()}>
                  <span class="opacity-70">PI:{store.rdsPi()}</span>
                </Show>
              </div>
            </Show>
            <Show when={store.rdsClock()}>
              <div class="text-[9px] font-mono text-white/50 mt-0.5">
                {store.rdsClock()}
              </div>
            </Show>
          </div>
        </Show>
      </div>
    </Show>
  );
};

export default WaterfallDisplay;
