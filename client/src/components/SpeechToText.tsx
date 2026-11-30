// ============================================================
// Speech to Text — browser Whisper, under the waterfall
// ============================================================
// Ported from ka9q_ubersdr's local Whisper panel (GPL-3.0): a model is
// downloaded once into IndexedDB, then whisper.cpp in a Web Worker transcribes
// the receiver's audio (tapped before the volume/mute) into a live transcript.
//
// The panel is a workspace pane, mutually exclusive with Signal Analysis and
// the digital decoder workspace. It owns its worker and audio tap and releases
// both when it is closed, so nothing runs in the background.

import { Component, For, Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { store } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';
import {
  WHISPER_MODELS,
  WhisperWorker,
  downloadWhisperModel,
  hasVadModel,
  installedModelIds,
  readModelBuffer,
  readVadBuffer,
  speechModelsSupported,
} from '../lib/whisper.js';

interface SttLine {
  id: number;
  text: string;
  at: number;
}

const RATE = 16000;
const MAX_LINES = 5000;
const RETUNE_SETTLE_MS = 1200;
const MODEL_KEY = 'node-sdr:whisperModel';
const LANG_KEY = 'node-sdr:whisperLang';
const SPOKEN_KEY = 'node-sdr:whisperSpeak';

const readKey = (key: string, fallback: string): string => {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
};
const writeKey = (key: string, value: string): void => {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* private browsing */
  }
};

const clock = (at: number) =>
  new Date(at).toLocaleTimeString([], { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' });

const SpeechToText: Component = () => {
  const [model, setModel] = createSignal(readKey(MODEL_KEY, 'tiny'));
  const [lang, setLang] = createSignal(readKey(LANG_KEY, 'en'));
  const [installed, setInstalled] = createSignal<string[]>([]);
  const [vadReady, setVadReady] = createSignal(false);
  const [languages, setLanguages] = createSignal<{ tag: string; label: string }[]>([
    { tag: 'en', label: 'English' },
  ]);
  const [listening, setListening] = createSignal(false);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [lines, setLines] = createSignal<SttLine[]>([]);
  const [live, setLive] = createSignal('');
  const [progress, setProgress] = createSignal<{ received: number; total: number } | null>(null);
  const [timestamps, setTimestamps] = createSignal(true);
  const [speakAloud, setSpeakAloud] = createSignal(readKey(SPOKEN_KEY, '0') === '1');

  let transcriptEl: HTMLDivElement | undefined;
  let worker: WhisperWorker | null = null;
  let languagesLoaded = false;
  let loadedModel: string | null = null;
  let tapStop: (() => void) | null = null;
  let running = false;
  let nextId = 1;
  let downloadController: AbortController | null = null;
  let retuneTimer: number | null = null;
  let lastTune = store.tunedFrequency();

  const modelPin = () => WHISPER_MODELS.find(m => m.id === model()) ?? WHISPER_MODELS[0];
  const ready = () => installed().includes(model()) && vadReady();

  const refreshInstalled = async () => {
    setInstalled(await installedModelIds());
    setVadReady(await hasVadModel());
  };

  const ensureWorker = async () => {
    if (!worker) {
      worker = new WhisperWorker();
      loadedModel = null;
    }
    if (!languagesLoaded) {
      const tags = await worker.languages();
      const names = (() => {
        try {
          return new Intl.DisplayNames(['en'], { type: 'language' });
        } catch {
          return null;
        }
      })();
      const list = tags.map((tag) => {
        let label = tag;
        try {
          label = names?.of(tag) ?? tag;
        } catch {
          /* unknown tag */
        }
        return { tag, label };
      });
      if (!list.some(x => x.tag === 'en')) list.push({ tag: 'en', label: 'English' });
      list.sort((a, b) => a.label.localeCompare(b.label, 'en'));
      setLanguages(list);
      languagesLoaded = true;
    }
    return worker;
  };

  const resetWorker = () => {
    worker?.terminate();
    worker = null;
    languagesLoaded = false;
    loadedModel = null;
  };

  const addLine = (text: string) => {
    const clean = text.replace(/\s+/g, ' ').trim();
    if (!clean) return;
    setLines((prev) => {
      if (prev.length && prev[prev.length - 1].text === clean) return prev;
      const next = [...prev, { id: nextId++, text: clean, at: Date.now() }];
      return next.length > MAX_LINES ? next.slice(-MAX_LINES) : next;
    });
    if (speakAloud() && 'speechSynthesis' in window) {
      try {
        const utterance = new SpeechSynthesisUtterance(clean);
        utterance.lang = lang();
        window.speechSynthesis.speak(utterance);
      } catch {
        /* no voices */
      }
    }
  };

  const handleResult = (result: { text: string; final: boolean }) => {
    const text = result.text.replace(/\s+/g, ' ').trim();
    if (!text) {
      if (result.final && live()) {
        addLine(live());
        setLive('');
      }
      return;
    }
    if (result.final) {
      addLine(text);
      setLive('');
    } else {
      setLive(text);
    }
  };

  const stopInternal = (settle: boolean) => {
    running = false;
    tapStop?.();
    tapStop = null;
    worker?.stop();
    setListening(false);
    setBusy(null);
    if (settle) {
      const text = live();
      if (text) {
        addLine(text);
        setLive('');
      }
    }
  };

  const handleSamples = (samples: Float32Array, sampleRate: number) => {
    if (!running || !worker) return;
    const ratio = sampleRate / RATE;
    const outLen = Math.floor(samples.length / ratio);
    if (outLen < 1) return;
    const pcm = new Int16Array(outLen);
    for (let i = 0; i < outLen; i++) {
      const from = Math.floor(i * ratio);
      const to = Math.min(samples.length, Math.floor((i + 1) * ratio));
      let sum = 0;
      for (let j = from; j < to; j++) sum += samples[j];
      const value = sum / Math.max(1, to - from);
      pcm[i] = Math.max(-32768, Math.min(32767, Math.round(value * 32767)));
    }
    worker.push(pcm);
  };

  const start = async () => {
    if (listening() || busy()) return;
    setError(null);
    setNote(null);

    if (!speechModelsSupported()) {
      setError('This browser cannot run the speech model (WebAssembly, Workers and IndexedDB are required).');
      return;
    }
    await refreshInstalled();
    if (!ready()) {
      setError('Download a speech model first.');
      return;
    }
    if (store.mode() === 'raw') {
      setError('Speech to Text is not available in IQ mode.');
      return;
    }

    setBusy('Preparing audio…');
    try {
      if (!engine.isAudioInitialized) await engine.initAudio();
      await engine.resumeAudio();
      const w = await ensureWorker();
      if (loadedModel !== model()) {
        setBusy('Loading speech model…');
        const [modelBuffer, vadBuffer] = await Promise.all([readModelBuffer(model()), readVadBuffer()]);
        if (!modelBuffer || !vadBuffer) throw new Error('The model is missing from browser storage. Download it again.');
        await w.load(modelBuffer, vadBuffer);
        loadedModel = model();
      }
      setBusy('Starting…');
      running = true;
      w.start(lang(), {
        onResult: handleResult,
        onError: (e) => {
          setError(e.message);
          if (e.fatal) {
            resetWorker();
            stopInternal(false);
          }
        },
        onEnd: () => {
          if (running) {
            stopInternal(false);
            setNote('Speech recognition stopped.');
          }
        },
      });
      tapStop = engine.createAudioPcmTap(handleSamples);
      if (!tapStop) {
        w.stop();
        running = false;
        throw new Error('Audio is not ready. Enable the receiver audio first.');
      }
      setListening(true);
      setBusy(null);
    } catch (e) {
      running = false;
      tapStop?.();
      tapStop = null;
      worker?.stop();
      resetWorker();
      setListening(false);
      setBusy(null);
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const stop = () => stopInternal(true);

  const download = async () => {
    if (downloadController) return;
    const controller = new AbortController();
    downloadController = controller;
    setError(null);
    setNote(null);
    setProgress({ received: 0, total: 0 });
    try {
      await downloadWhisperModel(model(), p => setProgress(p), controller.signal);
      await refreshInstalled();
      setNote('Speech model downloaded.');
    } catch (e) {
      if (e instanceof Error && e.name === 'AbortError') setNote('Download cancelled.');
      else setError(e instanceof Error ? e.message : String(e));
    } finally {
      downloadController = null;
      setProgress(null);
    }
  };

  const cancelDownload = () => downloadController?.abort();

  const changeModel = (id: string) => {
    setModel(id);
    writeKey(MODEL_KEY, id);
    if (listening()) stopInternal(true);
  };

  const changeLanguage = (tag: string) => {
    setLang(tag);
    writeKey(LANG_KEY, tag);
    if (listening()) {
      stopInternal(true);
      void start();
    }
  };

  const transcriptText = () =>
    [...lines().map(l => l.text), ...(live() ? [live()] : [])].join('\n');

  const copyTranscript = async () => {
    try {
      await navigator.clipboard.writeText(transcriptText());
      setNote('Transcript copied.');
    } catch {
      setError('The browser would not let the transcript be copied.');
    }
  };

  const saveTranscript = () => {
    const text = transcriptText();
    if (!text) return;
    const blob = new Blob([text], { type: 'text/plain' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = `speech-${new Date().toISOString().replace(/[:.]/g, '-')}.txt`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  createEffect(() => {
    lines();
    live();
    if (transcriptEl) transcriptEl.scrollTop = transcriptEl.scrollHeight;
  });

  createEffect(() => {
    const tuned = store.tunedFrequency();
    if (tuned === lastTune) return;
    lastTune = tuned;
    if (!running) return;
    if (retuneTimer !== null) clearTimeout(retuneTimer);
    retuneTimer = window.setTimeout(() => {
      retuneTimer = null;
      if (!running) return;
      setLines([]);
      setLive('');
      worker?.reset();
    }, RETUNE_SETTLE_MS);
  });

  onMount(() => {
    void (async () => {
      await refreshInstalled();
      if (!speechModelsSupported()) {
        setError('This browser cannot run the speech model (WebAssembly, Workers and IndexedDB are required).');
        return;
      }
      setBusy('Loading speech engine…');
      try {
        await ensureWorker();
      } catch (e) {
        worker?.terminate();
        worker = null;
        languagesLoaded = false;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusy(null);
      }
    })();
  });

  onCleanup(() => {
    running = false;
    tapStop?.();
    tapStop = null;
    worker?.stop();
    worker?.terminate();
    downloadController?.abort();
    if (retuneTimer !== null) clearTimeout(retuneTimer);
    if ('speechSynthesis' in window) {
      try { window.speechSynthesis.cancel(); } catch { /* no voices */ }
    }
  });

  const busyLabel = () => busy() ?? '';
  const statusColour = () => (
    error() ? 'bg-[var(--color-status-error)]'
      : listening() ? 'bg-green'
        : busy() ? 'bg-amber'
          : 'bg-text-muted'
  );

  return (
    <div class="h-full flex flex-col bg-sdr-surface min-h-0">
      <div class="h-8 shrink-0 flex items-center gap-2 px-3 bg-sdr-elevated border-b border-border">
        <svg
          class="w-3.5 h-3.5 shrink-0 text-[var(--sdr-accent)]"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M2.5 3h11v7h-6l-3 2.5V10h-2z" />
          <path d="M5 5.5h6M5 7.5h4" />
        </svg>
        <span class="text-[9px] font-mono uppercase tracking-[0.14em] text-text-secondary">
          Speech to Text
        </span>
        <span class={`w-1.5 h-1.5 rounded-full ${statusColour()}`} />
        <span class="text-[8px] font-mono text-text-dim">
          {error() ? 'error' : listening() ? 'listening' : busy() ? busyLabel() : 'idle'}
        </span>
        <button
          class="ml-auto w-5 h-5 flex items-center justify-center rounded-sm
                 text-text-muted hover:text-text-primary hover:bg-sdr-hover transition-colors"
          onClick={() => store.setSttPanelOpen(false)}
          title="Close Speech to Text"
          aria-label="Close Speech to Text"
        >
          ×
        </button>
      </div>

      <div class="shrink-0 p-2 border-b border-border flex flex-col gap-1.5">
        <div class="flex items-center gap-1.5 flex-wrap">
          <select
            class="h-6 bg-sdr-base border border-border rounded-sm px-1 text-[9px] font-mono text-text-secondary
                   focus:outline-none focus:border-[var(--sdr-accent)] cursor-pointer disabled:opacity-50"
            value={model()}
            disabled={!!busy() || listening()}
            onChange={(e) => changeModel(e.currentTarget.value)}
            title="Speech model"
          >
            <For each={WHISPER_MODELS}>
              {(m) => (
                <option value={m.id}>
                  {m.label} · {Math.round(m.size / 1e6)} MB
                </option>
              )}
            </For>
          </select>

          <Show
            when={!ready()}
            fallback={<span class="text-[8px] font-mono text-green">Model ready</span>}
          >
            <Show
              when={progress()}
              fallback={
                <button
                  class="h-6 px-1.5 rounded-sm border border-border text-[8px] font-mono uppercase tracking-wider
                         text-text-dim hover:text-text-secondary transition-colors"
                  onClick={() => { void download(); }}
                  title="Download this model once; it is kept in this browser"
                >
                  Download
                </button>
              }
            >
              {(p) => (
                <span class="flex items-center gap-1">
                  <span class="text-[8px] font-mono text-[var(--sdr-accent)]">
                    {p().total ? `${Math.round((p().received / p().total) * 100)}%` : '…'}
                  </span>
                  <button
                    class="h-5 px-1 rounded-sm border border-border text-[8px] font-mono text-text-dim hover:text-text-secondary"
                    onClick={cancelDownload}
                    title="Cancel the download"
                  >
                    Cancel
                  </button>
                </span>
              )}
            </Show>
          </Show>

          <select
            class="h-6 min-w-[90px] flex-1 bg-sdr-base border border-border rounded-sm px-1
                   text-[9px] font-mono text-text-secondary
                   focus:outline-none focus:border-[var(--sdr-accent)] cursor-pointer disabled:opacity-50"
            value={lang()}
            disabled={!!busy() || !languages().length}
            onChange={(e) => changeLanguage(e.currentTarget.value)}
            title="Recognition language"
          >
            <For each={languages()}>
              {(option) => <option value={option.tag}>{option.label}</option>}
            </For>
          </select>

          <button
            class={`h-6 px-2 rounded-sm border text-[9px] font-mono uppercase tracking-wider transition-colors
              ${listening()
                ? 'border-[var(--color-status-error)]/60 text-[var(--color-status-error)] hover:bg-[var(--color-status-error)]/10'
                : 'border-[var(--sdr-accent)]/60 text-[var(--sdr-accent)] hover:bg-[var(--sdr-accent)]/10'}
              disabled:opacity-40`}
            disabled={!listening() && (!ready() || !!busy())}
            onClick={() => { if (listening()) stop(); else void start(); }}
            title={listening() ? 'Stop transcribing' : 'Start transcribing the receiver audio'}
          >
            {listening() ? 'Stop' : busy() ? '…' : 'Start'}
          </button>
        </div>

        {progress() && (
          <div class="h-1 rounded-full bg-sdr-base border border-border/40 overflow-hidden">
            <div
              class="h-full bg-[var(--sdr-accent)] transition-[width] duration-100"
              style={{ width: `${progress()!.total ? Math.round((progress()!.received / progress()!.total) * 100) : 0}%` }}
            />
          </div>
        )}

        <div class="flex items-center gap-1">
          <button
            class={`px-1.5 h-5 rounded-sm border text-[8px] font-mono uppercase tracking-wider transition-colors
              ${timestamps()
                ? 'border-[var(--sdr-accent)]/60 bg-[var(--sdr-accent)]/15 text-[var(--sdr-accent)]'
                : 'border-border text-text-dim hover:text-text-secondary'}`}
            onClick={() => setTimestamps(v => !v)}
            title="Show line timestamps"
          >
            TS
          </button>
          <button
            class={`px-1.5 h-5 rounded-sm border text-[8px] font-mono uppercase tracking-wider transition-colors
              ${speakAloud()
                ? 'border-[var(--sdr-accent)]/60 bg-[var(--sdr-accent)]/15 text-[var(--sdr-accent)]'
                : 'border-border text-text-dim hover:text-text-secondary'}`}
            onClick={() => {
              const next = !speakAloud();
              setSpeakAloud(next);
              writeKey(SPOKEN_KEY, next ? '1' : '0');
            }}
            title="Read settled lines aloud with the browser's speech synthesiser"
          >
            Speak
          </button>
          <button
            class="px-1.5 h-5 rounded-sm border border-border text-[8px] font-mono uppercase tracking-wider
                   text-text-dim hover:text-text-secondary transition-colors"
            onClick={() => { setLines([]); setLive(''); }}
            title="Clear the transcript"
          >
            Clear
          </button>
          <button
            class="px-1.5 h-5 rounded-sm border border-border text-[8px] font-mono uppercase tracking-wider
                   text-text-dim hover:text-text-secondary transition-colors disabled:opacity-40"
            onClick={() => { void copyTranscript(); }}
            disabled={!transcriptText()}
            title="Copy the transcript"
          >
            Copy
          </button>
          <button
            class="px-1.5 h-5 rounded-sm border border-border text-[8px] font-mono uppercase tracking-wider
                   text-text-dim hover:text-text-secondary transition-colors disabled:opacity-40"
            onClick={saveTranscript}
            disabled={!transcriptText()}
            title="Save the transcript as a text file"
          >
            Save
          </button>
        </div>

        <Show when={error()}>
          <div class="text-[9px] font-mono text-[var(--color-status-error)] leading-snug">{error()}</div>
        </Show>
        <Show when={note()}>
          <div class="text-[9px] font-mono text-text-dim leading-snug">{note()}</div>
        </Show>
      </div>

      <div
        ref={(el) => { transcriptEl = el; }}
        class="flex-1 min-h-0 overflow-y-auto p-3 font-mono text-[12px] leading-relaxed"
      >
        <Show when={lines().length === 0 && !live()}>
          <div class="h-full flex flex-col items-center justify-center gap-1 text-center">
            <div class="text-[10px] uppercase tracking-[0.14em] text-text-muted">Speech to Text</div>
            <div class="text-[9px] text-text-dim max-w-[260px]">
              {listening()
                ? 'Listening for speech in the receiver audio…'
                : 'Download a model, then press Start to transcribe the receiver audio in this browser.'}
            </div>
          </div>
        </Show>

        <For each={lines()}>
          {(line) => (
            <div class="flex gap-2 py-0.5">
              <Show when={timestamps()}>
                <span class="shrink-0 text-[9px] text-text-dim tabular-nums">{clock(line.at)}</span>
              </Show>
              <span class="min-w-0 text-text-primary">{line.text}</span>
            </div>
          )}
        </For>

        <Show when={live()}>
          <div class="flex gap-2 py-0.5">
            <Show when={timestamps()}>
              <span class="shrink-0 text-[9px] text-text-dim tabular-nums">··:··:··</span>
            </Show>
            <span class="min-w-0 text-text-secondary italic">
              {live()}<span class="not-italic text-[var(--sdr-accent)] animate-pulse">▌</span>
            </span>
          </div>
        </Show>
      </div>
    </div>
  );
};

export default SpeechToText;
