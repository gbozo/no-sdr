// ============================================================
// Marker bar layout maths
// ============================================================
// Ported from ka9q_ubersdr (GPL-3.0) static/v2/src/lib/markers.js.
// Pure functions only — MarkerBar.tsx turns these into pixels.
//
// The catalogue can hold thousands of bookmarks and dozens of band
// allocations. At full span every one of them is "visible", so the work is
// bounded in three stages: binary-search the window, sample to a density cap,
// then assign two rows and drop whatever still will not fit.

export const ROW_GAP_PX = 3;
export const MAX_MARKERS = 100;

export interface RowItem {
  x: number;
  width: number;
  row?: number;
}

/** First index whose frequency is >= target (catalogue sorted by frequency). */
export function lowerBound<T extends { frequency: number }>(sorted: T[], target: number): number {
  let lo = 0;
  let hi = sorted.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (sorted[mid].frequency < target) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export function visibleBookmarks<T extends { frequency: number }>(
  sorted: T[],
  startFreq: number,
  endFreq: number,
): T[] {
  if (!sorted || sorted.length === 0) return [];
  const i = lowerBound(sorted, startFreq);
  const out: T[] = [];
  for (let k = i; k < sorted.length && sorted[k].frequency <= endFreq; k++) out.push(sorted[k]);
  return out;
}

/**
 * Two rows. A marker takes row 0 unless it would collide, then row 1, and if it
 * fits neither it is dropped.
 *
 * `occupied` is space already claimed by an earlier layer (VFOs, the frequency
 * reference) that must not be covered. Entries need only `{ x, width, row }`;
 * they seed the rows but are never returned.
 */
export function assignRows<T extends RowItem>(items: T[], occupied: RowItem[] = []): T[] {
  const rows: Array<Array<{ x: number; width: number }>> = [[], []];
  const out: T[] = [];

  const seek = (row: Array<{ x: number }>, x: number): number => {
    let lo = 0;
    let hi = row.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (row[mid].x < x) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  };

  // Placed markers never overlap, so only the neighbours either side of the
  // insertion point can collide.
  const fits = (row: Array<{ x: number; width: number }>, item: RowItem): boolean => {
    const i = seek(row, item.x);
    const left = row[i - 1];
    const right = row[i];
    if (left && item.x - item.width / 2 - ROW_GAP_PX <= left.x + left.width / 2) return false;
    if (right && item.x + item.width / 2 + ROW_GAP_PX >= right.x - right.width / 2) return false;
    return true;
  };

  const place = (item: T): void => {
    const row = fits(rows[0], item) ? 0 : fits(rows[1], item) ? 1 : -1;
    if (row < 0) return;
    item.row = row;
    rows[row].splice(seek(rows[row], item.x), 0, item);
    out.push(item);
  };

  for (const o of occupied) {
    const r = o.row === 1 ? 1 : 0;
    rows[r].splice(seek(rows[r], o.x), 0, { x: o.x, width: o.width });
  }

  // Local bookmarks and the live satellite marker claim their space first.
  // They are yours and there are a handful; a published bookmark 3 px away
  // should be the one that gives way.
  const isTracked = (item: T) => (item as any).item?.tracked === true;
  const priority = (item: T) => {
    const source = (item as any).item?.source;
    return source === 'local' || source === 'satellite';
  };
  // The tracked satellite is the one marker that must never be dropped by
  // collision with the optional satellite roster.
  for (const item of items) {
    if (isTracked(item)) place(item);
  }
  for (const item of items) {
    if (priority(item)) place(item);
  }
  for (const item of items) {
    if (!priority(item)) place(item);
  }

  // Restore x order — callers draw in list order.
  return out.sort((a, b) => a.x - b.x);
}

/**
 * Density cap. Above `max`, sample evenly across the x-sorted list so the
 * survivors stay spread over the whole width instead of bunching at one end.
 * Local bookmarks are always kept.
 */
export function capDensity<T extends { x: number }>(items: T[], max = MAX_MARKERS): T[] {
  if (items.length <= max) return items;

  const isLocal = (it: T) => {
    const source = (it as any).item?.source;
    return source === 'local' || source === 'satellite';
  };
  const local = items.filter(isLocal);
  const server = local.length ? items.filter((it) => !isLocal(it)) : items;
  const slots = Math.max(0, max - local.length);

  let sampled: T[];
  if (server.length <= slots) {
    sampled = server;
  } else {
    sampled = [];
    const step = server.length / slots;
    for (let i = 0; i < slots; i++) sampled.push(server[Math.round(i * step)]);
  }
  return local.length ? local.concat(sampled).sort((a, b) => a.x - b.x) : sampled;
}

export interface BookmarkLayout<T> {
  item: T;
  x: number;
  width: number;
  row?: number;
}

/** Full bookmark layout: window -> positions -> cap -> rows. */
export function layoutBookmarks<T extends { frequency: number }>({
  sorted,
  startFreq,
  endFreq,
  width,
  measure,
  max = MAX_MARKERS,
  occupied = [],
}: {
  sorted: T[];
  startFreq: number;
  endFreq: number;
  width: number;
  measure: (item: T) => number;
  max?: number;
  occupied?: RowItem[];
}): BookmarkLayout<T>[] {
  const span = endFreq - startFreq;
  if (!(span > 0) || !(width > 0)) return [];

  const placed: BookmarkLayout<T>[] = visibleBookmarks(sorted, startFreq, endFreq).map((b) => ({
    item: b,
    x: ((b.frequency - startFreq) / span) * width,
    width: measure(b),
  }));
  placed.sort((a, b) => a.x - b.x);
  return assignRows(capDensity(placed, max), occupied);
}

/**
 * Band colours, matching ka9q_ubersdr's generateBandColors.
 * `intensity` is the operator's band colour intensity (0.5–1.0).
 */
export function bandColors(intensity: number): string[] {
  const i = Number.isFinite(intensity) ? Math.max(0.5, Math.min(1, intensity)) : 0.5;
  const alpha = +(0.2 + (i - 0.5) * 1.2).toFixed(3);
  const f = Math.round(100 - (i - 0.5) * 200);
  const c = (v: number) => Math.min(255, Math.max(0, v));
  return [
    `rgba(255, ${c(f)}, ${c(f)}, ${alpha})`,
    `rgba(255, ${c(f + 50)}, ${c(f)}, ${alpha})`,
    `rgba(255, ${c(f + 100)}, ${c(f)}, ${alpha})`,
    `rgba(255, 255, ${c(f)}, ${alpha})`,
    `rgba(${c(f + 100)}, 255, ${c(f)}, ${alpha})`,
    `rgba(${c(f)}, 255, ${c(f)}, ${alpha})`,
    `rgba(${c(f)}, 255, ${c(f + 100)}, ${alpha})`,
    `rgba(${c(f)}, ${c(f + 100)}, 255, ${alpha})`,
    `rgba(${c(f)}, ${c(f)}, 255, ${alpha})`,
    `rgba(${c(f + 50)}, ${c(f)}, 255, ${alpha})`,
  ];
}

export interface BandSpan<T> {
  band: T;
  index: number;
  x0: number;
  x1: number;
  width: number;
}

/** Visible bands as pixel spans, widest first so narrow allocations land on top. */
export function layoutBands<T extends { start: number; end: number }>({
  bands,
  startFreq,
  endFreq,
  width,
}: {
  bands: T[];
  startFreq: number;
  endFreq: number;
  width: number;
}): BandSpan<T>[] {
  const span = endFreq - startFreq;
  if (!bands || !(span > 0) || !(width > 0)) return [];
  const out: BandSpan<T>[] = [];
  for (let i = 0; i < bands.length; i++) {
    const b = bands[i];
    if (b.end < startFreq || b.start > endFreq) continue;
    const x0 = Math.max(0, ((b.start - startFreq) / span) * width);
    const x1 = Math.min(width, ((b.end - startFreq) / span) * width);
    if (x1 - x0 <= 0) continue;
    out.push({ band: b, index: i, x0, x1, width: x1 - x0 });
  }
  out.sort((a, b) => b.band.end - b.band.start - (a.band.end - a.band.start));
  return out;
}

/**
 * Where to repeat a band's label across its width. Never closer than the label
 * itself plus a gap, so labels cannot overlap however long the name is.
 */
export function bandLabelPositions({
  x0,
  x1,
  labelWidth,
  baseSpacing = 220,
  minGap = 20,
  minWidth = 30,
}: {
  x0: number;
  x1: number;
  labelWidth: number;
  baseSpacing?: number;
  minGap?: number;
  minWidth?: number;
}): number[] {
  const w = x1 - x0;
  if (w < minWidth || labelWidth > w) return [];

  const spacing = Math.max(baseSpacing, labelWidth + minGap);
  // Labels are spread across the range their *centres* can occupy, not the
  // full band — clamping strays afterwards squeezes the end pair too close.
  const inner = w - labelWidth;
  if (inner <= 0) return [x0 + w / 2];

  const n = Math.max(1, Math.floor(inner / spacing) + 1);
  if (n === 1) return [x0 + w / 2];

  const step = inner / (n - 1);
  const first = x0 + labelWidth / 2;
  const xs: number[] = [];
  for (let i = 0; i < n; i++) xs.push(first + i * step);
  return xs;
}

// ── Off-screen indicators ───────────────────────────────────────────────────

/**
 * Which indicators each end of the bar owes, as arrays of 'dial' and 'edge'.
 * A mark exactly on the boundary counts as in view.
 */
export function offscreenArrows({
  dialHz,
  edgeHz = [],
  startFreq,
  endFreq,
}: {
  dialHz: number;
  edgeHz?: number[];
  startFreq: number;
  endFreq: number;
}): { left: Array<'dial' | 'edge'>; right: Array<'dial' | 'edge'> } {
  const left: Array<'dial' | 'edge'> = [];
  const right: Array<'dial' | 'edge'> = [];
  if (!(endFreq > startFreq)) return { left, right };

  const below = (hz: number) => Number.isFinite(hz) && hz < startFreq;
  const above = (hz: number) => Number.isFinite(hz) && hz > endFreq;

  if (below(dialHz)) left.push('dial');
  if (above(dialHz)) right.push('dial');
  for (const hz of edgeHz) {
    if (below(hz)) left.push('edge');
    else if (above(hz)) right.push('edge');
  }

  return { left, right };
}
