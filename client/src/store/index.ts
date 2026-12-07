// ============================================================
// node-sdr — SolidJS State Store
// ============================================================
// UI-only reactive state using SolidJS signals.
// FFT/audio data bypasses this entirely (imperative canvas/audio).
// ============================================================

import { createSignal, createRoot, createEffect } from 'solid-js';
import type {
  CodecType,
  FftCodecType,
  IqCodecType,
  DemodMode,
  WaterfallColorTheme,
  UITheme,
  DecoderWindowInfo,
  DecoderStatus,
  DecoderSlot,
  DongleInfo,
  DongleProfile,
  PushDongleInfo,
  PushServerConfig,
  UserLocation,
  AdsbAircraft,
  AdsbSnapshot,
  AcarsMessage,
  AcarsStatus,
  AisVessel,
  AisSnapshot,
  Vdl2Message,
  Vdl2Station,
  Vdl2Snapshot,
  HfdlDecode,
  HfdlSnapshot,
  AprsPacket,
  AprsStatus,
  NavtexMessage,
  NavtexStatus,
  IsmDevice,
  IsmStatus,
  PacketFrame,
  PacketStatus,
  WefaxImage,
  WefaxStatus,
  TimeSignalClock,
  TimeSignalStatus,
  SstvImage,
  SstvStatus,
  HellStatus,
  TextModeMessage,
  TextModeStatus,
  MeteorMessage,
  MeteorStatus,
  Js8Message,
  Js8Status,
  DecoderCatalog,
  DecoderFrequency,
  SatelliteSelection,
} from '~/shared';
import {
  decoderFrequencies,
  EQ_BANDS,
  clampEqGain,
  defaultEqGains,
  normalizeEqGains,
} from '~/shared';

export type NrMode = 'lms' | 'spectral';

// All codecs supported by the client (used as fallback when server doesn't send allowedCodecs)
const ALL_FFT_CODECS: FftCodecType[] = ['none', 'adpcm', 'deflate-smooth', 'range'];
const ALL_IQ_CODECS: IqCodecType[] = ['none', 'adpcm', 'opus-lo', 'opus', 'opus-hq'];

// ---- Bookmark type (client localStorage) ----
export interface Bookmark {
  id: string;
  label: string;
  hz: number;
  mode: DemodMode;
  bandwidth: number;
  /** Foreground decoder to restore ('' / undefined = audio only). */
  decoder?: string;
}

// ---- Admin bookmark type (server config, fetched from /api/bookmarks) ----
export interface AdminBookmark {
  id: string;
  name: string;
  frequency: number; // Hz
  mode: string;
  bandwidth?: number;
  description?: string;
  /** "config" = from config.yaml, "file" = from bookmarks directory,
   *  "decoder" = generated read-only calling frequency. */
  source?: 'config' | 'file' | 'decoder';
  /** Whether the client can actually demodulate this mode */
  implemented?: boolean;
}

export type SpectrumFillMode = 'off' | 'solid' | 'gradient';

export type PanelId =
  | 'receiver'
  | 'noiseReduction'
  | 'waterfall'
  | 'bookmarks'
  | 'markers'
  | 'satelliteTrack'
  | 'satellitePasses'
  | 'signal'
  | 'audio'
  | 'compression'
  | 'audioScope'
  | 'worldClocks'
  | 'gaiaWeather';

export type MarkerFilter = 'bookmarks' | 'local' | 'decoder' | 'band';

/** Satellite bookmarks added to the marker ribbon beyond the tracked one. */
export type SatelliteRibbonMode = 'off' | 'aos' | 'upcoming';

// ---- localStorage persistence helper ----
export type EdgeStatus = 'disabled' | 'connecting' | 'live' | 'degraded';
export type FftTransportMode = 'auto' | 'origin' | 'edge';

export interface EdgeInfo {
  enabled: boolean;
  url: string;
  instanceId: string;
  codec: string;
  defaultTransport: FftTransportMode;
  historyBins: number;
}

const NS = 'node-sdr:';

function persist<T>(key: string, defaultValue: T): [() => T, (v: T) => void] {
  let stored: T = defaultValue;
  try {
    const raw = localStorage.getItem(NS + key);
    if (raw !== null) stored = JSON.parse(raw) as T;
  } catch { /* ignore parse errors, use default */ }
  const [get, setRaw] = createSignal<T>(stored);
  const set = (v: T) => {
    setRaw(() => v);
    try { localStorage.setItem(NS + key, JSON.stringify(v)); } catch { /* quota exceeded etc */ }
  };
  // Keep signals in sync when the same setting is changed in another tab.
  // Without this, satellite tracking set from the dedicated page only appears
  // in the main SDR tab after a reload reads localStorage again.
  if (typeof window !== 'undefined') {
    window.addEventListener('storage', (event) => {
      if (event.key !== NS + key) return;
      try {
        setRaw(() => event.newValue === null ? defaultValue : JSON.parse(event.newValue) as T);
      } catch { /* malformed foreign value */ }
    });
  }
  return [get, set];
}

function loadWaterfallRange(): [number, number] {
  try {
    const raw = localStorage.getItem(NS + 'waterfallRange');
    if (raw) {
      const value = JSON.parse(raw);
      if (
        Array.isArray(value) &&
        value.length === 2 &&
        value.every((v) => Number.isFinite(Number(v)))
      ) {
        return [Number(value[0]), Number(value[1])];
      }
    }
  } catch { /* ignore invalid saved range */ }
  return [-60, -10];
}

/**
 * Load the ten-band EQ, migrating the original five-band gain keys
 * (80 Hz, 500 Hz, 1.5 kHz, 4 kHz, 12 kHz) into their new positions.
 */
function loadEqBands(): number[] {
  const gains = defaultEqGains();
  try {
    const raw = localStorage.getItem(NS + 'audio.eqBands');
    if (raw !== null) return normalizeEqGains(JSON.parse(raw));

    const legacy: Array<[string, number]> = [
      ['audio.eqLow', 1],
      ['audio.eqLowMid', 3],
      ['audio.eqMid', 5],
      ['audio.eqHighMid', 7],
      ['audio.eqHigh', 9],
    ];
    for (const [key, index] of legacy) {
      const stored = localStorage.getItem(NS + key);
      if (stored === null) continue;
      const gain = Number(JSON.parse(stored));
      if (Number.isFinite(gain)) gains[index] = clampEqGain(gain);
    }
  } catch { /* ignore malformed saved EQ */ }
  return gains;
}

function createStore() {
  // ---- Connection State ----
  const [connected, setConnected] = createSignal(false);
  const [clientId, setClientId] = createSignal('');

  // ---- Persistent client ID (server-assigned UUID, survives page refresh) ----
  // Empty string means "no ID yet" — server will generate one on first connect.
  const [localClientId, setLocalClientId] = persist<string>('clientId', '');
  // Connection index — identifies this tab among multiple connections for same UUID
  const [connIndex, setConnIndex] = createSignal(0);

  // ---- Dongle / Profile ----
  const [dongles, setDongles] = createSignal<DongleInfo[]>([]);
  const [activeDongleId, setActiveDongleId] = createSignal('');
  const [activeProfile, setActiveProfile] = createSignal<DongleProfile | null>(null);
  const [activeProfileId, setActiveProfileId] = createSignal('');
  const [profiles, setProfiles] = createSignal<DongleProfile[]>([]);
  const [userLocations, setUserLocations] = createSignal<UserLocation[]>([]);

  // ---- Push-based dongle state (from WS notifications) ----
  const [pushDongles, setPushDongles] = createSignal<PushDongleInfo[]>([]);
  const [pushServerConfig, setPushServerConfig] = createSignal<PushServerConfig | null>(null);
  const [configVersion, setConfigVersion] = createSignal(0);
  /** Bumped whenever a profile/wildcard config push changes the profile set. */
  const [profileRevision, setProfileRevision] = createSignal(0);
  const bumpProfileRevision = () => setProfileRevision((value) => value + 1);
  // Connection state: 'connecting' | 'connected' | 'disconnected' | 'unconfigured'
  const [connectionState, setConnectionState] = createSignal<'connecting' | 'connected' | 'disconnected' | 'unconfigured'>('disconnected');

  // ---- Cloudflare edge spectrum ----
  const [edgeInfo, setEdgeInfo] = createSignal<EdgeInfo | null>(null);
  const [edgeStatus, setEdgeStatus] = createSignal<EdgeStatus>('disabled');
  const [edgeLastError, setEdgeLastError] = createSignal('');
  const [fftTransportMode, setFftTransportMode] = persist<FftTransportMode>('fft.transport', 'auto');
  // Server version reported in the WELCOME META message.
  const [serverVersion, setServerVersion] = createSignal('');
  // Reconnect attempt counter (0 = not reconnecting, >0 = attempt N of max)
  const [reconnectAttempt, setReconnectAttempt] = createSignal(0);

  // ---- Tuning ----
  const [centerFrequency, setCenterFrequency] = createSignal(100_000_000);
  const [sampleRate, setSampleRate] = createSignal(2_400_000);
  const [iqSampleRate, setIqSampleRate] = createSignal(240_000); // IQ sub-band rate from server
  const [tuneOffset, setTuneOffset] = createSignal(0);
  const [mode, setMode] = createSignal<DemodMode>('nfm');
  const [bandwidth, setBandwidth] = createSignal(12_500);
  /** Foreground digital decoder: '' = audio, otherwise a decoder mode id. */
  const [decoderMode, setDecoderMode] = createSignal('');
  const [decoderMessages, setDecoderMessages] = createSignal<
    { decoderType: string; data: Record<string, unknown>; receivedAt: number }[]
  >([]);
  /** Exact RF window the foreground decoder consumes. */
  const [decoderWindow, setDecoderWindow] = createSignal<DecoderWindowInfo | null>(null);
  /** Live level/slot status for the foreground decoder. */
  const [decoderStatus, setDecoderStatus] = createSignal<DecoderStatus | null>(null);
  /** Most recent decode-pass summary. */
  const [decoderSlot, setDecoderSlot] = createSignal<DecoderSlot | null>(null);
  /** Bumped on each zoom-spectrum frame so the canvas can redraw. */
  const [decoderScopeSeq, setDecoderScopeSeq] = createSignal(0);
  /** Latest ADS-B aircraft table (replaced whole on each snapshot). */
  const [adsbAircraft, setAdsbAircraft] = createSignal<AdsbAircraft[]>([]);
  /** ADS-B receiver diagnostics; null until the first snapshot. */
  const [adsbStatus, setAdsbStatus] = createSignal<Omit<AdsbSnapshot, 'aircraft'> | null>(null);
  /** Latest ACARS messages (newest first) and receiver diagnostics. */
  const [acarsMessages, setAcarsMessages] = createSignal<AcarsMessage[]>([]);
  const [acarsStatus, setAcarsStatus] = createSignal<AcarsStatus>({
    frames: 0,
    bad: 0,
    level: 0,
  });
  /** Latest AIS vessel table and receiver diagnostics. */
  const [aisVessels, setAisVessels] = createSignal<AisVessel[]>([]);
  const [aisStatus, setAisStatus] = createSignal<Omit<AisSnapshot, 'vessels'> | null>(null);
  /** Latest VDL2 message log, station table and diagnostics. */
  const [vdl2Messages, setVdl2Messages] = createSignal<Vdl2Message[]>([]);
  const [vdl2Stations, setVdl2Stations] = createSignal<Vdl2Station[]>([]);
  const [vdl2Status, setVdl2Status] = createSignal<Omit<Vdl2Snapshot, 'messages' | 'stations'> | null>(null);
  /** Latest HFDL decode log and receiver diagnostics. */
  const [hfdlLog, setHfdlLog] = createSignal<HfdlDecode[]>([]);
  const [hfdlStatus, setHfdlStatus] = createSignal<Omit<HfdlSnapshot, 'log'> | null>(null);
  /** Latest APRS packets and receiver diagnostics. */
  const [aprsPackets, setAprsPackets] = createSignal<AprsPacket[]>([]);
  const [aprsStatus, setAprsStatus] = createSignal<AprsStatus>({
    frames: 0,
    badFcs: 0,
    nonAprs: 0,
    level: 0,
  });
  /** Latest NAVTEX messages and SITOR-B receiver diagnostics. */
  const [navtexMessages, setNavtexMessages] = createSignal<NavtexMessage[]>([]);
  const [navtexStatus, setNavtexStatus] = createSignal<NavtexStatus>({
    inSync: false,
    level: 0,
    reverse: false,
    direct: 0,
    repaired: 0,
    lost: 0,
    messages: 0,
    live: null,
  });
  /** Latest ISM device table and channel diagnostics. */
  const [ismDevices, setIsmDevices] = createSignal<IsmDevice[]>([]);
  const [ismStatus, setIsmStatus] = createSignal<IsmStatus | null>(null);
  /** Latest AX.25 packet monitor frames and modem diagnostics. */
  const [packetFrames, setPacketFrames] = createSignal<PacketFrame[]>([]);
  const [packetStatus, setPacketStatus] = createSignal<PacketStatus>({
    frames: 0,
    badFcs: 0,
    nonAx25: 0,
    level: 0,
    baud: 1200,
  });
  /** Current WEFAX image, grown line by line, and receiver diagnostics. */
  const [wefaxImage, setWefaxImage] = createSignal<WefaxImage | null>(null);
  const [wefaxStatus, setWefaxStatus] = createSignal<WefaxStatus>({
    receiving: false,
    phasing: false,
    lines: 0,
    ioc: 'IOC 576',
    lpm: 120,
    signal: 0,
    subcarrierHz: 0,
    slantPpm: 0,
    imageId: 0,
    width: 0,
    height: 0,
  });
  /** SSTV received images, newest first; the first is the live/current picture. */
  const [sstvImages, setSstvImages] = createSignal<SstvImage[]>([]);
  const [sstvStatus, setSstvStatus] = createSignal<SstvStatus>({
    receiving: false,
    progress: 0,
    signal: 0,
    imageId: 0,
    mode: null,
    width: 0,
    height: 0,
    callsign: null,
    unsupported: null,
  });
  /** Hellschreiber scrolling dot columns, oldest first, and receiver status. */
  const [hellColumns, setHellColumns] = createSignal<Uint8Array[]>([]);
  const [hellStatus, setHellStatus] = createSignal<HellStatus>({
    receiving: false,
    variant: 'FELD',
    columns: 0,
    seq: 0,
    level: 0,
    audioHz: 1500,
  });
  /** Continuous keyboard-mode text (Olivia / THOR / FSQ), oldest first. */
  const [textMessages, setTextMessages] = createSignal<TextModeMessage[]>([]);
  const [textStatus, setTextStatus] = createSignal<TextModeStatus>({
    mode: '',
    level: 0,
    audioHz: 1500,
    listening: false,
  });
  /** Meteor-scatter decodes (MSK144 / FSK441), newest first. */
  const [meteorMessages, setMeteorMessages] = createSignal<MeteorMessage[]>([]);
  const [meteorStatus, setMeteorStatus] = createSignal<MeteorStatus>({
    mode: '',
    level: 0,
    audioHz: 1500,
    period: 15,
    decodes: 0,
    listening: false,
  });
  /** JS8 messages, newest first, and the last station/status snapshot. */
  const [js8Messages, setJs8Messages] = createSignal<Js8Message[]>([]);
  const [js8Status, setJs8Status] = createSignal<Js8Status>({
    speed: 'normal',
    period: 15,
    level: 0,
    decodes: 0,
    listening: false,
    heard: [],
  });
  /** DCF77 / ALS162 decoded clock and receiver status. */
  const [timeSignalClock, setTimeSignalClock] = createSignal<TimeSignalClock | null>(null);
  const [timeSignalStatus, setTimeSignalStatus] = createSignal<TimeSignalStatus>({
    mode: '',
    sync: false,
    bits: 0,
    level: 0,
    listening: false,
    time: null,
  });
  /** Tuning step in Hz. 0 = auto (use bandwidth). User can override. */
  const [tuningStep, setTuningStep] = createSignal(0);

  // Computed: actual tuned frequency
  const tunedFrequency = () => centerFrequency() + tuneOffset();

  // Drag preview: visual tuning offset while the user is fine-tuning. Null when
  // not dragging. The engine/network state (`tuneOffset`) is committed at a
  // lower cadence, so overlays and the frequency dial can stay smooth without
  // re-rendering every other store consumer at pointer rate.
  const [tuningPreview, setTuningPreview] = createSignal<number | null>(null);
  const displayTuneOffset = () => tuningPreview() ?? tuneOffset();
  const displayTunedFrequency = () => centerFrequency() + displayTuneOffset();

  // ---- Audio ----
  const [volume, setVolume] = persist<number>('audio.volume', 0.8);
  const [muted, setMuted] = persist<boolean>('audio.muted', false);
  const [squelch, setSquelch] = persist<number | null>('audio.squelch', null);
  const [signalLevel, setSignalLevel] = createSignal(-120); // dB
  const [snr, setSnr] = createSignal(0); // dB, FFT-derived
  /** Strongest bin inside the tuner passband, for the DOM tuning tag. */
  const [tuningPeak, setTuningPeak] = createSignal<{ hz: number; snr: number } | null>(null);
  const [stereoDetected, setStereoDetected] = createSignal(false);
  const [stereoEnabled, setStereoEnabled] = persist<boolean>('audio.stereoEnabled', true);
  const [stereoThreshold, setStereoThreshold] = persist<number>('audio.stereoThreshold', -60);
  const [balance, setBalance] = persist<number>('audio.balance', 0);
  const [eqBandsRaw, setEqBandsRaw] = persist<number[]>('audio.eqBands', loadEqBands());
  const eqBands = () => normalizeEqGains(eqBandsRaw());
  const setEqBand = (index: number, dB: number) => {
    if (index < 0 || index >= EQ_BANDS.length) return;
    const next = eqBands().slice();
    next[index] = clampEqGain(dB);
    setEqBandsRaw(next);
  };
  const [loudness, setLoudness] = persist<boolean>('audio.loudness', false);

  // ---- Noise Reduction ----
  const [nrEnabled, setNrEnabled] = persist<boolean>('audio.nrEnabled', false);
  const [nrMode, setNrMode] = persist<NrMode>('audio.nrMode', 'lms');
  const [nrStrength, setNrStrength] = persist<number>('audio.nrStrength', 0.5);
  const [nbEnabled, setNbEnabled] = persist<boolean>('audio.nbEnabled', false);
  const [nbLevel, setNbLevel] = persist<number>('audio.nbLevel', 0.5);

  // ---- AGC ----
  const [agcEnabled, setAgcEnabled] = persist<boolean>('audio.agcEnabled', true);
  const [serverAgcEnabled, setServerAgcEnabled] = persist<boolean>('audio.serverAgcEnabled', true);
  const [agcDecayMs, setAgcDecayMs] = persist<number>('audio.agcDecayMs', 250);

  // ---- Audio Filters ----
  const [rumbleFilterEnabled, setRumbleFilterEnabled] = persist<boolean>('audio.rumbleFilter', false);
  const [rumbleFilterCutoff, setRumbleFilterCutoff] = persist<number>('audio.rumbleCutoff', 65);
  const [autoNotchEnabled, setAutoNotchEnabled] = persist<boolean>('audio.autoNotch', false);
  const [hiBlendEnabled, setHiBlendEnabled] = persist<boolean>('audio.hiBlend', false);
  const [hiBlendCutoff, setHiBlendCutoff] = persist<number>('audio.hiBlendCutoff', 2500);
  /** Track signal level: strong signals keep stereo, weak ones fade to mono. */
  const [hiBlendAuto, setHiBlendAuto] = persist<boolean>('audio.hiBlendAuto', false);
  /** Live cutoff when auto hi-blend is on (not persisted: updated per level tick). */
  const [hiBlendAutoCutoff, setHiBlendAutoCutoff] = createSignal(2500);
  const [softMuteEnabled, setSoftMuteEnabled] = persist<boolean>('audio.softMute', false);
  /** Soft mute threshold in dB — below this level, volume is progressively reduced */
  const [softMuteThreshold, setSoftMuteThreshold] = persist<number>('audio.softMuteThreshold', -40);
  /** FM de-emphasis time constant: 75 µs (Americas) or 50 µs (Europe/Asia). */
  const [deemphasisUs, setDeemphasisUs] = persist<number>('audio.deemphasisUs', 75);

  // ---- Display ----
  const [waterfallTheme, setWaterfallTheme] = persist<WaterfallColorTheme>('waterfallTheme', 'fire');
  const [uiTheme, setUITheme] = persist<UITheme>('uiTheme', 'neon');
  const [storedWaterfallMin, storedWaterfallMax] = loadWaterfallRange();
  const [waterfallMin, setWaterfallMin] = createSignal(storedWaterfallMin);
  const [waterfallMax, setWaterfallMax] = createSignal(storedWaterfallMax);
  const [waterfallAutoRange, setWaterfallAutoRange] = persist<boolean>('waterfallAutoRange', true);
  const [waterfallGamma, setWaterfallGamma] = persist<number>('waterfallGamma', 1.0);
  const [waterfallSpeed, setWaterfallSpeed] = persist<number>('waterfallSpeed', 30); // fps
  let waterfallRangeTimer: ReturnType<typeof setTimeout> | undefined;
  // Auto-range updates the live min/max continuously, so only persist the
  // manual range (and debounce it) to avoid writing localStorage every frame.
  createEffect(() => {
    const min = waterfallMin();
    const max = waterfallMax();
    if (waterfallAutoRange()) {
      if (waterfallRangeTimer) {
        clearTimeout(waterfallRangeTimer);
        waterfallRangeTimer = undefined;
      }
      return;
    }
    if (waterfallRangeTimer) clearTimeout(waterfallRangeTimer);
    waterfallRangeTimer = setTimeout(() => {
      try {
        localStorage.setItem(NS + 'waterfallRange', JSON.stringify([min, max]));
      } catch { /* storage unavailable */ }
    }, 250);
  });
  const [spectrumPlotHeight, setSpectrumPlotHeight] = persist<number>('spectrumPlotHeight', 120);
  const [fftSize, setFftSize] = createSignal(2048);
  // Per-client secondary FFT (decoder + signal analysis) frame rate.
  const [secondaryFftFps, setSecondaryFftFps] = persist<number>('secondaryFftFps', 16);

  // ---- Audio Start State ----
  // Persisted so HMR/reconnect can restore audio without another user gesture.
  const [audioStarted, setAudioStarted] = persist<boolean>('audio.started', false);
  /** Server-side FreeDV RADE decode. The selected IQ codec transports the decoded speech. */
  const [freedvRade, setFreedvRade] = persist<boolean>('audio.freedvRade', false);
  // Non-persisted: true only once AudioContext is actually running this session.
  const [audioRunning, setAudioRunning] = createSignal(false);

  // ---- UI State ----
  const [sidebarOpen, setSidebarOpen] = persist<boolean>('sidebarOpen', true);
  const [rightSidebarOpen, setRightSidebarOpen] = persist<boolean>('rightSidebarOpen', true);
  const [tuningHudVisible, setTuningHudVisible] = persist<boolean>('tuningHudVisible', true);
  const [signalHudVisible, setSignalHudVisible] = persist<boolean>('signalHudVisible', true);
  const [decoderPanelOpen, setDecoderPanelOpen] = createSignal(false);
  const [analysisPanelOpen, setAnalysisPanelOpen] = createSignal(false);
  const [sttPanelOpen, setSttPanelOpen] = createSignal(false);
  const [identifierOpen, setIdentifierOpen] = createSignal(false);
  const [isAdmin, setIsAdmin] = createSignal(false);
  const [adminSection, setAdminSection] = createSignal<'dongles' | 'profiles' | 'server'>('dongles');

  // Collapsible side-panel state. Stored as a sparse map so new panels can be
  // added with their own default without rewriting every existing preference.
  const DEFAULT_PANEL_STATE: Record<PanelId, boolean> = {
    receiver: true,
    noiseReduction: false,
    waterfall: false,
    bookmarks: false,
    markers: false,
    satelliteTrack: true,
    satellitePasses: false,
    signal: true,
    audio: false,
    compression: false,
    audioScope: false,
    worldClocks: false,
    gaiaWeather: false,
  };
  const [panelState, setPanelState] = persist<Partial<Record<PanelId, boolean>>>('panelsOpen', {});
  const isPanelOpen = (id: PanelId) => panelState()[id] ?? DEFAULT_PANEL_STATE[id];
  const setPanelOpen = (id: PanelId, open: boolean) => {
    setPanelState({ ...panelState(), [id]: open });
  };
  const [meterStyle, setMeterStyle] = persist<'bar' | 'needle'>('meterStyle', 'needle');
  const [audioSpectrumVisible, setAudioSpectrumVisible] = persist<boolean>('audioSpectrumVisible', true);
  const [spectrumPeakHold, setSpectrumPeakHold] = persist<boolean>('spectrumPeakHold', false);
  const [spectrumSignalFill, setSpectrumSignalFill] = persist<SpectrumFillMode>('spectrumFill', 'gradient');
  const [spectrumPaused, setSpectrumPaused] = createSignal(false);
  const [spectrumAveraging, setSpectrumAveraging] = persist<'fast' | 'med' | 'slow'>('spectrumAveraging', 'fast');
  const [spectrumNoiseFloor, setSpectrumNoiseFloor] = persist<boolean>('spectrumNoiseFloor', false);
  // Zoom viewport [start, end] as fractions of full bandwidth 0..1
  const [spectrumZoom, setSpectrumZoom] = createSignal<[number, number]>([0, 1]);
  const [spectrumRangeSelect, setSpectrumRangeSelect] = createSignal(false);
  // Signal markers: array of absolute Hz frequencies
  const [signalMarkers, setSignalMarkers] = createSignal<number[]>([]);

  // ---- Satellite tracker on the waterfall ribbon ----
  const [satelliteTrack, setSatelliteTrack] = persist<SatelliteSelection | null>(
    'satellite.track',
    null,
  );
  const [satelliteFollow, setSatelliteFollow] = persist<boolean>(
    'satellite.follow',
    true,
  );
  const [satelliteRibbonMode, setSatelliteRibbonMode] = persist<SatelliteRibbonMode>(
    'satellite.ribbonMode',
    'off',
  );

  // ---- Frequency Bookmarks (localStorage-persisted) ----
  const [bookmarksRaw, setBookmarksRaw] = persist<Bookmark[]>('bookmarks', []);
  const setBookmarks = (bm: Bookmark[]) => {
    setBookmarksRaw(bm);
    // Keep signal markers in sync with bookmark frequencies
    setSignalMarkers(bm.map(b => b.hz));
  };
  const bookmarks = bookmarksRaw;
  // Init markers from stored bookmarks on load
  setSignalMarkers(bookmarksRaw().map(b => b.hz));

  // ---- Marker navigation filters ----
  const [markerFilters, setMarkerFilters] = persist<MarkerFilter[]>(
    'markerFilters',
    ['bookmarks', 'local', 'decoder', 'band'],
  );

  // ---- Admin Bookmarks (fetched from /api/bookmarks.json after connect) ----
  const [adminBookmarks, setAdminBookmarks] = createSignal<AdminBookmark[]>([]);
  // ---- Read-only decoder calling-frequency catalogue ----
  const [decoderCatalog, setDecoderCatalog] = createSignal<DecoderCatalog | null>(null);
  const [decoderCatalogLoading, setDecoderCatalogLoading] = createSignal(false);

  async function loadDecoderCatalog(): Promise<void> {
    setDecoderCatalogLoading(true);
    try {
      const res = await fetch('/api/decoder/catalog.json');
      if (res.ok) {
        const data = (await res.json()) as DecoderCatalog;
        if (Array.isArray(data.modes)) setDecoderCatalog(data);
      }
    } catch {
      // Keep the static fallback in decoder-info.ts.
    } finally {
      setDecoderCatalogLoading(false);
    }
  }

  /** Prefer the server catalogue; fall back to the bundled reference list. */
  function decoderFrequenciesFor(mode: string): DecoderFrequency[] {
    const entry = decoderCatalog()?.modes.find(
      (m) => m.mode.toLowerCase() === mode.trim().toLowerCase(),
    );
    return entry?.frequencies?.length ? entry.frequencies : decoderFrequencies(mode);
  }

  // ---- Codec Preferences (localStorage-persisted) ----
  const [fftCodec, setFftCodec] = persist<FftCodecType>('codec.fft', 'range');
  const [iqCodec, setIqCodec] = persist<IqCodecType>('codec.iq', 'opus');

  // ---- Available Codecs (from server 'welcome' message) ----
  // Initialized to all codecs; restricted by server on connect.
  const [availableFftCodecs, setAvailableFftCodecs] = createSignal<FftCodecType[]>(ALL_FFT_CODECS);
  const [availableIqCodecs, setAvailableIqCodecs] = createSignal<IqCodecType[]>(ALL_IQ_CODECS);
  const [serverRadeAvailable, setServerRadeAvailable] = createSignal(false);

  // ---- Bandwidth / Throughput Metrics ----
  const [fftRate, setFftRate] = createSignal(0);         // FFT frames/sec
  const [iqRate, setIqRate] = createSignal(0);           // IQ samples/sec
  const [wsBytes, setWsBytes] = createSignal(0);         // WebSocket bytes/sec (total inbound)
  const [wsBytesHistory, setWsBytesHistory] = createSignal<number[]>([]); // last 30 seconds
  const [edgeBytes, setEdgeBytes] = createSignal(0);
  const [edgeBytesHistory, setEdgeBytesHistory] = createSignal<number[]>([]);
  // Server-reported total outbound bandwidth (all clients); -1 = unknown.
  const [serverWsBytes, setServerWsBytes] = createSignal(-1);
  const [serverWsBytesHistory, setServerWsBytesHistory] = createSignal<number[]>([]);

  // ---- Server Stats (broadcast every 2s) ----
  const [serverCpu, setServerCpu] = createSignal(0);     // server process CPU %
  const [serverMem, setServerMem] = createSignal(0);     // server process RSS MB
  const [serverClients, setServerClients] = createSignal(0); // total connected clients

  // ---- Codec Performance Stats (bytes/sec) ----
  const [fftWireBytes, setFftWireBytes] = createSignal(0);   // FFT wire bytes/sec (compressed)
  const [fftRawBytes, setFftRawBytes] = createSignal(0);     // FFT u8-equivalent bytes/sec (1 byte/bin)
  const [iqWireBytes, setIqWireBytes] = createSignal(0);     // IQ wire bytes/sec (compressed)
  const [iqRawBytes, setIqRawBytes] = createSignal(0);       // IQ equivalent raw bytes/sec

  // ---- RDS Data (WFM only) ----
  const [rdsPs, setRdsPs] = createSignal('');                 // Programme Service name (8 chars)
  const [rdsRt, setRdsRt] = createSignal('');                 // RadioText (up to 64 chars)
  const [rdsPty, setRdsPty] = createSignal('');               // Programme Type name
  const [rdsPi, setRdsPi] = createSignal('');                 // PI code (hex string)
  const [rdsSynced, setRdsSynced] = createSignal(false);      // RDS sync acquired
  const [rdsClock, setRdsClock] = createSignal('');            // Station clock from group 4A

  // ---- Music identification ----
  const [identifyState, setIdentifyState] = createSignal<'idle' | 'capturing' | 'querying' | 'done' | 'error'>('idle');
  const [identifyResult, setIdentifyResult] = createSignal<null | {
    match: boolean;
    title?: string;
    artist?: string;
    album?: string;
    spotify?: string;
    youtube?: string;
    apple?: string;
    service?: string;
    error?: string; // set on failure so the UI can show what went wrong
  }>(null);

  // Timestamp (ms) until which the Identify button should be disabled after a
  // frequency change on ADPCM/none codecs (ring buffer needs to refill).
  // 0 = not waiting. Opus is exempt — the server ring is independent of client tuning.
  const [identifyReadyAt, setIdentifyReadyAt] = createSignal(0);

  // ---- Toast notifications (server-pushed or client-generated) ----
  const [toasts, setToasts] = createSignal<Array<{ id: number; message: string; code?: string }>>([]);
  let toastSeq = 0;

  return {
    // Connection
    connected, setConnected,
    clientId, setClientId,
    localClientId, setLocalClientId,
    connIndex, setConnIndex,

    // Dongle / Profile
    dongles, setDongles,
    activeDongleId, setActiveDongleId,
    activeProfile, setActiveProfile,
    activeProfileId, setActiveProfileId,
    profiles, setProfiles,

    // Push-based state
    pushDongles, setPushDongles,
    pushServerConfig, setPushServerConfig,
    userLocations, setUserLocations,
    configVersion, setConfigVersion,
    profileRevision, bumpProfileRevision,
    connectionState, setConnectionState,
    edgeInfo, setEdgeInfo,
    edgeStatus, setEdgeStatus,
    edgeLastError, setEdgeLastError,
    fftTransportMode, setFftTransportMode,
    serverVersion, setServerVersion,
    reconnectAttempt, setReconnectAttempt,

    // Tuning
    centerFrequency, setCenterFrequency,
    sampleRate, setSampleRate,
    iqSampleRate, setIqSampleRate,
    tuneOffset, setTuneOffset,
    mode, setMode,
    bandwidth, setBandwidth,
    decoderMode, setDecoderMode,
    decoderMessages,
    decoderWindow, setDecoderWindow,
    decoderStatus, setDecoderStatus,
    decoderSlot, setDecoderSlot,
    decoderScopeSeq, setDecoderScopeSeq,
    clearDecoderState: () => {
      setDecoderWindow(null);
      setDecoderStatus(null);
      setDecoderSlot(null);
      setDecoderScopeSeq(0);
    },
    addDecoderMessage: (decoderType: string, data: Record<string, unknown>) => {
      setDecoderMessages((prev) => [
        { decoderType, data, receivedAt: Date.now() },
        ...prev,
      ].slice(0, 200));
    },
    clearDecoderMessages: () => setDecoderMessages([]),
    adsbAircraft,
    adsbStatus,
    /** Fold one `decoderType: "adsb"` snapshot into reactive state. */
    applyAdsbSnapshot: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const snapshot = data as Partial<AdsbSnapshot>;
      setAdsbAircraft(Array.isArray(snapshot.aircraft) ? snapshot.aircraft : []);
      setAdsbStatus({
        unavailable: snapshot.unavailable ?? null,
        degraded: snapshot.degraded ?? null,
        suggestCenterHz: snapshot.suggestCenterHz ?? null,
        windowCenterHz: snapshot.windowCenterHz ?? 0,
        windowRateHz: snapshot.windowRateHz ?? 0,
        preambles: snapshot.preambles ?? 0,
        frames: snapshot.frames ?? 0,
        repaired: snapshot.repaired ?? 0,
        badCrc: snapshot.badCrc ?? 0,
        unmatched: snapshot.unmatched ?? 0,
      });
    },
    clearAdsb: () => {
      setAdsbAircraft([]);
      setAdsbStatus(null);
    },
    acarsMessages,
    acarsStatus,
    /** Fold one `decoderType: "acars"` event (message or status) into state. */
    applyAcarsEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        frames?: number;
        bad?: number;
        level?: number;
        afcHz?: number;
        acars?: AcarsMessage;
      };
      if (event.kind === 'status') {
        setAcarsStatus({
          frames: event.frames ?? 0,
          bad: event.bad ?? 0,
          level: event.level ?? 0,
          afcHz: event.afcHz ?? 0,
        });
        return;
      }
      if (event.kind === 'message' && event.acars) {
        const message = { ...event.acars, receivedAt: Date.now() };
        setAcarsMessages((prev) => [message, ...prev].slice(0, 300));
      }
    },
    clearAcars: () => {
      setAcarsMessages([]);
      setAcarsStatus({ frames: 0, bad: 0, level: 0 });
    },
    aisVessels,
    aisStatus,
    /** Fold one `decoderType: "ais"` snapshot into reactive state. */
    applyAisSnapshot: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const snapshot = data as Partial<AisSnapshot>;
      setAisVessels(Array.isArray(snapshot.vessels) ? snapshot.vessels : []);
      setAisStatus({
        channels: Array.isArray(snapshot.channels) ? snapshot.channels : [],
        unavailable: snapshot.unavailable ?? null,
        degraded: snapshot.degraded ?? null,
        suggestCenterHz: snapshot.suggestCenterHz ?? null,
        windowCenterHz: snapshot.windowCenterHz ?? 0,
        windowRateHz: snapshot.windowRateHz ?? 0,
        bursts: snapshot.bursts ?? 0,
        messages: snapshot.messages ?? 0,
        badFcs: snapshot.badFcs ?? 0,
        unsupported: snapshot.unsupported ?? 0,
        samplesPerBit: snapshot.samplesPerBit ?? 0,
        offsetHz: snapshot.offsetHz ?? null,
      });
    },
    clearAis: () => {
      setAisVessels([]);
      setAisStatus(null);
    },
    vdl2Messages,
    vdl2Stations,
    vdl2Status,
    hfdlLog,
    hfdlStatus,
    /** Fold one `decoderType: "hfdl"` snapshot into reactive state. */
    applyHfdlSnapshot: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const snapshot = data as Partial<HfdlSnapshot>;
      setHfdlLog(Array.isArray(snapshot.log) ? snapshot.log : []);
      setHfdlStatus({
        running: snapshot.running ?? false,
        levelDbfs: snapshot.levelDbfs ?? 0,
        bursts: snapshot.bursts ?? 0,
        decodes: snapshot.decodes ?? 0,
        unavailable: snapshot.unavailable ?? null,
        degraded: snapshot.degraded ?? null,
        suggestCenterHz: snapshot.suggestCenterHz ?? null,
        windowCenterHz: snapshot.windowCenterHz ?? 0,
        windowRateHz: snapshot.windowRateHz ?? 0,
      });
    },
    clearHfdl: () => {
      setHfdlLog([]);
      setHfdlStatus(null);
    },
    aprsPackets,
    aprsStatus,
    /** Fold one `decoderType: "aprs"` packet or status event into state. */
    applyAprsEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        frames?: number;
        badFcs?: number;
        nonAprs?: number;
        level?: number;
        text?: string;
        aprs?: AprsPacket;
      };
      if (event.kind === 'status') {
        setAprsStatus({
          frames: event.frames ?? 0,
          badFcs: event.badFcs ?? 0,
          nonAprs: event.nonAprs ?? 0,
          level: event.level ?? 0,
        });
        return;
      }
      if (event.kind === 'packet' && event.aprs) {
        const packet = { ...event.aprs, text: event.text ?? event.aprs.raw };
        setAprsPackets((prev) => [packet, ...prev].slice(0, 500));
      }
    },
    clearAprs: () => {
      setAprsPackets([]);
      setAprsStatus({ frames: 0, badFcs: 0, nonAprs: 0, level: 0 });
    },
    navtexMessages,
    navtexStatus,
    /** Fold one `decoderType: "navtex"` message or status event into state. */
    applyNavtexEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<NavtexStatus> & {
        kind?: string;
        navtex?: NavtexMessage;
      };
      if (event.kind === 'status') {
        setNavtexStatus({
          inSync: event.inSync ?? false,
          level: event.level ?? 0,
          reverse: event.reverse ?? false,
          direct: event.direct ?? 0,
          repaired: event.repaired ?? 0,
          lost: event.lost ?? 0,
          messages: event.messages ?? 0,
          live: event.live ?? null,
        });
        return;
      }
      if (event.kind === 'message' && event.navtex) {
        const message = event.navtex;
        setNavtexMessages((prev) => {
          const key = (m: NavtexMessage) => `${m.station}|${m.subject}|${m.serial}`;
          const next = prev.filter((m) => key(m) !== key(message));
          return [message, ...next].slice(0, 200);
        });
      }
    },
    clearNavtex: () => {
      setNavtexMessages([]);
      setNavtexStatus({
        inSync: false,
        level: 0,
        reverse: false,
        direct: 0,
        repaired: 0,
        lost: 0,
        messages: 0,
        live: null,
      });
    },
    packetFrames,
    packetStatus,
    /** Fold one `decoderType: "packet"` event into state. */
    applyPacketEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<PacketStatus> & {
        kind?: string;
        packet?: PacketFrame;
      };
      if (event.kind === 'status') {
        setPacketStatus({
          frames: event.frames ?? 0,
          badFcs: event.badFcs ?? 0,
          nonAx25: event.nonAx25 ?? 0,
          level: event.level ?? 0,
          baud: event.baud ?? 1200,
        });
        return;
      }
      if (event.kind === 'packet' && event.packet) {
        setPacketFrames((prev) => [event.packet!, ...prev].slice(0, 1000));
      }
    },
    clearPacket: () => {
      setPacketFrames([]);
      setPacketStatus({ frames: 0, badFcs: 0, nonAx25: 0, level: 0, baud: 1200 });
    },
    wefaxImage,
    wefaxStatus,
    /** Fold one `decoderType: "wefax"` event into the current image/status. */
    applyWefaxEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<WefaxStatus> & {
        kind?: string;
        imageId?: number;
        width?: number;
        height?: number;
        lpm?: number;
        ioc?: string;
        gray?: string;
        y?: number;
        byTone?: boolean;
      };
      if (event.kind === 'status') {
        setWefaxStatus({
          receiving: event.receiving ?? false,
          phasing: event.phasing ?? false,
          lines: event.lines ?? 0,
          ioc: event.ioc ?? 'IOC 576',
          lpm: event.lpm ?? 120,
          signal: event.signal ?? 0,
          subcarrierHz: event.subcarrierHz ?? 0,
          slantPpm: event.slantPpm ?? 0,
          imageId: event.imageId ?? 0,
          width: event.width ?? 0,
          height: event.height ?? 0,
        });
        return;
      }
      if (event.kind === 'start') {
        setWefaxImage({
          imageId: event.imageId ?? 0,
          width: event.width ?? 1809,
          height: 0,
          ioc: event.ioc ?? 'IOC 576',
          lpm: event.lpm ?? 120,
          complete: false,
          rows: [],
        });
        return;
      }
      if (event.kind === 'line' && event.gray) {
        const binary = atob(event.gray);
        const row = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i += 1) row[i] = binary.charCodeAt(i);
        setWefaxImage((previous) => {
          const width = event.width ?? previous?.width ?? row.length;
          const image = previous && previous.imageId === (event.imageId ?? previous.imageId)
            ? previous
            : {
                imageId: event.imageId ?? 0,
                width,
                height: 0,
                ioc: event.ioc ?? 'IOC 576',
                lpm: event.lpm ?? 120,
                complete: false,
                rows: [] as Uint8Array[],
              };
          const y = Math.max(0, Math.min(2600, event.y ?? image.rows.length));
          const rows = image.rows.slice();
          while (rows.length < y) rows.push(new Uint8Array(image.width));
          rows[y] = row;
          return {
            ...image,
            width,
            height: Math.max(image.height, y + 1),
            rows,
          };
        });
        return;
      }
      if (event.kind === 'complete') {
        setWefaxImage((previous) => previous ? {
          ...previous,
          height: Math.max(previous.height, event.height ?? previous.height),
          complete: true,
          byTone: event.byTone,
        } : previous);
      }
    },
    clearWefax: () => {
      setWefaxImage(null);
      setWefaxStatus({
        receiving: false,
        phasing: false,
        lines: 0,
        ioc: 'IOC 576',
        lpm: 120,
        signal: 0,
        subcarrierHz: 0,
        slantPpm: 0,
        imageId: 0,
        width: 0,
        height: 0,
      });
    },
    sstvImages,
    sstvStatus,
    /** Fold one `decoderType: "sstv"` event into the image history/status. */
    applySstvEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        imageId?: number;
        sstvMode?: string | null;
        width?: number;
        height?: number;
        y?: number;
        rgb?: string;
        callsign?: string | null;
        receiving?: boolean;
        progress?: number;
        signal?: number;
        unsupported?: string | null;
        name?: string;
      };
      if (event.kind === 'status') {
        setSstvStatus({
          receiving: event.receiving ?? false,
          progress: event.progress ?? 0,
          signal: event.signal ?? 0,
          imageId: event.imageId ?? 0,
          mode: event.sstvMode ?? null,
          width: event.width ?? 0,
          height: event.height ?? 0,
          callsign: event.callsign ?? null,
          unsupported: event.unsupported ?? null,
        });
        return;
      }
      if (event.kind === 'start') {
        const image: SstvImage = {
          imageId: event.imageId ?? 0,
          width: event.width ?? 320,
          height: event.height ?? 256,
          mode: event.sstvMode ?? null,
          complete: false,
          callsign: null,
          rows: [],
        };
        setSstvImages((previous) => [image, ...previous].slice(0, 12));
        setSstvStatus((previous) => ({
          ...previous,
          receiving: true,
          progress: 0,
          imageId: image.imageId,
          mode: image.mode,
          width: image.width,
          height: image.height,
          callsign: null,
          unsupported: null,
        }));
        return;
      }
      if (event.kind === 'line' && event.rgb) {
        const binary = atob(event.rgb);
        const row = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i += 1) row[i] = binary.charCodeAt(i);
        setSstvImages((previous) => {
          const imageId = event.imageId ?? 0;
          let found = false;
          const updated = previous.map((image) => {
            if (image.imageId !== imageId) return image;
            found = true;
            const width = event.width ?? image.width;
            const y = event.y ?? image.rows.length;
            const rows = image.rows.slice();
            rows[y] = row;
            return {
              ...image,
              width,
              height: Math.max(image.height, event.height ?? y + 1),
              rows,
            };
          });
          if (found) return updated;
          // Free-run (no VIS) decoding can begin with a line event.
          const width = event.width ?? 320;
          const height = event.height ?? 256;
          const rows: Uint8Array[] = [];
          rows[event.y ?? 0] = row;
          return [
            {
              imageId,
              width,
              height,
              mode: event.sstvMode ?? null,
              complete: false,
              callsign: null,
              rows,
            },
            ...previous,
          ].slice(0, 12);
        });
        return;
      }
      if (event.kind === 'id') {
        setSstvImages((previous) =>
          previous.map((image) =>
            image.imageId === (event.imageId ?? image.imageId)
              ? { ...image, callsign: event.callsign ?? image.callsign }
              : image
          )
        );
        setSstvStatus((previous) => ({ ...previous, callsign: event.callsign ?? previous.callsign }));
        return;
      }
      if (event.kind === 'complete') {
        setSstvImages((previous) =>
          previous.map((image) =>
            image.imageId === (event.imageId ?? image.imageId)
              ? {
                  ...image,
                  complete: true,
                  height: Math.max(image.height, event.height ?? image.height),
                  callsign: event.callsign ?? image.callsign,
                }
              : image
          )
        );
        setSstvStatus((previous) => ({
          ...previous,
          receiving: false,
          progress: 1,
          callsign: event.callsign ?? previous.callsign,
        }));
        return;
      }
      if (event.kind === 'unsupported') {
        setSstvStatus((previous) => ({
          ...previous,
          unsupported: event.name ?? 'unsupported SSTV mode',
        }));
      }
    },
    clearSstv: () => {
      setSstvImages([]);
      setSstvStatus({
        receiving: false,
        progress: 0,
        signal: 0,
        imageId: 0,
        mode: null,
        width: 0,
        height: 0,
        callsign: null,
        unsupported: null,
      });
    },
    hellColumns,
    hellStatus,
    applyHellEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        rows?: number;
        cols?: string;
        variant?: string;
        receiving?: boolean;
        columns?: number;
        seq?: number;
        level?: number;
        audioHz?: number;
      };
      if (event.kind === 'status') {
        setHellStatus({
          receiving: event.receiving ?? false,
          variant: event.variant ?? 'FELD',
          columns: event.columns ?? 0,
          seq: event.seq ?? 0,
          level: event.level ?? 0,
          audioHz: event.audioHz ?? 1500,
        });
        return;
      }
      if (event.kind !== 'columns' || !event.cols) return;
      const rows = event.rows ?? 14;
      const binary = atob(event.cols);
      const incoming: Uint8Array[] = [];
      for (let offset = 0; offset + rows <= binary.length; offset += rows) {
        const column = new Uint8Array(rows);
        for (let y = 0; y < rows; y += 1) {
          column[y] = binary.charCodeAt(offset + y);
        }
        incoming.push(column);
      }
      setHellColumns((previous) => [...previous, ...incoming].slice(-2000));
      setHellStatus((previous) => ({
        ...previous,
        receiving: true,
        columns: event.columns ?? previous.columns + incoming.length,
        seq: event.seq ?? previous.seq,
      }));
    },
    clearHell: () => {
      setHellColumns([]);
      setHellStatus({
        receiving: false,
        variant: 'FELD',
        columns: 0,
        seq: 0,
        level: 0,
        audioHz: 1500,
      });
    },
    textMessages,
    textStatus,
    /** Fold one Olivia/THOR/FSQ text or status event into state. */
    applyTextEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<TextModeMessage> & Partial<TextModeStatus> & {
        kind?: string;
      };
      if (event.kind === 'status') {
        setTextStatus({
          mode: event.mode ?? '',
          level: event.level ?? 0,
          audioHz: event.audioHz ?? 1500,
          listening: event.listening ?? true,
          baud: event.baud,
          shiftHz: event.shiftHz,
          reverse: event.reverse,
          afcHz: event.afcHz,
          confidence: event.confidence,
          wpm: event.wpm,
          snrDb: event.snrDb,
        });
        return;
      }
      if (event.kind !== 'text' || typeof event.text !== 'string' || !event.text) return;
      const message: TextModeMessage = {
        at: event.at ?? Math.floor(Date.now() / 1000),
        mode: event.mode ?? '',
        text: event.text,
        rfHz: event.rfHz ?? 0,
        audioHz: event.audioHz ?? 1500,
        level: event.level ?? 0,
      };
      setTextMessages((previous) => [...previous, message].slice(-4000));
      setTextStatus((previous) => ({
        ...previous,
        mode: message.mode,
        level: message.level,
        audioHz: message.audioHz,
        listening: true,
      }));
    },
    clearText: () => {
      setTextMessages([]);
      setTextStatus({ mode: '', level: 0, audioHz: 1500, listening: false });
    },
    meteorMessages,
    meteorStatus,
    /** Fold one MSK144/FSK441 decode or status event into state. */
    applyMeteorEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<MeteorMessage> &
        Partial<MeteorStatus> & { kind?: string };
      if (event.kind === 'status') {
        setMeteorStatus({
          mode: event.mode ?? '',
          level: event.level ?? 0,
          audioHz: event.audioHz ?? 1500,
          period: event.period ?? 15,
          decodes: event.decodes ?? 0,
          listening: event.listening ?? false,
        });
        return;
      }
      if (event.kind !== 'decode' || typeof event.text !== 'string' || !event.text) return;
      const message: MeteorMessage = {
        at: event.at ?? Math.floor(Date.now() / 1000),
        mode: event.mode ?? '',
        text: event.text,
        rfHz: event.rfHz ?? 0,
        audioHz: event.audioHz ?? 1500,
        snrDb: event.snrDb ?? 0,
        dtSec: event.dtSec ?? 0,
        durationSec: event.durationSec,
        confidence: event.confidence,
        variant: event.variant,
        fit: event.fit,
        hardErrors: event.hardErrors,
        period: event.period ?? 15,
      };
      setMeteorMessages((previous) => [message, ...previous].slice(0, 1000));
      setMeteorStatus((previous) => ({
        ...previous,
        mode: message.mode,
        audioHz: message.audioHz,
        period: message.period,
        listening: true,
      }));
    },
    clearMeteor: () => {
      setMeteorMessages([]);
      setMeteorStatus({
        mode: '',
        level: 0,
        audioHz: 1500,
        period: 15,
        decodes: 0,
        listening: false,
      });
    },
    js8Messages,
    js8Status,
    /** Fold one `decoderType: "js8"` message or status event into state. */
    applyJs8Event: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        id?: string;
        mode?: string;
        text?: string;
        rfHz?: number;
        audioHz?: number;
        snrDb?: number;
        speed?: string;
        period?: number;
        level?: number;
        decodes?: number;
        listening?: boolean;
        heard?: { call: string; lastSlotUtc: number }[];
        js8?: Partial<Js8Message>;
      };

      if (event.kind === 'status') {
        setJs8Status((previous) => ({
          speed: event.speed ?? previous.speed,
          period: event.period ?? previous.period,
          level: event.level ?? previous.level,
          decodes: event.decodes ?? previous.decodes,
          listening: event.listening ?? previous.listening,
          heard: Array.isArray(event.heard) ? event.heard : previous.heard,
        }));
        return;
      }

      if (event.kind !== 'message') return;
      const js8 = event.js8 ?? {};
      const message: Js8Message = {
        at: Date.now() / 1000,
        from: js8.from ?? '',
        to: js8.to ?? '',
        cmd: js8.cmd ?? null,
        text: js8.text ?? event.text ?? '',
        rfHz: event.rfHz ?? 0,
        audioHz: js8.audioHz ?? event.audioHz ?? 1500,
        snrDb: js8.snrDb ?? event.snrDb ?? 0,
        firstSlotUtc: js8.firstSlotUtc ?? event.period ?? 0,
        lastSlotUtc: js8.lastSlotUtc ?? event.period ?? 0,
        frames: js8.frames ?? 1,
        complete: js8.complete ?? true,
        toMe: js8.toMe ?? false,
        speed: js8.speed ?? event.speed ?? 'normal',
      };
      if (!message.text) return;
      setJs8Messages((previous) => [message, ...previous].slice(0, 1000));
    },
    clearJs8: () => {
      setJs8Messages([]);
      setJs8Status({
        speed: 'normal',
        period: 15,
        level: 0,
        decodes: 0,
        listening: false,
        heard: [],
      });
    },
    timeSignalClock,
    timeSignalStatus,
    /** Fold one `decoderType: "dcf77" | "als162"` event into state. */
    applyTimeSignalEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as Partial<TimeSignalStatus> & {
        kind?: string;
        time?: TimeSignalClock | null;
      };
      if (event.kind === 'status') {
        setTimeSignalStatus({
          mode: event.mode ?? '',
          sync: event.sync ?? false,
          bits: event.bits ?? 0,
          second: event.second,
          pulses: event.pulses,
          level: event.level ?? 0,
          listening: event.listening ?? false,
          time: event.time ?? null,
        });
        if (event.time) setTimeSignalClock(event.time);
        return;
      }
      if (event.kind === 'time' && event.time) {
        setTimeSignalClock(event.time);
        setTimeSignalStatus((previous) => ({
          ...previous,
          mode: event.mode ?? previous.mode,
          sync: true,
          listening: true,
          time: event.time ?? null,
        }));
      }
    },
    clearTimeSignal: () => {
      setTimeSignalClock(null);
      setTimeSignalStatus({
        mode: '',
        sync: false,
        bits: 0,
        level: 0,
        listening: false,
        time: null,
      });
    },
    ismDevices,
    ismStatus,
    /** Fold one `decoderType: "ism"` reports/status event into state. */
    applyIsmEvent: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const event = data as {
        kind?: string;
        devices?: IsmDevice[];
        channels?: IsmStatus['channels'];
        unavailable?: string | null;
        suggestCenterHz?: number | null;
        bursts?: number;
        decodes?: number;
        windowCenterHz?: number;
        windowRateHz?: number;
      };
      if (event.kind === 'reports') {
        setIsmDevices(Array.isArray(event.devices) ? event.devices : []);
        return;
      }
      if (event.kind === 'status') {
        setIsmStatus({
          channels: Array.isArray(event.channels) ? event.channels : [],
          unavailable: event.unavailable ?? null,
          suggestCenterHz: event.suggestCenterHz ?? null,
          bursts: event.bursts ?? 0,
          decodes: event.decodes ?? 0,
          windowCenterHz: event.windowCenterHz ?? 0,
          windowRateHz: event.windowRateHz ?? 0,
        });
      }
    },
    clearIsm: () => {
      setIsmDevices([]);
      setIsmStatus(null);
    },
    /** Fold one `decoderType: "vdl2"` snapshot into reactive state. */
    applyVdl2Snapshot: (data: unknown) => {
      if (!data || typeof data !== 'object') return;
      const snapshot = data as Partial<Vdl2Snapshot>;
      setVdl2Messages(Array.isArray(snapshot.messages) ? snapshot.messages : []);
      setVdl2Stations(Array.isArray(snapshot.stations) ? snapshot.stations : []);
      setVdl2Status({
        channels: Array.isArray(snapshot.channels) ? snapshot.channels : [],
        unavailable: snapshot.unavailable ?? null,
        degraded: snapshot.degraded ?? null,
        suggestCenterHz: snapshot.suggestCenterHz ?? null,
        windowCenterHz: snapshot.windowCenterHz ?? 0,
        windowRateHz: snapshot.windowRateHz ?? 0,
        bursts: snapshot.bursts ?? 0,
        syncs: snapshot.syncs ?? 0,
        headers: snapshot.headers ?? 0,
        headerBad: snapshot.headerBad ?? 0,
        rsFail: snapshot.rsFail ?? 0,
        rsCorrected: snapshot.rsCorrected ?? 0,
        hdlcBad: snapshot.hdlcBad ?? 0,
        fecBypassed: snapshot.fecBypassed ?? 0,
        fcsBad: snapshot.fcsBad ?? 0,
        frames: snapshot.frames ?? 0,
        multiblock: snapshot.multiblock ?? 0,
        multiblockOk: snapshot.multiblockOk ?? 0,
        samplesPerSymbol: snapshot.samplesPerSymbol ?? 0,
      });
    },
    clearVdl2: () => {
      setVdl2Messages([]);
      setVdl2Stations([]);
      setVdl2Status(null);
    },
    tuningStep, setTuningStep,
    tunedFrequency,
    tuningPreview, setTuningPreview,
    displayTuneOffset, displayTunedFrequency,

    // Audio
    volume, setVolume,
    muted, setMuted,
    squelch, setSquelch,
    signalLevel, setSignalLevel,
    snr, setSnr,
    tuningPeak, setTuningPeak,
    stereoDetected, setStereoDetected,
    stereoEnabled, setStereoEnabled,
    stereoThreshold, setStereoThreshold,
    balance, setBalance,
    eqBands, setEqBand,
    loudness, setLoudness,

    // Noise Reduction
    nrEnabled, setNrEnabled,
    nrMode, setNrMode,
    nrStrength, setNrStrength,
    nbEnabled, setNbEnabled,
    nbLevel, setNbLevel,

    // AGC
    agcEnabled, setAgcEnabled,
    serverAgcEnabled, setServerAgcEnabled,
    agcDecayMs, setAgcDecayMs,

    // Audio Filters
    rumbleFilterEnabled, setRumbleFilterEnabled,
    rumbleFilterCutoff, setRumbleFilterCutoff,
    autoNotchEnabled, setAutoNotchEnabled,
    hiBlendEnabled, setHiBlendEnabled,
    hiBlendCutoff, setHiBlendCutoff,
    hiBlendAuto, setHiBlendAuto,
    hiBlendAutoCutoff, setHiBlendAutoCutoff,
    softMuteEnabled, setSoftMuteEnabled,
    softMuteThreshold, setSoftMuteThreshold,
    deemphasisUs, setDeemphasisUs,

    // Display
    waterfallTheme, setWaterfallTheme,
    uiTheme, setUITheme,
    waterfallMin, setWaterfallMin,
    waterfallMax, setWaterfallMax,
    waterfallAutoRange, setWaterfallAutoRange,
    waterfallGamma, setWaterfallGamma,
    waterfallSpeed, setWaterfallSpeed,
    spectrumPlotHeight, setSpectrumPlotHeight,
    fftSize, setFftSize,
    secondaryFftFps, setSecondaryFftFps,

    // UI State
    audioStarted, setAudioStarted,
    freedvRade, setFreedvRade,
    audioRunning, setAudioRunning,
    sidebarOpen, setSidebarOpen,
    rightSidebarOpen, setRightSidebarOpen,
    tuningHudVisible, setTuningHudVisible,
    signalHudVisible, setSignalHudVisible,
    isPanelOpen, setPanelOpen,
    decoderPanelOpen, setDecoderPanelOpen,
    analysisPanelOpen, setAnalysisPanelOpen,
    sttPanelOpen, setSttPanelOpen,
    identifierOpen, setIdentifierOpen,
    isAdmin, setIsAdmin,
    adminSection, setAdminSection,
    meterStyle, setMeterStyle,
    audioSpectrumVisible, setAudioSpectrumVisible,
    spectrumPeakHold, setSpectrumPeakHold,
    spectrumSignalFill, setSpectrumSignalFill,
    spectrumPaused, setSpectrumPaused,
    spectrumAveraging, setSpectrumAveraging,
    spectrumNoiseFloor, setSpectrumNoiseFloor,
    spectrumZoom, setSpectrumZoom,
    spectrumRangeSelect, setSpectrumRangeSelect,
    signalMarkers, setSignalMarkers,
    satelliteTrack, setSatelliteTrack,
    satelliteFollow, setSatelliteFollow,
    satelliteRibbonMode, setSatelliteRibbonMode,
    bookmarks, setBookmarks,
    markerFilters, setMarkerFilters,
    adminBookmarks, setAdminBookmarks,
    decoderCatalog, setDecoderCatalog,
    decoderCatalogLoading,
    loadDecoderCatalog, decoderFrequenciesFor,

    // Codec Preferences
    fftCodec, setFftCodec,
    iqCodec, setIqCodec,

    // Available Codecs (server-reported)
    availableFftCodecs, setAvailableFftCodecs,
    availableIqCodecs, setAvailableIqCodecs,
    serverRadeAvailable, setServerRadeAvailable,

    // Bandwidth / Throughput
    fftRate, setFftRate,
    iqRate, setIqRate,
    wsBytes, setWsBytes,
    wsBytesHistory, setWsBytesHistory,
    edgeBytes, setEdgeBytes,
    edgeBytesHistory, setEdgeBytesHistory,
    serverWsBytes, setServerWsBytes,
    serverWsBytesHistory, setServerWsBytesHistory,

    // Server Stats
    serverCpu, setServerCpu,
    serverMem, setServerMem,
    serverClients, setServerClients,

    // Codec Performance Stats
    fftWireBytes, setFftWireBytes,
    fftRawBytes, setFftRawBytes,
    iqWireBytes, setIqWireBytes,
    iqRawBytes, setIqRawBytes,

    // RDS Data
    rdsPs, setRdsPs,
    rdsRt, setRdsRt,
    rdsPty, setRdsPty,
    rdsPi, setRdsPi,
    rdsSynced, setRdsSynced,
    rdsClock, setRdsClock,
    identifyState, setIdentifyState,
    identifyResult, setIdentifyResult,
    identifyReadyAt, setIdentifyReadyAt,
    toasts,
    addToast: (message: string, code?: string) => {
      const id = ++toastSeq;
      setToasts(prev => [...prev, { id, message, code }]);
      setTimeout(() => setToasts(prev => prev.filter(t => t.id !== id)), 5000);
    },
    dismissToast: (id: number) => setToasts(prev => prev.filter(t => t.id !== id)),
  };
}

// Create a singleton store
export const store = createRoot(createStore);
export { ALL_FFT_CODECS, ALL_IQ_CODECS };
