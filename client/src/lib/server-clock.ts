// ============================================================
// node-sdr — server UTC clock calibration
// ============================================================
// Satellite tracking is calculated for the receiver's location, so it must
// use the server's UTC clock, not the browser's local clock. The browser
// keeps the UTC epoch internally; this module only corrects the offset and
// callers format it in their own timezone when displaying it.

let offsetMs = 0;
let synced = false;
let inFlight: Promise<number> | null = null;
let timer: ReturnType<typeof setInterval> | undefined;

/** UTC epoch milliseconds according to the server, with browser fallback. */
export function serverNowMs(): number {
  return Date.now() + offsetMs;
}

/** Current server-minus-browser offset in milliseconds. */
export function serverClockOffsetMs(): number {
  return offsetMs;
}

/** True once a server clock sample has been applied. */
export function serverClockSynced(): boolean {
  return synced;
}

/**
 * Sample `/api/time` and estimate the offset at the midpoint of the request.
 * Concurrent calls share one request. Errors leave the previous offset alone.
 */
export function syncServerClock(): Promise<number> {
  if (inFlight) return inFlight;

  const started = Date.now();
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 5000);

  inFlight = fetch('/api/time', {
    cache: 'no-store',
    signal: controller.signal,
  })
    .then(async (response) => {
      if (!response.ok) throw new Error(`Server time returned HTTP ${response.status}`);
      const data = await response.json() as { serverTimeMs?: number };
      const serverTimeMs = Number(data.serverTimeMs);
      if (!Number.isFinite(serverTimeMs) || serverTimeMs <= 0) {
        throw new Error('Server time response is invalid');
      }
      const finished = Date.now();
      offsetMs = Math.round(serverTimeMs - (started + (finished - started) / 2));
      synced = true;
      return offsetMs;
    })
    .catch(() => offsetMs)
    .finally(() => {
      clearTimeout(timeout);
      inFlight = null;
    });

  return inFlight;
}

/** Start one-minute calibration; safe to call from every page/component. */
export function startServerClockSync(): void {
  if (timer !== undefined) return;
  void syncServerClock();
  timer = setInterval(() => { void syncServerClock(); }, 60_000);
}
