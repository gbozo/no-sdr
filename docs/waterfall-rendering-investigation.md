# Waterfall / spectrum renderer investigation

Comparative notes for reworking the no-sdr waterfall, with an eye toward WebGL.

Sources inspected (2026-12-07):

| Project | Repo | Commit |
|---|---|---|
| ka9q_ubersdr | `madpsy/ka9q_ubersdr` | `022333e6b0a3f695d317fc8547b047da86818ee9` |
| PhantomSDR-Plus | `sv1btl/PhantomSDR-Plus` | `3665cbbb3c0a4a46d50a482149f50e7a91149831` |

---

## TL;DR

- **Ubersdr uses no WebGL for its main display.** Both spectrum and waterfall are Canvas 2D. Its waterfall is an **offscreen ring buffer**; the visible canvas is repainted from one or two contiguous slices. It relies on a **composited CSS transform** to smooth-scroll each new row over the interval until the next frame. Its optional 3D view (DSS) is also Canvas 2D.
- **PhantomSDR-Plus uses Canvas 2D for the primary waterfall and spectrum**, but has an **optional WebGL2 3D terrain** view. Its 3D renderer is the most relevant WebGL reference: a circular `RG8UI` history texture, a per-row FFT-range texture (`RG32F`), and a vertex shader that reprojects every historical row into the current zoom/pan window.
- For no-sdr, the highest-value first step is **not** WebGL: replace the current self-blit worker loop with an **offscreen ring buffer + smooth row scroll + per-row view metadata**. That fixes tearing/judder and makes zoom/pan cheap. If we then want 3D or very large/high-DPR displays, add a WebGL2 renderer behind a renderer interface, reusing the same data contract.

---

## 1. Ubersdr

### 1.1 Data path

- Server frames arrive on a spectrum connection; React is deliberately bypassed.
- Frame handler only stores `bins`, the view (`centre`, `span`) the bins were taken in, and marks the surface dirty.
- The draw loop is a `requestAnimationFrame` loop with an optional FPS cap and a measured display period; it paints when there is a frame or when view/overlay changed.
- `binsToPixels()` collapses FFT bins onto canvas columns by taking the **maximum** bin in each column range (`static/v2/src/lib/spectrumTrace.js`).

### 1.2 Waterfall: offscreen ring buffer

`static/v2/src/components/SpectrumView.jsx`, `drawWaterfall()`:

- A dedicated offscreen canvas is the history ring (`g.ring`, `g.ringCtx`, `g.ringHead`, `g.ringHeight`).
- Each committed row:
  - is built as a **1-pixel-high `ImageData`** with the palette LUT (`createImageData(pxW, 1)`);
  - is written at `ringHead = (ringHead - 1 + H) % H`; time therefore runs downward through increasing indices and wraps once.
  - `rowHeight` (default **2 device px**, configurable) is applied by repeating the same row several times.
- The visible canvas is then repainted from the ring in destination order with `ringSlices(head, height, rows)`, which returns one or two `{sy, sh, dy}` runs. This is **O(width × visible rows)** per frame and, unlike `drawImage(canvas, 0, 1)`, never resamples the existing bitmap.
- History is kept **taller than the pane** (`ringHeightFor`), so shrinking/growing the layout does not reveal a black band. A width change horizontally rescales the kept rows (`ringKeepsHistory` + `drawImage` scaling); a height change copies rows without loss.
- Time labels live in a separate layer from the ring, so they are not smeared or shifted by pan/resize.
- Smooth scrolling: after painting the new row, the visible canvas is translated up by exactly one row (`scrollRow`) over the predicted time until the next row. This is a **composited transform**, not a repaint. The interval is predicted by `smoothInterval()` (`static/v2/src/lib/waterfallRing.js`), damping jitter but adopting genuine rate changes (zoom) after two agreeing samples.
- `panTransform()` handles view changes: pure pans are rounded to whole pixels and carry the rounding debt forward; zooms are a one-off horizontal rescale; non-overlapping views drop the history.
- Why the ring: the comments explicitly call out avoiding cumulative resampling artefacts from scrolling a canvas onto itself.

Relevant files:

- `static/v2/src/components/SpectrumView.jsx` — `drawWaterfall()`, `drawSpectrum()`, ring allocation, frame loop.
- `static/v2/src/lib/waterfallRing.js` — `ringSlices`, `ringHeightFor`, `smoothInterval`, `panTransform`, `ringKeepsHistory`.
- `static/v2/src/lib/spectrumTrace.js` — `binsToPixels`, `paletteGradients`, dB scale.
- `static/v2/src/lib/waterfallTimes.js` — time marks.

### 1.3 Spectrum

- Canvas 2D, one canvas; no WebGL.
- Trace is drawn from the max-collapsed bins.
- Fill and stroke use **vertical palette gradients** built from the same palette as the waterfall (`paletteGradients`), with a `TRACE_FLOOR` so dark palette ends stay visible.
- Peak hold decays in **dB per second**, not per frame, and is reprojected with the view (`alignPeakHold`) so a pan doesn't strand the held trace.
- dB grid, labels, passbands, VFO washes, hover band, ghost band, markers and time marks are overlay layers drawn after the trace/fill. Overlays do not go into the history ring.
- Gradients are cached by palette/contrast/height; text and colours are read from CSS custom properties (theme-aware).

### 1.4 Optional 3D terrain (DSS)

- `static/v2/src/lib/dss.js`: a perspective stack of recent rows drawn as a receding trapezoid.
- Deliberately **Canvas 2D**, not WebGL: each row is one path filled with a horizontal gradient and stroked, about 3 calls per row (~300 for 96 rows), not one quad per column.
- Height uses a bounded ~45 dB aperture, linear curve, and a floor margin; nearest rows occlude farther rows, which is what creates depth.
- This is a different view from the heat map; both can be shown together.

### 1.5 Performance techniques worth stealing

- Ring buffer instead of self-blit.
- Smooth scroll via transform, with a predicted row interval.
- Per-row commit gated by rAF and speed cap; no React re-render.
- Keep overlays (time marks, axis, markers) outside the scrolling bitmap.
- Cache gradients and palette LUTs; reuse ImageData.
- Preserve history across resize; rescale only when width changes.
- Predict/absorb frame-rate changes during zoom instead of averaging them into a permanent lag.

---

## 2. PhantomSDR-Plus

### 2.1 Primary waterfall: Canvas 2D, self-blit

`frontend/src/waterfall.js`:

- `drawSpectrogram()` is a single rAF loop. It pops one frame from a small Denque queue (capacity 10) per animation frame; if the queue is empty it just re-arms. A draw-loop active flag prevents duplicate loops after reconnect.
- `drawWaterfall()`:
  - shifts the existing canvas up by **one integer pixel** with
    `drawImage(canvas, 0, 1, w, h-1, 0, 0, w, h-1)` — the source is snapshotted, so this is well-defined and pixel-identical to a buffered copy while using one blit instead of two;
  - paints the new row at the bottom with `putImageData`.
- `drawWaterfallLine()`:
  - reuses a width-keyed `ImageData` (`_lineImg`) instead of allocating per row;
  - maps each output column to the nearest input bin (`Math.floor(i * (arr.length - 1) / (width - 1))`);
  - writes RGBA from the 256-entry `colormap`.
- `transformValue()` applies min/max levels, auto-adjust remap and colour shift before the waterfall line is drawn.
- Resize: a resize callback copies the canvas into a temporary canvas, scales it back, and redoes graduation/band-plan canvases.
- History for redraw: `drawnWaterfallQueue` (4096) keeps recent rows so `redrawWaterfall()` can repaint after certain view changes. This is a logical frame queue, not a ring bitmap.

### 2.2 Spectrum: Canvas 2D, vertical colormap fill

`drawSpectrum()`:

- Keeps a temporal smoothed copy (`spectrumAlpha = 0.5`) of the levels.
- Normalized levels become `y = height - (value/255)*height`.
- Fill colour depends on the **absolute canvas row**, not the signal height: it is a vertical slice of the waterfall colormap clipped to the curve (an "UberSDR-style" rainbow fill).
- Caches the vertical gradient (`_buildSpectrumGradient`) keyed by height and colormap reference, and reuses a width×height `ImageData` (`_specImg`), avoiding the largest per-frame allocation.
- dB grid/labels drawn after the fill so they are never overwritten; labels have a dark backing for readability.
- Peak/line and other overlays drawn on top.

### 2.3 Optional WebGL2 3D waterfall

`frontend/src/lib/Waterfall3D.svelte` — the strongest WebGL reference in either project.

Data model:

- `W = 1024` frequency points, `H = 320` history rows.
- History texture: `RG8UI`, one texel per point: `[height, colour]`.
  - `height` is a sharpened, max-over-merged-bins level with a 10% temporal carry.
  - `colour` is the waterfall's own level for the bin that set the height, so a column never takes a neighbour's colour.
- Per-row FFT range texture: `RG32F`, `[l, r]` in FFT indices. Every historical row remembers the range it was recorded with.
- Palette texture: `RGBA8`, 256 entries.

Per frame:

- CPU resamples each incoming line onto W points, taking the max over merged source bins (keeps thin carriers), applies mild cross-frequency sharpening, and uploads **one row** with `texSubImage2D` (history and range textures).
- `pushLine()` only schedules a render if one is not already pending.

Vertex shader:

- Mesh is a `GX × GY` grid (`1024 × 320`).
- `sampleAt(u, age)` does `texelFetch` into the history at `(head - age) mod H`, reads that row's `[l, r]`, maps the current view's frequency `u` into the row's recorded range, and returns the quantized `[height, colour]`.
- If a row was recorded at a much wider range than the current view, it is treated as floor rather than smeared (a coarse row is not stretched into a bright band).
- Rows taper toward the back with a perspective factor; height uses a power curve; the noise floor is placed on the bottom edge; no lighting.
- Zoom/pan are just `uView` uniforms: **historical rows are reprojected exactly, with no bitmap resampling**.

Fragment shader:

- Uses the waterfall's own palette texture (`texelFetch` by level), so the 3D view and heat map share colours exactly.
- No lighting, fade, grid or lift.

Rendering:

- `webgl2` context with `antialias: false`, `alpha: false`, `preserveDrawingBuffer: true` (video recorder).
- `NEAREST` textures for history/range (exact texel reads), `LINEAR` palette wrap.
- Depth test enabled; one `drawElements` for the mesh.
- Resize via `ResizeObserver`; DPR capped at 2.
- Graceful fallback text if WebGL2 is unavailable.
- CPU picking maps a pointer back to a row and frequency for hover.

Why it matters for no-sdr:

- A single history texture can serve both a **flat 2D heat map** and the **3D terrain**, with the same upload path.
- Per-row range metadata removes the need to resample the history bitmap on zoom/pan.
- A palette texture gives exact palette fidelity without a CPU LUT loop for every pixel.
- Upload is one R8 row per FFT frame, not a full-canvas blit or a full-height repaint.

---

## 3. Side-by-side

| Concern | Ubersdr | PhantomSDR-Plus | no-sdr today |
|---|---|---|---|
| Primary waterfall | Canvas 2D, offscreen ring | Canvas 2D, self-blit 1 px | OffscreenCanvas in Worker, self-blit 1 px |
| History direction | Ring written at decrementing index; visible from 1–2 slices | Canvas scrolls itself up, new row bottom | Canvas scrolls itself up, new row top |
| Smooth scroll | CSS transform over predicted next-row interval | No (1 px jump per frame) | No (1 px jump per frame) |
| Resize history | Kept; horizontal rescale on width change | Copied/rescaled; separate redraw queue | Prefill from main-thread frame buffer |
| Zoom/pan history | `panTransform`: shift/scale bitmap; carry rounding | 2D: not explicitly reprojected; 3D: per-row `[l,r]` reprojects in shader | `set-zoom` clears, then worker prefills from latest N frames |
| Row height | Default 2 device px, configurable | 1 device px per rAF | 1 device px per FFT frame |
| Colour mapping | Palette LUT; `contrast` gamma | LUT + min/max/auto-level remap | Palette LUT; `gamma` |
| Spectrum | Canvas 2D, gradient fill + trace, peak hold in dB/s | Canvas 2D, vertical colormap fill + smoothing | Separate Worker, Canvas 2D |
| 3D view | Canvas 2D perspective terrain (DSS) | **WebGL2** circular texture, per-row range | None |
| Reactivity | React bypassed for hot path | Svelte class; direct DOM | Solid bypassed; Worker |
| Threading | Main thread | Main thread (3D also) | Main + Worker (waterfall/spectrum) |
| Hidden-tab handling | Optional frame-as-clock | rAF queue; stops when hidden | Worker frames continue; rendering may be throttled |

---

## 4. Current no-sdr renderer

`client/src/engine/waterfall.worker.ts`:

- Owns an `OffscreenCanvas`; on each frame:
  1. `ctx.drawImage(ctx.canvas, 0, 1)` — scroll existing bitmap down;
  2. build/rewrite a 1-pixel `ImageData` row;
  3. `putImageData(row, 0, 0)`.
- Zoom/pan: main thread sends `set-zoom`, worker clears; engine redraws from a main-thread `FftFrameBuffer` (`prefill`) using `drawImage` of frames. No per-row range metadata.
- Frame data is `Float32Array` dB (or decoded from compressed codecs).
- The worker is already the right place for pixel work; the main thread is not doing the LUT loop.

What to fix in a redo, independent of WebGL:

1. **Ring history** (ubersdr model) to remove self-blit resampling and make history robust.
2. **Smooth scroll** via transform, predicted from FFT interval.
3. **Per-row view metadata** (range/centre/span), even in 2D, to make zoom/pan correct without dropping history.
4. **Separate overlay layer** for axes, time marks, HUD, cursors.
5. **Row height and history depth** as display settings (waterfall speed already exists).
6. **Resize policy**: keep rows on height change; rescale on width change (or reproject with per-row metadata).
7. **Data contract**: include `minDb`, `maxDb`, `binCount`, and view window with every frame; optionally quantize to `Uint8` for the waterfall path only.

---

## 5. WebGL recommendation

### Verdict

- **Do not start with WebGL just to fix judder.** Ubersdr shows a Canvas 2D ring + transform scroll is enough at 10–20 Hz FFT rates and looks smooth. It is much simpler with text, fonts, theme tokens, screenshots and tests.
- **Do consider WebGL2 if any of these are goals:**
  - 3D terrain / perspective waterfall;
  - very large or high-DPR canvases (4K, DPR 2–3) where per-frame `putImageData`/`drawImage` costs matter;
  - 60 fps continuous motion independent of FFT rate;
  - zoom/pan of long history without bitmap resampling;
  - future GPU effects (persistence, interpolation, per-row gain, waterfall "peaks").
- If WebGL is added, use PhantomSDR+'s model, not a naive full-canvas texture upload:
  - `RG8UI` history texture (`W × H`), one `texSubImage2D` row per FFT frame;
  - per-row `RG32F` `[l, r]` texture;
  - palette `RGBA8` texture;
  - one full-screen quad for flat 2D (fragment shader does row lookup + palette), or the mesh for 3D;
  - `uView` uniform for zoom/pan; `uHead`/scroll offset for smooth motion;
  - `NEAREST` on history, `LINEAR` on palette;
  - `antialias: false` for 3D mesh; handle `webglcontextlost` and fall back to the 2D renderer.

### Suggested layered design

```
SpectrumRenderer (Canvas2D, existing)
WaterfallRenderer interface
  ├─ Canvas2DRingRenderer   // first milestone, no WebGL
  └─ WebGL2WaterfallRenderer
       ├─ flat heat map quad
       └─ optional 3D terrain mesh
Overlay layer (DOM/Canvas2D): axes, markers, time marks, HUD, cursor
```

Data contract:

```ts
interface WaterfallFrame {
  bins: Float32Array;   // dB, full span
  minDb: number;
  maxDb: number;
  viewStart: number;    // 0..1 of the frame's bin span
  viewEnd: number;
  timestampMs: number;
}
```

- 2D ring quantizes to palette indices per row on the CPU (worker).
- WebGL uploads R8 palette indices or normalized levels; palette lives on the GPU.
- If the server later sends band-limited/decimated frames, `viewStart/viewEnd` + per-row ranges keep zoom/pan exact.

### Milestones

1. Ring-buffer Canvas 2D renderer in the worker; smooth transform scroll; preserve history on resize; per-row view metadata.
2. Correct zoom/pan history: 2D shift/rescale with rounding debt (ubersdr) or full per-row reprojection.
3. Overlay separation (axis, time marks, markers, HUD) and tests for slice/wrap/resize maths.
4. Benchmark at 1000/2000/4000 px widths, DPR 1/2, 15/30/60 fps, 1024/4096 bins.
5. Optional WebGL2 flat renderer behind a runtime feature flag; compare CPU, frame time, memory, context-loss recovery.
6. Optional 3D terrain from the same history texture (port PhantomSDR+ shader ideas, not the whole UI).

### Risks

- WebGL context loss (mobile/backgrounding) needs a full fallback path.
- Text/axis rendering in WebGL is worse than Canvas2D/DOM; keep overlays out of the GL canvas.
- `putImageData` cost in Firefox has been observed to scale with the whole canvas, not the touched row (ubersdr comment). Ring size and row writes should be benchmarked there specifically.
- `preserveDrawingBuffer` and readback for screenshots/recording can change performance; only enable when needed.
- Palette/theme changes must invalidate GPU textures and any cached gradients.
- Antialiasing on a dense terrain mesh blends palette colours; keep it off.

---

## 6. Concrete ideas to reuse

From ubersdr:

- `ringSlices()` / ring allocation / `ringHeightFor()`.
- `smoothInterval()` and `scrollRow()` (transform-based interpolation).
- `panTransform()` rounding-debt model for pans.
- `binsToPixels()` max-collapse.
- `paletteGradients()` + cached gradients for spectrum fill.
- Peak hold decay in dB/s and view-aligned peak hold.
- Keep time marks and axis out of the scrolling bitmap.
- Optional DSS canvas terrain if we want 3D without WebGL.

From PhantomSDR-Plus:

- Reuse `ImageData` and cached vertical spectrum gradients.
- Cached colormap-derived gradient and max-over-bins remap for spectrum fill.
- WebGL2 `RG8UI` history + `RG32F` per-row range + palette texture.
- Shader-side reprojection for zoom/pan.
- Single `texSubImage2D` row upload per frame; render loop decoupled from data rate.
- Explicit WebGL2 fallback message and capability detection.
