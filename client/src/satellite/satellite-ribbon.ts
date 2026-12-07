// ============================================================
// node-sdr — satellite bookmarks for the marker ribbon
// ============================================================
// Computes the same pass rows as the Satellite Passes side panel, but keeps
// them available while the panel is closed so the ribbon can show every
// visible or upcoming satellite.
// ============================================================

import { createSignal } from 'solid-js';
import type { SatelliteStation } from '~/shared';
import { serverNowMs } from '../lib/server-clock.js';
import { cachedSatelliteCatalogue, loadSatelliteCatalogue } from './satellite-catalogue.js';
import {
  computeSatellitePassRows,
  type SatellitePassRow,
} from './satellite-pass-data.js';

const REFRESH_MS = 60_000;

const [ribbonRows, setRibbonRows] = createSignal<SatellitePassRow[]>([]);
const [ribbonStation, setRibbonStation] = createSignal<SatelliteStation | null>(null);

let lastAttempt = 0;
let inflight: Promise<void> | null = null;

export { ribbonRows as satelliteRibbonRows, ribbonStation as satelliteRibbonStation };

/** Refresh the shared pass rows if the last attempt is older than a minute. */
export async function ensureSatelliteRibbonRows(force = false): Promise<void> {
  const now = serverNowMs();
  if (!force && now - lastAttempt < REFRESH_MS) return;
  if (inflight) return inflight;

  lastAttempt = now;
  inflight = (async () => {
    try {
      const data = await loadSatelliteCatalogue(force);
      // Yield once so a large TLE set does not stall an FFT frame.
      await new Promise((resolve) => setTimeout(resolve, 0));
      setRibbonStation(data.station ?? null);
      setRibbonRows(computeSatellitePassRows(data, serverNowMs()));
    } catch {
      // Keep the previous list — the panel reports catalogue errors separately.
    }
  })().finally(() => { inflight = null; });

  return inflight;
}

export function resetSatelliteRibbonRows(): void {
  setRibbonRows([]);
  setRibbonStation(null);
  lastAttempt = 0;
}

/** Seed from the shared cache without waiting for a fetch. */
export function seedSatelliteRibbonRows(): void {
  const cached = cachedSatelliteCatalogue();
  if (!cached || ribbonRows().length > 0) return;
  setRibbonStation(cached.station ?? null);
  setRibbonRows(computeSatellitePassRows(cached, serverNowMs()));
  lastAttempt = serverNowMs();
}
