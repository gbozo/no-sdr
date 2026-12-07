// ============================================================
// node-sdr — Main App Layout
// ============================================================

import { Component, onMount, onCleanup, Show, createSignal, For, createMemo, createEffect } from 'solid-js';
import { useNavigate } from '@solidjs/router';
import { store } from './store/index.js';
import { engine } from './engine/sdr-engine.js';
import type { DecoderSlot, DecoderStatus, DecoderWindowInfo, WaterfallColorTheme } from '~/shared';
import { gridFromLatLon } from '~/shared';
import { getPaletteCssStops, getPaletteNames } from './engine/palettes.js';
import WaterfallDisplay from './components/WaterfallDisplay.js';
import SatelliteHud from './satellite/SatelliteHud.js';
import SignalHud from './components/SignalHud.js';
import TuningHud from './components/TuningHud.js';
import DecoderDisplay from './components/DecoderDisplay.js';
import SignalAnalysis from './components/SignalAnalysis.js';
import SpeechToText from './components/SpeechToText.js';
import SignalIdentifier from './components/SignalIdentifier.js';
import SidePanelList from './components/SidePanelList.js';
import PanelDragManager from './components/PanelDragManager.js';
import SidebarShell from './components/SidebarShell.js';
import ConnectionOverlay from './components/ConnectionOverlay.js';
import SatelliteFollowController from './satellite/SatelliteFollowController.js';
import { startServerClockSync } from './lib/server-clock.js';

const App: Component = () => {
  const navigate = useNavigate();
  const [installPrompt, setInstallPrompt] = createSignal<any>(null);
  const [installed, setInstalled] = createSignal(false);
  const [reconnectedFlash, setReconnectedFlash] = createSignal(false);
  const bothWorkspaces = () => store.decoderPanelOpen() && store.analysisPanelOpen();
  const station = () => store.pushServerConfig();
  const stationCallsign = () => station()?.callsign?.trim() ?? '';
  const stationLocation = () => station()?.location?.trim() ?? '';
  const stationGrid = () =>
    gridFromLatLon(
      station()?.receiverLatitude ?? 0,
      station()?.receiverLongitude ?? 0,
    );
  const stationDescription = () => station()?.description?.trim() ?? '';
  const hasStationInfo = () =>
    !!(stationCallsign() || stationLocation() || stationGrid() || stationDescription());
  const identifyEnabled = () => station()?.identifyEnabled !== false;


  createEffect(() => {
    if (!identifyEnabled()) store.setIdentifierOpen(false);
  });

  createEffect(() => {
    const label = stationCallsign() || 'UFO';
    const title = label.toUpperCase() === 'NO-SDR'
      ? 'NO-SDR'
      : `NO-SDR — ${label}`;
    document.title = title;
    document.querySelector('meta[property="og:title"]')?.setAttribute('content', title);
    document.querySelector('meta[name="twitter:title"]')?.setAttribute('content', title);

    // Keep the crawler-facing meta tags in step with the configured station.
    const baseDescription = 'NO-SDR is a multi-user WebSDR for RTL-SDR and other SDR hardware, with live spectrum and waterfall, FM/AM/SSB/CW demodulation, digital-mode decoding and signal analysis.';
    const stationMeta = [stationCallsign(), stationLocation(), stationDescription()]
      .filter(Boolean)
      .join(' — ');
    document.querySelector('meta[name="description"]')?.setAttribute(
      'content',
      stationMeta ? `${stationMeta}. ${baseDescription}` : baseDescription,
    );
    const keywords = ['NO-SDR', stationCallsign(), stationLocation(), 'WebSDR', 'SDR', 'software defined radio', 'RTL-SDR', 'spectrum', 'waterfall', 'FM', 'AM', 'SSB', 'CW', 'digital modes', 'FT8', 'ADS-B', 'AIS', 'APRS', 'signal analysis']
      .filter(Boolean)
      .join(', ');
    document.querySelector('meta[name="keywords"]')?.setAttribute('content', keywords);
  });

  // Flash "Reconnected" briefly when coming back online after a disconnect
  let wasDisconnected = false;
  createEffect(() => {
    const state = store.connectionState();
    if (state === 'disconnected' || state === 'connecting') {
      if (store.reconnectAttempt() > 0) wasDisconnected = true;
    }
    if (state === 'connected' && wasDisconnected) {
      wasDisconnected = false;
      setReconnectedFlash(true);
      setTimeout(() => setReconnectedFlash(false), 3000);
    }
  });

  // Expose engine globally for frequency display component
  (globalThis as any).__sdrEngine = engine;

  onMount(() => {
    startServerClockSync();
    // Foreground decoder results are pushed as MSG_DECODER and fed to the
    // reactive message store for the decoder panel.
    engine.onDecoderData = (type, data) => {
      const payload = (data ?? {}) as Record<string, unknown>;
      if (payload.kind === 'window') {
        if (type === store.decoderMode() && (!payload.mode || payload.mode === store.decoderMode())) {
          store.setDecoderWindow(payload as unknown as DecoderWindowInfo);
        }
        return;
      }
      if (payload.kind === 'status') {
        // Background decoders broadcast their own statuses; only let the
        // active foreground mode drive the scope header.
        if (type === store.decoderMode() && (!payload.mode || payload.mode === store.decoderMode())) {
          store.setDecoderStatus(payload as unknown as DecoderStatus);
        }
      }
      if (payload.kind === 'slot') {
        if (type === store.decoderMode() && (!payload.mode || payload.mode === store.decoderMode())) {
          store.setDecoderSlot(payload as unknown as DecoderSlot);
        }
      }
      if (type === 'adsb') {
        store.applyAdsbSnapshot(data);
        return;
      }
      if (type === 'acars') {
        store.applyAcarsEvent(data);
        return;
      }
      if (type === 'ais') {
        store.applyAisSnapshot(data);
        return;
      }
      if (type === 'vdl2') {
        store.applyVdl2Snapshot(data);
        return;
      }
      if (type === 'hfdl') {
        store.applyHfdlSnapshot(data);
        return;
      }
      if (type === 'aprs') {
        store.applyAprsEvent(data);
        return;
      }
      if (type === 'navtex') {
        store.applyNavtexEvent(data);
        return;
      }
      if (type === 'packet') {
        store.applyPacketEvent(data);
        return;
      }
      if (type === 'ism') {
        store.applyIsmEvent(data);
        return;
      }
      if (type === 'wefax') {
        store.applyWefaxEvent(data);
        return;
      }
      if (type === 'sstv') {
        store.applySstvEvent(data);
        return;
      }
      if (type === 'hell') {
        store.applyHellEvent(data);
        return;
      }
      if (type === 'olivia' || type === 'thor' || type === 'fsq' || type === 'psk31' || type === 'rtty' || type === 'cw') {
        store.applyTextEvent(data);
        return;
      }
      if (type === 'msk144' || type === 'fsk441' || type === 'fst4' || type === 'q65' || type === 'jt65' || type === 'jt9' || type === 'wspr' || type === 'pi4') {
        store.applyMeteorEvent(data);
        return;
      }
      if (type === 'js8') {
        store.applyJs8Event(data);
        return;
      }
      if (type === 'dcf77' || type === 'als162') {
        store.applyTimeSignalEvent(data);
        return;
      }
      // Only decoded rows belong in the generic message table; status, slot
      // and window events have their own store fields.
      if (payload.kind && payload.kind !== 'decode' && payload.kind !== 'message') return;
      store.addDecoderMessage(type, payload);
    };

    // Connect to WebSocket on first mount. On HMR the engine singleton is reused
    // and already connected, so connect() is a no-op (readyState guard).
    engine.connect();

    // Apply UI theme
    document.documentElement.setAttribute('data-theme', store.uiTheme());

    // ---- Service Worker update detection ----
    // When skipWaiting activates a new SW, the browser fires 'controllerchange'.
    // Show a toast so the user knows to reload for the latest version.
    let swUpdatePending = false;
    const onControllerChange = () => {
      if (swUpdatePending) return; // only toast once
      swUpdatePending = true;
      store.addToast('New version available — reload to update', 'sw_update');
    };
    navigator.serviceWorker?.addEventListener('controllerchange', onControllerChange);

    // ---- Screen Wake Lock ----
    // Keeps the screen on while the SDR is active.
    // Strategy 1: Screen Wake Lock API (Chrome, Edge, Firefox 126+)
    // Strategy 2: hidden silent looping <video> (Safari / iOS fallback)
    let wakeLock: WakeLockSentinel | null = null;
    let wakeVideo: HTMLVideoElement | null = null;

    const acquireWakeLock = async () => {
      // Try Wake Lock API first
      if ('wakeLock' in navigator) {
        try {
          wakeLock = await (navigator as any).wakeLock.request('screen');
          return;
        } catch {
          // API exists but denied (e.g. battery saver) — fall through to video
        }
      }
      // Safari / iOS fallback: a silent, invisible, looping video keeps the screen awake
      if (!wakeVideo) {
        wakeVideo = document.createElement('video');
        wakeVideo.setAttribute('loop', '');
        wakeVideo.setAttribute('playsinline', '');
        wakeVideo.setAttribute('muted', '');
        wakeVideo.muted = true;
        wakeVideo.style.cssText = 'position:fixed;width:1px;height:1px;opacity:0;pointer-events:none;';
        // 1-second transparent MP4 encoded as a data URI — smallest valid H.264 stream
        wakeVideo.src = 'data:video/mp4;base64,AAAAIGZ0eXBpc29tAAACAGlzb21pc28yYXZjMW1wNDEAAAAIZnJlZQAAA1FtZGF0AAACrgYF//+q3EXpvebZSLeWLNgg2SPu73gyNjQgLSBjb3JlIDE2NCByMzA5NSBiYWViNzIxIC0gSC4yNjQvTVBFRy00IEFWQyBjb2RlYyAtIENvcHlsZWZ0IDIwMDMtMjAyMyAtIGh0dHA6Ly93d3cudmlkZW9sYW4ub3JnL3gyNjQuaHRtbCAtIG9wdGlvbnM6IGNhYmFjPTEgcmVmPTMgZGVibG9jaz0xOjA6MCBhbmFseXNlPTB4MzoweDExMyBtZT1oZXggc3VibWU9NyBwc3k9MSBwc3lfcmQ9MS4wMDowLjAwIG1peGVkX3JlZj0xIG1lX3JhbmdlPTE2IGNocm9tYV9tZT0xIHRyZWxsaXM9MSA4eDhkY3Q9MSBjcW09MCBkZWFkem9uZT0yMSwxMSBmYXN0X3Bza2lwPTEgY2hyb21hX3FwX29mZnNldD0tMiBwcmVmcmFtZXM9MyByY19sb29rYWhlYWQ9NDAgcmM9Y3JmIG1idHJlZT0xIGNyZj0yOC4wIHFjb21wPTAuNjAgcXBtaW49MCBxcG1heD02OSBxcHN0ZXA9NCBpcF9yYXRpbz0xLjQwIGFxPTE6MS4wMACAAAABZWWIhAAV//73iB8yy4bkVKIJTUwLmVUILqBZ5gIAAAMABAAAAwCCRgCH4AAABG8vFhcJISjpI/bQAAAABMMAACNhAAAAA0AAAQEAAAABQwAAAQEAAAABgAAAAQEAAAABuAAAAQEAAAABuAAAAQEAAAABzAAAAQEAAAABzAAAAQEAAAACgAAAAQEAAAACqAAAAQEAAAACqAAAAQEAAAAC4AAAAQEAAAAC4AAAAQEAAAADMAAAAQEAAAADMAAAAQEAAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgAAAEAAAABASgA';
        document.body.appendChild(wakeVideo);
      }
      wakeVideo.play().catch(() => {}); // may fail until user interacts
    };

    const releaseWakeLock = () => {
      wakeLock?.release().catch(() => {});
      wakeLock = null;
      wakeVideo?.pause();
    };

    // Acquire on mount; re-acquire after visibility change (lock is auto-released when tab hides)
    acquireWakeLock();
    const onVisibility = () => {
      if (document.visibilityState === 'visible') acquireWakeLock();
    };
    document.addEventListener('visibilitychange', onVisibility);

    // Capture PWA install prompt — do not call preventDefault() so Chrome
    // doesn't log the "Banner not shown" DevTools message. Modern Chrome (105+)
    // no longer auto-shows the mini-infobar so deferring is not required.
    const onBeforeInstall = (e: Event) => {
      setInstallPrompt(e);
    };
    const onAppInstalled = () => {
      setInstallPrompt(null);
      setInstalled(true);
    };
    window.addEventListener('beforeinstallprompt', onBeforeInstall);
    window.addEventListener('appinstalled', onAppInstalled);
    // Already installed if running in standalone mode
    if (window.matchMedia('(display-mode: standalone)').matches) {
      setInstalled(true);
    }

    onCleanup(() => {
      // The engine is a singleton shared by the SPA. Destroying it here breaks
      // the FFT decode/analysis workers on an in-app navigation back to the
      // SDR, leaving the waterfall frozen. Keep it connected; WaterfallDisplay
      // reattaches canvases and workers on remount.
      releaseWakeLock();
      document.removeEventListener('visibilitychange', onVisibility);
      navigator.serviceWorker?.removeEventListener('controllerchange', onControllerChange);
      window.removeEventListener('beforeinstallprompt', onBeforeInstall);
      window.removeEventListener('appinstalled', onAppInstalled);
      if (wakeVideo) {
        wakeVideo.remove();
        wakeVideo = null;
      }
    });
  });

  // Start audio on first user interaction, or resume for returning users
  const handleStartAudio = async () => {
    try {
      await engine.initAudio();
      store.setAudioStarted(true);
    } catch (err) {
      alert((err as Error).message);
    }
  };

  const handleInstall = async () => {
    const prompt = installPrompt();
    if (!prompt) return;
    prompt.prompt();
    const { outcome } = await prompt.userChoice;
    if (outcome === 'accepted') setInstalled(true);
    setInstallPrompt(null);
  };

  const stationIdentity = (compact = false) => (
    <Show when={hasStationInfo()}>
      <div class={`${compact ? 'flex' : 'hidden md:flex'} items-center gap-2 min-w-0 ${compact ? '' : 'pl-2 ml-1 border-l border-border/50'}`}>
        <Show when={stationCallsign()}>
          <span class="text-[11px] font-mono font-bold tracking-[0.12em] text-cyan uppercase whitespace-nowrap">
            {stationCallsign()}
          </span>
        </Show>
        <Show when={stationGrid()}>
          <span
            class="text-[9px] font-mono uppercase tracking-wider text-cyan/80 border border-cyan/30 rounded px-1 whitespace-nowrap"
            title="Receiver Maidenhead grid"
          >
            {stationGrid()}
          </span>
        </Show>
        <Show when={stationLocation()}>
          <span class="text-[10px] font-mono text-text-secondary truncate">
            {stationLocation()}
          </span>
        </Show>
        <Show when={stationDescription()}>
          <span
            class="hidden lg:inline text-[9px] font-mono text-text-dim truncate max-w-[280px]"
            title={stationDescription()}
          >
            {stationDescription()}
          </span>
        </Show>
      </div>
    </Show>
  );

  return (
    <div class="min-h-screen md:h-screen md:overflow-hidden flex flex-col bg-sdr-base text-text-primary select-none">
      {/* Toast notifications — fixed overlay, doesn't affect layout */}
      <ToastStack />
      <PanelDragManager />
      <Show when={store.identifierOpen() && identifyEnabled()}>
        <SignalIdentifier onClose={() => store.setIdentifierOpen(false)} />
      </Show>

      {/* Top Bar */}
      <header class="bg-sdr-surface border-b border-border flex flex-col md:flex-row md:items-center px-3 md:px-4 relative shrink-0 min-h-[44px] py-1 md:py-0 md:h-11">
        {/* Top accent gradient line */}
        <div class="absolute top-0 inset-x-0 h-[2px]
                    bg-gradient-to-r from-cyan via-amber to-cyan opacity-70" />

        <div class="flex items-center gap-2 w-full min-w-0">
        <div class="flex items-center gap-2 md:gap-3 flex-1 min-w-0">
          <h1 class="font-mono text-xs font-bold tracking-[0.15em] text-text-primary uppercase">
            <span class="text-cyan">NO</span><span class="text-text-primary">-SDR</span>
          </h1>

          {/* PWA Install Icon */}
          <div class="relative group">
            <button
              disabled={installed() || !installPrompt()}
              onClick={handleInstall}
              class={`w-4 h-4 rounded-full flex items-center justify-center transition-colors
                ${installed() || !installPrompt()
                  ? 'text-text-dim cursor-default'
                  : 'text-status-online hover:brightness-125 cursor-pointer'}`}
              aria-label="Install app"
            >
              {/* Circle with down-arrow — standard install icon */}
              <svg viewBox="0 0 16 16" fill="none" class="w-3.5 h-3.5">
                <circle cx="8" cy="8" r="7" stroke="currentColor" stroke-width="1.5"/>
                <path d="M8 4.5v4M5.5 7l2.5 2.5L10.5 7" stroke="currentColor" stroke-width="1.5"
                      stroke-linecap="round" stroke-linejoin="round"/>
              </svg>
            </button>
            {/* Tooltip — only when installable */}
            <Show when={!installed() && !!installPrompt()}>
              <div class="absolute left-1/2 -translate-x-1/2 top-6 z-50
                          px-2 py-1 rounded text-[10px] font-mono whitespace-nowrap
                          bg-sdr-elevated border border-border text-text-secondary
                          opacity-0 group-hover:opacity-100 pointer-events-none transition-opacity">
                Install app
              </div>
            </Show>
          </div>

          {/* Connection indicator */}
          <div class="flex items-center gap-1.5">
            <div class={`w-1.5 h-1.5 rounded-full ${
              store.connectionState() === 'connected' ? 'bg-status-online animate-pulse-glow' :
              store.connectionState() === 'connecting' ? 'bg-amber animate-pulse' :
              store.connectionState() === 'unconfigured' ? 'bg-amber' :
              'bg-status-error'
            }`} />
            <Show when={reconnectedFlash() || store.connectionState() !== 'connected'}>
              <span class="text-[10px] font-mono text-text-dim">
                {reconnectedFlash() ? 'Reconnected' :
                 store.connectionState() === 'connecting' ? 'Connecting...' :
                 store.connectionState() === 'unconfigured' ? 'No Receivers' :
                 'Offline'}
              </span>
            </Show>
          </div>

          {/* Station identity from server config */}
          {stationIdentity()}
        </div>

        <div class="flex items-center gap-1 md:gap-2 shrink-0">
        {/* Audio button — "Enable Audio" for new users, "Resume Audio" for returning users */}
        <Show when={!store.audioRunning()}>
          <Show
            when={store.audioStarted()}
            fallback={
              /* New user — pulsing accent button */
              <button
                class="flex items-center gap-1.5 px-3 py-1 text-[10px] font-mono uppercase tracking-wider
                       rounded-sm border border-[var(--sdr-accent)] text-[var(--sdr-accent)]
                       hover:bg-[var(--sdr-accent)] hover:text-text-inverse
                       transition-colors animate-pulse-glow"
                onClick={handleStartAudio}
                title="Enable audio"
              >
                {/* Speaker with waves icon */}
                <svg viewBox="0 0 16 16" class="w-3 h-3 fill-current shrink-0" aria-hidden="true">
                  <path d="M9 1.5v13l-5-4H1V5.5h3l5-4zm2.5 2.3a5 5 0 0 1 0 8.4l-.9-.9a3.75 3.75 0 0 0 0-6.6l.9-.9zm1.8-1.8a7.5 7.5 0 0 1 0 12l-.9-.9a6.25 6.25 0 0 0 0-10.2l.9-.9z"/>
                </svg>
                Enable Audio
              </button>
            }
          >
            {/* Returning user — muted styling, play icon */}
            <button
              class="flex items-center gap-1.5 px-3 py-1 text-[10px] font-mono uppercase tracking-wider
                     rounded-sm border border-border text-text-dim
                     hover:border-[var(--sdr-accent)] hover:text-[var(--sdr-accent)]
                     transition-colors"
              onClick={handleStartAudio}
              title="Resume audio from previous session"
            >
              {/* Play triangle icon */}
              <svg viewBox="0 0 16 16" class="w-3 h-3 fill-current shrink-0" aria-hidden="true">
                <path d="M3 2.5l11 5.5-11 5.5V2.5z"/>
              </svg>
              Resume Audio
            </button>
          </Show>
        </Show>

        {/* Mute toggle — replaces the audio-start button once audio is running */}
        <Show when={store.audioRunning()}>
          <button
            onClick={() => engine.setMuted(!store.muted())}
            class={`p-1.5 border rounded-sm transition-colors inline-flex items-center
              ${store.muted()
                ? 'border-amber text-amber bg-amber/10 hover:border-amber'
                : 'border-border text-text-dim hover:text-cyan hover:border-cyan'}`}
            title={store.muted() ? 'Unmute audio' : 'Mute audio'}
            aria-label={store.muted() ? 'Unmute audio' : 'Mute audio'}
            aria-pressed={store.muted()}
          >
            <svg class="w-4 h-4" viewBox="0 0 16 16" fill="none"
                 stroke="currentColor" stroke-width="1.4"
                 stroke-linecap="round" stroke-linejoin="round">
              <path d="M2.5 5.5h2L8 2.5v11l-3.5-3h-2z" fill="currentColor" stroke="none" />
              <Show
                when={store.muted()}
                fallback={
                  <>
                    <path d="M10.5 5.5a3.2 3.2 0 010 5" />
                    <path d="M12.5 3.5a5.7 5.7 0 010 9" />
                  </>
                }
              >
                <line x1="10.5" y1="6" x2="14" y2="9.5" />
                <line x1="14" y1="6" x2="10.5" y2="9.5" />
              </Show>
            </svg>
          </button>
        </Show>

        {/* Map Button */}
        <a
          href="/map"
          class="p-1.5 border border-border rounded-sm
                 text-text-dim hover:text-cyan hover:border-cyan
                 transition-colors inline-flex items-center"
          title="Open the live map"
          onClick={(e) => {
            if (!e.ctrlKey && !e.metaKey && !e.shiftKey && e.button === 0) {
              e.preventDefault();
              navigate('/map');
            }
          }}
        >
          <svg class="w-[18px] h-[18px] drop-shadow-[0_0_4px_rgba(34,211,238,0.45)]" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
              <radialGradient id="globe-ocean" cx="0.35" cy="0.28" r="0.85">
                <stop offset="0" stop-color="#38bdf8" />
                <stop offset="0.55" stop-color="#0284c7" />
                <stop offset="1" stop-color="#075985" />
              </radialGradient>
              <linearGradient id="globe-land" x1="0" y1="0" x2="1" y2="1">
                <stop offset="0" stop-color="#86efac" />
                <stop offset="0.55" stop-color="#22c55e" />
                <stop offset="1" stop-color="#15803d" />
              </linearGradient>
              <clipPath id="globe-clip">
                <circle cx="12" cy="12" r="9.5" />
              </clipPath>
            </defs>
            <circle cx="12" cy="12" r="9.5" fill="url(#globe-ocean)" stroke="#bae6fd" stroke-width="0.8" />
            <g clip-path="url(#globe-clip)">
              <path d="M4.6 7.1c1.2-1.6 2.7-2.4 4.5-2.6 1.2-.1 2.2.4 2.7 1.2.5.8.2 1.7-.5 2.2-.9.7-2.1.6-3.1 1.1-1 .5-1.5 1.5-2.4 2.1-.9.6-1.9.6-2.6.1-.8-.6-1-1.8-.5-2.9.3-.5.9-1 1.9-1.2z" fill="url(#globe-land)" opacity="0.95" />
              <path d="M8.6 12.3c.8-.1 1.5.3 1.9 1 .4.8.3 1.8-.2 2.6-.5.9-1.4 1.5-1.7 2.5-.3.9-.1 1.9-.6 2.6-.4.6-1.2.9-1.8.6-.6-.3-.8-1.1-.5-1.8.4-.9.3-1.9.7-2.8.4-.9 1.1-1.7 1.3-2.7.1-.6.2-1.3.9-2z" fill="url(#globe-land)" opacity="0.9" />
              <path d="M12.8 6.1c1.3-.7 2.8-.6 3.9.1 1 .6 1.7 1.6 1.6 2.6-.1 1-.9 1.8-1.9 2.1-1 .3-2.1 0-3 .5-.9.5-1.4 1.5-2.3 1.9-.9.4-2 .2-2.5-.6-.4-.7-.1-1.7.5-2.3.6-.6 1.4-.9 2-1.5.6-.6.8-1.5 1.7-2.8z" fill="url(#globe-land)" opacity="0.95" />
              <path d="M14.4 13.5c1.1-.2 2.1.2 2.7 1.1.6.9.5 2.1-.2 2.9-.7.8-1.9 1.1-2.9.7-1-.4-1.6-1.4-1.5-2.4.1-1 .8-2 1.9-2.3z" fill="url(#globe-land)" opacity="0.9" />
              <path d="M17.6 8.7c1.2-.1 2.3.6 2.6 1.7.3 1-.4 2.1-1.4 2.5-.9.4-2 0-2.6-.8-.6-.8-.5-2 .2-2.8.3-.3.7-.5 1.2-.6z" fill="url(#globe-land)" opacity="0.85" />
              <ellipse cx="12" cy="12" rx="9.5" ry="4.6" stroke="#e0f2fe" stroke-width="0.55" opacity="0.55" />
              <ellipse cx="12" cy="12" rx="4.4" ry="9.5" stroke="#e0f2fe" stroke-width="0.55" opacity="0.5" />
              <path d="M2.8 12h18.4M12 2.5v19" stroke="#e0f2fe" stroke-width="0.5" opacity="0.38" />
              <circle cx="8.4" cy="6.9" r="2.7" fill="#ffffff" opacity="0.1" />
            </g>
            <circle cx="12" cy="12" r="9.5" stroke="#67e8f9" stroke-width="0.6" opacity="0.8" />
          </svg>
        </a>

        {/* Analytics Button */}
        <a
          href="/analytics"
          class="p-1.5 border border-border rounded-sm
                 text-text-dim hover:text-cyan hover:border-cyan
                 transition-colors inline-flex items-center"
          title="Open decode analytics"
          aria-label="Open decode analytics"
          onClick={(e) => {
            if (!e.ctrlKey && !e.metaKey && !e.shiftKey && e.button === 0) {
              e.preventDefault();
              navigate('/analytics');
            }
          }}
        >
          <svg class="w-[18px] h-[18px] drop-shadow-[0_0_4px_rgba(0,229,255,0.4)]" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
              <linearGradient id="analytics-bars" x1="0" y1="1" x2="1" y2="0">
                <stop offset="0" stop-color="#00e5ff" />
                <stop offset="0.62" stop-color="#7c8cff" />
                <stop offset="1" stop-color="#ff2bd6" />
              </linearGradient>
            </defs>
            <path d="M3 20.5h18" stroke="#00e5ff" stroke-width="1.2" stroke-linecap="round" opacity="0.75" />
            <rect x="4" y="12" width="3.2" height="7" rx="0.6" fill="url(#analytics-bars)" opacity="0.8" />
            <rect x="9" y="8" width="3.2" height="11" rx="0.6" fill="url(#analytics-bars)" opacity="0.9" />
            <rect x="14" y="4" width="3.2" height="15" rx="0.6" fill="url(#analytics-bars)" />
            <rect x="19" y="10" width="1.6" height="9" rx="0.5" fill="#ff2bd6" opacity="0.75" />
            <path d="m4.5 9.5 4-3 4.5 1.4 5-4.2" stroke="#00e5ff" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round" opacity="0.8" />
            <circle cx="18" cy="3.7" r="1.2" fill="#ff2bd6" />
          </svg>
        </a>

        {/* Propagation / planetary weather button */}
        <a
          href="/propagation"
          class="p-1.5 border border-border rounded-sm
                 text-text-dim hover:text-cyan hover:border-cyan
                 transition-colors inline-flex items-center"
          title="Open planetary propagation and space weather"
          aria-label="Open planetary propagation and space weather"
          onClick={(e) => {
            if (!e.ctrlKey && !e.metaKey && !e.shiftKey && e.button === 0) {
              e.preventDefault();
              navigate('/propagation');
            }
          }}
        >
          <svg class="w-[18px] h-[18px] drop-shadow-[0_0_4px_rgba(0,229,255,0.45)]" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
              <linearGradient id="propagation-ring" x1="0" y1="1" x2="1" y2="0">
                <stop offset="0" stop-color="#00e5ff" />
                <stop offset="0.55" stop-color="#7c8cff" />
                <stop offset="1" stop-color="#ff2bd6" />
              </linearGradient>
              <radialGradient id="propagation-core" cx="0.32" cy="0.28" r="0.78">
                <stop offset="0" stop-color="#0b3850" />
                <stop offset="0.58" stop-color="#061221" />
                <stop offset="1" stop-color="#02050b" />
              </radialGradient>
            </defs>
            <ellipse cx="12" cy="12.3" rx="10.2" ry="4.2" transform="rotate(-24 12 12.3)" stroke="url(#propagation-ring)" stroke-width="1" opacity="0.9" />
            <circle cx="12" cy="12" r="4.5" fill="url(#propagation-core)" stroke="#67e8f9" stroke-width="0.85" />
            <path d="M7.8 11.1c1.2 1.4 2.6 2 4.1 2 1.8 0 3.4-.9 4.4-2.4" stroke="#00e5ff" stroke-width="0.7" stroke-linecap="round" opacity="0.9" />
            <path d="M8.3 13.8c1 .8 2.2 1.2 3.5 1.2 1.2 0 2.4-.4 3.4-1.2" stroke="#ff2bd6" stroke-width="0.65" stroke-linecap="round" opacity="0.75" />
            <circle cx="4.8" cy="15.5" r="1" fill="#00e5ff" />
            <circle cx="19.2" cy="8.9" r="1" fill="#ff2bd6" />
            <path d="M3.2 7.1c.7-1.1 1.6-1.9 2.8-2.4M20.8 17c-.7 1.1-1.6 1.9-2.8 2.4" stroke="#7c8cff" stroke-width="0.7" stroke-linecap="round" opacity="0.65" />
          </svg>
        </a>

        {/* Satellite tracker button */}
        <a
          href="/satellites"
          class="p-1.5 border border-border rounded-sm
                 text-text-dim hover:text-cyan hover:border-cyan
                 transition-colors inline-flex items-center"
          title="Satellite tracking, passes and Doppler"
          aria-label="Satellite tracking, passes and Doppler"
          onClick={(e) => {
            if (!e.ctrlKey && !e.metaKey && !e.shiftKey && e.button === 0) {
              e.preventDefault();
              navigate('/satellites');
            }
          }}
        >
          <svg class="w-[18px] h-[18px] drop-shadow-[0_0_4px_rgba(255,43,214,0.35)]" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
              <linearGradient id="sat-panels" x1="0" y1="0" x2="1" y2="1">
                <stop offset="0" stop-color="#00e5ff" />
                <stop offset="1" stop-color="#ff2bd6" />
              </linearGradient>
            </defs>
            <ellipse cx="12" cy="12" rx="10" ry="5.2" transform="rotate(-28 12 12)" stroke="#00e5ff" stroke-width="0.8" opacity="0.6" />
            <g transform="rotate(-28 12 12)">
              <rect x="8" y="10.1" width="8" height="3.8" rx="0.8" fill="#07131c" stroke="#b9f6ff" stroke-width="0.8" />
              <rect x="3.2" y="10.7" width="4" height="2.6" rx="0.4" fill="url(#sat-panels)" opacity="0.9" />
              <rect x="16.8" y="10.7" width="4" height="2.6" rx="0.4" fill="url(#sat-panels)" opacity="0.9" />
              <path d="M12 10V7.2" stroke="#b9f6ff" stroke-width="0.8" stroke-linecap="round" />
              <circle cx="12" cy="6.5" r="1.2" fill="#00e5ff" />
              <circle cx="12" cy="12" r="0.9" fill="#ff2bd6" />
            </g>
            <circle cx="4.4" cy="6.4" r="0.8" fill="#00e5ff" />
            <circle cx="20.2" cy="17.5" r="0.8" fill="#ff2bd6" />
          </svg>
        </a>

        <AppearanceMenu />
        </div>
        </div>

        <Show when={hasStationInfo()}>
          <div class="flex md:hidden items-center gap-2 w-full min-w-0 pt-0.5">
            {stationIdentity(true)}
          </div>
        </Show>
      </header>

      {/* Main Content */}
      <div class="flex-1 flex flex-col md:flex-row md:min-h-0 relative">
        {/* Connection state overlay */}
        <ConnectionOverlay />
        <SatelliteFollowController />

        {/* ── Left sidebar ── */}
        <SidebarShell
          side="left"
          title="Left Panel"
          open={store.sidebarOpen()}
          onToggle={() => store.setSidebarOpen(!store.sidebarOpen())}
        >
          <SidePanelList side="left" />
        </SidebarShell>

        {/* ── Main display column ── */}
        <div class="md:flex-1 md:flex md:flex-col md:min-w-0 md:min-h-0">

          {/* Main waterfall, split with the active workspace(s) */}
          <div class="md:flex-1 md:min-h-0 p-2 flex flex-col gap-2" style="min-height: 50vh">
            {/* One workspace (or none): keep the waterfall + spectrum on top. */}
            <Show when={!bothWorkspaces()}>
              <div class={`relative flex-1 min-h-0 rounded-md overflow-hidden border border-border bg-black flex flex-col ${
                store.decoderPanelOpen() || store.analysisPanelOpen() || store.sttPanelOpen() ? 'min-h-[240px]' : ''
              }`}>
                <WaterfallDisplay />
                <SatelliteHud />
                <Show when={!store.sidebarOpen() && store.tuningHudVisible()}>
                  <TuningHud />
                </Show>
                <Show when={!store.rightSidebarOpen() && store.signalHudVisible() && !store.satelliteTrack()}>
                  <SignalHud />
                </Show>
              </div>
            </Show>
            {/* Both workspaces: decoders take the top pane, analysis the bottom. */}
            <Show when={store.decoderPanelOpen()}>
              <div class="flex-1 min-h-[240px] md:min-h-0 rounded-md overflow-hidden border border-border bg-black">
                <DecoderDisplay />
              </div>
            </Show>
            <Show when={store.analysisPanelOpen()}>
              <div class="flex-1 min-h-[240px] md:min-h-0 rounded-md overflow-hidden border border-border bg-black">
                <SignalAnalysis />
              </div>
            </Show>
            <Show when={store.sttPanelOpen()}>
              <div class="flex-1 min-h-[240px] md:min-h-0 rounded-md overflow-hidden border border-border bg-black">
                <SpeechToText />
              </div>
            </Show>
          </div>
        </div>

        {/* ── Right sidebar ── */}
        <SidebarShell
          side="right"
          title="Right Panel"
          open={store.rightSidebarOpen()}
          onToggle={() => store.setRightSidebarOpen(!store.rightSidebarOpen())}
        >
          <SidePanelList side="right" />
        </SidebarShell>
      </div>

      {/* Bottom Status Bar */}
      <footer class="h-7 bg-sdr-surface border-t border-border flex items-center px-2 md:px-4 shrink-0">
        <div class="flex items-center gap-2 md:gap-4 text-[9px] font-mono text-text-dim uppercase tracking-wider w-full overflow-hidden">
          <span>
            Mode: <span class="text-text-secondary">{store.mode().toUpperCase()}</span>
          </span>
          <span class="hidden sm:inline">
            BW: <span class="text-text-secondary">{(store.bandwidth() / 1000).toFixed(1)}k</span>
          </span>
          <span class="flex items-center gap-1">
            <button
              onClick={() => engine.setMuted(!store.muted())}
              class="flex items-center justify-center w-3.5 h-3.5 rounded-sm
                     hover:bg-white/5 transition-colors"
              title={store.muted() ? 'Unmute' : 'Mute'}
            >
              <svg viewBox="0 0 16 16" fill="currentColor" class="w-3 h-3">
                {store.muted()
                  ? <><path d="M3 5H1v6h2l4 4V1L3 5zm5 3a2 2 0 114 0 2 2 0 01-4 0zm5 0a4 4 0 00-4-4v1a3 3 0 010 6v1a4 4 0 004-4z"/><line x1="14" y1="2" x2="2" y2="14" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></>
                  : <path d="M3 5H1v6h2l4 4V1L3 5zm8.5 3A2.5 2.5 0 009 5.5v1a1.5 1.5 0 010 3v1a2.5 2.5 0 002.5-2.5zM12 8a3 3 0 00-3-3v1a2 2 0 010 4v1a3 3 0 003-3zm4 0a6 6 0 00-6-6v1a5 5 0 010 10v1a6 6 0 006-6z"/>
                }
              </svg>
            </button>
            <input
              type="range"
              min="0"
              max="1"
              step="0.01"
              value={store.volume()}
              onInput={e => engine.setVolume(parseFloat(e.currentTarget.value))}
              class="w-14 h-1 accent-[var(--sdr-accent)] cursor-pointer"
              title={store.muted() ? 'Muted' : `${Math.round(store.volume() * 100)}%`}
            />
          </span>
          <Show when={store.squelch() !== null}>
            <span class="hidden sm:inline">
              SQL: <span class="text-text-secondary">{store.squelch()} dB</span>
            </span>
          </Show>
          <div class="flex-1" />

          {/* Client ID (persistent UUID, first 8 chars) + connection index */}
          <Show when={store.localClientId()}>
            <span class="hidden sm:inline border-r border-border pr-4">
              ID: <span class="text-text-secondary">{store.localClientId().slice(0, 8)}</span>
              <Show when={store.connIndex() > 0}>
                <span class="text-text-dim">:{store.connIndex()}</span>
              </Show>
            </span>
          </Show>

          {/* Cloudflare edge badge + client-side edge FFT throughput */}
          <Show when={store.edgeInfo()?.enabled}>
            <EdgeMeter />
          </Show>

          {/* Bandwidth Meter with sparkline */}
          <BandwidthMeter />

          {/* Server CPU / memory */}
          <div class="hidden sm:flex">
            <ServerStatsMeter />
          </div>

          <Show when={store.userLocations().some((user) => !!user.countryCode)}>
            <a
              href="https://db-ip.com"
              target="_blank"
              rel="noopener noreferrer"
              class="text-[8px] text-text-dim/70 hover:text-cyan normal-case tracking-normal"
              title="IP Geolocation by DB-IP"
            >
              GeoIP by DB-IP
            </a>
          </Show>

          <Show when={store.serverVersion()}>
            <span class="hidden sm:inline border-l border-border pl-2 text-[9px] font-mono text-text-dim/60 normal-case tracking-normal">
              v{store.serverVersion()}
            </span>
          </Show>

          <div class="flex items-center gap-1 ml-1">
            <a
              href="/admin"
              class="p-0.5 text-text-dim hover:text-amber transition-colors"
              title="Admin Settings"
              aria-label="Admin Settings"
              onClick={(e) => {
                if (!e.ctrlKey && !e.metaKey && !e.shiftKey && e.button === 0) {
                  e.preventDefault();
                  navigate('/admin');
                }
              }}
            >
              <svg class="w-3 h-3" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                <path d="M8 10a2 2 0 100-4 2 2 0 000 4z"/>
                <path d="M13.3 10a1.1 1.1 0 00.2 1.2l.04.04a1.34 1.34 0 11-1.9 1.9l-.04-.04a1.1 1.1 0 00-1.2-.2 1.1 1.1 0 00-.67 1.01v.11a1.34 1.34 0 11-2.68 0v-.06a1.1 1.1 0 00-.72-1.01 1.1 1.1 0 00-1.2.2l-.04.04a1.34 1.34 0 11-1.9-1.9l.04-.04a1.1 1.1 0 00.2-1.2 1.1 1.1 0 00-1.01-.67h-.11a1.34 1.34 0 110-2.68h.06a1.1 1.1 0 001.01-.72 1.1 1.1 0 00-.2-1.2l-.04-.04a1.34 1.34 0 111.9-1.9l.04.04a1.1 1.1 0 001.2.2h.05a1.1 1.1 0 00.67-1.01v-.11a1.34 1.34 0 112.68 0v.06a1.1 1.1 0 00.72 1.01 1.1 1.1 0 001.2-.2l.04-.04a1.34 1.34 0 111.9 1.9l-.04.04a1.1 1.1 0 00-.2 1.2v.05a1.1 1.1 0 001.01.67h.11a1.34 1.34 0 110 2.68h-.06a1.1 1.1 0 00-1.01.72z"/>
              </svg>
            </a>
            <a
              href="https://github.com/gbozo/no-sdr"
              target="_blank"
              rel="noopener noreferrer"
              class="p-0.5 text-text-dim hover:text-cyan transition-colors"
              title="View source on GitHub"
              aria-label="View source on GitHub"
            >
              <svg class="w-3 h-3" viewBox="0 0 16 16" fill="currentColor">
                <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/>
              </svg>
            </a>
          </div>

          <Show when={store.isAdmin()}>
            <span class="text-amber ml-2">ADMIN</span>
          </Show>
        </div>
      </footer>
    </div>
  );
};

// Bandwidth meter with sparkline histogram
const BandwidthMeter: Component = () => {
  const formatRate = (bytes: number): string => {
    if (bytes >= 1_000_000) return `${(bytes / 1_000_000).toFixed(1)} MB/s`;
    if (bytes >= 1_000) return `${(bytes / 1_000).toFixed(0)} KB/s`;
    return `${bytes} B/s`;
  };

  const rate = () => store.serverWsBytes() >= 0 ? store.serverWsBytes() : store.wsBytes();
  const history = () => store.serverWsBytes() >= 0
    ? store.serverWsBytesHistory()
    : store.wsBytesHistory();
  const histMax = createMemo(() => {
    const h = history();
    if (h.length === 0) return 1;
    return Math.max(...h, 1);
  });

  const barCount = 15;
  const barWidth = 2;
  const barGap = 1;
  const sparkWidth = barCount * (barWidth + barGap) - barGap;
  const sparkHeight = 14;

  return (
    <div class="flex items-center gap-2 border-l border-border pl-4">
      {/* Mini sparkline histogram */}
      <svg
        width={sparkWidth}
        height={sparkHeight}
        class="hidden md:block opacity-70"
        aria-label="Bandwidth history"
      >
        <For each={history().slice(-barCount)}>
          {(value, i) => {
            const h = () => Math.max(1, (value / histMax()) * sparkHeight);
            const x = () => i() * (barWidth + barGap);
            const isLast = () => i() === history().slice(-barCount).length - 1;
            return (
              <rect
                x={x()}
                y={sparkHeight - h()}
                width={barWidth}
                height={h()}
                rx={0.5}
                fill={isLast() ? 'var(--sdr-accent, #4aa3ff)' : 'var(--color-text-dim, #6f7f94)'}
                opacity={isLast() ? 1 : 0.6}
              />
            );
          }}
        </For>
      </svg>

      {/* Rate text */}
      <div class="flex flex-col leading-[1.1]">
        <span
          class="text-text-secondary normal-case"
          title="Total bandwidth for all connected clients"
        >
          {formatRate(rate())}
        </span>
        <span class="text-text-muted text-[9px] normal-case">
          FFT {store.fftRate()}/s
        </span>
      </div>
    </div>
  );
};

// Cloudflare edge badge + client-side edge FFT throughput
const EdgeMeter: Component = () => {
  const formatRate = (bytes: number): string => {
    if (bytes <= 0) return '—';
    if (bytes >= 1_000_000) return `${(bytes / 1_000_000).toFixed(1)} MB/s`;
    if (bytes >= 1_000) return `${(bytes / 1_000).toFixed(0)} KB/s`;
    return `${bytes} B/s`;
  };

  const history = () => store.edgeBytesHistory();
  const histMax = createMemo(() => {
    const h = history();
    if (h.length === 0) return 1;
    return Math.max(...h, 1);
  });

  const barCount = 15;
  const barWidth = 2;
  const barGap = 1;
  const sparkWidth = barCount * (barWidth + barGap) - barGap;
  const sparkHeight = 14;

  const badgeClass = () => {
    switch (store.edgeStatus()) {
      case 'live': return 'text-green border-green/40';
      case 'connecting': return 'text-amber border-amber/40';
      case 'degraded': return 'text-red border-red/40';
      default: return 'text-text-dim border-border/40';
    }
  };

  return (
    <div class="flex items-center gap-2 border-l border-border pl-4">
      <span
        class={`text-[8px] font-mono uppercase tracking-wider px-1 py-0.5 border rounded-sm shrink-0 ${badgeClass()}`}
        title={store.edgeLastError() || `Client FFT via Cloudflare edge (${store.edgeStatus()})`}
      >
        EDGE
      </span>

      <svg
        width={sparkWidth}
        height={sparkHeight}
        class="hidden md:block opacity-70"
        aria-label="Edge FFT bandwidth history"
      >
        <For each={history().slice(-barCount)}>
          {(value, i) => {
            const h = () => Math.max(1, (value / histMax()) * sparkHeight);
            const x = () => i() * (barWidth + barGap);
            const isLast = () => i() === history().slice(-barCount).length - 1;
            return (
              <rect
                x={x()}
                y={sparkHeight - h()}
                width={barWidth}
                height={h()}
                rx={0.5}
                fill={isLast() ? 'var(--sdr-accent, #4aa3ff)' : 'var(--color-text-dim, #6f7f94)'}
                opacity={isLast() ? 1 : 0.6}
              />
            );
          }}
        </For>
      </svg>

      <div class="flex flex-col leading-[1.1]">
        <span
          class="text-text-secondary normal-case"
          title="FFT bytes received from the Cloudflare edge by this client"
        >
          {formatRate(store.edgeBytes())}
        </span>
        <span class="text-text-muted text-[9px] normal-case">
          EDGE FFT {store.fftRate()}/s
        </span>
      </div>
    </div>
  );
};

// Server process CPU + memory display
const ServerStatsMeter: Component = () => {  const cpu = () => store.serverCpu();
  const mem = () => store.serverMem();

  // Colour the CPU reading by load level
  const cpuColor = () => {
    const c = cpu();
    if (c >= 80) return 'text-red-400';
    if (c >= 50) return 'text-amber-400';
    return 'text-text-secondary';
  };

  return (
    <Show when={store.connected()}>
      <div class="flex items-center gap-2 border-l border-border pl-4">
        {/* CPU bar */}
        <div class="flex flex-col gap-[2px]">
          <div class="w-12 h-[3px] rounded-full bg-border overflow-hidden">
            <div
              class="h-full rounded-full transition-all duration-500"
              style={{
                width: `${cpu()}%`,
                background: cpu() >= 80 ? 'var(--color-red-400, #f87171)'
                          : cpu() >= 50 ? 'var(--color-amber-400, #fbbf24)'
                          : 'var(--sdr-accent)',
              }}
            />
          </div>
          <div class="w-12 h-[3px] rounded-full bg-border overflow-hidden">
            <div
              class="h-full rounded-full transition-all duration-500 opacity-60"
              style={{
                width: `${Math.min(100, (mem() / 512) * 100)}%`,
                background: 'var(--sdr-accent)',
              }}
            />
          </div>
        </div>

        {/* Text */}
        <div class="flex flex-col leading-[1.1]">
          <span class={`${cpuColor()} normal-case font-mono`}>
            {cpu()}% CPU
          </span>
          <span class="text-text-muted text-[9px] normal-case">
            {mem()} MB RSS
          </span>
        </div>
      </div>
    </Show>
  );
};

// Waterfall palette quick-select — icon tiles are generated from each
// palette's real 256-entry LUT so the previews always match the waterfall.
const WATERFALL_THEMES = getPaletteNames();
const PALETTE_BARS = [0.42, 0.68, 0.34, 0.9, 0.58, 1.0, 0.5, 0.76, 0.38];

const PaletteIcon: Component<{ theme: WaterfallColorTheme; size?: number }> = (props) => {
  const stops = () => getPaletteCssStops(props.theme, 9);
  const gid = `wfpal-${props.theme}`;
  const size = () => props.size ?? 20;
  return (
    <svg
      width={size()}
      height={size()}
      viewBox="0 0 24 24"
      fill="none"
      class="shrink-0"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gid} x1="0" y1="0" x2="1" y2="0">
          <For each={stops()}>
            {(color, index) => (
              <stop
                offset={`${(index() / (stops().length - 1)) * 100}%`}
                stop-color={color}
              />
            )}
          </For>
        </linearGradient>
        <linearGradient id={`${gid}-sheen`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#fff" stop-opacity="0.3" />
          <stop offset="45%" stop-color="#fff" stop-opacity="0" />
          <stop offset="100%" stop-color="#000" stop-opacity="0.38" />
        </linearGradient>
      </defs>
      <rect x="0.75" y="0.75" width="22.5" height="22.5" rx="4" fill={`url(#${gid})`} />
      <rect x="0.75" y="0.75" width="22.5" height="22.5" rx="4" fill={`url(#${gid}-sheen)`} />
      <g fill="#fff" opacity="0.8">
        <For each={PALETTE_BARS}>
          {(height, index) => (
            <rect
              x={3 + index() * 2.1}
              y={21 - height * 13}
              width="1.3"
              height={height * 13}
              rx="0.4"
            />
          )}
        </For>
      </g>
      <rect
        x="0.75"
        y="0.75"
        width="22.5"
        height="22.5"
        rx="4"
        stroke="#fff"
        stroke-opacity="0.22"
        stroke-width="0.75"
      />
    </svg>
  );
};

// Combined appearance menu — UI theme and waterfall palette in one button,
// shown as two segregated panels.
const THEME_OPTIONS = [
  { id: 'default', label: 'LCD', hint: 'Clear cyan', swatch: ['#5bb4ff', '#0a101a', '#7cc6ff'] },
  { id: 'crt', label: 'CRT', hint: 'Green phosphor', swatch: ['#46ff8a', '#04110a', '#7dffad'] },
  { id: 'vfd', label: 'VFD', hint: 'Amber vacuum', swatch: ['#ffaa00', '#1a1206', '#fcd34d'] },
  { id: 'military', label: 'MIL', hint: 'F-16 cockpit', swatch: ['#c7d36a', '#11150d', '#d8b24a'] },
  { id: 'neon', label: 'NEON', hint: 'Futuristic', swatch: ['#00e5ff', '#05070b', '#ff2bd6'] },
] as const;

const AppearanceMenu: Component = () => {
  const [open, setOpen] = createSignal(false);
  let containerRef: HTMLDivElement | undefined;

  const currentUI = () => THEME_OPTIONS.find((option) => option.id === store.uiTheme()) ?? THEME_OPTIONS[0];

  const selectUITheme = (theme: string) => {
    store.setUITheme(theme as any);
    document.documentElement.setAttribute('data-theme', theme);
    engine.setSpectrumAccentColor();
  };

  const selectWaterfallTheme = (theme: WaterfallColorTheme) => {
    engine.setWaterfallTheme(theme);
  };

  const handleOutside = (event: MouseEvent) => {
    if (containerRef && !containerRef.contains(event.target as Node)) setOpen(false);
  };

  const handleKey = (event: KeyboardEvent) => {
    if (event.key === 'Escape') setOpen(false);
  };

  onMount(() => {
    document.addEventListener('mousedown', handleOutside);
    document.addEventListener('keydown', handleKey);
  });
  onCleanup(() => {
    document.removeEventListener('mousedown', handleOutside);
    document.removeEventListener('keydown', handleKey);
  });

  return (
    <div class="relative" ref={containerRef}>
      <button
        type="button"
        class="p-1.5 border border-border rounded-sm text-text-dim hover:text-cyan hover:border-cyan transition-colors inline-flex items-center gap-1.5"
        onClick={() => setOpen((value) => !value)}
        title={`Appearance — UI ${currentUI().label}, waterfall ${store.waterfallTheme()}`}
        aria-label={`Appearance — UI ${currentUI().label}, waterfall ${store.waterfallTheme()}`}
        aria-haspopup="dialog"
        aria-expanded={open()}
      >
        <svg class="w-4 h-4" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M8 1.4a6.6 6.6 0 1 0 0 13.2c.8 0 1.3-.5 1.3-1.2 0-.4-.2-.7-.4-1-.2-.3-.3-.6-.3-.9 0-.6.5-1.1 1.1-1.1h1.5c1.9 0 3.4-1.5 3.4-3.4A6.6 6.6 0 0 0 8 1.4Z" />
          <circle cx="4.8" cy="8.2" r=".8" fill="currentColor" stroke="none" />
          <circle cx="6.4" cy="4.9" r=".8" fill="currentColor" stroke="none" />
          <circle cx="10.1" cy="4.5" r=".8" fill="currentColor" stroke="none" />
          <circle cx="11.9" cy="7.3" r=".8" fill="currentColor" stroke="none" />
        </svg>
      </button>

      <Show when={open()}>
        <div
          class="absolute right-0 top-full mt-1 z-50 w-[min(23rem,calc(100vw-1rem))] max-h-[calc(100vh-5rem)] overflow-y-auto rounded-sm border border-border bg-sdr-elevated shadow-lg shadow-black/40 p-1.5"
          role="dialog"
          aria-label="Appearance"
        >
          <div class="flex flex-col sm:flex-row gap-1.5">
            {/* UI theme panel */}
            <div class="flex-1 min-w-0 rounded-[2px] border border-border bg-sdr-base p-1">
              <div class="px-1.5 pb-1 pt-0.5 text-[8px] font-mono uppercase tracking-widest text-text-dim">
                UI theme
              </div>
              <For each={THEME_OPTIONS}>
                {(option) => {
                  const active = () => store.uiTheme() === option.id;
                  return (
                    <button
                      type="button"
                      role="menuitemradio"
                      aria-checked={active()}
                      class={`w-full flex items-center gap-2 px-1.5 py-1.5 rounded-sm text-left text-[10px] font-mono transition-colors
                              ${active()
                                ? 'bg-sdr-active text-[var(--sdr-accent)]'
                                : 'text-text-secondary hover:bg-sdr-hover hover:text-text-primary'}`}
                      onClick={() => selectUITheme(option.id)}
                    >
                      <span class="flex gap-px shrink-0" aria-hidden="true">
                        <For each={option.swatch}>
                          {(color) => (
                            <span class="w-1.5 h-4 rounded-[1px]" style={{ background: color }} />
                          )}
                        </For>
                      </span>
                      <span class="flex-1 min-w-0">
                        <span class="block truncate">{option.label}</span>
                        <span class="block text-[8px] text-text-dim truncate">{option.hint}</span>
                      </span>
                      <Show when={active()}>
                        <svg class="w-3 h-3 shrink-0" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                          <path d="M2 6.2 4.8 9 10 3.2" />
                        </svg>
                      </Show>
                    </button>
                  );
                }}
              </For>
            </div>

            {/* Waterfall palette panel */}
            <div class="flex-1 min-w-0 rounded-[2px] border border-border bg-sdr-base p-1">
              <div class="px-1.5 pb-1 pt-0.5 text-[8px] font-mono uppercase tracking-widest text-text-dim">
                Waterfall
              </div>
              <div class="max-h-64 overflow-y-auto">
                <For each={WATERFALL_THEMES}>
                  {(theme) => {
                    const active = () => store.waterfallTheme() === theme;
                    return (
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={active()}
                        class={`w-full flex items-center gap-2 px-1.5 py-1.5 rounded-sm text-left text-[10px] font-mono transition-colors
                                ${active()
                                  ? 'bg-sdr-active text-[var(--sdr-accent)]'
                                  : 'text-text-secondary hover:bg-sdr-hover hover:text-text-primary'}`}
                        onClick={() => selectWaterfallTheme(theme)}
                      >
                        <PaletteIcon theme={theme} size={22} />
                        <span class="flex-1 min-w-0 truncate capitalize">{theme}</span>
                        <Show when={active()}>
                          <svg class="w-3 h-3 shrink-0" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
                            <path d="M2 6.2 4.8 9 10 3.2" />
                          </svg>
                        </Show>
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>
          </div>
        </div>
      </Show>
    </div>
  );
};

// Toast notification stack — fixed bottom-right overlay
const ToastStack: Component = () => {
  return (
    <div class="fixed bottom-4 right-4 z-50 flex flex-col gap-2 pointer-events-none max-w-[320px]">
      <For each={store.toasts()}>
        {(toast) => (
          <div
            class="pointer-events-auto flex items-start gap-3 px-3 py-2.5
                   bg-sdr-elevated border border-border rounded-sm shadow-lg
                   font-mono text-[11px] text-text-secondary
                   animate-[fadeInUp_0.15s_ease-out]"
          >
            {/* Icon — warning for rate-limit, info otherwise */}
            <span class="shrink-0 text-amber text-[13px] leading-none mt-px">
              {toast.code === 'identify_rate_limit' ? '⚠' : 'ℹ'}
            </span>
            <span class="flex-1 leading-relaxed">{toast.message}</span>
            <button
              class="shrink-0 text-text-muted hover:text-text-secondary transition-colors leading-none mt-px"
              onClick={() => store.dismissToast(toast.id)}
              aria-label="Dismiss"
            >✕</button>
          </div>
        )}
      </For>
    </div>
  );
};

export default App;
