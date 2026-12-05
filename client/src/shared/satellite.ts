// ============================================================
// node-sdr — Satellite catalogue, transmitter and tracking types
// ============================================================

export interface SatelliteInfo {
  satId: string;
  norad: number;
  name: string;
  names?: string | null;
  status?: string | null;
  launched?: string | null;
  image?: string | null;
  countries?: string | null;
  operator?: string | null;
  telemetries?: Array<{ decoder?: string }> | null;
  updated?: string | null;
}

export interface SatelliteTransmitter {
  uuid: string;
  satId: string;
  norad: number;
  description?: string | null;
  alive: boolean;
  mode?: string | null;
  downlinkLow?: number | null;
  downlinkHigh?: number | null;
  uplinkLow?: number | null;
  uplinkHigh?: number | null;
  invert?: boolean | null;
  baud?: number | null;
  status?: string | null;
  service?: string | null;
  updated?: string | null;
}

export interface SatelliteTle {
  norad: number;
  satId: string;
  tle0: string;
  tle1: string;
  tle2: string;
  updated?: string | null;
}

export interface SatelliteStation {
  callsign: string;
  location: string;
  lat: number;
  lon: number;
  altKm?: number;
}

export interface SatelliteCatalogue {
  generatedAtMs: number;
  satellites: SatelliteInfo[];
  transmitters: SatelliteTransmitter[];
  tles: SatelliteTle[];
  station: SatelliteStation;
}

export interface SatelliteSelection {
  norad: number;
  name: string;
  tle0: string;
  tle1: string;
  tle2: string;
  transmitterUuid: string;
  transmitterDescription: string;
  downlinkHz: number;
  uplinkHz: number;
  bandwidthHz: number;
  mode: string;
  invert: boolean;
  stationLat: number;
  stationLon: number;
  stationAltKm: number;
  updatedAtMs: number;
}

export interface SatellitePass {
  startMs: number;
  endMs: number;
  culminationMs: number;
  maxElevation: number;
  startAzimuth: number;
  endAzimuth: number;
  durationMs: number;
}

export interface SatelliteLiveState {
  lat: number;
  lon: number;
  heightKm: number;
  azimuth: number;
  elevation: number;
  rangeKm: number;
  rangeRateMps: number;
  dopplerFactor: number;
  dopplerHz: number;
  dopplerRateHzPerSec: number;
  correctedDownlinkHz: number;
  correctedUplinkHz: number;
  visible: boolean;
}
