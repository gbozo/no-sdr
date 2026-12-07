// ============================================================
// node-sdr — shared satellite catalogue loader
// ============================================================
// One cache for the SatNOGS catalogue so the pass side panel and the
// bookmark ribbon do not fetch or parse it twice.
// ============================================================

import type { SatelliteCatalogue } from '~/shared';
import { serverNowMs } from '../lib/server-clock.js';

const REFRESH_MS = 10 * 60 * 1000;

interface CatalogueCache {
  data: SatelliteCatalogue;
  fetchedAt: number;
}

let cache: CatalogueCache | null = null;
let inflight: Promise<SatelliteCatalogue> | null = null;

export function cachedSatelliteCatalogue(): SatelliteCatalogue | null {
  return cache?.data ?? null;
}

export async function loadSatelliteCatalogue(force = false): Promise<SatelliteCatalogue> {
  if (!force && cache && serverNowMs() - cache.fetchedAt < REFRESH_MS) {
    return cache.data;
  }
  if (inflight) return inflight;
  inflight = fetch('/api/satellites.json')
    .then(async (r) => {
      if (r.status === 204) throw new Error('Satellite catalogue is still warming.');
      if (!r.ok) throw new Error(`Satellite catalogue returned HTTP ${r.status}.`);
      const data = (await r.json()) as SatelliteCatalogue;
      cache = { data, fetchedAt: serverNowMs() };
      return data;
    })
    .finally(() => { inflight = null; });
  return inflight;
}
