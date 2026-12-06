// ============================================================
// node-sdr — satellite Doppler lock controller
// ============================================================
// Runs for the lifetime of the main SDR page. While a satellite is
// locked and follow mode is on, the receiver dial follows the
// Doppler-corrected downlink. Any deliberate tune from elsewhere in
// the UI turns follow mode off (engine.tune() clears the lock).

import { Component, onCleanup, onMount } from 'solid-js';
import { store } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';
import {
  makeSatrec,
  satelliteDemodMode,
  trackSatellite,
} from './satellite-tracking.js';
import type { SatelliteSelection } from '~/shared';
import {
  serverNowMs,
  startServerClockSync,
} from '../lib/server-clock.js';

function selectionKey(selection: SatelliteSelection | null): string {
  return selection ? `${selection.norad}:${selection.transmitterUuid}` : '';
}

const SatelliteFollowController: Component = () => {
  let lastKey = selectionKey(store.satelliteTrack());
  let appliedKey = '';
  let first = true;
  let wasFollowing = store.satelliteFollow();

  const tick = () => {
    const selection = store.satelliteTrack();
    if (!selection) {
      lastKey = '';
      first = false;
      wasFollowing = false;
      if (store.satelliteFollow()) store.setSatelliteFollow(false);
      return;
    }

    const key = selectionKey(selection);
    const changed = key !== lastKey;
    if (changed) {
      lastKey = key;
      // A newly selected satellite always arms follow mode. The page and pass
      // panel also do this explicitly; this covers cross-tab storage updates.
      store.setSatelliteFollow(true);
      wasFollowing = true;
    }
    const follow = store.satelliteFollow();
    const justEnabled = follow && !wasFollowing;
    wasFollowing = follow;
    const initial = first;
    first = false;

    const rec = makeSatrec(selection);
    if (!rec) return;
    const station = {
      callsign: '',
      location: '',
      lat: selection.stationLat,
      lon: selection.stationLon,
      altKm: selection.stationAltKm,
    };
    const live = trackSatellite(
      rec,
      station,
      new Date(serverNowMs()),
      selection.downlinkHz,
      selection.uplinkHz,
    );
    if (!live) return;

    const targetHz = Math.round(live.correctedDownlinkHz);
    const offset = targetHz - store.centerFrequency();
    const inSpan = Math.abs(offset) <= store.sampleRate() / 2;

    // Apply the transmitter only when the satellite is created/locked or the
    // user re-enables follow, so a manual mode change is not fought.
    if (inSpan && follow && (key !== appliedKey || justEnabled)) {
      engine.setDecoder('');
      engine.setMode(satelliteDemodMode(selection.mode));
      engine.setBandwidth(selection.bandwidthHz);
      appliedKey = key;
    }

    if (!inSpan || !store.satelliteFollow()) return;

    if (changed || justEnabled || (initial && follow)) {
      engine.tune(offset, true);
    } else {
      engine.followTune(offset);
    }
  };

  onMount(() => {
    startServerClockSync();
    const timer = setInterval(tick, 500);
    onCleanup(() => clearInterval(timer));
    tick();
  });

  return null;
};

export default SatelliteFollowController;
