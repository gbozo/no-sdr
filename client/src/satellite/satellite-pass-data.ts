// ============================================================
// node-sdr — satellite pass computation
// ============================================================
// Shared by the Satellite Passes side panel and the bookmark ribbon so both
// show exactly the same passes, band matches and transmitter choices.
// ============================================================

import { FREQUENCY_BANDS } from '~/shared';
import type {
  SatelliteCatalogue,
  SatelliteInfo,
  SatelliteSelection,
  SatelliteStation,
  SatelliteTle,
  SatelliteTransmitter,
} from '~/shared';
import type { SatRec } from 'satellite.js';
import {
  makeSatrec,
  nextHorizonPass,
  SATELLITE_BANDS,
  transmitterBandwidth,
  type SatelliteHorizonPass,
} from './satellite-tracking.js';
import { serverNowMs } from '../lib/server-clock.js';

export const PASS_WINDOW_MS = 3 * 60 * 60 * 1000;
export const PASS_STEP_MS = 120_000;
export const MAX_PASS_ROWS = 12;

const SAT_BANDS: Array<[name: string, lo: number, hi: number]> = SATELLITE_BANDS.map(
  (band) => [band.label, band.lo, band.hi],
);

export interface SatellitePassRow {
  sat: SatelliteInfo;
  tle: SatelliteTle;
  rec: SatRec;
  txs: SatelliteTransmitter[];
  pass: SatelliteHorizonPass;
}

export interface SatellitePassDisplayRow extends SatellitePassRow {
  tx: SatelliteTransmitter;
  band: string;
}

export function bandOf(hz: number): string {
  for (const [name, lo, hi] of SAT_BANDS) {
    if (hz >= lo && hz <= hi) return name;
  }
  const generic = FREQUENCY_BANDS.find((b) => hz >= b.startHz && hz <= b.endHz);
  return generic?.name ?? `${(hz / 1e6).toFixed(0)} MHz`;
}

export function usableTx(tx: SatelliteTransmitter): boolean {
  const hz = Number(tx.downlinkLow) || 0;
  return hz >= 100_000;
}

/** Prefer a voice/CW entry within the current band, then any usable one. */
export function preferredBandTx(
  list: SatelliteTransmitter[],
  band: string,
): SatelliteTransmitter | null {
  const usable = list.filter(
    (tx) =>
      usableTx(tx) &&
      bandOf(Number(tx.downlinkLow) || 0) === band,
  );
  const voice = usable.find((tx) => /fm|usb|lsb|cw/i.test(tx.mode ?? ''));
  return voice ?? usable[0] ?? null;
}

export function selectionFor(
  row: SatellitePassDisplayRow,
  station: SatelliteStation,
): SatelliteSelection {
  return {
    norad: row.sat.norad,
    name: row.sat.name,
    tle0: row.tle.tle0,
    tle1: row.tle.tle1,
    tle2: row.tle.tle2,
    transmitterUuid: row.tx.uuid,
    transmitterDescription: row.tx.description ?? '',
    downlinkHz: Number(row.tx.downlinkLow) || 0,
    uplinkHz: Number(row.tx.uplinkLow) || 0,
    bandwidthHz: transmitterBandwidth(row.tx),
    mode: row.tx.mode ?? '',
    invert: !!row.tx.invert,
    stationLat: station.lat,
    stationLon: station.lon,
    stationAltKm: station.altKm ?? 0,
    updatedAtMs: serverNowMs(),
  };
}

export function computeSatellitePassRows(
  catalogue: SatelliteCatalogue,
  nowMs: number,
): SatellitePassRow[] {
  const station = catalogue.station;
  if (!station) return [];
  const satByNorad = new Map(catalogue.satellites.map((sat) => [sat.norad, sat]));
  const txByNorad = new Map<number, SatelliteTransmitter[]>();
  for (const tx of catalogue.transmitters) {
    const list = txByNorad.get(tx.norad) ?? [];
    list.push(tx);
    txByNorad.set(tx.norad, list);
  }

  const rows: SatellitePassRow[] = [];
  for (const tle of catalogue.tles) {
    const sat = satByNorad.get(tle.norad);
    const txs = txByNorad.get(tle.norad) ?? [];
    if (!sat || !txs.some(usableTx)) continue;
    const rec = makeSatrec(tle);
    if (!rec) continue;
    const pass = nextHorizonPass(rec, station, nowMs, PASS_WINDOW_MS, PASS_STEP_MS);
    if (!pass) continue;
    if (!pass.visibleNow && pass.maxElevation < 4) continue;
    rows.push({ sat, tle, rec, txs, pass });
  }

  rows.sort((a, b) => {
    if (a.pass.visibleNow !== b.pass.visibleNow) return a.pass.visibleNow ? -1 : 1;
    return a.pass.aosMs - b.pass.aosMs;
  });
  return rows;
}

/** Passes with a usable transmitter in `band`, capped like the side panel. */
export function displaySatellitePassRows(
  rows: SatellitePassRow[],
  band: string,
  maxRows = MAX_PASS_ROWS,
): SatellitePassDisplayRow[] {
  const mapped = rows
    .map((row) => {
      const tx = preferredBandTx(row.txs, band);
      if (!tx) return null;
      return { ...row, tx, band };
    })
    .filter((row): row is SatellitePassDisplayRow => row !== null);
  const visible = mapped.filter((row) => row.pass.visibleNow);
  const upcoming = mapped.filter((row) => !row.pass.visibleNow);
  const visibleCap = upcoming.length ? Math.min(6, maxRows - 1) : maxRows;
  const takeVisible = Math.min(visible.length, visibleCap);
  return [
    ...visible.slice(0, takeVisible),
    ...upcoming.slice(0, maxRows - takeVisible),
  ];
}
