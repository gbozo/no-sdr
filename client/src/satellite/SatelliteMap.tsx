// ============================================================
// node-sdr — satellite ground map
// ============================================================
// Station-centred world map with the selected satellite's current
// sub-point, its ground track, the receiver marker and day/night shading.

import { Component, createEffect, onCleanup, onMount } from 'solid-js';
import L from 'leaflet';
import 'leaflet/dist/leaflet.css';
import type { SatelliteLiveState, SatelliteStation } from '~/shared';
import { subsolar, type LatLon } from '../propagation/propagation-model.js';
import { footprintKm, type GroundTrackPoint } from './satellite-tracking.js';

interface Props {
  station: SatelliteStation | null;
  live: SatelliteLiveState | null;
  track: GroundTrackPoint[];
  name: string;
}

const SUN_DEG = Math.PI / 180;
const DAY_NIGHT_REFRESH_MS = 60_000;
const ACCENT = '#38e8ff';
const TARGET = '#ff2bd6';

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function solarZenith(lat: number, lon: number, sun: LatLon): number {
  const c = Math.sin(lat * SUN_DEG) * Math.sin(sun.lat * SUN_DEG)
    + Math.cos(lat * SUN_DEG) * Math.cos(sun.lat * SUN_DEG)
    * Math.cos((lon - sun.lon) * SUN_DEG);
  return Math.acos(Math.max(-1, Math.min(1, c))) / SUN_DEG;
}

/** Everything where the sun is below the given zenith angle, as [lat, lon]. */
function darkPolygon(sun: LatLon, zenith: number): [number, number][] {
  const c = Math.cos(zenith * SUN_DEG);
  const pole = sun.lat >= 0 ? -90 : 90;
  const points: [number, number][] = [];
  for (let lon = -180; lon <= 180; lon += 2) {
    const h = (lon - sun.lon) * SUN_DEG;
    const a = Math.sin(sun.lat * SUN_DEG);
    const b = Math.cos(sun.lat * SUN_DEG) * Math.cos(h);
    const radius = Math.hypot(a, b);
    const phi = Math.atan2(b, a);
    let lat: number;
    if (Math.abs(c / radius) >= 1) {
      lat = solarZenith(-pole * 0.999, lon, sun) > zenith ? -pole : pole;
    } else {
      const angle = Math.asin(c / radius);
      const candidates = [angle - phi, Math.PI - angle - phi]
        .map((value) => {
          let normalized = value;
          while (normalized > Math.PI) normalized -= 2 * Math.PI;
          while (normalized < -Math.PI) normalized += 2 * Math.PI;
          return normalized;
        })
        .filter((value) => Math.abs(value) <= Math.PI / 2 + 1e-9);
      lat = (candidates[0] ?? 0) / SUN_DEG;
    }
    points.push([lat, lon]);
  }
  return [[pole, -180], ...points, [pole, 180]];
}

const MERCATOR_MAX = 85.0;
const TRACK_MARGIN_DEG = 0.15;

/** Unwrap longitudes so an antimeridian crossing stays one continuous line. */
function unwrapTrack(points: GroundTrackPoint[]): Array<[number, number]> {
  const out: Array<[number, number]> = [];
  let previousLon: number | undefined;
  for (const point of points) {
    let lon = point.lon;
    if (previousLon !== undefined) {
      while (lon - previousLon > 180) lon -= 360;
      while (lon - previousLon < -180) lon += 360;
    }
    previousLon = lon;
    out.push([point.lat, lon]);
  }
  return out;
}

type LatLonPoint = [number, number];

function interpolate(a: LatLonPoint, b: LatLonPoint, t: number): LatLonPoint {
  return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
}

/**
 * Split a track at the visible latitude limits instead of clamping it.
 * Clamping produced a false straight line along the top/bottom map edge;
 * clipped segments simply disappear past the edge and resume when they
 * come back into view.
 */
function clipTrackToLatBand(
  points: LatLonPoint[],
  south: number,
  north: number,
): LatLonPoint[][] {
  const segments: LatLonPoint[][] = [];
  let current: LatLonPoint[] | null = null;
  const EPS = 1e-9;

  for (let i = 1; i < points.length; i++) {
    const a = points[i - 1];
    const b = points[i];
    const dLat = b[0] - a[0];
    let t0 = 0;
    let t1 = 1;

    if (Math.abs(dLat) < EPS) {
      if (a[0] < south || a[0] > north) {
        current = null;
        continue;
      }
    } else {
      let ta = (south - a[0]) / dLat;
      let tb = (north - a[0]) / dLat;
      if (ta > tb) [ta, tb] = [tb, ta];
      t0 = Math.max(0, ta);
      t1 = Math.min(1, tb);
      if (t0 > t1) {
        current = null;
        continue;
      }
    }

    const start = interpolate(a, b, t0);
    const end = interpolate(a, b, t1);
    const previous = current?.[current.length - 1];
    const joinsPrevious = previous
      && Math.abs(previous[0] - start[0]) < 1e-7
      && Math.abs(previous[1] - start[1]) < 1e-7;

    if (joinsPrevious && current) {
      current.push(end);
    } else {
      current = [start, end];
      segments.push(current);
    }

    if (t1 < 1 - EPS) current = null;
  }

  return segments.filter((segment) => segment.length > 1);
}

function stationIcon(): L.DivIcon {
  return L.divIcon({
    className: 'sat-map-station',
    html: `<div style="position:relative;width:18px;height:18px;filter:drop-shadow(0 0 6px rgba(56,232,255,.9));">
      <div style="position:absolute;left:1px;top:8px;width:16px;height:1px;background:${ACCENT};opacity:.85;"></div>
      <div style="position:absolute;left:8px;top:1px;width:1px;height:16px;background:${ACCENT};opacity:.85;"></div>
      <div style="position:absolute;left:7px;top:7px;width:4px;height:4px;border-radius:50%;background:${ACCENT};"></div>
    </div>`,
    iconSize: [18, 18],
    iconAnchor: [9, 9],
  });
}

function targetIcon(name: string): L.DivIcon {
  return L.divIcon({
    className: 'sat-map-target',
    html: `<div style="position:relative;width:0;height:0;filter:drop-shadow(0 0 7px rgba(255,43,214,.95));">
      <div style="position:absolute;left:-5px;top:-5px;width:10px;height:10px;transform:rotate(45deg);background:${TARGET};border:1px solid #041017;"></div>
      <div style="position:absolute;left:9px;top:-7px;white-space:nowrap;font:700 9px ui-monospace,monospace;color:${TARGET};">${escapeHtml(name)}</div>
    </div>`,
    iconSize: [0, 0],
    iconAnchor: [0, 0],
  });
}

const SatelliteMap: Component<Props> = (props) => {
  let container: HTMLDivElement | undefined;
  let map: L.Map | undefined;
  let stationMarker: L.Marker | undefined;
  let stationKey = '';
  let targetMarker: L.Marker | undefined;
  let targetName = '';
  let footprint: L.Circle | undefined;
  let trackGroup: L.LayerGroup | undefined;
  let dayNightGroup: L.LayerGroup | undefined;
  let resizeObserver: ResizeObserver | undefined;
  let dayNightTimer: number | undefined;
  let currentTrack: GroundTrackPoint[] = [];
  // World-copy alignment shared by the track and the target marker, so the
  // target always sits on the line even when several world copies are visible.
  let trackShift = 0;
  let trackCurrentLon = 0;

  const placeTarget = (): void => {
    if (!map) return;
    const live = props.live;
    if (!live || !Number.isFinite(live.lat) || !Number.isFinite(live.lon)) {
      targetMarker?.remove();
      targetMarker = undefined;
      targetName = '';
      footprint?.remove();
      footprint = undefined;
      return;
    }
    // Shift the target into the same unwrapped longitude frame as the track.
    const unwrappedLon =
      live.lon + Math.round((trackCurrentLon - live.lon) / 360) * 360;
    const position: L.LatLngTuple = [live.lat, unwrappedLon + trackShift];
    if (!targetMarker) {
      targetMarker = L.marker(position, {
        icon: targetIcon(props.name),
        interactive: false,
        zIndexOffset: 2000,
      }).addTo(map);
      targetName = props.name;
    } else {
      targetMarker.setLatLng(position);
      if (targetName !== props.name) {
        targetMarker.setIcon(targetIcon(props.name));
        targetName = props.name;
      }
    }
    const radius = Math.max(1, footprintKm(live.heightKm) * 1000);
    if (!footprint) {
      footprint = L.circle(position, {
        radius,
        color: TARGET,
        weight: 1,
        opacity: 0.35,
        fillColor: TARGET,
        fillOpacity: 0.04,
        dashArray: '3 4',
        interactive: false,
      }).addTo(map);
    } else {
      footprint.setLatLng(position);
      footprint.setRadius(radius);
    }
  };

  const refreshDayNight = (): void => {
    if (!map || !dayNightGroup) return;
    dayNightGroup.clearLayers();
    const sun = subsolar(new Date());
    const night = darkPolygon(sun, 90);
    const twilight = darkPolygon(sun, 96);
    dayNightGroup.addLayer(L.polygon(twilight, {
      pane: 'satDayNightPane',
      stroke: false,
      fillColor: '#071526',
      fillOpacity: 0.2,
      interactive: false,
    }));
    dayNightGroup.addLayer(L.polygon(night, {
      pane: 'satDayNightPane',
      stroke: false,
      fillColor: '#01040b',
      fillOpacity: 0.38,
      interactive: false,
    }));
    dayNightGroup.addLayer(L.polyline(night.slice(1, -1), {
      pane: 'satDayNightPane',
      color: '#ffb700',
      opacity: 0.55,
      weight: 1,
      dashArray: '4 4',
      interactive: false,
    }));
  };

  const drawTrack = (): void => {
    if (!map || !trackGroup) return;
    trackGroup.clearLayers();
    if (currentTrack.length < 2) return;

    // Keep the line inside the visible Mercator window so polar passes do not
    // disappear above the map edge and reappear as a second, disconnected arc.
    const bounds = map.getBounds();
    const northLimit = Math.min(MERCATOR_MAX, bounds.getNorth() - TRACK_MARGIN_DEG);
    const southLimit = Math.max(-MERCATOR_MAX, bounds.getSouth() + TRACK_MARGIN_DEG);
    if (!(northLimit > southLimit)) return;

    const unwrapped = unwrapTrack(currentTrack);

    // Place the track in the world copy nearest the current map centre. Using
    // the same shift for the target keeps the marker on the line when zooming
    // out, where several world copies are visible at once.
    const lons = unwrapped.map(([, lon]) => lon);
    const trackCenter = (Math.min(...lons) + Math.max(...lons)) / 2;
    trackShift = Math.round((map.getCenter().lng - trackCenter) / 360) * 360;
    trackCurrentLon = unwrapped[Math.floor(unwrapped.length / 2)][1];

    const segments = clipTrackToLatBand(unwrapped, southLimit, northLimit);
    for (const segment of segments) {
      const coords = segment.map(
        ([lat, lon]) => [lat, lon + trackShift] as L.LatLngTuple,
      );
      L.polyline(coords, {
        color: TARGET,
        weight: 6,
        opacity: 0.12,
        interactive: false,
      }).addTo(trackGroup);
      L.polyline(coords, {
        color: TARGET,
        weight: 1.6,
        opacity: 0.85,
        interactive: false,
      }).addTo(trackGroup);
    }

    placeTarget();
  };

  onMount(() => {
    if (!container) return;
    map = L.map(container, {
      center: [20, 0],
      zoom: 2,
      zoomControl: true,
      attributionControl: true,
      worldCopyJump: true,
    });
    L.tileLayer('https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png', {
      maxZoom: 19,
      subdomains: 'abc',
      className: 'map-tiles-dark',
      attribution:
        '&copy; <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noreferrer">OpenStreetMap</a> contributors',
    }).addTo(map);

    map.createPane('satDayNightPane');
    const pane = map.getPane('satDayNightPane');
    if (pane) pane.style.zIndex = '240';

    dayNightGroup = L.layerGroup().addTo(map);
    trackGroup = L.layerGroup().addTo(map);
    refreshDayNight();
    dayNightTimer = window.setInterval(refreshDayNight, DAY_NIGHT_REFRESH_MS);
    map.on('moveend zoomend', drawTrack);

    resizeObserver = new ResizeObserver(() => map?.invalidateSize());
    resizeObserver.observe(container);
  });

  // Keep the receiver centred when the catalogue first loads or the station moves.
  createEffect(() => {
    const station = props.station;
    if (!map || !station) return;
    if (!Number.isFinite(station.lat) || !Number.isFinite(station.lon)) return;
    const key = `${station.lat.toFixed(4)},${station.lon.toFixed(4)}`;
    if (key === stationKey) return;
    stationKey = key;
    const position: L.LatLngTuple = [station.lat, station.lon];
    if (!stationMarker) {
      stationMarker = L.marker(position, {
        icon: stationIcon(),
        interactive: false,
        zIndexOffset: 1000,
      }).addTo(map);
    } else {
      stationMarker.setLatLng(position);
    }
    map.setView(position, Math.max(map.getZoom(), 2));
  });

  // Current target sub-point, footprint and name.
  createEffect(() => {
    placeTarget();
  });

  // Ground-track trajectory around the current instant.
  createEffect(() => {
    currentTrack = props.track;
    drawTrack();
  });

  onCleanup(() => {
    if (dayNightTimer !== undefined) window.clearInterval(dayNightTimer);
    resizeObserver?.disconnect();
    map?.remove();
    map = undefined;
    stationMarker = undefined;
    targetMarker = undefined;
    footprint = undefined;
    trackGroup = undefined;
    dayNightGroup = undefined;
  });

  return (
    <div
      ref={container}
      class="w-full h-full"
      aria-label="Satellite ground track map"
    />
  );
};

export default SatelliteMap;
