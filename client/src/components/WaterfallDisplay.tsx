// ============================================================
// node-sdr — Waterfall + Spectrum Component
// ============================================================

import { Component, onMount, onCleanup, Show, createSignal, For, createEffect, createMemo } from 'solid-js';
import { engine } from '../engine/sdr-engine.js';
import { store } from '../store/index.js';
import { DEMOD_MODES, MIN_SPECTRUM_ZOOM_SPAN } from '~/shared';
import MarkerBar, { MARKER_BAR_HEIGHT } from './MarkerBar.js';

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
  let spectrumRef!: HTMLCanvasElement;
  let containerRef!: HTMLDivElement;
  let tuneOverlayRef!: HTMLCanvasElement;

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
  // 'finetune': mouse drag adjusts frequency by small steps from the base offset
  const [tuneMode,        setTuneMode]        = createSignal<'finetune' | null>(null);
  // Offset (Hz from center) at the moment the mouse button went down
  const [tuneBaseOffset,  setTuneBaseOffset]  = createSignal(0);
  // clientX at the moment the mouse button went down (for delta computation)
  const [tuneBaseX,       setTuneBaseX]       = createSignal(0);
  // Whether the mousedown landed inside the filter passband (for nudge-on-click)
  const [tuneInsideBand,  setTuneInsideBand]  = createSignal(false);
  // Clicked Hz at mousedown (for inside-band nudge direction)
  const [tuneClickHz,     setTuneClickHz]     = createSignal(0);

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

  // Seek-back scrub
  const [seekOffset, setSeekOffset] = createSignal(0);
  const [bufferCount, setBufferCount] = createSignal(0);

  // Waterfall drag-to-scrub state
  // mousedown starts potential scrub; only activates after vertical threshold
  let scrubAnchorY: number | null = null;        // clientY at mousedown
  let scrubAnchorX: number | null = null;        // clientX at mousedown (to detect freq-click intent)
  let scrubAnchorOffset = 0;                     // seekOffset value at drag start
  const [isScrubbing, setIsScrubbing] = createSignal(false); // true once vertical threshold crossed

  // Mobile history lever: a physical fader on the waterfall's right edge.
  // Touching the waterfall itself scrolls the page on mobile, so this is the
  // only scrub control there.
  let leverRef: HTMLDivElement | undefined;
  let leverDragging = false;
  const LEVER_TRACK_TOP = 12;
  const LEVER_TRACK_H = 136;
  const LEVER_HANDLE_H = 18;
  const leverTop = () => {
    const total = bufferCount();
    const pct = total > 0 ? 1 - seekOffset() / total : 1;
    return LEVER_TRACK_TOP + pct * LEVER_TRACK_H - LEVER_HANDLE_H / 2;
  };
  const setLeverFromY = (clientY: number) => {
    if (!leverRef || bufferCount() <= 0) return;
    const rect = leverRef.getBoundingClientRect();
    const pct = Math.max(
      0,
      Math.min(1, (clientY - rect.top - LEVER_TRACK_TOP) / LEVER_TRACK_H),
    );
    setSeekOffset(Math.round((1 - pct) * bufferCount()));
  };
  const handleLeverDown = (e: PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    leverDragging = true;
    setIsScrubbing(true);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    setLeverFromY(e.clientY);
  };
  const handleLeverMove = (e: PointerEvent) => {
    if (!leverDragging) return;
    e.preventDefault();
    setLeverFromY(e.clientY);
  };
  const handleLeverUp = (e: PointerEvent) => {
    if (!leverDragging) return;
    leverDragging = false;
    setIsScrubbing(false);
    try {
      (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    } catch {
      /* already released */
    }
  };

  // Tune indicator overlay — drawn on a separate transparent canvas layered over the waterfall.
  // Redraws reactively whenever tune offset, bandwidth, sample rate, or zoom changes.
  // This avoids compositing artefacts on the worker-owned waterfall canvas.
  createEffect(() => {
    const canvas = tuneOverlayRef;
    if (!canvas) return;

    const tuneOffset  = store.tuneOffset();
    const bandwidth   = store.bandwidth();
    const sampleRate  = store.sampleRate();
    const sideband    = DEMOD_MODES[store.mode()]?.sideband ?? 'both';
    const [zs, ze]    = store.spectrumZoom();
    const decoderMode = store.decoderMode();
    const decoderWindow = store.decoderWindow();
    const centerFrequency = store.centerFrequency();
    // ACARS AFC moves the actual capture/demod centre off the dial.
    const acarsAfc = decoderMode === 'acars' ? (store.acarsStatus().afcHz ?? 0) : 0;

    const w = canvas.offsetWidth;
    const h = canvas.offsetHeight;
    if (w < 1 || h < 1) return;

    canvas.width  = w;
    canvas.height = h;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.clearRect(0, 0, w, h);

    // Compute center pixel and passband edges (zoom-aware). SSB places the
    // dial/carrier at one edge; AM/FM/CW stay symmetric around the dial.
    const viewSpan   = ze - zs;
    const normFull   = (tuneOffset / sampleRate) + 0.5;
    const normZoomed = (normFull - zs) / viewSpan;
    const centerX    = normZoomed * w;
    const bwPx       = ((bandwidth / sampleRate) / viewSpan) * w;
    let left: number;
    let right: number;
    if (sideband === 'upper') {
      left = centerX;
      right = centerX + bwPx;
    } else if (sideband === 'lower') {
      left = centerX - bwPx;
      right = centerX;
    } else {
      left = centerX - bwPx / 2;
      right = centerX + bwPx / 2;
    }

    // Bandwidth edge lines (yellow-ish, matching spectrum.ts)
    ctx.strokeStyle = 'rgba(255, 0, 255, 0.95)';
    ctx.lineWidth   = 1;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(left,  0); ctx.lineTo(left,  h);
    ctx.moveTo(right, 0); ctx.lineTo(right, h);
    ctx.stroke();

    // Centre dashed line — electric magenta, sparse
    ctx.strokeStyle = 'rgba(255, 0, 255, 0.9)';
    ctx.lineWidth   = 1;
    ctx.setLineDash([3, 9]);
    ctx.beginPath();
    ctx.moveTo(centerX, 0);
    ctx.lineTo(centerX, h);
    ctx.stroke();
    ctx.setLineDash([]);

    // Wide acquisition window: the ACARS AFC can find a carrier anywhere in
    // this band, so the operator does not need to fine-tune the dial.
    const captureBw = decoderWindow?.captureBandwidthHz ?? 0;
    if (decoderMode && decoderWindow && captureBw > 0 && sampleRate > 0) {
      const xOfOffset = (offset: number) =>
        ((((offset / sampleRate) + 0.5) - zs) / viewSpan) * w;
      const half = captureBw / 2;
      const captureCenter = decoderWindow.dialHz + acarsAfc;
      const ca = xOfOffset(captureCenter - half - centerFrequency);
      const cb = xOfOffset(captureCenter + half - centerFrequency);
      const capLeft = Math.min(ca, cb);
      const capRight = Math.max(ca, cb);
      if (capRight >= 0 && capLeft <= w) {
        ctx.fillStyle = 'rgba(74, 163, 255, 0.05)';
        ctx.fillRect(capLeft, 0, capRight - capLeft, h);
        ctx.strokeStyle = 'rgba(120, 205, 255, 0.5)';
        ctx.lineWidth = 1;
        ctx.setLineDash([5, 5]);
        ctx.strokeRect(capLeft + 0.5, 0.5, Math.max(0, capRight - capLeft - 1), h - 1);
        ctx.setLineDash([]);
        ctx.fillStyle = 'rgba(150, 215, 255, 0.85)';
        ctx.font = '9px monospace';
        ctx.fillText(
          `CAPTURE ${(captureBw / 1000).toFixed(0)} kHz`,
          Math.max(2, capLeft + 4),
          12,
        );
      }
    }

    // Exact RF window consumed by the active digital decoder. This can be
    // wider or offset from the demodulator passband (e.g. an FT8 USB window).
    if (decoderMode && decoderWindow && sampleRate > 0) {
      const xOfOffset = (offset: number) =>
        ((((offset / sampleRate) + 0.5) - zs) / viewSpan) * w;
      const a = xOfOffset(decoderWindow.window.startHz + acarsAfc - centerFrequency);
      const b = xOfOffset(decoderWindow.window.endHz + acarsAfc - centerFrequency);
      const decoderLeft = Math.min(a, b);
      const decoderRight = Math.max(a, b);

      if (decoderRight >= 0 && decoderLeft <= w) {
        ctx.fillStyle = 'rgba(74, 163, 255, 0.13)';
        ctx.fillRect(decoderLeft, 0, decoderRight - decoderLeft, h);

        ctx.strokeStyle = 'rgba(120, 205, 255, 0.9)';
        ctx.lineWidth = 1;
        ctx.setLineDash([]);
        ctx.beginPath();
        ctx.moveTo(decoderLeft, 0);
        ctx.lineTo(decoderLeft, h);
        ctx.moveTo(decoderRight, 0);
        ctx.lineTo(decoderRight, h);
        ctx.stroke();

        const decoderCenter = (decoderLeft + decoderRight) / 2;
        ctx.strokeStyle = 'rgba(74, 163, 255, 0.7)';
        ctx.setLineDash([2, 4]);
        ctx.beginPath();
        ctx.moveTo(decoderCenter, 0);
        ctx.lineTo(decoderCenter, h);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }
  });

  onMount(() => {
    engine.attachCanvases(waterfallRef, spectrumRef);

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
      // Now the worker has real canvas dimensions — safe to send buffered history
      engine.flushPendingHistory();
      updateScrollable();
    });

    // Poll buffer count so the scrub range max stays current
    const bufferPoll = setInterval(() => setBufferCount(engine.fftBufferCount), 500);

    // Attach passive:false for wheel events — touch is handled via JSX + touch-action:none CSS
    const wheelOpts = { passive: false } as AddEventListenerOptions;
    spectrumRef.addEventListener('wheel', handleSpectrumWheel as EventListener, wheelOpts);
    waterfallRef.addEventListener('wheel', handleWaterfallWheel as EventListener, wheelOpts);

    // Global mouseup catches releases outside the waterfall canvas during a scrub drag
    const handleGlobalMouseUp = (e: MouseEvent) => {
      if (e.button !== 0) return;
      const wasScrubbing = isScrubbing();
      if (wasScrubbing || scrubAnchorY !== null) {
        scrubAnchorY = null;
        scrubAnchorX = null;
        setIsScrubbing(false);
        // Do NOT tune on out-of-canvas release — user was scrolling
      }
    };
    // Global mousemove continues scrub when cursor leaves the canvas bounds
    const handleGlobalMouseMove = (e: MouseEvent) => {
      if (scrubAnchorY === null) return;
      const dy = e.clientY - scrubAnchorY;
      const dx = Math.abs(e.clientX - (scrubAnchorX ?? e.clientX));
      if (!isScrubbing() && Math.abs(dy) >= SCRUB_THRESHOLD_PX && Math.abs(dy) > dx) {
        setIsScrubbing(true);
      }
      if (isScrubbing()) {
        const canvasH = waterfallRef?.getBoundingClientRect().height || 300;
        const framesPerPx = bufferCount() / canvasH;
        scrubAccum += -dy * framesPerPx;
        const frames = Math.trunc(scrubAccum);
        if (frames !== 0) {
          scrubAccum -= frames;
          const newOffset = Math.max(0, Math.min(bufferCount(), seekOffset() + frames));
          setSeekOffset(newOffset);
        }
        scrubAnchorY = e.clientY;
      }
    };
    document.addEventListener('mouseup', handleGlobalMouseUp);
    document.addEventListener('mousemove', handleGlobalMouseMove);

    onCleanup(() => {
      observer.disconnect();
      clearInterval(bufferPoll);
      if (plotResizeTimer !== null) {
        clearTimeout(plotResizeTimer);
        plotResizeTimer = null;
      }
      spectrumRef.removeEventListener('wheel', handleSpectrumWheel as EventListener, wheelOpts);
      waterfallRef.removeEventListener('wheel', handleWaterfallWheel as EventListener, wheelOpts);
      document.removeEventListener('mouseup', handleGlobalMouseUp);
      document.removeEventListener('mousemove', handleGlobalMouseMove);
    });
  });

  // Apply seek when offset changes
  createEffect(() => {
    engine.seekTo(seekOffset());
  });

  // ---- Frequency helpers ----

  const xFracToHz = (relX: number): number => {
    const [zs, ze] = store.spectrumZoom();
    return store.centerFrequency() + (zs + relX * (ze - zs) - 0.5) * store.sampleRate();
  };

  const freqFromEvent = (e: MouseEvent): string => {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const hz   = xFracToHz((e.clientX - rect.left) / rect.width);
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

  // ---- Spectrum mouse handlers ----

  const spectrumRelX = (e: MouseEvent): number =>
    Math.max(0, Math.min(1, (e.clientX - spectrumRef.getBoundingClientRect().left) / spectrumRef.getBoundingClientRect().width));

  const handleSpectrumMouseDown = (e: MouseEvent) => {
    e.preventDefault();
    const rx = spectrumRelX(e);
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
      const clickedOffset = Math.round(clickedHz - store.centerFrequency());
      if (isInsideFilterBand(rx)) {
        // --- Inside band: fine-tune from current position (no jump) ---
        setTuneMode('finetune');
        setTuneBaseOffset(store.tuneOffset());
        setTuneBaseX(e.clientX);
        setTuneInsideBand(true);
        setTuneClickHz(clickedHz);
      } else {
        // --- Outside band: instant tune, then fine-tune from new position ---
        engine.tune(clickedOffset);
        setTuneMode('finetune');
        setTuneBaseOffset(clickedOffset);
        setTuneBaseX(e.clientX);
        setTuneInsideBand(false);
        setTuneClickHz(clickedHz);
      }
    }
  };

  const handleSpectrumMouseMove = (e: MouseEvent) => {
    setCursorX(e.clientX);
    setCursorY(e.clientY);
    setHoverFreq(freqFromEvent(e));
    const rect = spectrumRef?.getBoundingClientRect();
    if (rect && rect.width > 0) {
      setHoverFrac((e.clientX - rect.left) / rect.width);
      setHoverActive(true);
    }
    if (isDragging()) {
      setDragEnd(spectrumRelX(e));
    } else if (panAnchor() !== null) {
      const rx = spectrumRelX(e);
      const [zs, ze] = store.spectrumZoom();
      const span = ze - zs;
      // Pan by the fraction moved (in viewport space → band space)
      pan((panAnchor()! - rx) * span);
      setPanAnchor(rx); // update anchor so pan is incremental
      engine.drawWaterfallPan();
    } else if (tuneMode() === 'finetune') {
      // Fine-tune: mouse delta * hz-per-px * fine factor = frequency nudge
      const dxPx = e.clientX - tuneBaseX();
      const deltaHz = Math.round(dxPx * fineTuneHzPerPx());
      const newOffset = tuneBaseOffset() + deltaHz;
      if (newOffset !== store.tuneOffset()) {
        engine.tune(newOffset);
      }
    }
  };

  const handleSpectrumMouseUp = async (e: MouseEvent) => {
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
      const de = spectrumRelX(e);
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

  // Mouse wheel on spectrum — zoom (vertical) or pan (Shift+wheel or horizontal)
  const handleSpectrumWheel = (e: WheelEvent) => {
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
    const rect   = spectrumRef.getBoundingClientRect();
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

  // const handleSpectrumDblClick = () => engine.resetSpectrumZoom();

  const handleMouseLeave = () => {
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
    // Cancel any in-progress fine-tune drag if mouse leaves the canvas
    if (tuneMode() !== null) {
      setTuneMode(null);
    }
  };

  // ---- Waterfall mouse handlers ----
  // Left-click (no drag): tune frequency + snap to live.
  // Left-click + vertical drag: scrub waterfall history.
  //   Drag UP   → go further back in time (seekOffset increases).
  //   Drag DOWN → come forward in time (seekOffset decreases).
  // Sensitivity: dragging the full canvas height covers the full buffer.

  const SCRUB_THRESHOLD_PX = 6; // pixels before scrub activates

  // Fractional accumulator — absorbs sub-frame pixel increments between mousemove events
  let scrubAccum = 0;

  const handleWaterfallMouseDown = (e: MouseEvent) => {
    if (e.button !== 0) return;
    scrubAnchorY = e.clientY;
    scrubAnchorX = e.clientX;
    scrubAnchorOffset = seekOffset();
    scrubAccum = 0;
    setIsScrubbing(false);
  };

  const handleWaterfallMouseMove = (e: MouseEvent) => {
    setCursorX(e.clientX);
    setCursorY(e.clientY);
    setHoverFreq(freqFromEvent(e));
    const rect = waterfallRef?.getBoundingClientRect();
    if (rect && rect.width > 0) {
      setHoverFrac((e.clientX - rect.left) / rect.width);
      setHoverActive(true);
    }

    if (scrubAnchorY === null) return;

    const dy = e.clientY - scrubAnchorY;
    const dx = Math.abs(e.clientX - (scrubAnchorX ?? e.clientX));

    // Activate scrub only if vertical movement dominates and exceeds threshold
    if (!isScrubbing() && Math.abs(dy) >= SCRUB_THRESHOLD_PX && Math.abs(dy) > dx) {
      setIsScrubbing(true);
    }

    if (isScrubbing()) {
      // Incremental model: consume per-move delta, not total displacement.
      // Sensitivity: full canvas height = full buffer. Clamped to [0, bufferCount].
      const canvasH = waterfallRef?.getBoundingClientRect().height || 300;
      const framesPerPx = bufferCount() / canvasH;
      // dy < 0 = moving up = going back in time
      scrubAccum += -dy * framesPerPx;
      const frames = Math.trunc(scrubAccum);
      if (frames !== 0) {
        scrubAccum -= frames; // keep remainder
        const newOffset = Math.max(0, Math.min(bufferCount(), seekOffset() + frames));
        setSeekOffset(newOffset);
      }
      // Update anchor to current position for next delta
      scrubAnchorY = e.clientY;
    }
  };

  const handleWaterfallMouseUp = async (e: MouseEvent) => {
    if (e.button !== 0) return;
    const wasScrubbing = isScrubbing();
    const hadAnchor = scrubAnchorY !== null;
    scrubAnchorY = null;
    scrubAnchorX = null;
    setIsScrubbing(false);

    // If no meaningful vertical drag occurred, treat as a plain frequency-click
    if (hadAnchor && !wasScrubbing) {
      const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
      engine.tune(Math.round(xFracToHz((e.clientX - rect.left) / rect.width) - store.centerFrequency()));
      if (seekOffset() > 0) setSeekOffset(0);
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

  const handleWaterfallMouseLeaveInner = (e: MouseEvent) => {
    // Cancel scrub if mouse leaves while dragging (treat as release without tune)
    scrubAnchorY = null;
    scrubAnchorX = null;
    setIsScrubbing(false);
    handleMouseLeave();
  };

  // Waterfall wheel — horizontal scroll pans, vertical scroll seeks in time
  const handleWaterfallWheel = (e: WheelEvent) => {
    e.preventDefault();
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    const rawDelta  = e.deltaMode === 1 ? e.deltaY  * 40 : e.deltaY;
    const rawDeltaX = e.deltaMode === 1 ? e.deltaX  * 40 : e.deltaX;
    // Horizontal trackpad swipe → pan frequency viewport
    if (Math.abs(rawDeltaX) > Math.abs(rawDelta)) {
      pan(rawDeltaX * 0.001 * span);
    } else {
      // Vertical scroll → seek through waterfall history
      // Scroll up (rawDelta < 0) = go back in time; scroll down = forward
      if (bufferCount() > 0) {
        const step = Math.round(rawDelta * 0.1);
        setSeekOffset(Math.max(0, Math.min(bufferCount(), seekOffset() + step)));
      } else {
        // No history yet — fall back to panning
        pan(rawDelta * 0.001 * span);
      }
    }
  };

  // ---- Touch handlers ----
  // Spectrum: 1-finger pan, 2-finger pinch-to-zoom
  // Waterfall: 1-finger pan

  let touchPanAnchor: number | null = null;       // last touch X (0-1) for 1-finger pan
  let touchPinchDist: number | null = null;       // last pinch distance in px
  let touchPinchMid:  number | null = null;       // last pinch midpoint (0-1)
  let touchTune = false;                          // mobile: touch began on the tuner dial

  const touchRelX = (t: Touch, el: HTMLElement): number => {
    const r = el.getBoundingClientRect();
    return Math.max(0, Math.min(1, (t.clientX - r.left) / r.width));
  };

  const pinchDist = (t0: Touch, t1: Touch) =>
    Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);

  const handleSpectrumTouchStart = (e: TouchEvent) => {
    if (e.touches.length === 1) {
      const relX = touchRelX(e.touches[0], e.currentTarget as HTMLElement);
      touchPinchDist = null;
      touchPinchMid  = null;

      // On phones, a touch that starts on the tuner passband adjusts the dial;
      // panning is reserved for the rest of the spectrum.
      if (window.innerWidth < 768 && isInsideFilterBand(relX)) {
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
      touchPanAnchor = relX;
      engine.beginWaterfallPan();
    } else if (e.touches.length === 2) {
      if (touchTune) {
        touchTune = false;
        setTuneMode(null);
        setTuneInsideBand(false);
      }
      touchPanAnchor = null;
      touchPinchDist = pinchDist(e.touches[0], e.touches[1]);
      const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
      touchPinchMid = ((e.touches[0].clientX + e.touches[1].clientX) / 2 - r.left) / r.width;
    }
  };

  const handleSpectrumTouchMove = (e: TouchEvent) => {
    const [zs, ze] = store.spectrumZoom();
    const span = ze - zs;
    if (touchTune && e.touches.length === 1) {
      const dxPx = e.touches[0].clientX - tuneBaseX();
      const newOffset = tuneBaseOffset() + Math.round(dxPx * fineTuneHzPerPx());
      if (newOffset !== store.tuneOffset()) engine.tune(newOffset);
      return;
    }
    if (e.touches.length === 1 && touchPanAnchor !== null) {
      const rx = touchRelX(e.touches[0], e.currentTarget as HTMLElement);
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

  const handleSpectrumTouchEnd = (e: TouchEvent) => {
    if (e.touches.length === 0) {
      const wasTuning = touchTune;
      touchTune = false;
      touchPanAnchor = null;
      touchPinchDist = null;
      touchPinchMid  = null;
      if (wasTuning) {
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
      } else {
        engine.endWaterfallPan();
      }
    } else if (e.touches.length === 1) {
      // Lifted one finger during pinch → switch to pan
      touchTune = false;
      touchPinchDist = null;
      touchPinchMid  = null;
      touchPanAnchor = touchRelX(e.touches[0], e.currentTarget as HTMLElement);
    }
  };

  const handleWaterfallTouchStart = (e: TouchEvent) => {
    if (window.innerWidth < 768) {
      // One finger scrolls the page; two fingers zoom the whole display
      // (spectrum, waterfall and the band/bookmark ribbon).
      if (e.touches.length === 2) {
        touchPinchDist = pinchDist(e.touches[0], e.touches[1]);
        const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
        touchPinchMid = ((e.touches[0].clientX + e.touches[1].clientX) / 2 - r.left) / r.width;
      } else {
        touchPinchDist = null;
        touchPinchMid = null;
      }
      return;
    }
    if (e.touches.length === 1) {
      const t = e.touches[0];
      touchPanAnchor = touchRelX(t, e.currentTarget as HTMLElement);
      // Track Y for vertical-scrub detection
      scrubAnchorY = t.clientY;
      scrubAnchorX = t.clientX;
      scrubAnchorOffset = seekOffset();
      setIsScrubbing(false);
      // Don't start a waterfall pan yet — we need to decide direction first
    }
  };

  // Touch direction lock: once committed to horizontal pan or vertical scrub,
  // stay in that mode for the duration of the touch gesture.
  let touchDirectionLocked: 'pan' | 'scrub' | null = null;
  const TOUCH_DIRECTION_THRESHOLD = 8; // px before direction is committed

  const handleWaterfallTouchMove = (e: TouchEvent) => {
    if (window.innerWidth < 768) {
      if (e.touches.length === 2 && touchPinchDist !== null && touchPinchMid !== null) {
        e.preventDefault();
        const [zs, ze] = store.spectrumZoom();
        const span = ze - zs;
        const newDist = pinchDist(e.touches[0], e.touches[1]);
        const scale = touchPinchDist / newDist;
        touchPinchDist = newDist;
        const newSpan = Math.min(1, Math.max(MIN_SPECTRUM_ZOOM_SPAN, span * scale));
        const pivot = touchPinchMid;
        const pivotFrac = zs + pivot * span;
        let ns = pivotFrac - pivot * newSpan;
        let ne = ns + newSpan;
        if (ns < 0) { ne -= ns; ns = 0; }
        if (ne > 1) { ns -= (ne - 1); ne = 1; }
        ns = Math.max(0, ns);
        ne = Math.min(1, ne);
        if (Math.abs(ne - ns - newSpan) < 0.001) engine.setSpectrumZoom(ns, ne);
      }
      return;
    }
    if (e.touches.length !== 1 || scrubAnchorY === null) return;

    const t = e.touches[0];
    const dx = t.clientX - (scrubAnchorX ?? t.clientX);
    const dy = t.clientY - scrubAnchorY;

    // Determine direction lock if not yet set
    if (touchDirectionLocked === null) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) < TOUCH_DIRECTION_THRESHOLD) return;
      touchDirectionLocked = Math.abs(dy) > Math.abs(dx) ? 'scrub' : 'pan';
      if (touchDirectionLocked === 'pan') {
        engine.beginWaterfallPan();
        touchPanAnchor = touchRelX(t, e.currentTarget as HTMLElement);
      } else {
        setIsScrubbing(true);
        // Prevent page scroll while scrubbing vertically
        e.preventDefault();
      }
    }

    if (touchDirectionLocked === 'scrub') {
      e.preventDefault();
      const canvasH = waterfallRef?.getBoundingClientRect().height || 300;
      const framesPerPx = bufferCount() / canvasH;
      scrubAccum += -dy * framesPerPx;
      const frames = Math.trunc(scrubAccum);
      if (frames !== 0) {
        scrubAccum -= frames;
        const newOffset = Math.max(0, Math.min(bufferCount(), seekOffset() + frames));
        setSeekOffset(newOffset);
      }
      scrubAnchorY = t.clientY;
    } else if (touchDirectionLocked === 'pan' && touchPanAnchor !== null) {
      const [zs, ze] = store.spectrumZoom();
      const span = ze - zs;
      const rx = touchRelX(t, e.currentTarget as HTMLElement);
      pan((touchPanAnchor - rx) * span);
      touchPanAnchor = rx;
      engine.drawWaterfallPan();
    }
  };

  const handleWaterfallTouchEnd = () => {
    if (window.innerWidth < 768) {
      touchPinchDist = null;
      touchPinchMid = null;
      return;
    }
    const wasScrubbingTouch = touchDirectionLocked === 'scrub';
    if (touchDirectionLocked === 'pan') {
      engine.endWaterfallPan();
    }
    touchPanAnchor = null;
    scrubAnchorY = null;
    scrubAnchorX = null;
    touchDirectionLocked = null;
    if (wasScrubbingTouch) setIsScrubbing(false);
  };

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
  const spectrumCursor = () => {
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

      {/* Spectrum */}
      <div
        class="relative border-b border-border flex flex-col"
        style={{ height: `${plotHeight() + SCALE_H}px`, 'min-height': `${plotHeight() + SCALE_H}px` }}
      >
        <div class="relative shrink-0" style={{ height: `${plotHeight()}px` }}>
        <canvas
          ref={spectrumRef!}
          class={`absolute inset-0 w-full h-full ${spectrumCursor()}`}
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

        {/* Hover guide — transparent vertical line under the tooltip */}
        <Show when={hoverActive()}>
          <div
            class="pointer-events-none absolute inset-y-0 z-[1] w-px"
            style={{
              left: `${hoverFrac() * 100}%`,
              background: 'var(--sdr-accent)',
              opacity: 0.35,
            }}
          />
        </Show>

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
      <div class="relative flex-1 min-h-[240px]">
        <canvas
          ref={waterfallRef!}
          class={`absolute inset-0 w-full h-full touch-pan-y md:touch-none ${
            isScrubbing() ? 'cursor-ns-resize' :
            panAnchor() !== null ? 'cursor-grabbing' :
            'cursor-crosshair'
          }`}
          onMouseDown={handleWaterfallMouseDown}
          onMouseMove={handleWaterfallMouseMove}
          onMouseUp={handleWaterfallMouseUp}
          onMouseLeave={handleWaterfallMouseLeaveInner}
          onTouchStart={handleWaterfallTouchStart}
          onTouchMove={handleWaterfallTouchMove}
          onTouchEnd={handleWaterfallTouchEnd}
        />
        {/* Tune indicator overlay — transparent canvas, pointer-events:none */}
        <canvas
          ref={tuneOverlayRef!}
          class="absolute inset-0 w-full h-full pointer-events-none"
          style={{ background: 'transparent' }}
        />

        {/* Hover guide — same line continues through the waterfall */}
        <Show when={hoverActive()}>
          <div
            class="pointer-events-none absolute inset-y-0 z-[1] w-px"
            style={{
              left: `${hoverFrac() * 100}%`,
              background: 'var(--sdr-accent)',
              opacity: 0.35,
            }}
          />
        </Show>
        {/* <div class="sdr-scanlines" /> */}
        <RdsOverlay />

        {/* Mobile history lever — the waterfall scrolls the page on touch. */}
        <Show when={bufferCount() > 0}>
          <div
            ref={(el) => { leverRef = el; }}
            class="md:hidden absolute right-1.5 top-1/2 -translate-y-1/2 z-20 h-40 w-9
                   touch-none select-none cursor-ns-resize"
            role="slider"
            aria-label="Waterfall history"
            aria-valuemin={0}
            aria-valuemax={bufferCount()}
            aria-valuenow={seekOffset()}
            title="Drag to scroll waterfall history"
            onPointerDown={handleLeverDown}
            onPointerMove={handleLeverMove}
            onPointerUp={handleLeverUp}
            onPointerCancel={handleLeverUp}
          >
            <div class="absolute left-1/2 -translate-x-1/2 top-3 bottom-3 w-1.5 rounded-full
                        bg-black/60 border border-border/60
                        shadow-[inset_0_1px_2px_rgba(0,0,0,0.8)]" />
            <div
              class={`absolute left-1/2 -translate-x-1/2 w-8 h-[18px] rounded-sm border
                      flex flex-col items-center justify-center gap-[2px] shadow-md
                      ${isScrubbing()
                        ? 'border-[var(--sdr-accent)] bg-sdr-active text-[var(--sdr-accent)]'
                        : 'border-border bg-sdr-elevated text-text-dim'}`}
              style={{ top: `${leverTop()}px` }}
            >
              <span class="block w-4 h-px bg-current opacity-70" />
              <span class="block w-4 h-px bg-current opacity-70" />
            </div>
          </div>
        </Show>

        {/* Seek position indicator — right-edge progress bar + badges */}
        <Show when={bufferCount() > 0 && seekOffset() > 0}>
          {/* Right-edge vertical progress bar showing position in history */}
          <div class="absolute right-0 top-0 bottom-0 w-1 pointer-events-none"
               style={{ background: 'rgba(0,0,0,0.35)' }}>
            <div
              class="absolute right-0 w-1 transition-none"
              style={{
                background: 'var(--sdr-accent)',
                opacity: '0.7',
                bottom: '0',
                height: `${(seekOffset() / bufferCount()) * 100}%`,
              }}
            />
          </div>

          {/* ▶ LIVE button — top-right, prominent, always visible while scrubbing */}
          <button
            class="absolute top-2 right-3
                   flex items-center gap-1.5
                   px-2.5 py-1 rounded
                   bg-black/75 border border-[var(--sdr-accent)]/60
                   text-[var(--sdr-accent)] font-mono text-[10px] font-bold tracking-widest uppercase
                   hover:bg-[var(--sdr-accent)]/15 hover:border-[var(--sdr-accent)]
                   transition-colors cursor-pointer"
            onClick={() => setSeekOffset(0)}
            title="Return to live"
          >
            {/* Filled triangle play icon */}
            <svg viewBox="0 0 8 8" class="w-2 h-2 fill-current" aria-hidden="true">
              <polygon points="0,0 8,4 0,8"/>
            </svg>
            LIVE
          </button>

          {/* Time-offset badge — bottom-right */}
          <div class="absolute bottom-2 right-3 pointer-events-none
                      px-2 py-0.5 rounded
                      bg-black/70 border border-[var(--sdr-accent)]/30">
            <span class="text-[10px] font-mono text-[var(--sdr-accent)]/70 tabular-nums">
              -{seekOffset()}s
            </span>
          </div>
        </Show>

        {/* Scrub hint — shown only when live AND buffer has frames (first visit) */}
        <Show when={bufferCount() > 0 && seekOffset() === 0 && !isScrubbing()}>
          <div class="hidden md:block absolute bottom-2 left-2 pointer-events-none
                      px-1.5 py-0.5 rounded opacity-30
                      text-[9px] font-mono text-text-muted tracking-wide uppercase">
            drag ↕ to rewind
          </div>
        </Show>
      </div>

      {/* Seek-back scrub bar removed — drag/scroll on waterfall to seek */}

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
    const hz = store.tunedFrequency();
    if (!(span > 0) || hz < lo || hz > hi) return null;
    return ((hz - lo) / span) * 100;
  };

  const labelShift = (pct: number) =>
    pct < 4 ? 'translateX(0)' : pct > 96 ? 'translateX(-100%)' : 'translateX(-50%)';

  return (
    <div
      ref={scaleBarRef!}
      class={`group relative h-[26px] shrink-0 bg-sdr-base border-t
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
          class="absolute top-0 w-0 h-0"
          style={{
            left: `${tunedPct()}%`,
            transform: 'translateX(-50%)',
            'border-left': '4px solid transparent',
            'border-right': '4px solid transparent',
            'border-top': '7px solid #ff00ff',
          }}
        />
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
