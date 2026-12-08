// ============================================================
// node-sdr — satellite propagation, passes and Doppler
// ============================================================

import {
  degreesLat,
  degreesLong,
  dopplerFactor,
  ecfToLookAngles,
  eciToEcf,
  eciToGeodetic,
  geodeticToEcf,
  gstime,
  propagate,
  twoline2satrec,
  type SatRec,
} from 'satellite.js';
import type {
  SatelliteLiveState,
  SatellitePass,
  SatelliteStation,
  SatelliteTle,
  SatelliteTransmitter,
} from '~/shared';
import { serverNowMs } from '../lib/server-clock.js';

const C_KM_S = 299792.458;
const EARTH_KM = 6371;
const PASS_STEP_MS = 20_000;
const MAX_PASS_HOURS = 24;
const MAX_PASSES = 12;
const FINE_STEP_MS = 10_000;
const MAX_PASS_SPAN_MS = 30 * 60_000;

/** Downlink bands shared by the pass list and the satellite search filter. */
export interface SatelliteBand {
  id: string;
  label: string;
  lo: number;
  hi: number;
}

export const SATELLITE_BANDS: SatelliteBand[] = [
  { id: '10m', label: '10m', lo: 28_000_000, hi: 29_700_000 },
  { id: '6m', label: '6m', lo: 50_000_000, hi: 54_000_000 },
  { id: 'weather', label: 'Weather', lo: 137_000_000, hi: 138_000_000 },
  { id: '2m', label: '2m', lo: 144_000_000, hi: 148_000_000 },
  { id: '70cm', label: '70cm', lo: 430_000_000, hi: 440_000_000 },
  { id: '23cm', label: '23cm', lo: 1_240_000_000, hi: 1_300_000_000 },
  { id: '13cm', label: '13cm', lo: 2_300_000_000, hi: 2_450_000_000 },
  { id: '5cm', label: '5cm', lo: 5_725_000_000, hi: 5_850_000_000 },
  { id: '3cm', label: '3cm', lo: 10_400_000_000, hi: 10_500_000_000 },
  { id: 'ku', label: 'Ku', lo: 10_700_000_000, hi: 12_750_000_000 },
];

interface LookAt {
  azimuth: number;
  elevation: number;
  range: number;
}

export interface PassTrackPoint {
  ms: number;
  azimuth: number;
  elevation: number;
  /** Slant range to the satellite at this sample, km. */
  rangeKm: number;
}

/** A cheap next-horizon summary for side-panel lists. */
export interface SatelliteHorizonPass {
  visibleNow: boolean;
  /** Start of the next pass, or the current time when already up. */
  aosMs: number;
  losMs: number;
  maxElevation: number;
  elevationNow: number;
}

function observer(station: SatelliteStation) {
  return {
    latitude: station.lat * (Math.PI / 180),
    longitude: station.lon * (Math.PI / 180),
    height: station.altKm ?? 0,
  };
}

export function makeSatrec(tle: Pick<SatelliteTle, 'tle1' | 'tle2'>): SatRec | null {
  try {
    return twoline2satrec(tle.tle1, tle.tle2);
  } catch {
    return null;
  }
}

function lookAt(satrec: SatRec, station: SatelliteStation, date: Date): LookAt | null {
  try {
    const pv = propagate(satrec, date);
    if (!pv) return null;
    const gmst = gstime(date);
    const satEcf = eciToEcf(pv.position, gmst);
    const look = ecfToLookAngles(observer(station), satEcf);
    return {
      azimuth: look.azimuth,
      elevation: look.elevation,
      range: look.rangeSat,
    };
  } catch {
    return null;
  }
}

function elevationDeg(satrec: SatRec, station: SatelliteStation, ms: number): number | null {
  const look = lookAt(satrec, station, new Date(ms));
  return look ? look.elevation * (180 / Math.PI) : null;
}

/** Bisection for the instant a satellite crosses the horizon. */
function refineHorizon(
  satrec: SatRec,
  station: SatelliteStation,
  aMs: number,
  bMs: number,
  bIsAbove: boolean,
): number {
  let lo = aMs;
  let hi = bMs;
  for (let i = 0; i < 12; i++) {
    const mid = (lo + hi) / 2;
    const elev = elevationDeg(satrec, station, mid);
    const above = elev !== null && elev > 0;
    if (above === bIsAbove) hi = mid;
    else lo = mid;
  }
  return (lo + hi) / 2;
}

/**
 * Find the current or next pass inside a short horizon window. The coarse
 * search is deliberately cheap: a side panel can run it over a whole
 * catalogue, then refine only the passes that actually cross zero elevation.
 */
export function nextHorizonPass(
  satrec: SatRec,
  station: SatelliteStation,
  startMs = serverNowMs(),
  windowMs = 3 * 60 * 60_000,
  stepMs = 120_000,
): SatelliteHorizonPass | null {
  const nowElev = elevationDeg(satrec, station, startMs);
  if (nowElev === null) return null;

  if (nowElev > 0) {
    let maxElevation = nowElev;
    let losMs = startMs + MAX_PASS_SPAN_MS;
    let prevAbove = startMs;
    for (let t = startMs + FINE_STEP_MS; t <= startMs + MAX_PASS_SPAN_MS; t += FINE_STEP_MS) {
      const elev = elevationDeg(satrec, station, t);
      if (elev === null) break;
      maxElevation = Math.max(maxElevation, elev);
      if (elev <= 0) {
        losMs = refineHorizon(satrec, station, prevAbove, t, false);
        break;
      }
      prevAbove = t;
    }
    return {
      visibleNow: true,
      aosMs: startMs,
      losMs,
      maxElevation,
      elevationNow: nowElev,
    };
  }

  let prevMs = startMs;
  let prevElev = nowElev;
  for (let t = startMs + stepMs; t <= startMs + windowMs; t += stepMs) {
    const elev = elevationDeg(satrec, station, t);
    if (elev === null) return null;
    if (elev > 0 && prevElev <= 0) {
      const aosMs = refineHorizon(satrec, station, prevMs, t, true);
      let maxElevation = elev;
      let losMs = aosMs + MAX_PASS_SPAN_MS;
      let prevAbove = t;
      for (let u = t + FINE_STEP_MS; u <= aosMs + MAX_PASS_SPAN_MS; u += FINE_STEP_MS) {
        const fine = elevationDeg(satrec, station, u);
        if (fine === null) break;
        maxElevation = Math.max(maxElevation, fine);
        if (fine <= 0) {
          losMs = refineHorizon(satrec, station, prevAbove, u, false);
          break;
        }
        prevAbove = u;
      }
      return {
        visibleNow: false,
        aosMs,
        losMs,
        maxElevation,
        elevationNow: nowElev,
      };
    }
    prevMs = t;
    prevElev = elev;
  }
  return null;
}

/**
 * Propagate one instant. `downlinkHz` / `uplinkHz` are nominal transmitter
 * frequencies; the returned corrected values are what the station should tune.
 */
export function trackSatellite(
  satrec: SatRec,
  station: SatelliteStation,
  date: Date,
  downlinkHz: number,
  uplinkHz: number,
): SatelliteLiveState | null {
  try {
    const pv = propagate(satrec, date);
    if (!pv) return null;
    const gmst = gstime(date);
    const obs = observer(station);
    const geodetic = eciToGeodetic(pv.position, gmst);
    const satEcf = eciToEcf(pv.position, gmst);
    const velEcf = eciToEcf(pv.velocity, gmst);
    const look = ecfToLookAngles(obs, satEcf);
    const observerEcf = geodeticToEcf(obs);
    const factor = dopplerFactor(observerEcf, satEcf, velEcf);
    const rangeRate = (1 - factor) * C_KM_S;
    const dopplerHz = (factor - 1) * downlinkHz;

    // Doppler rate from a one-second forward difference.
    const future = new Date(date.getTime() + 1000);
    const pv2 = propagate(satrec, future);
    let dopplerRate = 0;
    if (pv2) {
      const factor2 = dopplerFactor(
        observerEcf,
        eciToEcf(pv2.position, gstime(future)),
        eciToEcf(pv2.velocity, gstime(future)),
      );
      dopplerRate = (factor2 - factor) * downlinkHz;
    }

    const elevation = look.elevation * (180 / Math.PI);
    return {
      lat: degreesLat(geodetic.latitude),
      lon: degreesLong(geodetic.longitude),
      heightKm: geodetic.height,
      azimuth: look.azimuth * (180 / Math.PI),
      elevation,
      rangeKm: look.rangeSat,
      rangeRateMps: rangeRate * 1000,
      dopplerFactor: factor,
      dopplerHz,
      dopplerRateHzPerSec: dopplerRate,
      correctedDownlinkHz: downlinkHz * factor,
      correctedUplinkHz: uplinkHz > 0 ? uplinkHz / factor : 0,
      visible: elevation > 0,
    };
  } catch {
    return null;
  }
}

/** Next passes over the station, including one already in progress. */
export function predictPasses(
  satrec: SatRec,
  station: SatelliteStation,
  startMs = serverNowMs(),
  hours = MAX_PASS_HOURS,
): SatellitePass[] {
  const endMs = startMs + hours * 3600_000;
  const scanStart = startMs - 30 * 60_000;
  const samples: Array<{ ms: number; look: LookAt | null }> = [];

  for (let t = scanStart; t <= endMs; t += PASS_STEP_MS) {
    samples.push({ ms: t, look: lookAt(satrec, station, new Date(t)) });
  }
  if (samples.length < 2) return [];

  const passes: SatellitePass[] = [];
  let inPass = false;
  let aos = 0;
  let maxElev = -90;
  let maxElevMs = 0;
  let lastAbove: { ms: number; look: LookAt } | null = null;
  let passStartLook: LookAt | null = null;

  /** Bisection between a below-horizon and an above-horizon sample. */
  const refineCrossing = (aMs: number, bMs: number): number => {
    let lo = aMs;
    let hi = bMs;
    for (let i = 0; i < 12; i++) {
      const mid = (lo + hi) / 2;
      const look = lookAt(satrec, station, new Date(mid));
      if (look && look.elevation > 0) hi = mid;
      else lo = mid;
    }
    return hi;
  };

  for (const sample of samples) {
    const elev = sample.look ? sample.look.elevation * (180 / Math.PI) : -90;
    if (elev > 0 && !inPass) {
      inPass = true;
      aos = refineCrossing(sample.ms - PASS_STEP_MS, sample.ms);
      maxElev = elev;
      maxElevMs = sample.ms;
      passStartLook = sample.look;
      lastAbove = sample.look ? { ms: sample.ms, look: sample.look } : null;
    } else if (elev > 0 && inPass) {
      if (elev > maxElev) {
        maxElev = elev;
        maxElevMs = sample.ms;
      }
      if (sample.look) lastAbove = { ms: sample.ms, look: sample.look };
    } else if (elev <= 0 && inPass) {
      const los = refineCrossing(sample.ms, sample.ms - PASS_STEP_MS);
      if (lastAbove && aos < los) {
        passes.push({
          startMs: aos,
          endMs: los,
          culminationMs: maxElevMs,
          maxElevation: maxElev,
          startAzimuth: passStartLook ? passStartLook.azimuth * (180 / Math.PI) : 0,
          endAzimuth: lastAbove.look.azimuth * (180 / Math.PI),
          durationMs: los - aos,
        });
      }
      inPass = false;
      lastAbove = null;
      passStartLook = null;
      if (passes.length >= MAX_PASSES) break;
    }
  }

  // A pass still in progress at the end of the scan is not closed; it is
  // still useful, so add it with the scan end as a provisional LOS.
  if (inPass && passStartLook && passes.length < MAX_PASSES) {
    passes.push({
      startMs: aos,
      endMs: endMs,
      culminationMs: maxElevMs,
      maxElevation: maxElev,
      startAzimuth: passStartLook.azimuth * (180 / Math.PI),
      endAzimuth: lastAbove ? lastAbove.look.azimuth * (180 / Math.PI) : 0,
      durationMs: endMs - aos,
    });
  }

  return passes;
}

/** Az/el samples across a pass for the sky plot. */
export function passTrack(
  satrec: SatRec,
  station: SatelliteStation,
  pass: SatellitePass,
  points = 72,
): PassTrackPoint[] {
  const out: PassTrackPoint[] = [];
  for (let i = 0; i <= points; i++) {
    const ms = pass.startMs + (pass.endMs - pass.startMs) * (i / points);
    const look = lookAt(satrec, station, new Date(ms));
    if (!look) continue;
    out.push({
      ms,
      azimuth: look.azimuth * (180 / Math.PI),
      elevation: look.elevation * (180 / Math.PI),
      rangeKm: look.range,
    });
  }
  return out;
}

/** Sub-satellite point for the ground map. */
export interface GroundTrackPoint {
  ms: number;
  lat: number;
  lon: number;
}

/** Sub-satellite ground track between two instants. */
export function groundTrack(
  satrec: SatRec,
  startMs: number,
  endMs: number,
  stepMs = 30_000,
): GroundTrackPoint[] {
  const out: GroundTrackPoint[] = [];
  if (!(endMs > startMs) || !(stepMs > 0)) return out;
  for (let ms = startMs; ms <= endMs; ms += stepMs) {
    try {
      const pv = propagate(satrec, new Date(ms));
      if (!pv) continue;
      const geodetic = eciToGeodetic(pv.position, gstime(new Date(ms)));
      out.push({
        ms,
        lat: degreesLat(geodetic.latitude),
        lon: degreesLong(geodetic.longitude),
      });
    } catch {
      // Skip bad samples; the map simply draws a shorter track.
    }
  }
  return out;
}

/** Approximate great-circle distance in km between two WGS84 points. */
export function groundDistanceKm(
  aLat: number,
  aLon: number,
  bLat: number,
  bLon: number,
): number {
  const rad = Math.PI / 180;
  const dLat = (bLat - aLat) * rad;
  const dLon = (bLon - aLon) * rad;
  const x = Math.sin(dLat / 2) ** 2
    + Math.cos(aLat * rad) * Math.cos(bLat * rad) * Math.sin(dLon / 2) ** 2;
  return 2 * EARTH_KM * Math.asin(Math.min(1, Math.sqrt(x)));
}

/** Footprint radius in km for a satellite altitude. */
export function footprintKm(heightKm: number): number {
  return EARTH_KM * Math.acos(EARTH_KM / Math.max(EARTH_KM, EARTH_KM + heightKm));
}

/** Maximum line-of-sight slant range for a satellite at this altitude. */
export function horizonRangeKm(heightKm: number): number {
  const orbital = EARTH_KM + Math.max(0, heightKm);
  return Math.sqrt(orbital * orbital - EARTH_KM * EARTH_KM);
}

/** Map a SatNOGS modulation name to a no-sdr demod mode. */
export function satelliteDemodMode(mode: string | null | undefined): string {
  const m = (mode ?? '').toLowerCase();
  if (m.includes('lsb')) return 'lsb';
  if (m.includes('usb') || m.includes('ssb')) return 'usb';
  if (m.includes('cw')) return 'cw';
  if (m === 'am' || m.includes('am ')) return 'am';
  return 'nfm';
}

export function transmitterBandwidth(tx: SatelliteTransmitter | null): number {
  if (!tx) return 3000;
  const low = Number(tx.downlinkLow) || 0;
  const high = Number(tx.downlinkHigh) || 0;
  if (low > 0 && high > low) return Math.min(200_000, Math.max(1000, high - low));
  switch (satelliteDemodMode(tx.mode)) {
    case 'cw': return 500;
    case 'usb':
    case 'lsb': return 3000;
    case 'am': return 6000;
    default: return 12_500;
  }
}

export function transmitterLabel(tx: SatelliteTransmitter): string {
  const low = Number(tx.downlinkLow);
  const high = Number(tx.downlinkHigh);
  const freq = Number.isFinite(low) && low > 0
    ? high && high > low
      ? `${(low / 1e6).toFixed(4)}–${(high / 1e6).toFixed(4)} MHz`
      : `${(low / 1e6).toFixed(4)} MHz`
    : 'no downlink';
  return `${freq} · ${tx.mode ?? '?'} · ${tx.description || tx.uuid}`;
}
