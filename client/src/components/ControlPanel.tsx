// ============================================================
// node-sdr — Control Panel (Sidebar)
// ============================================================

import { Component, For, Show, createSignal, createResource, onMount, onCleanup, createEffect } from 'solid-js';
import { store } from '../store/index.js';
import type { Bookmark } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';
import { DEMOD_MODES, EQ_BANDS, formatFrequencyDotted } from '~/shared';
import type { CodecType, FftCodecType, IqCodecType, DemodMode, DongleInfo, DongleProfile, WaterfallColorTheme } from '~/shared';
import { getPaletteNames } from '../engine/palettes.js';
import type { ModQuality } from '../engine/analysis.js';
import FrequencyDisplay from './FrequencyDisplay.js';
import PanelDragHandle from './PanelDragHandle.js';
import DongleIcon from './DongleIcon.js';
import { usePanelState } from '../lib/panels.js';

const HudToggle: Component<{
  visible: boolean;
  label: string;
  onToggle: () => void;
}> = (props) => (
  <button
    type="button"
    class={`shrink-0 p-0.5 rounded-sm transition-colors ${
      props.visible
        ? 'text-[var(--sdr-accent)] hover:text-cyan'
        : 'text-text-dim hover:text-text-secondary'
    }`}
    onClick={(event) => {
      event.stopPropagation();
      props.onToggle();
    }}
    title={`${props.visible ? 'Hide' : 'Show'} ${props.label} HUD`}
    aria-label={`${props.visible ? 'Hide' : 'Show'} ${props.label} HUD`}
    aria-pressed={props.visible}
  >
    <svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
      <path d="M1.5 8s2.4-4.5 6.5-4.5S14.5 8 14.5 8s-2.4 4.5-6.5 4.5S1.5 8 1.5 8Z" />
      <circle cx="8" cy="8" r="2" />
      <Show when={!props.visible}>
        <path d="M2.5 2.5l11 11" />
      </Show>
    </svg>
  </button>
);

const ControlPanel: Component<{ mobileSignal?: boolean }> = (props) => {
  return (
    <div class="flex flex-col gap-3">
      {/* Receiver — frequency control + demodulation */}
      <ReceiverPanel />

      {/* Dongle & Profile Selector */}
      <DongleProfileSelector />

      {/* On phones the Signal panel lives directly under the profile. */}
      <Show when={props.mobileSignal}>
        <SignalPanel />
      </Show>

      {/* Noise Reduction */}
      <NoiseReduction />

      {/* Waterfall Settings */}
      <WaterfallSettings />

      {/* Frequency Bookmarks */}
      <Bookmarks />
    </div>
  );
};

// ---- Mode Selector ----
// ---- L/R VU Meter ----
const VuMeter: Component<{ audioOpen: () => boolean }> = (props) => {
  let canvasRef: HTMLCanvasElement | undefined;
  let rafId: number | undefined;
  let intervalId: ReturnType<typeof setInterval> | undefined;

  // Peak hold per channel: [L, R]
  const peaks = [0, 0];
  const peakHoldMs = [0, 0];
  const PEAK_HOLD_TIME = 1500; // ms before peak starts decaying
  const PEAK_DECAY = 0.005;    // fraction per frame

  const draw = () => {
    const canvas = canvasRef;
    if (!canvas) return;
    const ctx2d = canvas.getContext('2d');
    if (!ctx2d) return;

    const [analyserL, analyserR] = engine.getAudioAnalysersLR();

    const dpr  = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    const w = rect.width;
    const h = rect.height;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width  = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    ctx2d.setTransform(dpr, 0, 0, dpr, 0, 0);

    const accent = getComputedStyle(document.documentElement)
      .getPropertyValue('--sdr-accent').trim() || '#4aa3ff';

    // ── Background ──
    ctx2d.fillStyle = '#04080f';
    ctx2d.beginPath();
    ctx2d.roundRect(0, 0, w, h, 3);
    ctx2d.fill();
    ctx2d.strokeStyle = 'rgba(255,255,255,0.05)';
    ctx2d.lineWidth = 1;
    ctx2d.beginPath();
    ctx2d.roundRect(0.5, 0.5, w - 1, h - 1, 3);
    ctx2d.stroke();

    const pad = 4;
    const labelW = 10;
    const barAreaX = pad + labelW + 2;
    const barAreaW = w - barAreaX - pad;
    const rowH = (h - pad * 2 - 2) / 2;

    // Compute RMS from time-domain data for a single analyser
    const getRmsFromAnalyser = (an: AnalyserNode): number => {
      const buf = new Float32Array(an.fftSize);
      an.getFloatTimeDomainData(buf);
      let sum = 0;
      for (let i = 0; i < buf.length; i++) sum += buf[i] * buf[i];
      return Math.sqrt(sum / buf.length);
    };

    const channelLevels: [number, number] = [0, 0];
    const FLOOR = -40;

    if (analyserL && analyserR) {
      const rmsL = getRmsFromAnalyser(analyserL);
      const rmsR = getRmsFromAnalyser(analyserR);
      const dbL = rmsL > 1e-6 ? 20 * Math.log10(rmsL) : -96;
      const dbR = rmsR > 1e-6 ? 20 * Math.log10(rmsR) : -96;
      channelLevels[0] = Math.max(0, Math.min(1, (dbL - FLOOR) / (-FLOOR)));
      channelLevels[1] = Math.max(0, Math.min(1, (dbR - FLOOR) / (-FLOOR)));
    }

    const labels = ['L', 'R'];
    const colors = [accent, accent];

    for (let ch = 0; ch < 2; ch++) {
      const y = pad + ch * (rowH + 2);
      const level = channelLevels[ch];
      const now2 = performance.now();

      // Update peak hold
      if (level > peaks[ch]) {
        peaks[ch] = level;
        peakHoldMs[ch] = now2;
      } else if (now2 - peakHoldMs[ch] > PEAK_HOLD_TIME) {
        peaks[ch] = Math.max(0, peaks[ch] - PEAK_DECAY);
      }

      // Track background
      ctx2d.fillStyle = 'rgba(255,255,255,0.04)';
      ctx2d.beginPath();
      ctx2d.roundRect(barAreaX, y + rowH * 0.15, barAreaW, rowH * 0.7, 2);
      ctx2d.fill();

      // Color zones: green (0–65%), amber (65–85%), red (85–100%)
      const greenW  = Math.min(level, 0.65) / 0.65 * (barAreaW * 0.65);
      const amberW  = level > 0.65 ? Math.min(level - 0.65, 0.20) / 0.20 * (barAreaW * 0.20) : 0;
      const redW    = level > 0.85 ? Math.min(level - 0.85, 0.15) / 0.15 * (barAreaW * 0.15) : 0;
      const bh = rowH * 0.7;
      const by = y + rowH * 0.15;

      if (greenW > 0) {
        ctx2d.fillStyle = colors[ch];
        ctx2d.fillRect(barAreaX, by, Math.round(greenW), bh);
      }
      if (amberW > 0) {
        ctx2d.fillStyle = '#e0a020';
        ctx2d.fillRect(barAreaX + barAreaW * 0.65, by, Math.round(amberW), bh);
      }
      if (redW > 0) {
        ctx2d.fillStyle = '#cc3333';
        ctx2d.fillRect(barAreaX + barAreaW * 0.85, by, Math.round(redW), bh);
      }

      // Peak hold tick
      if (peaks[ch] > 0.01) {
        const px = barAreaX + peaks[ch] * barAreaW;
        ctx2d.fillStyle = 'rgba(255,255,255,0.7)';
        ctx2d.fillRect(Math.round(px) - 1, by, 2, bh);
      }

      // Channel label
      ctx2d.fillStyle = 'rgba(255,255,255,0.35)';
      ctx2d.font = `${Math.max(9, Math.round(rowH * 0.55))}px monospace`;
      ctx2d.textAlign = 'left';
      ctx2d.textBaseline = 'middle';
      ctx2d.fillText(labels[ch], pad, y + rowH * 0.5);
    }

    // dBFS scale ticks at 0, -6, -12, -20, -40
    const scalePoints = [
      { db: 0,   label: '0' },
      { db: -6,  label: '-6' },
      { db: -12, label: '-12' },
      { db: -20, label: '-20' },
    ];
    const FLOOR2 = -40;
    ctx2d.font = '9px monospace';
    ctx2d.textAlign = 'center';
    ctx2d.fillStyle = 'rgba(255,255,255,0.2)';
    for (const { db, label } of scalePoints) {
      const xFrac = (db - FLOOR2) / (-FLOOR2);
      const x = barAreaX + xFrac * barAreaW;
      ctx2d.fillRect(Math.round(x), pad, 1, h - pad * 2);
      ctx2d.fillText(label, Math.round(x), h - 2);
    }
  };

  createEffect(() => {
    const visible = props.audioOpen();
    if (visible) {
      if (!intervalId) {
        intervalId = setInterval(() => {
          if (rafId) cancelAnimationFrame(rafId);
          rafId = requestAnimationFrame(draw);
        }, 1000 / 25);
      }
    } else {
      if (intervalId) { clearInterval(intervalId); intervalId = undefined; }
      if (rafId)      { cancelAnimationFrame(rafId); rafId = undefined; }
    }
  });

  onCleanup(() => {
    if (intervalId) clearInterval(intervalId);
    if (rafId)      cancelAnimationFrame(rafId);
  });

  return (
    <canvas
      ref={(el) => { canvasRef = el; }}
      class="w-full rounded-sm"
      style={{ height: '38px' }}
      title="L/R audio level (VU meter, −40 dBFS to 0 dBFS)"
    />
  );
};

// ---- Audio Spectrum Display ----
const AudioSpectrum: Component<{ audioOpen: () => boolean }> = (props) => {
  let canvasRef: HTMLCanvasElement | undefined;
  let rafId: number | undefined;
  let intervalId: ReturnType<typeof setInterval> | undefined;
  const NUM_BARS = 16;
  const FLOOR_DB = -80;
  const PEAK_DB  = -10;

  const draw = () => {
    const canvas = canvasRef;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const analyser = engine.getAudioAnalyser();

    const dpr  = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    const w = rect.width;
    const h = rect.height;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width  = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // Theme colours
    const accent = getComputedStyle(document.documentElement)
      .getPropertyValue('--sdr-accent').trim() || '#4aa3ff';

    // ── Background ──
    ctx.fillStyle = '#04080f';
    ctx.beginPath();
    ctx.roundRect(0, 0, w, h, 3);
    ctx.fill();

    // Bezel
    ctx.strokeStyle = 'rgba(255,255,255,0.05)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.roundRect(0.5, 0.5, w - 1, h - 1, 3);
    ctx.stroke();

    // Horizontal grid lines (every 20% height)
    ctx.strokeStyle = 'rgba(255,255,255,0.04)';
    ctx.lineWidth   = 0.5;
    for (let i = 1; i < 5; i++) {
      const y = Math.round(h * i / 5) + 0.5;
      ctx.beginPath();
      ctx.moveTo(2, y);
      ctx.lineTo(w - 2, y);
      ctx.stroke();
    }

    const NUM_SEGS  = 12;
    const pad       = 3;
    const totalW    = w - pad * 2;
    const barW      = totalW / NUM_BARS;
    const segGap    = 1;
    const segH      = (h - pad * 2 - segGap * (NUM_SEGS - 1)) / NUM_SEGS;

    // Get FFT data — 32 bins from fftSize=64
    const binCount   = analyser ? analyser.frequencyBinCount : 0;
    const freqData   = new Uint8Array(binCount);
    if (analyser) analyser.getByteFrequencyData(freqData);

    // Map 16 bars from the available bins
    // Bin 0 = DC, bin 1..binCount-1 = 0..24kHz at 48kHz sample rate
    // Skip DC (bin 0), distribute remaining bins across NUM_BARS
    for (let bar = 0; bar < NUM_BARS; bar++) {
      const binStart = 1 + Math.floor(bar * (binCount - 1) / NUM_BARS);
      const binEnd   = 1 + Math.floor((bar + 1) * (binCount - 1) / NUM_BARS);

      // Max across mapped bins
      let val = 0;
      for (let b = binStart; b <= Math.min(binEnd, binCount - 1); b++) {
        if (freqData[b] > val) val = freqData[b];
      }

      // Convert 0-255 (Uint8 dB scale) to 0-1 normalised level
      const level = val / 255;

      // How many segments to light
      const litSegs = Math.round(level * NUM_SEGS);

      const x = pad + bar * barW + barW * 0.08;
      const bw = barW * 0.84;

      for (let seg = 0; seg < NUM_SEGS; seg++) {
        // seg 0 = top (loudest), seg NUM_SEGS-1 = bottom (quietest)
        const y = pad + seg * (segH + segGap);
        const segFromTop = seg;               // 0 = top
        const lit = segFromTop >= (NUM_SEGS - litSegs);

        if (lit) {
          const ratio = 1 - seg / (NUM_SEGS - 1); // 1 at top, 0 at bottom
          let color: string;
          if (ratio > 0.80)      color = '#ff3344';
          else if (ratio > 0.60) color = '#ff8800';
          else if (ratio > 0.35) color = '#ffcc00';
          else                   color = accent;

          ctx.fillStyle   = color;
          ctx.shadowColor = color;
          ctx.shadowBlur  = 3;
        } else {
          ctx.fillStyle   = 'rgba(255,255,255,0.04)';
          ctx.shadowBlur  = 0;
          ctx.shadowColor = 'transparent';
        }

        ctx.beginPath();
        ctx.roundRect(x, y, bw, segH, 0.5);
        ctx.fill();
      }
      ctx.shadowBlur = 0;
    }
  };

  // Start/stop loop based on visibility and audio panel open state
  createEffect(() => {
    const visible = store.audioSpectrumVisible() && props.audioOpen();

    if (visible) {
      if (!intervalId) {
        intervalId = setInterval(() => {
          if (rafId) cancelAnimationFrame(rafId);
          rafId = requestAnimationFrame(draw);
        }, 1000 / 25);
      }
    } else {
      if (intervalId) { clearInterval(intervalId); intervalId = undefined; }
      if (rafId)      { cancelAnimationFrame(rafId); rafId = undefined; }
    }
  });

  onCleanup(() => {
    if (intervalId) clearInterval(intervalId);
    if (rafId)      cancelAnimationFrame(rafId);
  });

  return (
    <Show when={store.audioSpectrumVisible()}>
      <canvas
        ref={(el) => { canvasRef = el; }}
        class="w-full rounded-sm"
        style={{ height: '56px' }}
      />
    </Show>
  );
};

// ---- Dongle & Profile Selector (fancy dropdown) ----

export const DongleProfileSelector: Component = () => {
  const [open, setOpen] = createSignal(false);
  const [profileMap, setProfileMap] = createSignal<Record<string, DongleProfile[]>>({});
  const activeDongle = () => store.dongles().find((dongle) => dongle.id === store.activeDongleId());

  // Fetch profiles for a dongle and merge into the map. `force` bypasses the
  // short HTTP cache when a profile change has just been pushed over WS.
  const fetchProfiles = async (dongleId: string, force = false) => {
    try {
      const res = await fetch(
        `/api/dongles/${dongleId}/profiles.json`,
        force ? { cache: 'no-store' } : undefined,
      );
      if (res.ok) {
        const data: DongleProfile[] = await res.json();
        setProfileMap(prev => ({ ...prev, [dongleId]: data }));
      }
    } catch { /* ignore */ }
  };

  // Load profiles for the active dongle eagerly (so trigger label shows profile name)
  // Re-fetch when activeProfileId changes (profile added/deleted/switched)
  createEffect(() => {
    const dongleId = store.activeDongleId();
    const _profileId = store.activeProfileId(); // track changes
    if (dongleId) {
      fetchProfiles(dongleId);
    }
  });

  // A pushed profile change must not wait for the 30 s cache to expire.
  createEffect(() => {
    const revision = store.profileRevision();
    const dongleId = store.activeDongleId();
    if (revision > 0 && dongleId) {
      fetchProfiles(dongleId, true);
    }
  });

  // Load profiles for all dongles when dropdown opens (always refresh)
  createEffect(() => {
    if (open()) {
      for (const dongle of store.dongles()) {
        fetchProfiles(dongle.id, true);
      }
    }
  });

  // Build the label for the currently active selection
  const currentLabel = () => {
    const dongle = store.dongles().find(d => d.id === store.activeDongleId());
    if (!dongle) return null;
    const freq = store.centerFrequency();
    const mhz = (freq / 1e6).toFixed(3);
    // Find active profile name using the reactive activeProfileId signal
    const dongleProfileList = profileMap()[dongle.id] ?? [];
    const activeProfile = dongleProfileList.find(p => p.id === store.activeProfileId());
    const profileName = activeProfile?.name ?? store.activeProfileId() ?? '';
    return { dongleName: dongle.name, freq: `${mhz} MHz`, profileName };
  };

  const handleSelect = (dongleId: string, profileId?: string) => {
    engine.subscribe(dongleId, profileId);
    setOpen(false);
  };

  // Close dropdown on outside click
  let containerRef: HTMLDivElement | undefined;
  const handleClickOutside = (e: MouseEvent) => {
    if (containerRef && !containerRef.contains(e.target as Node)) {
      setOpen(false);
    }
  };
  onMount(() => document.addEventListener('mousedown', handleClickOutside));
  onCleanup(() => document.removeEventListener('mousedown', handleClickOutside));

  return (
    <Show when={store.dongles().length > 0} fallback={
      <div class="sdr-panel">
        <div class="px-3 py-3 flex items-center gap-2">
          <PanelDragHandle id="profile" />
          <svg class="w-3.5 h-3.5 text-text-muted shrink-0" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5">
            <path d="M2 5h12v9H2z" stroke-linejoin="round"/>
            <circle cx="5.5" cy="9.5" r="2"/>
            <path d="M9 8h3M9 11h3"/>
            <path d="M4 5L11 2" stroke-linecap="round"/>
          </svg>
          <span class="text-[11px] font-mono text-text-dim">
            {store.connectionState() === 'unconfigured'
              ? 'No receivers configured'
              : store.connectionState() === 'connecting'
              ? 'Connecting...'
              : store.connectionState() === 'disconnected'
              ? 'Disconnected'
              : 'Waiting for data...'}
          </span>
        </div>
      </div>
    }>
      <div class="sdr-panel relative" ref={containerRef}>
        {/* Trigger button */}
        <button
          class="w-full flex items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-sdr-hover rounded-sm"
          onClick={() => setOpen(o => !o)}
        >
          <PanelDragHandle id="profile" />
          <DongleIcon
            type={activeDongle()?.source}
            size={20}
            class="shrink-0"
          />

          <Show when={currentLabel()} fallback={<span class="text-[11px] font-mono text-text-dim">No receiver</span>}>
            {(label) => (
              <div class="flex items-center gap-1.5 min-w-0 flex-1">
                <Show when={label().profileName}>
                  <span class="text-[11px] font-mono text-text-primary truncate font-medium">
                    {label().profileName}
                  </span>
                  <svg class="w-2.5 h-2.5 text-text-muted shrink-0" viewBox="0 0 10 10" fill="none">
                    <path d="M3 1.5L7 5L3 8.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
                  </svg>
                </Show>
                <span class="text-[11px] font-mono text-[var(--sdr-accent)] truncate">
                  {label().freq}
                </span>
              </div>
            )}
          </Show>

          <Show when={store.edgeInfo()?.enabled}>
            <span
              class={`text-[8px] font-mono uppercase tracking-wider px-1 py-0.5 border rounded-sm shrink-0 ${
                store.edgeStatus() === 'live'
                  ? 'text-green border-green/30'
                  : store.edgeStatus() === 'connecting'
                  ? 'text-amber border-amber/30'
                  : store.edgeStatus() === 'degraded'
                  ? 'text-red border-red/30'
                  : 'text-text-dim border-border/40'
              }`}
              title={store.edgeLastError() || `FFT via Cloudflare edge (${store.edgeStatus()})`}
            >
              {store.edgeStatus() === 'live'
                ? 'Edge'
                : store.edgeStatus() === 'connecting'
                ? 'Edge…'
                : store.edgeStatus() === 'degraded'
                ? 'Origin'
                : 'Edge'}
            </span>
          </Show>

          {/* Chevron */}
          <svg class={`w-3 h-3 text-text-muted shrink-0 transition-transform ${open() ? 'rotate-180' : ''}`} viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.5">
            <path d="M3 4.5L6 7.5L9 4.5" stroke-linecap="round" stroke-linejoin="round"/>
          </svg>
        </button>

        {/* Dropdown panel */}
        <Show when={open()}>
          <div class="absolute left-0 right-0 top-full mt-1 z-50 bg-sdr-surface border border-border rounded-sm shadow-lg shadow-black/40 max-h-64 overflow-y-auto">
            <For each={store.dongles()}>
              {(dongle) => {
                const dongleProfiles = () => profileMap()[dongle.id] ?? [];
                return (
                  <div class="border-b border-border last:border-b-0">
                    {/* Dongle header */}
                    <div
                      class={`flex items-center gap-2 px-3 py-1.5 cursor-pointer hover:bg-sdr-hover
                        ${store.activeDongleId() === dongle.id ? 'bg-sdr-elevated' : 'bg-sdr-surface'}`}
                      onClick={() => {
                        // If no profiles, subscribe directly to the dongle
                        if (dongleProfiles().length === 0) handleSelect(dongle.id);
                      }}
                    >
                      <DongleIcon type={dongle.source} size={18} class="shrink-0" />
                      <div class={`w-1.5 h-1.5 rounded-full shrink-0 ${dongle.running ? 'bg-status-online' : 'bg-status-offline'}`} />
                      <span class={`text-[11px] font-mono font-medium ${store.activeDongleId() === dongle.id ? 'text-[var(--sdr-accent)]' : 'text-text-primary'}`}>
                        {dongle.name}
                      </span>
                      <Show when={dongle.clientCount > 0}>
                        <span class="ml-auto text-[9px] font-mono text-text-dim">
                          {dongle.clientCount} user{dongle.clientCount > 1 ? 's' : ''}
                        </span>
                      </Show>
                    </div>

                    {/* Profiles for this dongle */}
                    <Show when={dongleProfiles().length > 0}>
                      <div class="py-0.5">
                        <For each={dongleProfiles()}>
                          {(profile) => {
                            const isActive = () => store.activeDongleId() === dongle.id && store.activeProfileId() === profile.id;
                            return (
                              <button
                                class={`w-full flex items-center gap-2 px-3 py-1.5 text-left transition-colors rounded-none
                                  ${isActive()
                                    ? 'bg-cyan-dim text-cyan'
                                    : 'text-text-secondary hover:bg-sdr-hover hover:text-text-primary'}`}
                                onClick={() => handleSelect(dongle.id, profile.id)}
                              >
                                <svg class={`w-2.5 h-2.5 shrink-0 ${isActive() ? 'text-cyan' : 'text-text-muted'}`} viewBox="0 0 10 10" fill="none">
                                  <path d="M3 1.5L7 5L3 8.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
                                </svg>
                                <DongleIcon
                                  type={dongle.source}
                                  size={14}
                                  class={`shrink-0 ${isActive() ? 'opacity-100' : 'opacity-60'}`}
                                />
                                <span class="text-[11px] font-mono truncate">{profile.name}</span>
                                <span class="ml-auto text-[10px] font-mono text-text-dim whitespace-nowrap">
                                  {(profile.centerFrequency / 1e6).toFixed(3)} MHz
                                </span>
                              </button>
                            );
                          }}
                        </For>
                      </div>
                    </Show>
                  </div>
                );
              }}
            </For>
          </div>
        </Show>

        {/* Active dongle info display */}
        <Show when={store.activeDongleId()}>
          {(_id) => {
            const dongle = () => store.dongles().find(d => d.id === store.activeDongleId());
            return (
              <Show when={dongle()}>
                {(d) => (
                  <div class="flex items-center gap-2 px-3 py-1.5 border-t border-border">
                    <DongleIcon type={d().source} size={14} class="shrink-0 opacity-80" />
                    <div class={`w-1.5 h-1.5 rounded-full shrink-0 ${d().running ? 'bg-status-online' : 'bg-status-offline'}`} />
                    <span class="text-[10px] font-mono text-text-secondary truncate">{d().name}</span>
                    <Show when={d().source}>
                      <span class="text-[9px] font-mono text-text-dim uppercase">{d().source}</span>
                    </Show>
                    <span class="ml-auto text-[9px] font-mono text-text-dim">
                      {(store.sampleRate() / 1e6).toFixed(2)} MSPS
                    </span>
                  </div>
                )}
              </Show>
            );
          }}
        </Show>

        <Show when={store.edgeInfo()?.enabled}>
          <div class="flex items-center gap-2 px-3 py-1.5 border-t border-border">
            <span class="text-[9px] font-mono text-text-dim uppercase tracking-wider">Spectrum</span>
            <select
              class="ml-auto bg-transparent border border-border/60 px-1 py-0.5 text-[9px] font-mono text-text-secondary"
              value={store.fftTransportMode()}
              onChange={(e) => engine.setFftTransport(e.currentTarget.value as 'auto' | 'origin' | 'edge')}
            >
              <option value="auto">Auto</option>
              <option value="edge">Edge</option>
              <option value="origin">Origin</option>
            </select>
          </div>
        </Show>
      </div>
    </Show>
  );
};

export const ReceiverPanel: Component = () => {
  const modes: DemodMode[] = ['wfm', 'nfm', 'am', 'sam', 'am-stereo', 'usb', 'lsb', 'cw', 'raw'];
  const [open, setOpen] = usePanelState('receiver');

  const toggleDecoderPanel = () => {
    if (store.decoderPanelOpen()) {
      engine.setDecoder('');
      store.setDecoderPanelOpen(false);
    } else {
      store.setSttPanelOpen(false);
      store.setDecoderPanelOpen(true);
    }
  };

  const toggleRade = () => {
    const next = !store.freedvRade();
    if (next && !['usb', 'lsb'].includes(store.mode())) {
      engine.setMode(store.tunedFrequency() >= 10_000_000 ? 'usb' : 'lsb');
    }
    engine.setFreedvRade(next);
  };

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <circle cx="8" cy="8" r="1.5" fill="currentColor" stroke="none" />
          <path d="M3 3a7 7 0 0 0 0 10M13 3a7 7 0 0 1 0 10M5.5 5.5a3.5 3.5 0 0 0 0 5M10.5 5.5a3.5 3.5 0 0 1 0 5" />
        </svg>
        <span>Receiver</span>
        <div class="ml-auto flex items-center gap-1.5 min-w-0">
          <Show when={!open()}>
            <span class="min-w-0 truncate text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal whitespace-nowrap">
              {formatFrequencyDotted(store.tunedFrequency())} Hz
              <span class="text-text-dim mx-1">·</span>
              {DEMOD_MODES[store.mode()]?.shortName ?? ''}
            </span>
          </Show>
          <HudToggle
            visible={store.tuningHudVisible()}
            label="receiver"
            onToggle={() => store.setTuningHudVisible(!store.tuningHudVisible())}
          />
          <span class={`text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
        </div>
      </div>
      <Show when={open()}>
        <FrequencyDisplay embedded />
        <div class="border-t border-border/50 p-2">
        <div class="flex flex-wrap gap-2">
          <For each={modes}>
            {(mode) => (
              <button
                class={`mil-btn ${store.mode() === mode ? 'active' : ''}`}
                onClick={() => engine.setMode(mode)}
                title={DEMOD_MODES[mode].description}
              >
                {DEMOD_MODES[mode].shortName}
              </button>
            )}
          </For>
        </div>
        <div class="mt-2 text-[10px] text-text-dim font-mono">
          {DEMOD_MODES[store.mode()]?.description ?? ''}
        </div>

        <div class="mt-2 flex items-center gap-2">
          <button
            class="mil-btn text-[10px] px-3 py-1"
            onClick={() => engine.autoTunePeak()}
            title="Tune to the strongest peak in the current filter passband"
          >
            Auto Tune
          </button>
          <span class="text-[9px] font-mono text-text-muted">
            strongest peak in passband
          </span>
        </div>

        {/* Filter Bandwidth */}
        <div class="mt-3 pt-2 border-t border-border/40">
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Filter BW
            </label>
            <span class="text-[10px] font-mono text-text-dim">
              {(store.bandwidth() / 1000).toFixed(1)} kHz
            </span>
          </div>
          <input
            type="range"
            aria-label="Filter bandwidth"
            min={DEMOD_MODES[store.mode()]?.bandwidthRange[0] ?? 100}
            max={DEMOD_MODES[store.mode()]?.bandwidthRange[1] ?? 200000}
            step={100}
            value={store.bandwidth()}
            onInput={(e) => engine.setBandwidth(parseInt(e.currentTarget.value))}
            class="sdr-range w-full"
          />
        </div>

        {/* Workspace toggle: decoding table */}
        <div class="mt-3 pt-2 border-t border-border/40 flex flex-col gap-1.5">
          <button
            class={`mil-btn flex-row w-full items-center justify-between ${store.decoderPanelOpen() ? 'active' : ''}`}
            onClick={toggleDecoderPanel}
            title="Show or hide the digital decoding workspace below the waterfall"
          >
            <span>Digital Decoders</span>
            <span class={`text-[9px] tracking-wider ${store.decoderPanelOpen() ? 'text-cyan' : 'text-text-dim'}`}>
              {store.decoderPanelOpen() ? 'ON' : 'OFF'}
            </span>
          </button>
          <Show when={store.serverRadeAvailable()}>
            <button
              class={`mil-btn flex-row w-full items-center justify-between ${store.freedvRade() ? 'active' : ''}`}
              onClick={toggleRade}
              title="Server-side FreeDV RADE decode; switches to USB/LSB and sends decoded speech through the selected codec"
            >
              <span>FreeDV RADE</span>
              <span class={`text-[9px] tracking-wider ${store.freedvRade() ? 'text-cyan' : 'text-text-dim'}`}>
                {store.freedvRade() ? 'ON' : 'OFF'}
              </span>
            </button>
            <Show when={store.freedvRade()}>
              <div class="text-[8px] font-mono text-text-dim leading-snug">
                Server-side RADE decode · USB/LSB · audio uses the selected compression codec.
              </div>
            </Show>
          </Show>
        </div>
      </div>
      </Show>
    </div>
  );
};

// ---- Mini VU meter (Audio panel header, collapsed state) ----
const MiniVuMeter: Component = () => {
  const [levels, setLevels] = createSignal<[number, number]>([0, 0]);
  let buf: Float32Array<ArrayBuffer> | null = null;

  onMount(() => {
    const id = setInterval(() => {
      const [left, right] = engine.getAudioAnalysersLR();
      if (!left || !right) {
        setLevels([0, 0]);
        return;
      }
      const size = left.fftSize;
      if (!buf || buf.length !== size) buf = new Float32Array(size);

      left.getFloatTimeDomainData(buf);
      let sumL = 0;
      for (let i = 0; i < size; i++) sumL += buf[i] * buf[i];

      right.getFloatTimeDomainData(buf);
      let sumR = 0;
      for (let i = 0; i < size; i++) sumR += buf[i] * buf[i];

      const pct = (sum: number) => {
        const rms = Math.sqrt(sum / size);
        const db = rms > 1e-6 ? 20 * Math.log10(rms) : -96;
        return Math.max(0, Math.min(1, (db + 40) / 40));
      };
      setLevels([pct(sumL), pct(sumR)]);
    }, 100);
    onCleanup(() => clearInterval(id));
  });

  return (
    <div class="flex flex-col justify-center gap-[2px] w-[68px] shrink-0" title="L/R audio level">
      <div class="h-[3px] rounded-full bg-sdr-base border border-border/40 overflow-hidden">
        <div
          class="h-full rounded-full transition-[width] duration-75"
          style={{
            width: `${levels()[0] * 100}%`,
            background: 'linear-gradient(90deg, #38c180 0%, #d6a85e 65%, #e25d5d 100%)',
          }}
        />
      </div>
      <div class="h-[3px] rounded-full bg-sdr-base border border-border/40 overflow-hidden">
        <div
          class="h-full rounded-full transition-[width] duration-75"
          style={{
            width: `${levels()[1] * 100}%`,
            background: 'linear-gradient(90deg, #38c180 0%, #d6a85e 65%, #e25d5d 100%)',
          }}
        />
      </div>
    </div>
  );
};

// ---- Audio Controls ----
export const AudioControls: Component = () => {
  const [open, setOpen] = usePanelState('audio');
  // Ticking signal to drive live meters (blend bar, compressor GR) at ~10 fps
  const [tick, setTick] = createSignal(0);

  const toggleStt = () => {
    const next = !store.sttPanelOpen();
    if (next) {
      if (store.decoderPanelOpen()) engine.setDecoder('');
      store.setAnalysisPanelOpen(false);
      store.setDecoderPanelOpen(false);
    }
    store.setSttPanelOpen(next);
  };

  const OUTPUT_KEY = 'node-sdr:audioOutput';
  const readOutput = (): string => {
    try {
      return localStorage.getItem(OUTPUT_KEY) ?? '';
    } catch {
      return '';
    }
  };
  const writeOutput = (id: string): void => {
    try {
      localStorage.setItem(OUTPUT_KEY, id);
    } catch {
      /* private browsing */
    }
  };
  const [outputDevices, setOutputDevices] = createSignal<MediaDeviceInfo[]>([]);
  const [outputId, setOutputId] = createSignal(readOutput());
  const [outputSupported, setOutputSupported] = createSignal(engine.supportsAudioOutputSelection());
  const [outputError, setOutputError] = createSignal<string | null>(null);
  const [labelsHidden, setLabelsHidden] = createSignal(false);

  /**
   * Output device labels are only exposed after the page has been granted
   * microphone permission in Chromium-family browsers. Request it on an
   * explicit Refresh click (never on mount) and release the microphone
   * immediately — we only need the permission grant, not an active stream.
   */
  const ensureMicrophonePermission = async (): Promise<boolean> => {
    const media = navigator.mediaDevices;
    if (!media?.getUserMedia) return false;

    try {
      if (navigator.permissions?.query) {
        const status = await navigator.permissions.query({
          name: 'microphone' as PermissionName,
        });
        if (status.state === 'granted') return true;
        if (status.state === 'denied') {
          setOutputError('Microphone permission is blocked. Allow it in site settings to reveal output device names.');
          return false;
        }
      }
    } catch {
      /* Some browsers do not expose a microphone permission query. */
    }

    try {
      const stream = await media.getUserMedia({ audio: true });
      for (const track of stream.getTracks()) track.stop();
      return true;
    } catch {
      setOutputError('Microphone permission is required to list output device names.');
      return false;
    }
  };

  const refreshOutputs = async (requestPermission = false) => {
    if (!navigator.mediaDevices?.enumerateDevices) {
      setOutputDevices([]);
      return;
    }
    if (requestPermission && engine.supportsAudioOutputSelection()) {
      await ensureMicrophonePermission();
    }
    try {
      const devices = await navigator.mediaDevices.enumerateDevices();
      const outputs = devices.filter(d => d.kind === 'audiooutput');
      setOutputDevices(outputs);
      setLabelsHidden(outputs.length > 0 && outputs.every(d => !d.label));
    } catch {
      /* ignore enumeration failures */
    }
  };

  onMount(() => {
    const supported = engine.supportsAudioOutputSelection();
    setOutputSupported(supported);
    const saved = readOutput();
    setOutputId(saved);
    if (supported) {
      void engine.setAudioOutputDevice(saved).then(ok => {
        if (!ok) setOutputError('Could not select the saved output device.');
      });
    }
    void refreshOutputs();

    const media = navigator.mediaDevices;
    const onDeviceChange = () => { void refreshOutputs(); };
    media?.addEventListener('devicechange', onDeviceChange);
    onCleanup(() => media?.removeEventListener('devicechange', onDeviceChange));
  });

  const chooseOutput = async (id: string) => {
    const previous = outputId();
    setOutputId(id);
    writeOutput(id);
    setOutputError(null);
    const ok = await engine.setAudioOutputDevice(id);
    if (!ok) {
      setOutputId(previous);
      writeOutput(previous);
      setOutputError('This output device could not be selected.');
    }
  };

  onMount(() => {
    const id = setInterval(() => setTick(t => t + 1), 100);
    onCleanup(() => clearInterval(id));
  });

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <PanelDragHandle id="audio" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M2.5 6h2L8 3.5v9L4.5 10h-2z" />
          <path d="M10.5 6.5a2.5 2.5 0 0 1 0 3M12.5 5a5 5 0 0 1 0 6" />
        </svg>
        <span>Audio</span>
        <Show when={!open()}>
          <div class="ml-auto flex items-center gap-2">
            <MiniVuMeter />
            <Show when={store.muted()}>
              <span class="text-[8px] font-mono uppercase tracking-wider text-amber">Mute</span>
            </Show>
          </div>
        </Show>
        {/* Stereo indicator — visible for WFM, AM (auto-detected), and AM Stereo */}
        <Show when={open() && (store.mode() === 'wfm' || store.mode() === 'am' || store.mode() === 'am-stereo')}>
          <span
            class={`ml-auto text-[10px] font-mono font-bold tracking-wider px-1.5 py-0.5 rounded border transition-all duration-500 ${
              store.stereoDetected()
                ? 'text-green border-green/40 bg-green-dim shadow-[0_0_6px_rgba(56,193,128,0.3)]'
                : 'text-text-muted border-border bg-transparent opacity-50'
            }`}
            title={store.stereoDetected()
              ? (store.iqCodec() === 'opus' || store.iqCodec() === 'opus-hq' || store.iqCodec() === 'opus-lo'
                ? 'Server-side stereo active (Opus)'
                : store.mode() === 'wfm' ? 'Stereo pilot detected (19 kHz)' : 'C-QUAM stereo pilot detected (25 Hz)')
              : (store.iqCodec() === 'opus' || store.iqCodec() === 'opus-hq' || store.iqCodec() === 'opus-lo'
                ? 'No stereo from server'
                : store.mode() === 'wfm' ? 'No stereo pilot' : 'No C-QUAM stereo pilot')
            }
          >
            STEREO
          </span>
        </Show>
        <span class={`${open() && !(store.mode() === 'wfm' || store.mode() === 'am' || store.mode() === 'am-stereo') ? 'ml-auto' : ''} text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-3 space-y-3">
        {/* Volume + Balance — side by side */}
        <div class="flex gap-3">
          {/* Volume */}
          <div class="flex-1 min-w-0">
            <div class="flex justify-between items-center mb-1">
              <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
                Volume
              </label>
              <span class="text-[10px] font-mono text-text-dim">
                {Math.round(store.volume() * 100)}%
              </span>
            </div>
            <input
              type="range"
              aria-label="Volume"
              min={0}
              max={100}
              value={Math.round(store.volume() * 100)}
              onInput={(e) => engine.setVolume(parseInt(e.currentTarget.value) / 100)}
              class="sdr-range w-full"
            />
          </div>

          {/* Balance (L/R) */}
          <div class="flex-1 min-w-0">
            <div class="flex justify-between items-center mb-1">
              <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
                Balance
              </label>
              <span class="text-[10px] font-mono text-text-dim min-w-[28px] text-right">
                {store.balance() === 0 ? 'C' : store.balance() < 0 ? `L${Math.round(Math.abs(store.balance()) * 100)}` : `R${Math.round(store.balance() * 100)}`}
              </span>
            </div>
            <div class="relative">
              <input
                type="range"
                aria-label="Balance left-right"
                min={-100}
                max={100}
                value={Math.round(store.balance() * 100)}
                onInput={(e) => engine.setBalance(parseInt(e.currentTarget.value) / 100)}
                class="sdr-range w-full"
              />
              {/* Center tick mark */}
              <div class="absolute top-0 left-1/2 -translate-x-1/2 w-px h-2 bg-text-dim pointer-events-none" />
            </div>
            <div class="flex justify-between text-[9px] text-text-muted font-mono mt-0.5">
              <span>L</span><span>C</span><span>R</span>
            </div>
          </div>
        </div>

        {/* Mute + Loudness + Stereo row */}
        <div class="flex gap-2">
          <button
            class={`mil-btn flex-1 ${store.muted() ? 'active' : ''}`}
            onClick={() => engine.setMuted(!store.muted())}
            title={store.muted() ? 'Click to unmute' : 'Click to mute'}
          >
            {store.muted() ? 'Unmute' : 'Mute'}
          </button>
          <button
            class={`mil-btn flex-1 ${store.loudness() ? 'active' : ''}`}
            onClick={() => engine.setLoudness(!store.loudness())}
            title="Loudness: compresses dynamic range and boosts quiet signals"
          >
            Loudness
          </button>
          <Show when={
            store.mode() === 'wfm' || store.mode() === 'am-stereo' ||
            (store.mode() === 'am' && store.iqCodec() !== 'opus' && store.iqCodec() !== 'opus-hq' && store.iqCodec() !== 'opus-lo')
          }>
            <button
              class={`mil-btn flex-1 ${store.stereoEnabled() ? 'active' : ''}`}
              onClick={() => engine.setStereoEnabled(!store.stereoEnabled())}
              title={store.stereoEnabled() ? 'Stereo decoding enabled — click to force mono' : 'Stereo decoding disabled — click to enable'}
            >
              Stereo
            </button>
          </Show>
        </div>

        {/* Output device — route the decoded audio to a different speaker/device */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Output device
            </label>
            <button
              class="text-[9px] font-mono text-text-dim hover:text-text-secondary transition-colors"
              onClick={() => { setOutputError(null); void refreshOutputs(true); }}
              title="Refresh the list of audio output devices"
            >
              Refresh
            </button>
          </div>
          <select
            class="w-full h-7 bg-sdr-base border border-border rounded-sm px-2
                   text-[10px] font-mono text-text-secondary
                   focus:outline-none focus:border-[var(--sdr-accent)] cursor-pointer
                   disabled:opacity-50"
            value={outputId()}
            disabled={!outputSupported()}
            onChange={(e) => { void chooseOutput(e.currentTarget.value); }}
            title="Route receiver audio to a different speaker or output device"
          >
            <option value="">System default</option>
            <For each={outputDevices()}>
              {(device, i) => (
                <option value={device.deviceId}>
                  {device.label || `Output ${i() + 1}`}
                </option>
              )}
            </For>
            <Show when={outputId() && !outputDevices().some(d => d.deviceId === outputId())}>
              <option value={outputId()}>Selected output (unavailable)</option>
            </Show>
          </select>
          <Show when={!outputSupported()}>
            <div class="mt-1 text-[9px] font-mono text-text-muted">
              Output device selection is not supported by this browser.
            </div>
          </Show>
          <Show when={outputSupported() && labelsHidden()}>
            <div class="mt-1 text-[9px] font-mono text-text-muted">
              Device names are hidden. Press Refresh to grant microphone permission.
            </div>
          </Show>
          <Show when={outputSupported() && outputDevices().length === 0}>
            <div class="mt-1 text-[9px] font-mono text-text-muted">
              No output devices listed; System default will be used.
            </div>
          </Show>
          <Show when={outputError()}>
            <div class="mt-1 text-[9px] font-mono text-amber">{outputError()}</div>
          </Show>
        </div>

        {/* Compressor gain reduction — only shown when Loudness is on */}
        <Show when={store.loudness()}>
          <div>
            <div class="flex justify-between items-center mb-0.5">
              <span class="text-[9px] font-mono text-text-muted uppercase tracking-wider">Compressor GR</span>
              <span class="text-[9px] font-mono text-text-dim">
                {(() => {
                  const gr = (tick(), engine.getAudioCompressor()?.reduction ?? 0);
                  return `${gr.toFixed(1)} dB`;
                })()}
              </span>
            </div>
            <div class="relative h-1.5 rounded-full overflow-hidden bg-sdr-base border border-border/40">
              {/* GR bar grows from the right (more reduction = wider bar from right) */}
              <div
                class="absolute inset-y-0 right-0 rounded-full"
                style={{
                  width: `${Math.min(100, Math.abs((tick(), engine.getAudioCompressor()?.reduction ?? 0)) * 2)}%`,
                  background: '#e0a020',
                  opacity: '0.85',
                }}
              />
            </div>
            <div class="flex justify-between text-[9px] font-mono text-text-muted mt-0.5">
              <span>0 dB</span><span>GR</span><span>−20 dB</span>
            </div>
          </div>
        </Show>

        {/* Stereo Settings (WFM, AM, AM Stereo) */}
        <Show when={store.mode() === 'wfm' || store.mode() === 'am' || store.mode() === 'am-stereo'}>
          <div class="space-y-2">
            {/* Stereo threshold — only for IQ path (not Opus — server handles detection) */}
            <Show when={store.stereoEnabled() && store.iqCodec() !== 'opus' && store.iqCodec() !== 'opus-hq' && store.iqCodec() !== 'opus-lo'}>
              <div>
                <div class="flex justify-between items-center mb-1">
                  <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
                    Stereo Threshold
                  </label>
                  <span class="text-[10px] font-mono text-text-dim min-w-[36px] text-right">
                    {store.stereoThreshold()} dB
                  </span>
                </div>
                <input
                  type="range"
                  aria-label="Stereo blend threshold"
                  min={-80}
                  max={0}
                  value={store.stereoThreshold()}
                  onInput={(e) => engine.setStereoThreshold(parseInt(e.currentTarget.value))}
                  class="sdr-range"
                />
                <div class="text-[9px] font-mono text-text-muted mt-0.5">
                  Decode stereo only when signal &gt; {store.stereoThreshold()} dB
                </div>
                {/* Stereo blend indicator — live 0→1 from PilotPLL */}
                <div class="mt-2">
                  <div class="flex justify-between items-center mb-0.5">
                    <span class="text-[9px] font-mono text-text-muted uppercase tracking-wider">Pilot blend</span>
                    <span class="text-[9px] font-mono text-text-dim">
                       {(tick(), Math.round(engine.getStereoBlend() * 100))}%
                     </span>
                  </div>
                  <div class="relative h-1.5 rounded-full overflow-hidden bg-sdr-base border border-border/40">
                    <div
                      class="absolute inset-y-0 left-0 rounded-full transition-[width] duration-100"
                      style={{
                        width: `${Math.max(0, Math.min(1, (tick(), engine.getStereoBlend()))) * 100}%`,
                        background: `var(--sdr-accent)`,
                        opacity: store.stereoDetected() ? '1' : '0.4',
                      }}
                    />
                  </div>
                  <div class="flex justify-between text-[9px] font-mono text-text-muted mt-0.5">
                    <span>MONO</span><span>BLEND</span><span>STEREO</span>
                  </div>
                </div>
              </div>
            </Show>
            {/* Opus stereo info */}
            <Show when={store.stereoEnabled() && (store.iqCodec() === 'opus' || store.iqCodec() === 'opus-hq' || store.iqCodec() === 'opus-lo')}>
              <div class="text-[9px] font-mono text-text-muted">
                Server-side stereo decoding via Opus
              </div>
            </Show>
          </div>
        </Show>

        {/* VU Meter */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              VU Meter
            </label>
          </div>
          <VuMeter audioOpen={open} />
        </div>

        {/* 10-Band Equalizer */}
        <div>
          <div class="flex justify-between items-center mb-2">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Equalizer
            </label>
            <div class="flex items-center gap-2">
              <button
                class="text-[9px] font-mono text-text-dim hover:text-text-secondary transition-colors"
                onClick={() => store.setAudioSpectrumVisible(!store.audioSpectrumVisible())}
                title={store.audioSpectrumVisible() ? 'Hide spectrum' : 'Show spectrum'}
              >
                {store.audioSpectrumVisible() ? 'Hide' : 'Spectrum'}
              </button>
              <button
                class="text-[9px] font-mono text-text-dim hover:text-text-secondary transition-colors"
                onClick={() => {
                  EQ_BANDS.forEach((_, index) => engine.setEqBand(index, 0));
                }}
                title="Reset EQ to flat"
              >
                Reset
              </button>
            </div>
          </div>
          {/* Audio spectrum analyzer */}
          <AudioSpectrum audioOpen={open} />
          <div class="grid grid-cols-5 gap-x-1 gap-y-2">
            <For each={EQ_BANDS}>
              {(band, index) => (
                <EqBand
                  label={band.label}
                  value={store.eqBands()[index()] ?? 0}
                  onChange={(v) => engine.setEqBand(index(), v)}
                />
              )}
            </For>
          </div>
        </div>

        {/* Music Identification — only meaningful for broadcast/music modes */}
        <Show when={(['wfm', 'nfm', 'am', 'am-stereo', 'sam'] as DemodMode[]).includes(store.mode())}>
          <IdentifyControls />
        </Show>

        <button
          class={`mt-2 mil-btn flex-row w-full items-center justify-between ${store.sttPanelOpen() ? 'active' : ''}`}
          onClick={toggleStt}
          title="Show or hide the browser Whisper speech-to-text workspace below the waterfall"
        >
          <span>Speech to Text</span>
          <span class={`text-[9px] tracking-wider ${store.sttPanelOpen() ? 'text-cyan' : 'text-text-dim'}`}>
            {store.sttPanelOpen() ? 'ON' : 'OFF'}
          </span>
        </button>

      </div>
      </Show>
    </div>
  );
};

// ---- EQ Band (vertical slider) ----
const EqBand: Component<{
  label: string;
  value: number;
  onChange: (dB: number) => void;
}> = (props) => {
  return (
    <div class="min-w-0 flex flex-col items-center gap-1">
      <span class="text-[9px] font-mono text-text-dim">{props.label}</span>
      <div class="h-20 flex items-center justify-center relative">
        <input
          type="range"
          aria-label={`EQ ${props.label} band`}
          min={-12}
          max={12}
          step={1}
          value={props.value}
          onInput={(e) => props.onChange(parseInt(e.currentTarget.value))}
          class="sdr-range-vertical"
        />
      </div>
      <span class={`text-[9px] font-mono font-bold ${
        props.value === 0 ? 'text-text-dim' : props.value > 0 ? 'text-cyan' : 'text-amber'
      }`}>
        {props.value > 0 ? '+' : ''}{props.value}
      </span>
    </div>
  );
};



// ---- Noise Reduction ----
export const NoiseReduction: Component = () => {
  const [open, setOpen] = usePanelState('noiseReduction');

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <PanelDragHandle id="noiseReduction" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M2 3h12l-4.5 5v4.5L6.5 14V8z" />
        </svg>
        <span>Noise Reduction</span>
        <Show when={!open()}>
          <span class="ml-auto text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {[store.nrEnabled() ? 'NR' : '', store.nbEnabled() ? 'NB' : '', store.agcEnabled() ? 'AGC' : ''].filter(Boolean).join(' · ') || 'off'}
          </span>
        </Show>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-3 space-y-3">
        {/* Noise reduction engine */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              NR Engine
            </label>
            <button
              class={`mil-btn ${store.nrEnabled() ? 'active' : ''}`}
              onClick={() => engine.setNrEnabled(!store.nrEnabled())}
              title="Enable noise reduction using the selected engine"
            >
              {store.nrEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <div class="grid grid-cols-2 gap-1 mb-2">
            <button
              class={`mil-btn text-[9px] ${store.nrMode() === 'lms' ? 'active' : ''}`}
              onClick={() => engine.setNrMode('lms')}
              title="Time-domain LMS predictor — lowest latency, best for CW and SSB"
              aria-pressed={store.nrMode() === 'lms'}
            >
              LMS
            </button>
            <button
              class={`mil-btn text-[9px] ${store.nrMode() === 'spectral' ? 'active' : ''}`}
              onClick={() => engine.setNrMode('spectral')}
              title="STFT spectral gate — best for SSB/AM voice"
              aria-pressed={store.nrMode() === 'spectral'}
            >
              Spectral
            </button>
          </div>
          <Show when={store.nrEnabled()}>
            <div>
              <div class="flex justify-between items-center mb-1">
                <label class="text-[10px] font-mono text-text-dim">
                  Strength
                </label>
                <span class="text-[10px] font-mono text-text-dim">
                  {Math.round(store.nrStrength() * 100)}%
                </span>
              </div>
              <input
                type="range"
                aria-label="Noise reduction strength"
                min={0}
                max={100}
                value={Math.round(store.nrStrength() * 100)}
                onInput={(e) => engine.setNrStrength(parseInt(e.currentTarget.value) / 100)}
                class="sdr-range"
              />
            </div>
          </Show>
          <div class="text-[9px] font-mono text-text-muted mt-0.5">
            {store.nrMode() === 'spectral'
              ? 'STFT spectral gate — best for SSB/AM voice; adds ~21 ms latency.'
              : 'LMS adaptive predictor — best for CW/SSB; may affect music on AM/FM.'}
          </div>
        </div>

        {/* Pre-filter Noise Blanker */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Noise Blanker
            </label>
            <button
              class={`mil-btn ${store.nbEnabled() ? 'active' : ''}`}
              onClick={() => engine.setNbEnabled(!store.nbEnabled())}
              title="Server-side impulse blanker — removes ignition and static pulses before the channel filter"
            >
              {store.nbEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <Show when={store.nbEnabled()}>
            <div>
              <div class="flex justify-between items-center mb-1">
                <label class="text-[10px] font-mono text-text-dim">
                  Aggressiveness
                </label>
                <span class="text-[10px] font-mono text-text-dim">
                  {Math.round(store.nbLevel() * 100)}%
                </span>
              </div>
              <input
                type="range"
                aria-label="Noise blanker aggressiveness"
                min={0}
                max={100}
                value={Math.round(store.nbLevel() * 100)}
                onInput={(e) => engine.setNbLevel(parseInt(e.currentTarget.value) / 100)}
                class="sdr-range"
              />
              <div class="text-[9px] font-mono text-text-muted mt-0.5">
                Blanks impulse noise before decimation — not random hiss
              </div>
            </div>
          </Show>
        </div>

        {/* AGC (Automatic Gain Control) */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              AGC
            </label>
            <button
              class={`mil-btn ${store.agcEnabled() ? 'active' : ''}`}
              onClick={() => engine.setAgcEnabled(!store.agcEnabled())}
              title="Automatic gain control — normalizes audio level with hang timer"
            >
              {store.agcEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <Show when={store.agcEnabled()}>
            <div>
              <div class="flex justify-between items-center mb-1">
                <label class="text-[10px] font-mono text-text-dim">
                  Decay
                </label>
                <span class="text-[10px] font-mono text-text-dim">
                  {store.agcDecayMs()} ms
                </span>
              </div>
              <input
                type="range"
                aria-label="AGC decay time"
                min={50}
                max={2000}
                step={50}
                value={store.agcDecayMs()}
                onInput={(e) => engine.setAgcDecay(parseInt(e.currentTarget.value))}
                class="sdr-range"
              />
              <div class="text-[9px] font-mono text-text-muted mt-0.5">
                Hang-timer AGC — fast attack, adjustable decay
              </div>
            </div>
          </Show>
          <div class="flex justify-between items-center mt-2">
            <label class="text-[10px] font-mono text-text-dim uppercase tracking-wider">
              Server AGC
            </label>
            <button
              class={`mil-btn ${store.serverAgcEnabled() ? 'active' : ''}`}
              onClick={() => engine.setServerAgcEnabled(!store.serverAgcEnabled())}
              title="Server-side AGC for the Opus/server-demod path (per client)"
            >
              {store.serverAgcEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <div class="text-[9px] font-mono text-text-muted mt-0.5">
            Applies to server-demod (Opus) modes
          </div>
        </div>

        {/* Rumble Filter (HPF) */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Rumble Filter
            </label>
            <button
              class={`mil-btn ${store.rumbleFilterEnabled() ? 'active' : ''}`}
              onClick={() => engine.setRumbleFilterEnabled(!store.rumbleFilterEnabled())}
              title="High-pass filter — removes hum and wind/blowing noise below cutoff"
            >
              {store.rumbleFilterEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <Show when={store.rumbleFilterEnabled()}>
            <div>
              <div class="flex justify-between items-center mb-1">
                <label class="text-[10px] font-mono text-text-dim">
                  Cutoff
                </label>
                <span class="text-[10px] font-mono text-text-dim">
                  {store.rumbleFilterCutoff()} Hz
                </span>
              </div>
              <input
                type="range"
                aria-label="Rumble filter cutoff frequency"
                min={30}
                max={400}
                step={10}
                value={store.rumbleFilterCutoff()}
                onInput={(e) => engine.setRumbleFilterCutoff(parseInt(e.currentTarget.value))}
                class="sdr-range"
              />
              <div class="text-[9px] font-mono text-text-muted mt-0.5">
                4th-order HPF — removes hum, wind, and rumble below cutoff
              </div>
            </div>
          </Show>
        </div>

        {/* Auto-Notch (tone removal) */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Auto-Notch
            </label>
            <button
              class={`mil-btn ${store.autoNotchEnabled() ? 'active' : ''}`}
              onClick={() => engine.setAutoNotchEnabled(!store.autoNotchEnabled())}
              title="Adaptive notch — removes hum harmonics and heterodyne tones"
            >
              {store.autoNotchEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <Show when={store.autoNotchEnabled()}>
            <div class="text-[9px] font-mono text-text-muted">
              LMS adaptive — removes 50/60Hz harmonics and carrier tones automatically
            </div>
          </Show>
        </div>

        {/* FM Hi-Blend (stereo noise reduction) — only shown for WFM stereo */}
        <Show when={store.mode() === 'wfm' && store.stereoDetected()}>
          <div>
            <div class="flex justify-between items-center mb-1">
              <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
                Hi-Blend
              </label>
              <button
                class={`mil-btn ${store.hiBlendEnabled() ? 'active' : ''}`}
                onClick={() => engine.setHiBlendEnabled(!store.hiBlendEnabled())}
                title="FM stereo hi-blend — reduces hiss on weak stations by narrowing stereo separation at high frequencies"
              >
                {store.hiBlendEnabled() ? 'On' : 'Off'}
              </button>
            </div>
            <Show when={store.hiBlendEnabled()}>
              <div>
                <div class="flex justify-between items-center mb-1">
                  <label class="text-[10px] font-mono text-text-dim">
                    Cutoff
                  </label>
                  <div class="flex items-center gap-2">
                    <span class="text-[10px] font-mono text-text-dim">
                      {((store.hiBlendAuto() ? store.hiBlendAutoCutoff() : store.hiBlendCutoff()) / 1000).toFixed(1)} kHz
                    </span>
                    <button
                      class={`mil-btn ${store.hiBlendAuto() ? 'active' : ''}`}
                      onClick={() => engine.setHiBlendAuto(!store.hiBlendAuto())}
                      title="Follow the signal level: strong stations keep stereo, weak ones fade to mono"
                    >
                      Auto
                    </button>
                  </div>
                </div>
                <input
                  type="range"
                  aria-label="Hi-blend stereo cutoff"
                  min={500}
                  max={8000}
                  step={100}
                  disabled={store.hiBlendAuto()}
                  value={store.hiBlendCutoff()}
                  onInput={(e) => engine.setHiBlendCutoff(parseInt(e.currentTarget.value))}
                  class="sdr-range disabled:opacity-40"
                />
                <div class="text-[9px] font-mono text-text-muted mt-0.5">
                  Below cutoff: full stereo. Above: fades to mono. Reduces FM hiss.
                </div>
              </div>
            </Show>
          </div>
        </Show>

        {/* FM de-emphasis */}
        <Show when={store.mode() === 'wfm' || store.mode() === 'nfm'}>
          <div>
            <div class="flex justify-between items-center mb-1">
              <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
                De-emphasis
              </label>
              <div class="flex gap-1">
                <For each={[75, 50]}>
                  {(us) => (
                    <button
                      class={`mil-btn ${store.deemphasisUs() === us ? 'active' : ''}`}
                      onClick={() => engine.setDeemphasis(us)}
                      title={us === 75
                        ? '75 µs — Americas, Japan, Korea'
                        : '50 µs — Europe, Australia, most of Asia'}
                    >
                      {us} µs
                    </button>
                  )}
                </For>
              </div>
            </div>
            <div class="text-[9px] font-mono text-text-muted mt-0.5">
              FM high-frequency roll-off — match your region's broadcast standard
            </div>
          </div>
        </Show>

        {/* Soft Mute */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Soft Mute
            </label>
            <button
              class={`mil-btn ${store.softMuteEnabled() ? 'active' : ''}`}
              onClick={() => engine.setSoftMuteEnabled(!store.softMuteEnabled())}
              title="Soft mute — progressively reduces volume on weak signals instead of playing noise"
            >
              {store.softMuteEnabled() ? 'On' : 'Off'}
            </button>
          </div>
          <Show when={store.softMuteEnabled()}>
            <div>
              <div class="flex justify-between items-center mb-1">
                <label class="text-[10px] font-mono text-text-dim">
                  Threshold
                </label>
                <span class="text-[10px] font-mono text-text-dim">
                  {store.softMuteThreshold()} dB
                </span>
              </div>
              <input
                type="range"
                aria-label="Soft mute threshold"
                min={-80}
                max={-10}
                step={1}
                value={store.softMuteThreshold()}
                onInput={(e) => engine.setSoftMuteThreshold(parseInt(e.currentTarget.value))}
                class="sdr-range"
              />
              <div class="text-[9px] font-mono text-text-muted mt-0.5">
                Below threshold: volume fades to silence. Above: full volume.
              </div>
            </div>
          </Show>
        </div>
      </div>
      </Show>
    </div>
  );
};

// ---- Waterfall Settings ----
export const WaterfallSettings: Component = () => {
  const themes = getPaletteNames();
  const [themeDropdownOpen, setThemeDropdownOpen] = createSignal(false);

  // Color preview bars for dropdown (CSS rgb strings)
  const themePreviews: Record<string, string[]> = {
    classic: ['rgb(0,0,0)', 'rgb(0,0,128)', 'rgb(0,0,255)', 'rgb(0,255,255)', 'rgb(255,255,0)', 'rgb(255,128,0)', 'rgb(255,0,0)', 'rgb(255,255,255)'],
    sdr: ['rgb(0,0,8)', 'rgb(0,0,128)', 'rgb(0,160,220)', 'rgb(180,220,40)', 'rgb(255,200,0)', 'rgb(255,60,0)', 'rgb(255,0,0)'],
    neon: ['rgb(0,0,0)', 'rgb(0,44,82)', 'rgb(0,200,245)', 'rgb(70,245,255)', 'rgb(180,150,255)', 'rgb(255,80,228)', 'rgb(255,255,255)'],
    turbo: ['rgb(48,18,59)', 'rgb(70,117,237)', 'rgb(27,207,212)', 'rgb(97,252,108)', 'rgb(243,198,58)', 'rgb(254,155,45)', 'rgb(122,4,2)'],
    viridis: ['rgb(68,1,84)', 'rgb(62,73,137)', 'rgb(38,130,142)', 'rgb(53,183,121)', 'rgb(253,231,37)'],
    hot: ['rgb(0,0,0)', 'rgb(128,0,0)', 'rgb(255,0,0)', 'rgb(255,200,0)', 'rgb(255,255,255)'],
    fire: ['rgb(0,0,0)', 'rgb(180,0,0)', 'rgb(255,80,0)', 'rgb(255,240,80)', 'rgb(255,255,255)'],
    ocean: ['rgb(0,0,80)', 'rgb(0,120,200)', 'rgb(0,180,210)', 'rgb(180,240,250)', 'rgb(240,250,255)'],
    grayscale: ['rgb(0,0,0)', 'rgb(255,255,255)'],
    inferno: ['rgb(0,0,4)', 'rgb(133,54,120)', 'rgb(227,117,48)', 'rgb(252,254,164)', 'rgb(255,255,200)'],
    magma: ['rgb(0,0,4)', 'rgb(140,58,115)', 'rgb(224,109,67)', 'rgb(252,223,148)', 'rgb(255,255,255)'],
    plasma: ['rgb(4,6,68)', 'rgb(120,42,164)', 'rgb(195,99,107)', 'rgb(252,211,66)', 'rgb(252,253,85)'],
    radio: ['rgb(8,24,32)', 'rgb(32,140,140)', 'rgb(80,200,120)', 'rgb(255,220,100)', 'rgb(255,255,200)'],
  };

  const handleAutoRange = () => {
    const current = store.waterfallAutoRange();
    store.setWaterfallAutoRange(!current);
    if (!current) {
      // Turning auto-range ON — engine will adapt on next FFT frame
      console.log('[UI] Auto-range enabled');
    } else {
      console.log('[UI] Auto-range disabled, manual control');
    }
  };

  const [open, setOpen] = usePanelState('waterfall');

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <PanelDragHandle id="waterfall" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <rect x="2" y="2.5" width="12" height="11" rx="1" />
          <path d="M2 5.5c1.5-1 2.5 1 4 0s2.5 1 4 0 2.5 1 4 0M2 8.5c1.5-1 2.5 1 4 0s2.5 1 4 0 2.5 1 4 0M2 11.5c1.5-1 2.5 1 4 0s2.5 1 4 0 2.5 1 4 0" />
        </svg>
        <span>Waterfall</span>
        <Show when={!open()}>
          <span class="ml-auto text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {store.waterfallTheme()} · FFT {store.fftSize()} · {store.waterfallAutoRange() ? 'auto' : `${store.waterfallMin()}/${store.waterfallMax()} dB`}
          </span>
        </Show>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-3 space-y-3">
        {/* Color Theme Dropdown */}
        <div>
          <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider mb-1 block">
            Color Theme
          </label>
          <div class="relative">
            <button
              class="w-full flex items-center justify-between px-2 py-1.5 rounded border border-border bg-sdr-surface text-[11px] font-mono"
              onClick={() => setThemeDropdownOpen(!themeDropdownOpen())}
            >
              <span>{store.waterfallTheme()}</span>
              <span class="text-text-dim">{themeDropdownOpen() ? '▲' : '▼'}</span>
            </button>
            {/* Color preview bar */}
            <div class="h-1.5 mt-1 rounded overflow-hidden flex">
              <For each={themePreviews[store.waterfallTheme()]}>
                {(color) => (
                  <div class="flex-1" style={{ background: color }} />
                )}
              </For>
            </div>
            {/* Dropdown options */}
            <Show when={themeDropdownOpen()}>
              <div class="absolute z-50 top-full left-0 right-0 mt-1 max-h-48 overflow-y-auto rounded border border-border bg-sdr-surface shadow-lg">
                <For each={themes}>
                  {(theme) => (
                    <button
                      class={`w-full px-2 py-1 text-left text-[11px] font-mono hover:bg-sdr-hover flex items-center gap-2
                        ${store.waterfallTheme() === theme ? 'bg-sdr-elevated text-text-primary' : 'text-text-secondary'}`}
                      onClick={() => {
                        engine.setWaterfallTheme(theme);
                        setThemeDropdownOpen(false);
                      }}
                    >
                      <span class="flex-1">{theme}</span>
                      <div class="h-3 flex-3 flex rounded overflow-hidden">
                        <For each={themePreviews[theme]}>
                          {(color) => (
                            <div class="flex-1" style={{ background: color }} />
                          )}
                        </For>
                      </div>
                    </button>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </div>

        {/* Auto-Range Toggle */}
        <div class="flex items-center justify-between">
          <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
            Auto Scale
          </label>
          <button
            class={`mil-btn ${store.waterfallAutoRange() ? 'active' : ''}`}
            onClick={handleAutoRange}
          >
            {store.waterfallAutoRange() ? 'Auto' : 'Manual'}
          </button>
        </div>

        {/* Min dB */}
        <div class={store.waterfallAutoRange() ? 'opacity-50 pointer-events-none' : ''}>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Min Level
            </label>
            <span class="text-[10px] font-mono text-text-dim">{store.waterfallMin()} dB</span>
          </div>
          <input
            type="range"
            aria-label="Waterfall minimum level"
            min={-100}
            max={0}
            value={store.waterfallMin()}
            onInput={(e) => engine.setWaterfallRange(parseInt(e.currentTarget.value), store.waterfallMax())}
            class="sdr-range"
          />
        </div>

        {/* Max dB */}
        <div class={store.waterfallAutoRange() ? 'opacity-50 pointer-events-none' : ''}>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Max Level
            </label>
            <span class="text-[10px] font-mono text-text-dim">{store.waterfallMax()} dB</span>
          </div>
          <input
            type="range"
            aria-label="Waterfall maximum level"
            min={-60}
            max={20}
            value={store.waterfallMax()}
            onInput={(e) => engine.setWaterfallRange(store.waterfallMin(), parseInt(e.currentTarget.value))}
            class="sdr-range"
          />
        </div>

        {/* Current range display */}
        <div class="text-[9px] font-mono text-text-dim text-center">
          Range: {store.waterfallMin()} to {store.waterfallMax()} dB
          ({store.waterfallMax() - store.waterfallMin()} dB span)
        </div>

        {/* FFT Info */}
        <div class="mt-2 pt-2 border-t border-border/40 flex justify-between items-center">
          <span class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">FFT Size</span>
          <span class="text-[10px] font-mono text-text-dim">{store.fftSize()} bins</span>
        </div>

        {/* Secondary FFT frame rate (decoder pane + signal analysis) */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Secondary FFT
            </label>
            <span class="text-[10px] font-mono text-text-dim">{store.secondaryFftFps()} fps</span>
          </div>
          <input
            type="range"
            aria-label="Secondary FFT frame rate"
            min={1}
            max={24}
            step={1}
            value={store.secondaryFftFps()}
            onInput={(e) => engine.setSecondaryFftFps(parseInt(e.currentTarget.value))}
            class="sdr-range"
          />
          <div class="flex justify-between text-[9px] font-mono text-text-dim mt-0.5">
            <span>1 fps</span>
            <span>16 default</span>
            <span>24 fps</span>
          </div>
        </div>

        {/* Gamma / contrast */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              Contrast
            </label>
            <span class="text-[10px] font-mono text-text-dim">
              {store.waterfallGamma().toFixed(2)}
              {store.waterfallGamma() > 1 ? ' (dark)' : store.waterfallGamma() < 1 ? ' (bright)' : ' (linear)'}
            </span>
          </div>
          <input
            type="range"
            aria-label="Waterfall contrast gamma"
            min={30}
            max={300}
            step={1}
            value={Math.round(store.waterfallGamma() * 100)}
            onInput={(e) => engine.setWaterfallGamma(parseInt(e.currentTarget.value) / 100)}
            class="sdr-range"
          />
          <div class="flex justify-between text-[9px] font-mono text-text-dim mt-0.5">
            <span>0.30 bright</span>
            <span>1.00</span>
            <span>dark 3.00</span>
          </div>
        </div>
      </div>
      </Show>
    </div>
  );
};

// ---- S-Meter ----
// ---- Squelch ----
// The threshold is in dB, compared against the live signal level. The marker on
// the slider shows where the current level sits; Auto averages the recent noise
// floor (signal minus SNR) and sets the threshold a few dB above it, mirroring
// ka9q_ubersdr's autoSquelch.
const SQUELCH_MIN = -80;
const SQUELCH_MAX = 0;
const SQUELCH_AUTO_SAMPLES = 5;
const SQUELCH_AUTO_HEADROOM_DB = 3;

const SquelchControl: Component = () => {
  let noiseHistory: number[] = [];

  onMount(() => {
    const id = setInterval(() => {
      const level = store.signalLevel();
      if (!Number.isFinite(level) || level <= -119) return;
      noiseHistory.push(level - Math.max(0, store.snr()));
      if (noiseHistory.length > SQUELCH_AUTO_SAMPLES) noiseHistory.shift();
    }, 250);
    onCleanup(() => clearInterval(id));
  });

  const levelPct = () => {
    const level = Math.max(SQUELCH_MIN, Math.min(SQUELCH_MAX, store.signalLevel()));
    return ((level - SQUELCH_MIN) / (SQUELCH_MAX - SQUELCH_MIN)) * 100;
  };

  const isOpen = () => {
    const threshold = store.squelch();
    return threshold === null || store.signalLevel() >= threshold;
  };

  const autoSquelch = () => {
    const currentNoise = store.signalLevel() - Math.max(0, store.snr());
    const samples = noiseHistory.length ? noiseHistory : [currentNoise];
    const average = samples.reduce((sum, value) => sum + value, 0) / samples.length;
    const target = Math.round(average + SQUELCH_AUTO_HEADROOM_DB);
    engine.setSquelch(Math.max(SQUELCH_MIN + 2, Math.min(SQUELCH_MAX, target)));
  };

  return (
    <div class="mt-2 pt-2 border-t border-border/40">
      <div class="flex justify-between items-center mb-1">
        <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
          Squelch
        </label>
        <span class="text-[10px] font-mono text-text-dim">
          {store.squelch() !== null ? `${store.squelch()} dB` : 'Off'}
        </span>
      </div>
      <div class="flex items-center gap-2">
        <div
          class="relative flex-1 min-w-0"
          title={`Current level: ${store.signalLevel().toFixed(0)} dB`}
        >
          <input
            type="range"
            aria-label="Squelch threshold"
            min={SQUELCH_MIN}
            max={SQUELCH_MAX}
            step={1}
            value={store.squelch() ?? SQUELCH_MIN}
            onInput={(e) => {
              const val = parseInt(e.currentTarget.value);
              engine.setSquelch(val <= SQUELCH_MIN ? null : val);
            }}
            class="sdr-range w-full"
          />
          {/* Live signal-level marker, coloured by the gate state. */}
          <div
            class={`absolute top-1/2 -translate-y-1/2 -translate-x-1/2 w-[2px] h-3.5
                    rounded-full pointer-events-none
                    ${isOpen() ? 'bg-status-online' : 'bg-amber'}`}
            style={{
              left: `${levelPct()}%`,
              'box-shadow': '0 0 4px rgba(0,0,0,0.9)',
            }}
          />
        </div>
        <button
          class="shrink-0 h-5 px-2 text-[9px] font-mono uppercase tracking-wider rounded-sm
                 border border-border text-text-dim hover:text-cyan hover:border-cyan
                 transition-colors"
          onClick={autoSquelch}
          title="Set the threshold just above the recent noise floor"
        >
          Auto
        </button>
      </div>
    </div>
  );
};

// SNR text colour, mirroring ubersdr: hue 0 (red) at 0 dB to hue 120
// (green) at 15 dB, with the same saturation/lightness ramp.
const snrTextColor = (snr: number): string => {
  if (!Number.isFinite(snr)) return 'var(--color-text-primary)';
  const t = Math.max(0, Math.min(15, snr)) / 15;
  return `hsl(${Math.round(t * 120)}, 90%, 55%)`;
};

const StatCard: Component<{ label: string; value: string; unit: string; valueColor?: string }> = (props) => (
  <div class="rounded-sm border border-border bg-sdr-base/50 px-2 py-1.5 min-w-0">
    <div class="text-[8px] font-mono uppercase tracking-[0.14em] text-text-muted truncate">
      {props.label}
    </div>
    <div class="flex items-baseline gap-1 min-w-0">
      <span
        class="text-[15px] font-mono leading-tight truncate"
        style={{ color: props.valueColor ?? 'var(--color-text-primary)' }}
      >
        {props.value}
      </span>
      <span class="text-[8px] font-mono text-text-dim">{props.unit}</span>
    </div>
  </div>
);

export const SignalPanel: Component = () => {
  // Peak hold: tracks the highest level and decays slowly (ghost needle)
  let peakPct = 0;
  let peakDecayTimer: ReturnType<typeof setInterval> | undefined;
  const [peakHold, setPeakHold] = createSignal(0);

  // 5-second max marker: highest level in a rolling 5s window
  // Signal so the bar meter's reactive JSX updates when it changes.
  const [maxPct5s, setMaxPct5s] = createSignal(0);
  let maxPct5sRaw = 0; // raw variable for the needle rAF loop
  let maxExpiry = 0; // performance.now() timestamp when the max expires

  // Canvas ref for needle meter
  let canvasRef: HTMLCanvasElement | undefined;
  let rafId: number | undefined;

  // ── Signal history graph ──────────────────────────────────────────────────
  // Ring buffer: ~120 samples at 25fps ≈ ~4.8 seconds of history
  const GRAPH_HISTORY = 120;
  const graphHistory = new Float32Array(GRAPH_HISTORY).fill(-120);
  let graphHead = 0; // index of the next write position
  let graphCanvasRef: HTMLCanvasElement | undefined;
  let graphRafId: number | undefined;
  let graphIntervalId: ReturnType<typeof setInterval> | undefined;

  // ── SNR history + audio level ─────────────────────────────────────────────
  // 10 seconds at 10 Hz. New samples enter on the right; old ones scroll left.
  const SNR_HISTORY = 100;
  let snrSamples: number[] = [];
  let snrCanvasRef: HTMLCanvasElement | undefined;
  let snrTimer: ReturnType<typeof setInterval> | undefined;
  const [audioPct, setAudioPct] = createSignal<number | null>(null);
  let audioBuf: Float32Array<ArrayBuffer> | null = null;

  // Push the latest level into the ring buffer (called each time pct() is read)
  let lastPushedLevel = -120;
  const pushGraphSample = (level: number) => {
    if (level === lastPushedLevel) return; // de-dupe identical values
    lastPushedLevel = level;
    graphHistory[graphHead] = level;
    graphHead = (graphHead + 1) % GRAPH_HISTORY;
  };

  const drawGraph = () => {
    const canvas = graphCanvasRef;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    if (w === 0 || h === 0) return;

    const pw = Math.round(w * dpr);
    const ph = Math.round(h * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width  = pw;
      canvas.height = ph;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const theme = document.documentElement.dataset.theme ?? 'default';
    const accentRaw = theme === 'vfd' ? '#ffaa00' : theme === 'crt' ? '#44ee66' : theme === 'military' ? '#c7d36a' : theme === 'neon' ? '#00e5ff' : '#22ccee';
    // Parse hex to rgba helper
    const hexToRgba = (hex: string, a: number) => {
      const r = parseInt(hex.slice(1, 3), 16);
      const g = parseInt(hex.slice(3, 5), 16);
      const b = parseInt(hex.slice(5, 7), 16);
      return `rgba(${r},${g},${b},${a})`;
    };

    ctx.clearRect(0, 0, pw, ph);

    // Scale to CSS pixels
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const MIN_DB = -120;
    const MAX_DB = -13;
    const range  = MAX_DB - MIN_DB;

    // Measure the dB labels before laying out the plot so the right gutter is
    // exactly as wide as the widest label, and keep the top tick clear of the
    // canvas edge.
    const labelDb = [-120, -80, -40, -13];
    const labelFont = Math.max(8, Math.min(11, Math.round(h * 0.18)));
    ctx.font = `${labelFont}px monospace`;
    const labelWidth = Math.max(...labelDb.map((db) => ctx.measureText(`${db}`).width));

    const padL = 2;
    const padR = Math.ceil(labelWidth) + 6;
    const padT = Math.ceil(labelFont / 2) + 2;
    const padB = 2;
    const gw = w - padL - padR;
    const gh = h - padT - padB;

    // Build ordered samples from ring buffer (oldest → newest)
    const n = GRAPH_HISTORY;
    const toX = (i: number) => padL + (i / (n - 1)) * gw;
    const toY = (db: number) => padT + gh - ((Math.max(MIN_DB, Math.min(MAX_DB, db)) - MIN_DB) / range) * gh;

    // Filled area
    const grad = ctx.createLinearGradient(0, padT, 0, padT + gh);
    grad.addColorStop(0,   hexToRgba(accentRaw, 0.55));
    grad.addColorStop(0.6, hexToRgba(accentRaw, 0.18));
    grad.addColorStop(1,   hexToRgba(accentRaw, 0.04));

    ctx.beginPath();
    for (let i = 0; i < n; i++) {
      const idx = (graphHead + i) % n; // oldest first
      const db  = graphHistory[idx];
      const x   = toX(i);
      const y   = toY(db);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    // Close at bottom right → bottom left
    ctx.lineTo(toX(n - 1), padT + gh);
    ctx.lineTo(toX(0),     padT + gh);
    ctx.closePath();
    ctx.fillStyle = grad;
    ctx.fill();

    // Line on top
    ctx.beginPath();
    for (let i = 0; i < n; i++) {
      const idx = (graphHead + i) % n;
      const db  = graphHistory[idx];
      const x   = toX(i);
      const y   = toY(db);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.strokeStyle = hexToRgba(accentRaw, 0.85);
    ctx.lineWidth   = 1;
    ctx.stroke();

    // Right-side dB scale labels: -120, -80, -40, -13
    ctx.textAlign = 'right';
    ctx.textBaseline = 'middle';
    for (const db of labelDb) {
      const y = toY(db);
      // tick
      ctx.strokeStyle = hexToRgba(accentRaw, 0.30);
      ctx.lineWidth   = 0.5;
      ctx.beginPath();
      ctx.moveTo(padL, y);
      ctx.lineTo(padL + gw, y);
      ctx.stroke();
      // label
      ctx.fillStyle = hexToRgba(accentRaw, 0.55);
      ctx.fillText(`${db}`, w - 2, y);
    }

    // Highlight current value (rightmost point)
    const curIdx = (graphHead + n - 1) % n;
    const curDb  = graphHistory[curIdx];
    const curX   = toX(n - 1);
    const curY   = toY(curDb);
    ctx.beginPath();
    ctx.arc(curX, curY, 2, 0, Math.PI * 2);
    ctx.fillStyle = hexToRgba(accentRaw, 0.95);
    ctx.fill();

    graphRafId = requestAnimationFrame(drawGraph);
  };

  const snrColour = (value: number): string => (
    value >= 20 ? '#38c180' : value >= 10 ? '#d6a85e' : '#e25d5d'
  );

  const drawSnrGraph = () => {
    const canvas = snrCanvasRef;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    if (w === 0 || h === 0) return;

    const pw = Math.round(w * dpr);
    const ph = Math.round(h * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = 'rgba(0,0,0,0.22)';
    ctx.fillRect(0, 0, w, h);

    const padL = 4;
    const padR = 4;
    const padT = 4;
    const padB = 10;
    const gw = w - padL - padR;
    const gh = h - padT - padB;
    const MIN_SNR = 0;
    const MAX_SNR = 40;
    const toY = (value: number) =>
      padT + gh - (Math.max(MIN_SNR, Math.min(MAX_SNR, value)) / MAX_SNR) * gh;

    // Samples are right-aligned while the buffer fills, then scroll left.
    const offset = SNR_HISTORY - snrSamples.length;
    for (let i = 1; i < snrSamples.length; i++) {
      const x0 = padL + ((offset + i - 1) / (SNR_HISTORY - 1)) * gw;
      const x1 = padL + ((offset + i) / (SNR_HISTORY - 1)) * gw;
      ctx.strokeStyle = snrColour(snrSamples[i]);
      ctx.lineWidth = 1.3;
      ctx.beginPath();
      ctx.moveTo(x0, toY(snrSamples[i - 1]));
      ctx.lineTo(x1, toY(snrSamples[i]));
      ctx.stroke();
    }

    // Bottom-left caption.
    ctx.fillStyle = 'rgba(0,0,0,0.45)';
    ctx.fillRect(2, h - 10, 82, 9);
    ctx.font = '8px monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'bottom';
    ctx.fillStyle = 'rgba(215,224,238,0.45)';
    ctx.fillText('SNR, LAST 10 S', 4, h - 1);
  };

  const sampleAudio = () => {
    const [left, right] = engine.getAudioAnalysersLR();
    if (!left || !right) {
      setAudioPct(null);
      return;
    }
    const size = left.fftSize;
    if (!audioBuf || audioBuf.length !== size) audioBuf = new Float32Array(size);

    left.getFloatTimeDomainData(audioBuf);
    let sumL = 0;
    for (let i = 0; i < size; i++) sumL += audioBuf[i] * audioBuf[i];

    right.getFloatTimeDomainData(audioBuf);
    let sumR = 0;
    for (let i = 0; i < size; i++) sumR += audioBuf[i] * audioBuf[i];

    const rms = Math.max(Math.sqrt(sumL / size), Math.sqrt(sumR / size));
    const db = rms > 1e-6 ? 20 * Math.log10(rms) : -96;
    setAudioPct(Math.max(0, Math.min(100, ((db + 60) / 60) * 100)));
  };

  // Start peak decay timer on mount
  onMount(() => {
    peakDecayTimer = setInterval(() => {
      // Decay peak by 0.2% per tick (50ms interval ≈ 25 seconds from full to zero)
      if (peakPct > 0) {
        peakPct = Math.max(0, peakPct - 0.2);
        setPeakHold(peakPct);
      }
    }, 50);
  });

  onCleanup(() => {
    if (peakDecayTimer)   clearInterval(peakDecayTimer);
    if (intervalId)       clearInterval(intervalId);
    if (rafId)            cancelAnimationFrame(rafId);
    if (graphIntervalId)  clearInterval(graphIntervalId);
    if (graphRafId)       cancelAnimationFrame(graphRafId);
    if (snrTimer)         clearInterval(snrTimer);
  });

  const pct = () => {
    const level = store.signalLevel();

    // Push into history graph ring buffer
    pushGraphSample(level);

    // Fixed scale: -120 dB = 0% (S0/noise floor), -13 dB = 100% (S9+60dB).
    const MIN_DB = -120;
    const MAX_DB = -13;
    const range = MAX_DB - MIN_DB;
    const p = Math.max(0, Math.min(100, ((level - MIN_DB) / range) * 100));

    // Update ghost-needle peak hold
    if (p > peakPct) {
      peakPct = p;
      setPeakHold(p);
    }

    // Update 5-second max marker: reset window whenever a new high is seen
    const now = performance.now();
    if (p >= maxPct5sRaw) {
      maxPct5sRaw = p;
      setMaxPct5s(p);
      maxExpiry = now + 5000;
    } else if (now > maxExpiry) {
      // Window expired — drop to current value and start a fresh 5s window
      maxPct5sRaw = p;
      setMaxPct5s(p);
      maxExpiry = now + 5000;
    }

    return p;
  };

  const barColor = () => {
    const p = pct();
    if (p > 85) return 'bg-neon-red';
    if (p > 65) return 'bg-neon-orange';
    if (p > 40) return 'bg-amber';
    return 'bg-green';
  };

  // Needle lerp state — smoothed toward targetPct each paint call.
  let smoothedPct = 0;

  // Draw classic analog S-meter (Kenwood/Yaesu style)
  // ── Two cached layers ──
  // bgCache    — background (gradient, vignette, bezel) at natural canvas size.
  //              Blitted unscaled every frame.
  // scaleCache — meter content (arcs, ticks, labels) at natural canvas size,
  //              drawn WITHOUT any scale transform so it can be blitted through
  //              the 2×/1.4× scale in the per-frame draw without double-scaling.
  let bgCache: HTMLCanvasElement | undefined;
  let scaleCache: HTMLCanvasElement | undefined;
  let cacheW = 0;
  let cacheH = 0;
  let cacheTheme = '';

  // Hoisted per-frame state (avoid repeated lookups inside rAF)
  let ctx2d: CanvasRenderingContext2D | null = null;
  let lastDpr = 0;

  const buildBgCache = (w: number, h: number, dpr: number) => {
    const off = document.createElement('canvas');
    off.width  = Math.round(w * dpr);
    off.height = Math.round(h * dpr);
    const ctx = off.getContext('2d')!;
    ctx.imageSmoothingEnabled = false;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    // ── Theme-aware backlit face ──
    const theme = document.documentElement.dataset.theme ?? 'default';
    const meterRadius = theme === 'military' ? 1 : theme === 'neon' ? 2 : 4;

    // Per-theme gradient stops: [center, mid, outer, edge]
    // VFD  → warm amber/orange backlight
    // CRT  → cool phosphor green backlight
    // LCD  → neutral warm-white / blue-grey backlight
    const stops: [string, string, string, string] = theme === 'vfd'
      ? ['#ffe060', '#ffb020', '#e07000', '#b04400']
      : theme === 'crt'
      ? ['#c8ffcc', '#50e870', '#18a840', '#0a5c20']
      : theme === 'military'
      ? ['#b8b290', '#7e7a5d', '#4b4732', '#242316']
      : theme === 'neon'
      ? ['#08131a', '#08131a', '#08131a', '#08131a']
      : ['#e8eef8', '#c0cede', '#8090aa', '#3a4a5e']; // default LCD

    const vigDark = theme === 'vfd'
      ? 'rgba(60,10,0,0.40)'
      : theme === 'crt'
      ? 'rgba(0,30,5,0.40)'
      : theme === 'military'
      ? 'rgba(20,22,8,0.46)'
      : theme === 'neon'
      ? 'rgba(0,0,0,0)'
      : 'rgba(10,18,30,0.45)';

    const bezelColor = theme === 'vfd'
      ? 'rgba(80,25,0,0.7)'
      : theme === 'crt'
      ? 'rgba(0,50,10,0.7)'
      : theme === 'military'
      ? 'rgba(56,60,28,0.75)'
      : theme === 'neon'
      ? 'rgba(0,229,255,0.5)'
      : 'rgba(20,35,55,0.7)';

    const bgGrad = ctx.createRadialGradient(w * 0.5, h * 0.15, 0, w * 0.5, h * 0.6, w * 0.72);
    bgGrad.addColorStop(0,    stops[0]);
    bgGrad.addColorStop(0.35, stops[1]);
    bgGrad.addColorStop(0.75, stops[2]);
    bgGrad.addColorStop(1,    stops[3]);
    ctx.fillStyle = bgGrad;
    ctx.beginPath();
    ctx.roundRect(0, 0, w, h, meterRadius);
    ctx.fill();

    // Vignette
    const vig = ctx.createRadialGradient(w*.5, h*.3, h*.05, w*.5, h*.5, w*.65);
    vig.addColorStop(0, 'rgba(255,255,255,0.0)');
    vig.addColorStop(1, vigDark);
    ctx.fillStyle = vig;
    ctx.beginPath();
    ctx.roundRect(0, 0, w, h, meterRadius);
    ctx.fill();

    // Bezel
    ctx.strokeStyle = bezelColor;
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.roundRect(0.75, 0.75, w-1.5, h-1.5, meterRadius);
    ctx.stroke();

    return off;
  };

  const buildStaticCache = (w: number, h: number, dpr: number) => {
    // Build cache at 2× natural size so when scaled 2× to get target size, 
    // we have more pixels = less blur from browser interpolation
    const scaleW = 2;
    const scaleH = 1.4;
    const off = document.createElement('canvas');
    off.width  = Math.round(w * scaleW * dpr);
    off.height = Math.round(h * scaleH * dpr);
    const ctx = off.getContext('2d')!;
    ctx.imageSmoothingEnabled = false;
    ctx.setTransform(scaleW * dpr, 0, 0, scaleH * dpr, 0, 0);

    // Theme-aware ink colours for ticks and labels
    const theme = document.documentElement.dataset.theme ?? 'default';
    const inkDark   = theme === 'neon' ? '#7fe9f5' : theme === 'military' ? '#3a3418'             : theme === 'crt' ? '#0a3010'                 : theme === 'vfd' ? '#2a1a08'                 : '#1a2540';
    const inkOver   = theme === 'neon' ? '#ffffff' : theme === 'military' ? '#6a5a18'             : theme === 'crt' ? '#0a5010'                 : theme === 'vfd' ? '#9a1010'                 : '#1a3a7a';
    const inkDimA   = theme === 'neon' ? 'rgba(0,229,255,0.48)' : theme === 'military' ? 'rgba(90,80,30,0.45)' : theme === 'crt' ? 'rgba(10,48,16,0.45)'     : theme === 'vfd' ? 'rgba(60,45,30,0.45)'     : 'rgba(26,45,80,0.45)';
    const inkOverA  = theme === 'neon' ? 'rgba(255,255,255,0.52)' : theme === 'military' ? 'rgba(120,95,30,0.50)': theme === 'crt' ? 'rgba(10,80,16,0.50)'     : theme === 'vfd' ? 'rgba(160,30,30,0.50)'    : 'rgba(26,60,160,0.50)';
    const arcGreen  = theme === 'neon' ? 'rgba(0,229,255,0.22)' : theme === 'military' ? 'rgba(100,140,30,0.18)': theme === 'crt' ? 'rgba(0,120,30,0.20)'    : theme === 'vfd' ? 'rgba(40,100,60,0.15)'    : 'rgba(20,60,140,0.18)';
    const arcRed    = theme === 'neon' ? 'rgba(255,43,214,0.18)' : theme === 'military' ? 'rgba(180,90,20,0.16)': theme === 'crt' ? 'rgba(0,100,20,0.15)'     : theme === 'vfd' ? 'rgba(180,30,30,0.15)'    : 'rgba(60,100,200,0.18)';
    const powerInk  = theme === 'neon' ? 'rgba(110,244,255,0.65)' : theme === 'military' ? 'rgba(80,70,20,0.65)' : theme === 'crt' ? 'rgba(0,60,15,0.65)'      : theme === 'vfd' ? 'rgba(60,40,10,0.65)'     : 'rgba(20,50,110,0.65)';
    const powerFill = theme === 'neon' ? 'rgba(0,229,255,0.25)' : theme === 'military' ? 'rgba(65,55,15,0.70)' : theme === 'crt' ? 'rgba(0,50,10,0.70)'      : theme === 'vfd' ? 'rgba(50,30,5,0.70)'      : 'rgba(20,45,100,0.70)';
    const labelInk  = theme === 'neon' ? 'rgba(200,248,255,0.85)' : theme === 'military' ? 'rgba(80,65,20,0.80)' : theme === 'crt' ? 'rgba(0,60,15,0.80)'      : theme === 'vfd' ? 'rgba(40,25,5,0.80)'      : 'rgba(20,50,110,0.80)';
    const sigLvlInk = theme === 'neon' ? 'rgba(120,245,255,0.75)' : theme === 'military' ? 'rgba(80,65,20,0.55)' : theme === 'crt' ? 'rgba(0,50,10,0.55)'      : theme === 'vfd' ? 'rgba(50,30,5,0.55)'      : 'rgba(20,45,100,0.55)';
    const powerArcA = theme === 'neon' ? 'rgba(0,229,255,0.22)' : theme === 'military' ? 'rgba(80,70,20,0.18)' : theme === 'crt' ? 'rgba(0,50,10,0.18)'      : theme === 'vfd' ? 'rgba(60,40,10,0.18)'     : 'rgba(20,40,90,0.18)';
    const powerDimA = theme === 'neon' ? 'rgba(0,229,255,0.32)' : theme === 'military' ? 'rgba(70,60,15,0.30)' : theme === 'crt' ? 'rgba(0,50,10,0.30)'      : theme === 'vfd' ? 'rgba(60,40,10,0.30)'     : 'rgba(20,40,90,0.30)';
    const powerMidA = theme === 'neon' ? 'rgba(0,229,255,0.45)' : theme === 'military' ? 'rgba(75,65,18,0.45)' : theme === 'crt' ? 'rgba(0,50,10,0.45)'      : theme === 'vfd' ? 'rgba(60,40,10,0.45)'     : 'rgba(20,40,90,0.45)';
    const cx = w / 2;
    const cy = h + h * 0.60;
    const radius = Math.min(w * 0.55, h * 1.1);
    const sweepRad   = Math.PI / 4;
    const startAngle = -Math.PI / 2 - sweepRad / 2;
    const sweep      = sweepRad;
    const pctToAngle = (p: number) => startAngle + (p / 100) * sweep;

    const scaleLabels = ['S', '1', '3', '5', '7', '9', '+20', '+40', '+60'];
    const majorPcts   = scaleLabels.map((_, i) => (i / (scaleLabels.length - 1)) * 100);
    const minorPcts: number[] = [];
    for (let i = 0; i < scaleLabels.length - 1; i++) {
      minorPcts.push((majorPcts[i] + majorPcts[i + 1]) / 2);
    }
    const outerR        = radius + 5;
    const tickFont      = Math.max(7, w * 0.030);
    const smallTickFont = Math.max(6, w * 0.024);
    const s9Pct         = majorPcts[5];
    const midAngle      = pctToAngle(50);

    // ── "SIGNAL LEVEL" label ──
    const labelR = outerR + 10;
    const labelFont = Math.max(7, w * 0.028);
    ctx.font         = `900 ${labelFont}px "Arial", sans-serif`;
    ctx.textAlign    = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillStyle    = labelInk;
    ctx.fillText('SIGNAL LEVEL',
      cx + labelR * Math.cos(midAngle),
      cy + labelR * Math.sin(midAngle) - 6);

    // ── Coloured arc bands (single path each) ──
    ctx.beginPath();
    ctx.arc(cx, cy, outerR - 1, pctToAngle(0), pctToAngle(s9Pct), false);
    ctx.strokeStyle = arcGreen;
    ctx.lineWidth = 8;
    ctx.stroke();

    ctx.beginPath();
    ctx.arc(cx, cy, outerR - 1, pctToAngle(s9Pct), pctToAngle(100), false);
    ctx.strokeStyle = arcRed;
    ctx.lineWidth = 8;
    ctx.stroke();

    // ── Minor ticks — batched into two paths (green zone / red zone) ──
    ctx.strokeStyle = `${inkDark.replace('#', 'rgba(').replace(/^rgba\(([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})\)$/, (_, r, g, b) => `rgba(${parseInt(r,16)},${parseInt(g,16)},${parseInt(b,16)},0.45)`)}`;
    // minor ticks green zone
    ctx.beginPath();
    for (const mp of minorPcts) {
      if (mp > s9Pct) continue;
      const a = pctToAngle(mp);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + (outerR + 1) * cos, cy + (outerR + 1) * sin);
      ctx.lineTo(cx + (outerR - 4) * cos, cy + (outerR - 4) * sin);
    }
    ctx.lineWidth = 0.8;
    ctx.strokeStyle = inkDimA;
    ctx.stroke();

    ctx.beginPath();
    for (const mp of minorPcts) {
      if (mp <= s9Pct) continue;
      const a = pctToAngle(mp);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + (outerR + 1) * cos, cy + (outerR + 1) * sin);
      ctx.lineTo(cx + (outerR - 4) * cos, cy + (outerR - 4) * sin);
    }
    ctx.strokeStyle = inkOverA;
    ctx.stroke();

    // ── Major ticks — batched into two paths ──
    ctx.lineWidth = 1.2;
    ctx.beginPath();
    for (let i = 0; i < scaleLabels.length; i++) {
      const p = majorPcts[i];
      if (p > s9Pct) continue;
      const a = pctToAngle(p);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + (outerR + 2) * cos, cy + (outerR + 2) * sin);
      ctx.lineTo(cx + (outerR - 7) * cos, cy + (outerR - 7) * sin);
    }
    ctx.strokeStyle = inkDark;
    ctx.stroke();

    // S9 tick slightly thicker — drawn separately
    {
      const a = pctToAngle(s9Pct);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.beginPath();
      ctx.moveTo(cx + (outerR + 2) * cos, cy + (outerR + 2) * sin);
      ctx.lineTo(cx + (outerR - 7) * cos, cy + (outerR - 7) * sin);
      ctx.strokeStyle = inkDark;
      ctx.lineWidth = 1.8;
      ctx.stroke();
    }

    ctx.lineWidth = 1.2;
    ctx.beginPath();
    for (let i = 0; i < scaleLabels.length; i++) {
      const p = majorPcts[i];
      if (p <= s9Pct) continue;
      const a = pctToAngle(p);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + (outerR + 2) * cos, cy + (outerR + 2) * sin);
      ctx.lineTo(cx + (outerR - 7) * cos, cy + (outerR - 7) * sin);
    }
    ctx.strokeStyle = inkOver;
    ctx.stroke();

    // ── Major tick labels ──
    ctx.textAlign    = 'center';
    ctx.textBaseline = 'middle';
    for (let i = 0; i < scaleLabels.length; i++) {
      const p     = majorPcts[i];
      const label = scaleLabels[i];
      const a     = pctToAngle(p);
      const cos   = Math.cos(a); const sin = Math.sin(a);
      const isOver = p > s9Pct;
      const isWide = label.length > 2;
      const lr     = outerR - 14;
      ctx.fillStyle = isOver ? inkOver : inkDark;
      ctx.font      = `bold ${isOver ? smallTickFont : tickFont}px "Arial", sans-serif`;
      ctx.fillText(label, cx + lr * cos, cy + lr * sin + (isWide ? -2 : 0));
    }

    // ── Power scale ──
    const powerR    = outerR - 22;
    const powerFont = Math.max(5, w * 0.021);

    // Arc guide
    ctx.beginPath();
    ctx.arc(cx, cy, powerR, pctToAngle(0), pctToAngle(100), false);
    ctx.strokeStyle = powerArcA;
    ctx.lineWidth   = 0.5;
    ctx.stroke();

    // Small ticks (every 5, skip 10-multiples) — single batched path
    ctx.lineWidth = 0.5;
    ctx.beginPath();
    for (let v = 5; v < 100; v += 5) {
      if (v % 10 === 0) continue;
      const a = pctToAngle(v);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + powerR * cos,       cy + powerR * sin);
      ctx.lineTo(cx + (powerR - 3) * cos, cy + (powerR - 3) * sin);
    }
    ctx.strokeStyle = powerDimA;
    ctx.stroke();

    // Medium ticks — single batched path
    ctx.lineWidth = 0.8;
    ctx.beginPath();
    for (const v of [10, 20, 30, 40, 60, 70, 80, 90]) {
      const a = pctToAngle(v);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + powerR * cos,       cy + powerR * sin);
      ctx.lineTo(cx + (powerR - 5) * cos, cy + (powerR - 5) * sin);
    }
    ctx.strokeStyle = powerMidA;
    ctx.stroke();

    // Major ticks + labels
    ctx.textAlign    = 'center';
    ctx.textBaseline = 'middle';
    ctx.lineWidth    = 1.2;
    ctx.beginPath();
    for (const v of [0, 50, 100]) {
      const a = pctToAngle(v);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.moveTo(cx + (powerR + 1) * cos,  cy + (powerR + 1) * sin);
      ctx.lineTo(cx + (powerR - 7) * cos,  cy + (powerR - 7) * sin);
    }
    ctx.strokeStyle = powerInk;
    ctx.stroke();

    ctx.font      = `bold ${powerFont}px "Arial", sans-serif`;
    ctx.fillStyle = powerFill;
    for (const v of [0, 50, 100]) {
      const a = pctToAngle(v);
      const cos = Math.cos(a); const sin = Math.sin(a);
      ctx.fillText(String(v), cx + (powerR - 13) * cos, cy + (powerR - 13) * sin);
    }

    // POWER label
    const powerLabelR = powerR - 22;
    ctx.font      = `bold ${powerFont}px "Arial", sans-serif`;
    ctx.fillStyle = sigLvlInk;
    ctx.fillText('POWER',
      cx + powerLabelR * Math.cos(midAngle),
      cy + powerLabelR * Math.sin(midAngle));

    // no content scale in cache — scale is applied at blit time
    return off;
  };

  const drawNeedleMeter = () => {
    const canvas = canvasRef;
    if (!canvas) return;

    // Cache the 2D context — getContext is cheap but avoid every frame
    if (!ctx2d) ctx2d = canvas.getContext('2d');
    const ctx = ctx2d;
    if (!ctx) return;

    const dpr  = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    const w    = rect.width;
    const h    = rect.height;

    // Resize backing store only when dimensions actually change
    const needResize = canvas.width  !== Math.round(w * dpr)
                    || canvas.height !== Math.round(h * dpr)
                    || dpr !== lastDpr;
    if (needResize) {
      canvas.width  = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      lastDpr = dpr;
      // Invalidate caches
      bgCache = undefined;
      scaleCache = undefined;
      cacheW = 0; cacheH = 0;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.imageSmoothingEnabled = false;

    // Rebuild caches if missing, stale, or theme changed
    const currentTheme = document.documentElement.dataset.theme ?? 'default';
    if (!bgCache || !scaleCache || cacheW !== w || cacheH !== h || cacheTheme !== currentTheme) {
      bgCache    = buildBgCache(w, h, dpr);
      // Build cache at natural size (transform applied at blit)
      scaleCache = buildStaticCache(w, h, dpr);
      cacheW = w; cacheH = h; cacheTheme = currentTheme;
    }

    // 1. Blit background at natural size (no transform)
    ctx.drawImage(bgCache, 0, 0, w, h);

    // 2. Apply transform, draw static content, restore
    ctx.save();
    ctx.translate(w / 2, h / 2 + h * 0.10);
    ctx.scale(2, 1.4);
    ctx.translate(-w / 2, -(h / 2 + h * 0.10));
    ctx.drawImage(scaleCache, 0, 0, w, h);
    ctx.restore();

    // ── Geometry (transformed coordinates) ──
    ctx.save();
    ctx.translate(w / 2, h / 2 + h * 0.10);
    ctx.scale(2, 1.4);
    ctx.translate(-w / 2, -(h / 2 + h * 0.10));

    const cx = w / 2;
    const cy = h + h * 0.60;
    const radius = Math.min(w * 0.55, h * 1.1);
    const sweepRad   = Math.PI / 4;
    const startAngle = -Math.PI / 2 - sweepRad / 2;
    const sweep      = sweepRad;
    const pctToAngle = (p: number) => startAngle + (p / 100) * sweep;
    const outerR     = radius + 5;

    // Lerp needle
    const targetPct = pct();
    smoothedPct += (targetPct - smoothedPct) * 0.3;

    // ── Peak hold ghost needle ──
    const peakAngle = pctToAngle(peakPct);
    const peakLen   = radius - 2;
    ctx.beginPath();
    ctx.moveTo(cx + 7 * Math.cos(peakAngle + Math.PI / 2), cy + 7 * Math.sin(peakAngle + Math.PI / 2));
    ctx.lineTo(cx + peakLen * Math.cos(peakAngle), cy + peakLen * Math.sin(peakAngle));
    ctx.lineTo(cx + 7 * Math.cos(peakAngle - Math.PI / 2), cy + 7 * Math.sin(peakAngle - Math.PI / 2));
    ctx.closePath();
    // On the near-black Neon face a dark ghost needle disappears; use a
    // translucent white peak marker there instead.
    ctx.fillStyle = currentTheme === 'neon'
      ? 'rgba(255, 255, 255, 0.28)'
      : 'rgba(0, 0, 0, 0.18)';
    ctx.fill();

    // ── 5-second max marker ──
    if (maxPct5sRaw > 0) {
      const maxAngle = pctToAngle(maxPct5sRaw);
      const cosM = Math.cos(maxAngle);
      const sinM = Math.sin(maxAngle);
      ctx.beginPath();
      ctx.moveTo(cx + (outerR + 5) * cosM, cy + (outerR + 5) * sinM);
      ctx.lineTo(cx + (outerR - 9) * cosM, cy + (outerR - 9) * sinM);
      ctx.strokeStyle = currentTheme === 'neon'
        ? 'rgba(255, 255, 255, 0.65)'
        : '#111';
      ctx.lineWidth = 1.2;
      ctx.lineCap = 'round';
      ctx.stroke();
      ctx.lineCap = 'butt';
    }

    // ── Main needle ──
    const needleAngle  = pctToAngle(smoothedPct);
    const needleLen    = outerR + 4;
    const needleTailLen = 10;

    ctx.save();
    ctx.shadowColor   = 'rgba(0, 0, 0, 0.2)';
    ctx.shadowBlur    = 3;
    ctx.shadowOffsetX = 1;
    ctx.shadowOffsetY = 2;

    const tipHalfW = 0.6;
    const perp = needleAngle + Math.PI / 2;
    const tipX = cx + needleLen * Math.cos(needleAngle);
    const tipY = cy + needleLen * Math.sin(needleAngle);
    ctx.beginPath();
    ctx.moveTo(
      cx - needleTailLen * Math.cos(needleAngle) + 1.25 * Math.cos(perp),
      cy - needleTailLen * Math.sin(needleAngle) + 1.25 * Math.sin(perp)
    );
    ctx.lineTo(
      cx - needleTailLen * Math.cos(needleAngle) - 1.25 * Math.cos(perp),
      cy - needleTailLen * Math.sin(needleAngle) - 1.25 * Math.sin(perp)
    );
    ctx.lineTo(tipX - tipHalfW * Math.cos(perp), tipY - tipHalfW * Math.sin(perp));
    ctx.lineTo(tipX + tipHalfW * Math.cos(perp), tipY + tipHalfW * Math.sin(perp));
    ctx.closePath();
    ctx.fillStyle = '#cc2222';
    ctx.fill();

    ctx.beginPath();
    ctx.moveTo(cx - needleTailLen * Math.cos(needleAngle), cy - needleTailLen * Math.sin(needleAngle));
    ctx.lineTo(tipX, tipY);
    ctx.strokeStyle = '#a01818';
    ctx.lineWidth   = 0.5;
    ctx.stroke();
    ctx.restore(); // needle shadow

    // ── dB + SNR readout ──
    const sigLvlInk = currentTheme === 'neon' ? 'rgba(120,245,255,0.78)' : currentTheme === 'military' ? 'rgba(80,65,20,0.65)' : currentTheme === 'crt' ? 'rgba(0,50,10,0.65)'   : currentTheme === 'vfd' ? 'rgba(60,40,10,0.70)'  : 'rgba(20,45,100,0.65)';
    const snrInk    = currentTheme === 'neon' ? 'rgba(120,245,255,0.62)' : currentTheme === 'military' ? 'rgba(80,65,20,0.50)' : currentTheme === 'crt' ? 'rgba(0,50,10,0.50)'   : currentTheme === 'vfd' ? 'rgba(60,40,10,0.55)'  : 'rgba(20,45,100,0.50)';
    const readoutSize = Math.max(8, w * 0.032);
    ctx.font      = `${readoutSize}px "Arial", sans-serif`;
    ctx.textAlign = 'center';
    ctx.fillStyle = sigLvlInk;
    ctx.fillText(`${store.signalLevel().toFixed(0)} dBm`, cx, cy - radius * 0.32);
    const snrSize = Math.max(6, w * 0.026);
    ctx.font      = `${snrSize}px "Arial", sans-serif`;
    ctx.fillStyle = snrInk;
    ctx.fillText(`SNR ${store.snr().toFixed(0)} dB`, cx, cy - radius * 0.32 + readoutSize * 1.3);

    ctx.restore(); // content scale transform

    // Reschedule at 25fps
    rafId = requestAnimationFrame(drawNeedleMeter);
  };

  // 25fps interval — fires drawNeedleMeter at ~40ms cadence
  let intervalId: ReturnType<typeof setInterval> | undefined;

  createEffect(() => {
    if (store.meterStyle() === 'needle') {
      if (!intervalId) {
        intervalId = setInterval(() => {
          if (rafId) cancelAnimationFrame(rafId);
          rafId = requestAnimationFrame(drawNeedleMeter);
        }, 1000 / 25);
      }
    } else {
      if (intervalId) { clearInterval(intervalId); intervalId = undefined; }
      if (rafId)      { cancelAnimationFrame(rafId); rafId = undefined; }
    }
  });

  // Graph runs at 25fps regardless of meter style
  onMount(() => {
    graphIntervalId = setInterval(() => {
      if (graphRafId) cancelAnimationFrame(graphRafId);
      graphRafId = requestAnimationFrame(drawGraph);
    }, 1000 / 25);
  });

  // SNR history and audio level run at 10 Hz.
  onMount(() => {
    const sample = () => {
      snrSamples.push(store.snr());
      if (snrSamples.length > SNR_HISTORY) snrSamples.shift();
      sampleAudio();
      drawSnrGraph();
    };
    sample();
    snrTimer = setInterval(sample, 100);
  });

  const hasLevel = () => store.signalLevel() > -119;
  const noiseLevel = () => store.signalLevel() - Math.max(0, store.snr());
  const audioText = () => {
    const pct = audioPct();
    return pct === null ? '--' : Math.round(pct).toString();
  };

  const [open, setOpen] = usePanelState('signal');

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={(e) => { if ((e.target as HTMLElement).closest('button')) return; setOpen(o => !o); }}
      >
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M2 13V9M5 13V6M8 13V3M11 13V5.5M14 13V8" />
        </svg>
        <span>Signal</span>
        <div class="ml-auto flex items-center gap-1 min-w-0">
        <Show when={!open()}>
          <span class="min-w-0 truncate text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {store.signalLevel().toFixed(0)} dBm · SNR {store.snr().toFixed(0)} dB
          </span>
        </Show>
        <Show when={open()}>
          <div class="flex items-center rounded-sm border border-border overflow-hidden">
            <button
              class={`px-1.5 py-0.5 text-[9px] font-mono uppercase tracking-wider transition-colors
                      ${store.meterStyle() === 'bar'
                        ? 'bg-sdr-active text-[var(--sdr-accent)]'
                        : 'text-text-dim hover:text-text-secondary'}`}
              onClick={(e) => { e.stopPropagation(); store.setMeterStyle('bar'); }}
              title="Bar meter"
              aria-label="Bar meter"
            >
              Bar
            </button>
            <button
              class={`px-1.5 py-0.5 text-[9px] font-mono uppercase tracking-wider border-l border-border transition-colors
                      ${store.meterStyle() === 'needle'
                        ? 'bg-sdr-active text-[var(--sdr-accent)]'
                        : 'text-text-dim hover:text-text-secondary'}`}
              onClick={(e) => { e.stopPropagation(); store.setMeterStyle('needle'); }}
              title="Needle meter"
              aria-label="Needle meter"
            >
              Needle
            </button>
          </div>
        </Show>
        <HudToggle
          visible={store.signalHudVisible()}
          label="signal"
          onToggle={() => store.setSignalHudVisible(!store.signalHudVisible())}
        />
        <span class={`text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
        </div>
      </div>
      <Show when={open()}>
        <div class="p-3">
        <Show when={store.meterStyle() === 'bar'}>
          <div class="flex justify-between text-[11px] text-text-primary font-mono mb-1">
            <span>S-Meter</span>
            <span class="text-text-secondary">
              {store.signalLevel().toFixed(0)} dBm
              <span class="text-text-primary ml-2">SNR {store.snr().toFixed(0)} dB</span>
            </span>
          </div>
          {/* Bar track */}
          <div class="h-3 bg-sdr-base rounded-sm border border-border overflow-hidden relative">
            {/* Colour zone backgrounds: green S1-S9, amber S9-+20, red +20 onwards */}
            <div class="absolute inset-y-0 left-0 bg-green/10"        style={{ width: '57.1%' }} />
            <div class="absolute inset-y-0 bg-amber/10"               style={{ left: '57.1%', width: '14.3%' }} />
            <div class="absolute inset-y-0 bg-neon-red/10"            style={{ left: '71.4%', right: '0' }} />
            {/* S-unit dividers at fixed positions */}
            <For each={[7.1,14.3,21.4,28.6,35.7,42.9,50.0,57.1,66.7,71.4,78.6,85.7,92.9]}>
              {(p) => <div class="absolute inset-y-0 w-px bg-border/40" style={{ left: `${p}%` }} />}
            </For>
            {/* Current level bar — no CSS transition, engine EMA handles smoothing */}
            <div
              class={`absolute inset-y-0 left-0 rounded-sm shadow-[0_0_6px_currentColor] ${barColor()}`}
              style={{ width: `${pct()}%` }}
            />
            {/* 5-second max marker — white vertical line */}
            <div
              class="absolute inset-y-0 w-0.5 bg-white rounded-full"
              style={{ left: `${maxPct5s()}%` }}
            />
            {/* Peak hold indicator — white line, slow decay */}
            <div
              class="absolute inset-y-0 w-px bg-text-secondary opacity-80"
              style={{ left: `${peakHold()}%` }}
            />
          </div>
          {/* Scale labels aligned to fixed dB positions */}
          <div class="relative text-[10px] text-text-primary font-mono mt-0.5 h-3">
            <span class="absolute -translate-x-1/2" style={{ left:  '0%' }}>S1</span>
            <span class="absolute -translate-x-1/2" style={{ left: '14.3%' }}>3</span>
            <span class="absolute -translate-x-1/2" style={{ left: '28.6%' }}>5</span>
            <span class="absolute -translate-x-1/2" style={{ left: '42.9%' }}>7</span>
            <span class="absolute -translate-x-1/2" style={{ left: '57.1%' }}>9</span>
            <span class="absolute -translate-x-1/2" style={{ left: '66.7%' }}>+10</span>
            <span class="absolute -translate-x-1/2" style={{ left: '78.6%' }}>+30</span>
            <span class="absolute -translate-x-1/2" style={{ left: '100%', transform: 'translateX(-100%)' }}>+60</span>
          </div>
        </Show>
        <Show when={store.meterStyle() === 'needle'}>
          <canvas
            ref={(el) => {
              canvasRef = el;
              // Reset cached context and offscreen caches whenever the canvas
              // element is (re)mounted — happens when toggling bar ↔ needle.
              ctx2d = null;
              bgCache = undefined;
              scaleCache = undefined;
              cacheW = 0; cacheH = 0;
            }}
            class="w-full rounded-sm"
            style={{ height: '110px', 'image-rendering': 'crisp-edges' }}
          />
        </Show>

        {/* Signal history graph — always visible below the meter */}
        <div class="mt-2">
          {/* <div class="text-[9px] font-mono uppercase tracking-[0.12em] text-text-muted mb-0.5">
            History
          </div> */}
          <canvas
            ref={(el) => { graphCanvasRef = el; }}
            class="w-full rounded-sm"
            style={{ height: '52px', 'image-rendering': 'crisp-edges' }}
            title="Signal-level history — last ~4.8 s in dBm (not SNR)"
          />
        </div>

        {/* Live readouts */}
        <div class="mt-2 grid grid-cols-2 gap-1.5">
          <StatCard label="Signal" value={hasLevel() ? store.signalLevel().toFixed(1) : '--'} unit="dBm" />
          <StatCard label="Noise" value={hasLevel() ? noiseLevel().toFixed(1) : '--'} unit="dBm" />
          <StatCard label="SNR" value={store.snr().toFixed(1)} unit="dB" valueColor={snrTextColor(store.snr())} />
          <StatCard label="Audio" value={audioText()} unit="%" />
        </div>

        {/* SNR history */}
        <canvas
          ref={(el) => { snrCanvasRef = el; }}
          class="mt-2 w-full rounded-sm"
          style={{ height: '40px' }}
          title="SNR history — last 10 seconds"
        />

        <SquelchControl />

        <ModQualityContent />

        <button
          class={`mt-2 mil-btn flex-row w-full items-center justify-between ${store.analysisPanelOpen() ? 'active' : ''}`}
          onClick={() => {
            const next = !store.analysisPanelOpen();
            if (next) store.setSttPanelOpen(false);
            store.setAnalysisPanelOpen(next);
          }}
          title="Show or hide the signal analysis workspace below the waterfall"
        >
          <span>Signal Analysis</span>
          <span class={`text-[9px] tracking-wider ${store.analysisPanelOpen() ? 'text-cyan' : 'text-text-dim'}`}>
            {store.analysisPanelOpen() ? 'ON' : 'OFF'}
          </span>
        </button>

      </div>
      </Show>
    </div>
  );
};

// ---- Modulation Quality (inside the Signal panel) ----
const ModQualityContent: Component = () => {
  const [mq, setMq] = createSignal<ModQuality | null>(null);

  // The engine computes the live reading from the main FFT; poll it rather
  // than making the engine reactive.
  onMount(() => {
    const id = setInterval(() => setMq(engine.getModQuality()), 200);
    onCleanup(() => clearInterval(id));
  });

  const modMode = (): boolean =>
    store.mode() === 'am' || store.mode() === 'sam' || store.mode() === 'am-stereo'
    || store.mode() === 'usb' || store.mode() === 'lsb';
  const tone = (score: number): string =>
    score >= 80 ? 'text-green' : score >= 60 ? 'text-amber' : 'text-red';
  const bar = (score: number): string =>
    score >= 80 ? 'bg-green' : score >= 60 ? 'bg-amber' : 'bg-red';
  // Two fixed rows, two fixed columns. Keeping each metric in its own cell
  // means a value changing width (9% → 100%) cannot shift the other column.
  const metrics = (q: ModQuality): { label: string; value: string }[] => q.kind === 'am'
    ? [
        { label: 'Depth', value: `${(q.depthPct ?? 0).toFixed(0)}%` },
        { label: 'Splatter', value: `${q.splatterDb.toFixed(0)} dB` },
        { label: 'Sym', value: `${(q.symmetryPct ?? 0).toFixed(0)}%` },
        { label: 'C/N', value: `${q.snrDb.toFixed(0)} dB` },
      ]
    : [
        { label: 'Opp SB', value: `${(q.oppSbDb ?? 0).toFixed(0)} dB` },
        { label: 'Carrier', value: `${(q.carrierSuppDb ?? 0).toFixed(0)} dB` },
        { label: 'BW', value: `${((q.bwHz ?? 0) / 1000).toFixed(2)}k` },
        { label: 'C/N', value: `${q.snrDb.toFixed(0)} dB` },
      ];

  return (
    <Show when={modMode()}>
      <div
        class="mt-2 pt-2 border-t border-border/40 min-h-[56px]"
        title="Estimated from the received spectrum: depth, splatter, carrier/sideband purity and SNR. Use a tone or two-tone test for repeatable readings."
      >
        <div class="flex items-center gap-1.5 h-[18px]">
          <span class="text-[9px] uppercase tracking-wider text-text-dim shrink-0">Mod Quality</span>
          <div class="flex-1 h-1.5 rounded-sm bg-sdr-base border border-border/40 overflow-hidden">
            <Show when={mq()}>
              {(q) => (
                <div class={`h-full ${bar(q().score)}`} style={{ width: `${q().score.toFixed(0)}%` }} />
              )}
            </Show>
          </div>
          <span class={`text-[13px] leading-none font-mono font-bold tabular-nums ${mq() ? tone(mq()!.score) : 'text-text-dim'}`}>
            <Show when={mq()} fallback="—">
              {(q) => <>{q().score.toFixed(0)}<span class="text-[9px]">%</span></>}
            </Show>
          </span>
          <span class={`text-[9px] font-mono px-1 py-px border border-border/50 rounded-sm shrink-0 ${mq() ? tone(mq()!.score) : 'text-text-dim'}`}>
            {mq()?.grade ?? '—'}
          </span>
        </div>
        <div class="mt-1 text-[9px] font-mono leading-[1.35] h-[25px] overflow-hidden">
          <Show
            when={mq()}
            fallback={<div class="truncate text-text-dim">No signal — tune an AM/SSB station.</div>}
          >
            {(q) => (
              <div class="grid grid-cols-2 gap-x-2 content-start">
                <For each={metrics(q())}>
                  {(m) => (
                    <div class="flex items-baseline justify-between gap-1 min-w-0">
                      <span class="text-text-dim shrink-0">{m.label}</span>
                      <span class="text-text-secondary tabular-nums truncate">{m.value}</span>
                    </div>
                  )}
                </For>
              </div>
            )}
          </Show>
        </div>
      </div>
    </Show>
  );
};

// ---- Codec Settings ----
export const CodecSettings: Component = () => {
  const allFftCodecs: { value: FftCodecType; label: string; title: string }[] = [
    { value: 'none', label: 'None', title: 'Uncompressed uint8 bins' },
    { value: 'adpcm', label: 'ADPCM', title: 'IMA ADPCM — 4 bits per bin' },
    { value: 'deflate-smooth', label: 'DF-SM', title: 'Deflate Smooth — delta + median clamp with adjustable margin' },
    { value: 'range', label: 'RC', title: 'Range Coder — adaptive zero-run entropy coding (smallest frames)' },
  ];

  const allIqCodecs: { value: IqCodecType; label: string }[] = [
    { value: 'none', label: 'None' },
    { value: 'adpcm', label: 'ADPCM' },
    { value: 'opus-lo', label: 'Opus Lo' },
    { value: 'opus', label: 'Opus' },
    { value: 'opus-hq', label: 'Opus HQ' },
  ];

  // Filter to only codecs the server reports as available
  const fftCodecs = () => allFftCodecs.filter(c => store.availableFftCodecs().includes(c.value));
  const iqCodecs = () => allIqCodecs.filter(c => store.availableIqCodecs().includes(c.value));

  // Format bytes/sec into human-readable string
  const formatRate = (bytes: number) => {
    if (bytes === 0) return '—';
    if (bytes < 1024) return `${bytes} B/s`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB/s`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB/s`;
  };

  // Compute compression ratio
  const fftRatio = () => {
    const raw = store.fftRawBytes();
    const wire = store.fftWireBytes();
    if (wire === 0 || raw === 0) return null;
    return raw / wire;
  };

  const iqRatio = () => {
    const raw = store.iqRawBytes();
    const wire = store.iqWireBytes();
    if (wire === 0 || raw === 0) return null;
    return raw / wire;
  };

  const ratioText = (ratio: number | null) => {
    if (ratio === null) return '—';
    return `${ratio.toFixed(1)}:1`;
  };

  const savingsText = (raw: number, wire: number) => {
    if (raw === 0 || wire === 0) return '';
    const saved = raw - wire;
    if (saved <= 0) return '';
    const pct = ((saved / raw) * 100).toFixed(0);
    return `(-${pct}%)`;
  };

  const [open, setOpen] = usePanelState('compression');

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <PanelDragHandle id="compression" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <rect x="2.5" y="3" width="11" height="10" rx="1" />
          <path d="M8 5.5v5M6 7.5L8 5.5l2 2M6 8.5L8 10.5l2-2" />
        </svg>
        <span>Compression</span>
        <Show when={!open()}>
          <span class="ml-auto text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {formatRate(store.fftWireBytes() + store.iqWireBytes())}
            {' '}
            {savingsText(store.fftRawBytes() + store.iqRawBytes(), store.fftWireBytes() + store.iqWireBytes())}
          </span>
        </Show>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-2 space-y-2">
        {/* FFT Codec */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              FFT
            </label>
            <span class="text-[10px] font-mono text-text-dim">
              {ratioText(fftRatio())}
              {' '}
              <span class="text-neon">{formatRate(store.fftWireBytes())}</span>
            </span>
          </div>
          <div class="grid grid-cols-3 gap-2">
            <For each={fftCodecs()}>
              {(c) => (
                <button
                  class={`mil-btn whitespace-nowrap ${store.fftCodec() === c.value ? 'active' : ''}`}
                  title={c.title}
                  onClick={() => engine.setFftCodec(c.value)}
                >
                  {c.label}
                </button>
              )}
            </For>
          </div>
        </div>
        {/* IQ Codec */}
        <div>
          <div class="flex justify-between items-center mb-1">
            <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
              IQ
            </label>
            <span class="text-[10px] font-mono text-text-dim">
              {ratioText(iqRatio())}
              {' '}
              <span class="text-neon">{formatRate(store.iqWireBytes())}</span>
            </span>
          </div>
          <div class="grid grid-cols-3 gap-2">
            <For each={iqCodecs()}>
              {(c) => (
                <button
                  class={`mil-btn whitespace-nowrap ${store.iqCodec() === c.value ? 'active' : ''}`}
                  onClick={() => engine.setIqCodec(c.value)}
                >
                  {c.label}
                </button>
              )}
            </For>
          </div>
        </div>
        {/* Stats summary */}
        <div class="border-t border-border/40 pt-1.5 text-[9px] font-mono text-text-dim leading-relaxed">
          <div class="flex justify-between">
            <span>Total wire</span>
            <span class="text-text-secondary">{formatRate(store.fftWireBytes() + store.iqWireBytes())}</span>
          </div>
          <div class="flex justify-between">
            <span>Uncompressed equiv.</span>
            <span class="text-text-secondary">{formatRate(store.fftRawBytes() + store.iqRawBytes())}</span>
          </div>
          <div class="flex justify-between">
            <span>Savings</span>
            <span class="text-neon">
              {savingsText(
                store.fftRawBytes() + store.iqRawBytes(),
                store.fftWireBytes() + store.iqWireBytes()
              )}
            </span>
          </div>
        </div>
      </div>
      </Show>
    </div>
  );
};

// ---- Frequency Bookmarks ----
export const Bookmarks: Component = () => {
  const [label, setLabel] = createSignal('');
  const [editId, setEditId] = createSignal<string | null>(null);
  const [editLabel, setEditLabel] = createSignal('');

  const formatHz = (hz: number) => {
    const mhz = hz / 1e6;
    return mhz >= 1 ? `${mhz.toFixed(4)} MHz` : `${(hz / 1e3).toFixed(2)} kHz`;
  };

  const handleAdd = () => {
    engine.addBookmark(label());
    setLabel('');
  };

  const handleRecall = async (bm: Bookmark) => {
    await engine.recallBookmark(bm);
  };

  const handleDelete = (id: string) => {
    engine.deleteBookmark(id);
  };

  const startEdit = (bm: Bookmark) => {
    setEditId(bm.id);
    setEditLabel(bm.label);
  };

  const commitEdit = (id: string) => {
    const updated = store.bookmarks().map(b =>
      b.id === id ? { ...b, label: editLabel().trim() || b.label } : b,
    );
    store.setBookmarks(updated);
    setEditId(null);
  };

  const [open, setOpen] = usePanelState('bookmarks');

  return (
    <div class="sdr-panel">
      <div
        class={`sdr-panel-header collapsible ${open() ? '' : 'collapsed'}`}
        onClick={() => setOpen(o => !o)}
      >
        <PanelDragHandle id="bookmarks" />
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M4 2.5h8v11l-4-2.5-4 2.5z" />
        </svg>
        <span>Bookmarks</span>
        <Show when={!open()}>
          <span class="ml-auto text-[10px] font-mono text-[var(--sdr-accent)] normal-case tracking-normal font-normal">
            {store.bookmarks().length} saved
          </span>
        </Show>
        <span class={`ml-auto text-text-muted text-[10px] transition-transform ${open() ? 'rotate-0' : '-rotate-90'}`}>▾</span>
      </div>
      <Show when={open()}>
        <div class="p-2 space-y-1.5">
        {/* Add current frequency */}
        <div class="flex gap-1">
          <input
            id="bookmark-label"
            name="bookmark-label"
            aria-label="Bookmark label"
            class="flex-1 bg-sdr-base border border-border rounded-sm
                   px-2 py-0.5 text-[10px] font-mono text-text-primary
                   placeholder:text-text-muted focus:outline-none focus:border-[var(--sdr-accent)]"
            placeholder="Label (optional)"
            value={label()}
            onInput={e => setLabel(e.currentTarget.value)}
            onKeyDown={e => e.key === 'Enter' && handleAdd()}
          />
          <button
            class="sdr-btn sdr-btn-primary text-[9px] px-2 shrink-0"
            onClick={handleAdd}
            title="Bookmark current frequency"
          >
            + Add
          </button>
        </div>

        {/* Bookmark list */}
        <Show when={store.bookmarks().length === 0}>
          <div class="text-[9px] font-mono text-text-muted text-center py-1">
            No bookmarks
          </div>
        </Show>
        <For each={store.bookmarks()}>
          {(bm) => (
            <div class="flex items-center gap-1 group">
              <Show
                when={editId() === bm.id}
                fallback={
                  <button
                    class="flex-1 text-left px-1.5 py-0.5 rounded-sm
                           text-[10px] font-mono text-text-primary
                           hover:bg-sdr-elevated transition-colors truncate"
                    title={`${formatHz(bm.hz)} · ${(bm.decoder || bm.mode).toUpperCase()}`}
                    onClick={() => handleRecall(bm)}
                    onDblClick={() => startEdit(bm)}
                  >
                    <span class="text-[var(--sdr-accent)] mr-1">▶</span>
                    <span class="text-text-secondary mr-1.5">{bm.label}</span>
                    <span class="text-text-muted text-[9px]">{formatHz(bm.hz)}</span>
                    <Show when={bm.decoder}>
                      <span class="ml-1 text-[9px] font-mono uppercase tracking-wide text-cyan">
                        {bm.decoder}
                      </span>
                    </Show>
                  </button>
                }
              >
                <input
                  class="flex-1 bg-sdr-base border border-[var(--sdr-accent)] rounded-sm
                         px-1.5 py-0.5 text-[10px] font-mono text-text-primary
                         focus:outline-none"
                  value={editLabel()}
                  onInput={e => setEditLabel(e.currentTarget.value)}
                  onKeyDown={e => {
                    if (e.key === 'Enter') commitEdit(bm.id);
                    if (e.key === 'Escape') setEditId(null);
                  }}
                  onBlur={() => commitEdit(bm.id)}
                  ref={el => setTimeout(() => el?.focus(), 0)}
                />
              </Show>
              <button
                class="opacity-0 group-hover:opacity-100 transition-opacity
                       text-text-muted hover:text-status-error text-[10px] px-0.5 shrink-0"
                title="Delete bookmark"
                onClick={() => handleDelete(bm.id)}
              >
                ×
              </button>
            </div>
          )}
        </For>
      </div>
      </Show>
    </div>
  );
};

// ---- Connection Status ----
// ---- Dongle Selector ----
// ---- Admin Panel ----
const AdminPanel: Component = () => {
  const [password, setPassword] = createSignal('');
  const [error, setError] = createSignal('');
  const [profiles, setProfiles] = createSignal<DongleProfile[]>([]);
  const [loading, setLoading] = createSignal(false);

  const apiBase = () => {
    // In dev, proxy handles this. In prod, same origin.
    return '';
  };

  const authHeaders = () => ({
    'Content-Type': 'application/json',
    'Authorization': `Bearer ${password()}`,
  });

  const handleLogin = async () => {
    setError('');
    setLoading(true);
    try {
      const res = await fetch(`${apiBase()}/api/admin/login`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ password: password() }),
      });
      if (res.ok) {
        store.setIsAdmin(true);
        // Also authenticate via WebSocket
        engine.adminAuth(password());
      } else {
        const data = await res.json();
        setError(data.error || 'Authentication failed');
      }
    } catch {
      setError('Connection failed');
    }
    setLoading(false);
  };

  const handleLogout = () => {
    store.setIsAdmin(false);
    setPassword('');
    setProfiles([]);
  };

  const loadProfiles = async (dongleId: string) => {
    try {
      const res = await fetch(
        `${apiBase()}/api/dongles/${dongleId}/profiles.json`,
        { cache: 'no-store' },
      );
      if (res.ok) {
        const data = await res.json();
        setProfiles(data);
      }
    } catch {
      // ignore
    }
  };

  const handleSwitchProfile = async (dongleId: string, profileId: string) => {
    setLoading(true);
    try {
      await fetch(`${apiBase()}/api/admin/dongles/${dongleId}/profile`, {
        method: 'POST',
        headers: authHeaders(),
        body: JSON.stringify({ profileId }),
      });
    } catch {
      setError('Failed to switch profile');
    }
    setLoading(false);
  };

  const handleStartDongle = async (dongleId: string) => {
    setLoading(true);
    try {
      await fetch(`${apiBase()}/api/admin/dongles/${dongleId}/start`, {
        method: 'POST',
        headers: authHeaders(),
      });
      // State update arrives via WS push (dongle_started notification)
    } catch {
      setError('Failed to start dongle');
    }
    setLoading(false);
  };

  const handleStopDongle = async (dongleId: string) => {
    setLoading(true);
    try {
      await fetch(`${apiBase()}/api/admin/dongles/${dongleId}/stop`, {
        method: 'POST',
        headers: authHeaders(),
      });
      // State update arrives via WS push (dongle_stopped notification)
    } catch {
      setError('Failed to stop dongle');
    }
    setLoading(false);
  };

  return (
    <div class="sdr-panel">
      <div class="sdr-panel-header">Admin</div>
      <div class="p-3">
        <Show
          when={store.isAdmin()}
          fallback={
            <div class="space-y-2">
              <input
                type="password"
                placeholder="Admin password"
                value={password()}
                onInput={(e) => setPassword(e.currentTarget.value)}
                onKeyDown={(e) => e.key === 'Enter' && handleLogin()}
                class="w-full bg-sdr-base border border-border rounded-sm px-2 py-1.5
                       text-[11px] font-mono text-text-primary placeholder:text-text-muted
                       focus:border-border-focus focus:outline-none"
              />
              <button
                class="sdr-btn sdr-btn-primary w-full"
                onClick={handleLogin}
                disabled={loading() || !password()}
              >
                {loading() ? 'Authenticating...' : 'Login'}
              </button>
              <Show when={error()}>
                <div class="text-[10px] font-mono text-status-error">{error()}</div>
              </Show>
            </div>
          }
        >
          {/* Admin Controls */}
          <div class="space-y-3">
            <div class="flex justify-between items-center">
              <span class="text-[10px] font-mono text-amber uppercase tracking-wider font-bold">
                Admin Mode
              </span>
              <button
                class="text-[9px] font-mono text-text-dim hover:text-text-secondary"
                onClick={handleLogout}
              >
                Logout
              </button>
            </div>

            {/* Dongle Management */}
            <For each={store.dongles()}>
              {(dongle) => (
                <div class="bg-sdr-base border border-border rounded-sm p-2 space-y-2">
                  <div class="flex items-center justify-between">
                    <div class="flex items-center gap-1.5">
                      <div class={`w-1.5 h-1.5 rounded-full ${dongle.running ? 'bg-status-online' : 'bg-status-offline'}`} />
                      <span class="text-[11px] font-mono text-text-primary">{dongle.name}</span>
                    </div>
                    <span class="text-[9px] font-mono text-text-dim">
                      {dongle.clientCount} user{dongle.clientCount !== 1 ? 's' : ''}
                    </span>
                  </div>

                  <div class="flex gap-1">
                    <Show when={dongle.running}>
                      <button
                        class="sdr-btn flex-1 text-[9px] bg-status-error/20 text-status-error hover:bg-status-error/30"
                        onClick={() => handleStopDongle(dongle.id)}
                        disabled={loading()}
                      >
                        Stop
                      </button>
                    </Show>
                    <Show when={!dongle.running}>
                      <button
                        class="sdr-btn flex-1 text-[9px] bg-status-online/20 text-status-online hover:bg-status-online/30"
                        onClick={() => handleStartDongle(dongle.id)}
                        disabled={loading()}
                      >
                        Start
                      </button>
                    </Show>
                    <button
                      class="sdr-btn flex-1 text-[9px]"
                      onClick={() => loadProfiles(dongle.id)}
                    >
                      Profiles
                    </button>
                  </div>

                  {/* Profile list (shown when loaded) */}
                  <Show when={profiles().length > 0}>
                    <div class="space-y-0.5">
                      <div class="text-[9px] font-mono text-text-dim uppercase tracking-wider mb-1">
                        Switch Profile:
                      </div>
                      <For each={profiles()}>
                        {(profile) => (
                          <button
                            class={`w-full text-left px-2 py-1 rounded-sm text-[10px] font-mono
                                    transition-colors duration-100
                                    ${store.activeProfileId() === profile.id
                                      ? 'bg-cyan-dim text-cyan'
                                      : 'text-text-secondary hover:bg-sdr-hover'}`}
                            onClick={() => handleSwitchProfile(dongle.id, profile.id)}
                            disabled={loading()}
                          >
                            <div>{profile.name}</div>
                            <div class="text-[9px] text-text-dim">
                              {(profile.centerFrequency / 1e6).toFixed(3)} MHz — {profile.defaultMode.toUpperCase()}
                            </div>
                          </button>
                        )}
                      </For>
                    </div>
                  </Show>
                </div>
              )}
            </For>

            <Show when={error()}>
              <div class="text-[10px] font-mono text-status-error">{error()}</div>
            </Show>
          </div>
        </Show>
      </div>
    </div>
  );
};

export default ControlPanel;

// ---- Music Identification Panel ----

const IdentifyControls: Component = () => {
  const state = () => store.identifyState();
  const result = () => store.identifyResult();

  // Reactive boolean — true while the ADPCM/none ring buffer is still filling.
  // Uses a 250ms tick so the button re-enables promptly when the cooldown expires.
  const [now, setNow] = createSignal(Date.now());
  let tickTimer: ReturnType<typeof setInterval> | undefined;

  createEffect(() => {
    const readyAt = store.identifyReadyAt();
    if (readyAt > Date.now()) {
      if (!tickTimer) {
        tickTimer = setInterval(() => {
          setNow(Date.now());
          if (Date.now() >= store.identifyReadyAt() && tickTimer) {
            clearInterval(tickTimer);
            tickTimer = undefined;
          }
        }, 250);
      }
    }
  });

  onCleanup(() => { if (tickTimer) clearInterval(tickTimer); });

  const busy    = () => state() === 'capturing' || state() === 'querying';
  const warming = () => now() < store.identifyReadyAt();
  const disabled = () => busy() || warming();
  const ready   = () => !disabled();

  const label = () => {
    switch (state()) {
      case 'capturing': return 'Capturing...';
      case 'querying':  return 'Identifying...';
      default: return 'Identify Song';
    }
  };

  return (
    <div class="border-t border-border/40 pt-3 space-y-2">
      <div class="flex items-center justify-between gap-2">
        <label class="text-[10px] font-mono text-text-secondary uppercase tracking-wider">
          Identify Song
        </label>
        <Show when={state() === 'done' && result()?.match}>
          <span class="text-[9px] font-mono text-[var(--sdr-accent)] normal-case truncate max-w-[160px]">
            {result()?.artist} — {result()?.title}
          </span>
        </Show>
      </div>

      {/* Identify button */}
      <button
        class="mil-btn w-full"
        disabled={disabled()}
        onClick={() => engine.identify()}
      >
        {/* Waveform icon — pulses while capturing/querying, steady glow when ready, dim while warming */}
        <svg
          class={`w-3 h-3 mr-1.5 inline-block rounded-sm ${busy() ? 'identify-capturing' : 'transition-all duration-500'}`}
          style={!busy() && ready() ? {
            color: 'var(--sdr-accent)',
            filter: 'drop-shadow(0 0 4px var(--sdr-accent))',
          } : {}}
          viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"
        >
          <path d="M1 8h2M4 5v6M7 3v10M10 5v6M13 8h2" />
        </svg>
        {label()}
      </button>

      {/* Result display */}
      <Show when={state() === 'done' || state() === 'error'}>
        <Show when={result()?.match}
          fallback={
            <div class="text-[10px] font-mono text-text-dim text-center py-1">
              {state() === 'error'
                ? (result()?.error ?? 'Recognition failed')
                : 'No match found'}
            </div>
          }
        >
          <div class="border border-border rounded-sm bg-sdr-elevated p-2 space-y-1">
            <div class="text-[12px] font-mono text-text-primary font-semibold leading-tight">
              {result()?.title}
            </div>
            <div class="text-[10px] font-mono text-text-secondary">
              {result()?.artist}
              <Show when={result()?.album}>
                <span class="text-text-dim"> · {result()?.album}</span>
              </Show>
            </div>
            {/* Links */}
            <div class="flex gap-2 pt-1">
              <Show when={result()?.spotify}>
                <a href={result()!.spotify} target="_blank" rel="noopener"
                   class="text-[9px] font-mono uppercase tracking-wider text-[#1DB954] hover:brightness-125 transition-all">
                  Spotify
                </a>
              </Show>
              <Show when={result()?.youtube}>
                <a href={result()!.youtube} target="_blank" rel="noopener"
                   class="text-[9px] font-mono uppercase tracking-wider text-[#FF0000] hover:brightness-125 transition-all">
                  YouTube
                </a>
              </Show>
              <Show when={result()?.apple}>
                <a href={result()!.apple} target="_blank" rel="noopener"
                   class="text-[9px] font-mono uppercase tracking-wider text-text-dim hover:text-text-secondary transition-all">
                  Apple
                </a>
              </Show>
              <span class="ml-auto text-[9px] font-mono text-text-muted">
                via {result()?.service ?? '—'}
              </span>
            </div>
          </div>
        </Show>
      </Show>
    </div>
  );
};
