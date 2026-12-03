// ============================================================
// Speech to Text — browser engines, under the waterfall
// ============================================================
// Three client-side engines share this panel:
//   whisper.cpp (WASM)                      — Tiny / Base
//   Parakeet v3 (OnnxRuntime, int8 on WASM) — 25 European languages
// A model is downloaded once and cached in the browser: Whisper in IndexedDB,
// Parakeet in parakeet.js's IndexedDB cache. The engine runs in a worker; the
// panel owns the audio tap and releases everything when it closes.

import { Component, For, Show, createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { store } from '../store/index.js';
import { engine } from '../engine/sdr-engine.js';
import {
  WhisperWorker,
  downloadWhisperModel,
  hasVadModel,
  installedModelIds,
  readModelBuffer,
  readVadBuffer,
  speechModelsSupported,
} from '../lib/whisper.js';
import {
  STT_MODELS,
  languageName,
  sttModelSpec,
} from '../lib/stt-models.js';
import { ParakeetClient } from '../lib/parakeet.js';
import { cleanTranscriptText } from '../lib/transcript.js';
import {
  destroyLanguageDetector,
  detectSpokenLanguage,
  prepareLanguageDetector,
} from '../lib/language-detect.js';
import {
  openTranslator,
  translationErrorReason,
  translationPair,
  translatorSupported,
  translatorTag,
  type TranslationPair,
  type TranslatorLike,
} from '../lib/translate.js';

interface SttLine {
  id: number;
  text: string;
  at: number;
  translated?: string;
}

const RATE = 16000;
const MAX_LINES = 5000;
const RETUNE_SETTLE_MS = 1200;
// The language detector is steadier on a few sentences than on one short line.
const DETECT_LINES = 3;
const DETECTOR_NOTE = 'Automatic translation starts once the spoken language is known.';
const MODEL_KEY = 'node-sdr:whisperModel';
const LANG_KEY = 'node-sdr:whisperLang';
const TRANSLATE_KEY = 'node-sdr:whisperTranslate';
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

const readModel = (): string => {
  const stored = readKey(MODEL_KEY, 'tiny');
  // A selection this build no longer offers falls back to Tiny.
  return STT_MODELS.some(spec => spec.id === stored) ? stored : 'tiny';
};

const SpeechToText: Component = () => {
  const [model, setModel] = createSignal(readModel());
  const [lang, setLang] = createSignal(readKey(LANG_KEY, 'auto'));
  const [translateTo, setTranslateTo] = createSignal(readKey(TRANSLATE_KEY, ''));
  const [installed, setInstalled] = createSignal<string[]>([]);
  const [vadReady, setVadReady] = createSignal(false);
  const [languages, setLanguages] = createSignal<{ tag: string; label: string }[]>([
    { tag: 'auto', label: 'Auto detect' },
    { tag: 'en', label: 'English' },
  ]);
  const [detectedLang, setDetectedLang] = createSignal<string | null>(null);
  const [detectedSource, setDetectedSource] = createSignal<'whisper' | 'detector' | null>(null);
  const [parakeetRtf, setParakeetRtf] = createSignal<number | null>(null);
  const [lagSeconds, setLagSeconds] = createSignal<number | null>(null);
  const [speakingLineId, setSpeakingLineId] = createSignal<number | null>(null);
  const [listening, setListening] = createSignal(false);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [lines, setLines] = createSignal<SttLine[]>([]);
  const [live, setLive] = createSignal('');
  const [progress, setProgress] = createSignal<{ received: number; total: number } | null>(null);
  const [timestamps, setTimestamps] = createSignal(true);
  const [speakAloud, setSpeakAloud] = createSignal(readKey(SPOKEN_KEY, '0') === '1');
  const [translateNote, setTranslateNote] = createSignal<string | null>(null);
  const [translateProgress, setTranslateProgress] = createSignal<number | null>(null);
  const translationAvailable = translatorSupported();

  let transcriptEl: HTMLDivElement | undefined;
  let worker: WhisperWorker | null = null;
  let parakeet: ParakeetClient | null = null;
  let languagesLoaded = false;
  let loadedModel: string | null = null;
  let tapStop: (() => void) | null = null;
  let translator: TranslatorLike | null = null;
  let translatorPromise: Promise<TranslatorLike | null> | null = null;
  let translatorKey = '';
  let translatorBroken = false;
  let translationEpoch = 0;
  let translationQueue: Promise<void> = Promise.resolve();
  let running = false;
  let nextId = 1;
  let downloadController: AbortController | null = null;
  let retuneTimer: number | null = null;
  let lastTune = store.tunedFrequency();
  // Detection runs after the line is shown, so a slower earlier request must
  // not overwrite a newer answer.
  let detectionSeq = 0;

  const modelSpec = () => sttModelSpec(model());
  const ready = () => {
    const spec = modelSpec();
    // Parakeet downloads on Start; Whisper needs a completed Download first.
    return spec.engine === 'whisper' ? installed().includes(spec.id) && vadReady() : true;
  };

  const setLanguageList = (tags: readonly string[]) => {
    const list = tags.map(tag => ({ tag, label: languageName(tag) }));
    if (!list.some(entry => entry.tag === 'en')) list.push({ tag: 'en', label: 'English' });
    list.sort((a, b) => a.label.localeCompare(b.label, 'en'));
    setLanguages([{ tag: 'auto', label: 'Auto detect' }, ...list]);
  };

  // A language saved on another engine may not exist in this one (e.g. Japanese
  // on Whisper, then Parakeet's 25 European languages). The <select> would then
  // show Auto detect while state/localStorage still used the old tag, so reset
  // it to auto and persist that when the current engine does not offer it.
  const normalizeRecognitionLanguage = () => {
    const current = lang();
    if (current === 'auto') return;
    const offered = languages().some(option => (
      option.tag !== 'auto' && translatorTag(option.tag) === translatorTag(current)
    ));
    if (offered) return;
    setLang('auto');
    writeKey(LANG_KEY, 'auto');
    setDetectedLang(null);
    setDetectedSource(null);
  };

  /** Load the language list for the selected engine (Whisper asks its worker). */
  const applyModelLanguages = async () => {
    const spec = modelSpec();
    if (spec.languages === 'whisper') {
      await ensureWorker();
      normalizeRecognitionLanguage();
      return;
    }
    setLanguageList(spec.languages);
    // Force the Whisper list to be fetched again when the user switches back.
    languagesLoaded = false;
    normalizeRecognitionLanguage();
  };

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
      setLanguageList(await worker.languages());
      languagesLoaded = true;
    }
    return worker;
  };

  const resetWorker = () => {
    worker?.terminate();
    worker = null;
    // Keep the language list: recreating the worker does not change it, and
    // reloading it re-renders the <select> under the user's chosen language.
    loadedModel = null;
  };

  const resetParakeet = () => {
    parakeet?.terminate();
    parakeet = null;
  };

  const languageLabel = (tag: string): string => {
    const primary = translatorTag(tag).split('-')[0];
    const option = languages().find(entry => entry.tag === tag)
      ?? languages().find(entry => (
        entry.tag !== 'auto' && translatorTag(entry.tag).split('-')[0] === primary
      ));
    return option?.label ?? tag.toUpperCase();
  };

  // The browser's preferred languages, most preferred first, normalised to the
  // tags the translate list uses.
  const browserLanguages = ((): string[] => {
    try {
      const preferred = navigator.languages?.length ? navigator.languages : [navigator.language];
      return [...new Set(preferred.map(tag => translatorTag(tag)).filter(Boolean))];
    } catch {
      return [];
    }
  })();

  // Translate targets: browser languages first (right after "off"), then the
  // rest of the engine's language list. Browser languages outside the engine's
  // recognition list are still useful as translation targets.
  const translateChoices = createMemo(() => {
    const known = languages().filter(option => option.tag !== 'auto');
    const byTag = new Map(known.map(option => [translatorTag(option.tag), option]));
    const browser: { tag: string; label: string }[] = [];
    const placed = new Set<string>();
    for (const raw of browserLanguages) {
      const tag = translatorTag(raw);
      if (!tag || placed.has(tag)) continue;
      placed.add(tag);
      browser.push(byTag.get(tag) ?? { tag, label: languageName(tag) });
    }
    const rest = known.filter(option => !placed.has(translatorTag(option.tag)));
    // Keep a persisted target visible if neither list has it.
    const current = translateTo();
    if (current && ![...browser, ...rest].some(option => translatorTag(option.tag) === translatorTag(current))) {
      rest.unshift({ tag: current, label: languageName(current) });
    }
    return { browser, rest };
  });

  // Whisper's own vote for an "auto" session. This is what the worker is
  // actually told to decode, so it beats a guess made from the transcript, and
  // it is available in every browser (the browser detector is not).
  const applyWhisperLanguage = (event: { code: string; settled: boolean }) => {
    const tag = translatorTag(event.code);
    if (!tag || tag === 'auto') return;
    if (event.settled) {
      setDetectedLang(tag);
      setDetectedSource('whisper');
      setTranslateNote(previous => (previous === DETECTOR_NOTE ? null : previous));
      return;
    }
    // Two failed finals under the settled language: it was wrong. Drop it and
    // let the browser detector or the next vote name the language again.
    if (detectedSource() === 'whisper' && detectedLang() === tag) {
      setDetectedLang(null);
      setDetectedSource(null);
    }
  };

  // Whether a detector tag names one of the languages Whisper can transcribe.
  // Compare primary subtags so zh-TW, nb/no and friends match the worker's list.
  const knownLanguage = (tag: string): boolean => {
    const primary = translatorTag(tag).split('-')[0];
    return primary !== '' && languages().some(option => (
      option.tag !== 'auto' && translatorTag(option.tag).split('-')[0] === primary
    ));
  };

  // Text lag: live audio the transcript has not caught up with yet.
  const lagLabel = (seconds: number): string => {
    if (seconds < 10) return `${seconds.toFixed(1)}s`;
    const total = Math.round(seconds);
    if (total < 60) return `${total}s`;
    return `${Math.floor(total / 60)}m${String(total % 60).padStart(2, '0')}s`;
  };
  const lagTone = (seconds: number): string => (
    seconds < 1 ? 'text-green border-green/30'
      : seconds < 5 ? 'text-amber border-amber/30'
        : 'text-[var(--color-status-error)] border-[var(--color-status-error)]/30'
  );

  const speak = (text: string, language?: string, lineId?: number) => {
    if (!speakAloud() || !('speechSynthesis' in window)) return;
    try {
      const utterance = new SpeechSynthesisUtterance(text);
      const raw = language ?? lang();
      const tag = translatorTag(raw === 'auto' ? (detectedLang() ?? '') : raw);
      if (tag) utterance.lang = tag;
      if (lineId !== undefined) {
        // Mark the transcript row while this line is actually being read.
        utterance.onstart = () => setSpeakingLineId(lineId);
        utterance.onend = () => setSpeakingLineId(current => (current === lineId ? null : current));
        utterance.onerror = () => setSpeakingLineId(current => (current === lineId ? null : current));
      }
      window.speechSynthesis.speak(utterance);
    } catch {
      /* no voices */
    }
  };

  const destroyTranslator = () => {
    translationEpoch += 1;
    translator?.destroy?.();
    translator = null;
    translatorPromise = null;
    translatorKey = '';
    translatorBroken = false;
    setTranslateProgress(null);
  };

  const ensureTranslator = (pair: TranslationPair): Promise<TranslatorLike | null> => {
    if (!translationAvailable) return Promise.resolve(null);
    const key = `${pair.source}>${pair.target}`;
    if (translator && translatorKey === key) return Promise.resolve(translator);
    if (translatorPromise && translatorKey === key) return translatorPromise;
    if (translatorBroken && translatorKey === key) return Promise.resolve(null);

    // A pair change normally destroys the old translator before the next
    // Start; this is a safety net for a lazy first use.
    if (translator || translatorPromise) destroyTranslator();
    const epoch = translationEpoch;
    translatorKey = key;
    translatorPromise = openTranslator(pair, (fraction) => {
      if (epoch === translationEpoch) setTranslateProgress(fraction >= 1 ? null : fraction);
    }).then(
      (opened) => {
        if (epoch !== translationEpoch) {
          opened.destroy?.();
          return null;
        }
        translator = opened;
        translatorPromise = null;
        translatorBroken = false;
        setTranslateProgress(null);
        setTranslateNote(null);
        return opened;
      },
      (error) => {
        if (epoch === translationEpoch) {
          translatorPromise = null;
          translatorBroken = true;
          setTranslateProgress(null);
          setTranslateNote(translationErrorReason(error));
        }
        return null;
      },
    );
    return translatorPromise;
  };

  // Called from the Start click, before any await: Chrome may need a user
  // gesture to download a translation model. In auto mode the source is the
  // language detected during the previous session, which is why Start keeps
  // it — clearing it here would mean a downloaded model can never be opened
  // inside the gesture, and the "press Start again" advice would never work.
  const prepareTranslator = () => {
    const source = lang() === 'auto' ? (detectedLang() ?? '') : lang();
    const pair = translationPair(source, translateTo());
    if (pair && translationAvailable) void ensureTranslator(pair);
  };

  const queueTranslation = (lineId: number, text: string, pair: TranslationPair) => {
    translationQueue = translationQueue
      .then(async () => {
        const startEpoch = translationEpoch;
        const opened = await ensureTranslator(pair);
        if (!opened) {
          if (startEpoch === translationEpoch) speak(text, undefined, lineId);
          return;
        }
        const epoch = translationEpoch;
        try {
          const out = (await opened.translate(text)).trim();
          if (epoch !== translationEpoch) return;
          if (!out) {
            speak(text, undefined, lineId);
            return;
          }
          setLines(prev => prev.map(line => (line.id === lineId ? { ...line, translated: out } : line)));
          setTranslateNote(null);
          speak(out, translatorTag(translateTo()) || lang(), lineId);
        } catch (error) {
          if (epoch !== translationEpoch) return;
          setTranslateNote(translationErrorReason(error));
          speak(text, undefined, lineId);
        }
      })
      .catch(() => {
        /* translation can never stop the transcript */
      });
  };

  const addLine = (text: string) => {
    const clean = cleanTranscriptText(text);
    if (!clean) return;
    const previous = lines();
    if (previous.length && previous[previous.length - 1].text === clean) return;

    const id = nextId++;
    const line: SttLine = { id, text: clean, at: Date.now() };
    setLines((prev) => {
      const next = [...prev, line];
      return next.length > MAX_LINES ? next.slice(-MAX_LINES) : next;
    });

    if (lang() === 'auto') {
      const epoch = translationEpoch;
      const seq = ++detectionSeq;
      if (translateTo() && translationAvailable && !detectedLang()) {
        setTranslateNote(DETECTOR_NOTE);
      }
      // The new line plus the ones before it; reading `previous` rather than
      // `lines()` keeps this independent of when the signal update is applied.
      const sample = [...previous.slice(1 - DETECT_LINES).map(line => line.text), clean].join(' ');
      void detectSpokenLanguage(sample).then((detected) => {
        if (epoch !== translationEpoch || seq !== detectionSeq) return;
        // A tag Whisper cannot transcribe is not a useful source language.
        // Whisper's own vote wins; this is only the earlier, approximate guess.
        if (detected && knownLanguage(detected) && detectedSource() !== 'whisper'
            && detected !== detectedLang()) {
          setDetectedLang(detected);
          setDetectedSource('detector');
          setTranslateNote(previous => (previous === DETECTOR_NOTE ? null : previous));
        }
        const source = detectedLang() ?? '';
        const pair = translationPair(source, translateTo());
        if (pair && translationAvailable) queueTranslation(id, clean, pair);
        else speak(clean, source, id);
      });
      return;
    }

    const pair = translationPair(lang(), translateTo());
    if (pair && translationAvailable) queueTranslation(id, clean, pair);
    else speak(clean, undefined, id);
  };

  const handleResult = (result: { text: string; final: boolean }) => {
    const text = cleanTranscriptText(result.text);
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
    setLagSeconds(null);
    parakeet?.stop();
    worker?.stop();
    destroyTranslator();
    destroyLanguageDetector();
    setListening(false);
    setBusy(null);
    if (settle) {
      const text = live();
      if (text) {
        const clean = text.replace(/\s+/g, ' ').trim();
        if (clean) {
          const previous = lines();
          if (!previous.length || previous[previous.length - 1].text !== clean) {
            const line: SttLine = { id: nextId++, text: clean, at: Date.now() };
            setLines(prev => {
              const next = [...prev, line];
              return next.length > MAX_LINES ? next.slice(-MAX_LINES) : next;
            });
          }
        }
        setLive('');
      }
    }
  };

  const handleSamples = (samples: Float32Array, sampleRate: number) => {
    if (modelSpec().engine === 'parakeet') {
      if (!running || !parakeet) return;
      const ratio = sampleRate / RATE;
      const outLen = Math.floor(samples.length / ratio);
      if (outLen < 1) return;
      const pcm = new Float32Array(outLen);
      for (let i = 0; i < outLen; i++) {
        const from = Math.floor(i * ratio);
        const to = Math.min(samples.length, Math.floor((i + 1) * ratio));
        let sum = 0;
        for (let j = from; j < to; j++) sum += samples[j];
        pcm[i] = sum / Math.max(1, to - from);
      }
      parakeet.push(pcm);
      return;
    }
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
    const spec = modelSpec();
    if (!ready()) {
      setError('Download a speech model first.');
      return;
    }
    if (store.mode() === 'raw') {
      setError('Speech to Text is not available in IQ mode.');
      return;
    }

    // Prepare on-device language detection in the click, before any await:
    // Chrome may require a user gesture before downloading its detector model.
    // The detected language is deliberately kept: it is the only source tag a
    // restarted auto session can hand prepareTranslator inside the gesture.
    if (lang() === 'auto') void prepareLanguageDetector();

    // Start opening the translation model in the click, before any await: a
    // translation model download may need a user gesture. A new Start also
    // retries one that failed to open earlier.
    if (translatorBroken) destroyTranslator();
    // A retry may be the one that gets a translation model downloaded in the
    // gesture, so the earlier "waiting for the language" note is no longer true.
    setTranslateNote(previous => (previous === DETECTOR_NOTE ? null : previous));
    prepareTranslator();

    await refreshInstalled();
    if (!ready()) {
      setError('Download a speech model first.');
      return;
    }

    setBusy('Preparing audio…');
    try {
      if (!engine.isAudioInitialized) await engine.initAudio();
      await engine.resumeAudio();

      if (spec.engine === 'parakeet') {
        parakeet ??= new ParakeetClient();
        parakeet.use({
          onStatus: message => setBusy(message),
          onProgress: progress => setProgress({ received: progress.received, total: progress.total }),
          onResult: result => {
            if (result.rtf) setParakeetRtf(result.rtf);
            handleResult(result);
          },
          onLag: seconds => setLagSeconds(seconds),
          onError: (event) => {
            if (event.fatal) {
              setError(event.message);
              resetParakeet();
              stopInternal(true);
            } else {
              setNote(event.message);
            }
          },
          onEnd: () => {
            if (running) {
              stopInternal(true);
              setNote('Speech recognition stopped.');
            }
          },
        });
        setLagSeconds(null);
        if (!parakeet.isLoaded()) {
          setBusy('Loading Parakeet v3…');
          setProgress({ received: 0, total: 0 });
          setParakeetRtf(null);
          await parakeet.load();
          setProgress(null);
        }
        setBusy('Starting…');
        running = true;
        parakeet.start(lang());
        tapStop = engine.createAudioPcmTap(handleSamples);
        if (!tapStop) {
          parakeet.stop();
          running = false;
          throw new Error('Audio is not ready. Enable the receiver audio first.');
        }
        setListening(true);
        setBusy(null);
        return;
      }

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
        onLanguage: applyWhisperLanguage,
        onError: (e) => {
          // Only a fatal worker error leaves the panel in its error state. A
          // non-fatal one is a warning — the backlog was dropped — and must
          // not keep the header red after the session stops or recovers.
          if (e.fatal) setError(e.message);
          else setNote(e.message);
          if (e.fatal) {
            resetWorker();
            stopInternal(true);
          }
        },
        onEnd: () => {
          if (running) {
            stopInternal(true);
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
      destroyTranslator();
      destroyLanguageDetector();
      setListening(false);
      setBusy(null);
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const stop = () => {
    stopInternal(true);
    // Release the engine: the next Start reloads the model from browser
    // storage. This frees the WASM heap, the ORT sessions and any GPU buffers
    // that a stopped-but-loaded worker would otherwise keep for the whole tab.
    resetWorker();
    resetParakeet();
    setParakeetRtf(null);
    setLagSeconds(null);
  };

  const download = async () => {
    if (modelSpec().engine !== 'whisper' || downloadController) return;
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

  const cancelDownload = () => {
    downloadController?.abort();
    if (modelSpec().engine === 'parakeet') {
      resetParakeet();
      running = false;
      setListening(false);
      setBusy(null);
      setProgress(null);
      setNote('Download cancelled.');
    }
  };

  const changeModel = (id: string) => {
    if (id === model()) return;
    if (listening()) stopInternal(true);
    resetWorker();
    resetParakeet();
    setParakeetRtf(null);
    setLagSeconds(null);
    setModel(id);
    writeKey(MODEL_KEY, id);
    setError(null);
    setNote(null);
    setDetectedLang(null);
    setDetectedSource(null);
    void applyModelLanguages();
  };

  const changeLanguage = (tag: string) => {
    setLang(tag);
    writeKey(LANG_KEY, tag);
    setDetectedLang(null);
    setDetectedSource(null);
    destroyLanguageDetector();
    destroyTranslator();
    setTranslateNote(null);
    if (listening() && modelSpec().engine === 'whisper') {
      stopInternal(true);
      void start();
    }
  };

  const changeTranslate = (tag: string) => {
    setTranslateTo(tag);
    writeKey(TRANSLATE_KEY, tag);
    destroyTranslator();
    setTranslateNote(null);
    if (listening() && modelSpec().engine === 'whisper') {
      stopInternal(true);
      void start();
    }
  };

  const transcriptText = () =>
    [...lines().map(l => l.translated ?? l.text), ...(live() ? [live()] : [])].join('\n');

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
      translationEpoch += 1;
      setLines([]);
      setLive('');
      setDetectedLang(null);
      setDetectedSource(null);
      setLagSeconds(null);
      setSpeakingLineId(null);
      if ('speechSynthesis' in window) {
        try { window.speechSynthesis.cancel(); } catch { /* no voices */ }
      }
      worker?.reset();
      parakeet?.reset();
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
        await applyModelLanguages();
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
    parakeet?.stop();
    parakeet?.terminate();
    parakeet = null;
    destroyTranslator();
    destroyLanguageDetector();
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
        <Show when={lagSeconds() !== null}>
          <span
            class={`text-[8px] font-mono uppercase tracking-wider px-1 border rounded ${lagTone(lagSeconds()!)}`}
            title="Estimated live audio the transcript has not caught up with"
          >
            lag {lagLabel(lagSeconds()!)}
          </span>
        </Show>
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
            <For each={STT_MODELS}>
              {(m) => (
                <option value={m.id}>
                  {m.label} · {Math.round(m.size / 1e6)} MB
                </option>
              )}
            </For>
          </select>

          <Show when={parakeetRtf() !== null}>
            <span
              class="text-[7px] font-mono uppercase tracking-wider text-text-dim border border-border rounded px-1"
              title="Decode real-time factor for the last utterance (lower is faster)"
            >
              RTF {parakeetRtf()!.toFixed(2)}
            </span>
          </Show>

          <Show when={modelSpec().engine === 'whisper'}>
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
          </Show>

          <Show when={modelSpec().engine === 'parakeet'}>
            <Show
              when={progress()}
              fallback={<span class="text-[8px] font-mono text-text-dim">Downloads on first Start</span>}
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
            title={modelSpec().engine === 'whisper'
              ? 'Recognition language — Auto detect uses Whisper language identification'
              : 'Recognition language — Parakeet detects the language; this sets the translation and speech source'}
          >
            <For each={languages()}>
              {(option) => (
                <option value={option.tag} selected={option.tag === lang()}>{option.label}</option>
              )}
            </For>
          </select>

          <Show when={lang() === 'auto'}>
            <span
              class="text-[7px] font-mono uppercase tracking-wider text-cyan/80 border border-cyan/30 rounded px-1"
              title={detectedSource() === 'whisper'
                ? 'Whisper settled on this language for the audio it is transcribing'
                : detectedSource() === 'detector'
                  ? "Guessed by the browser's language detector from settled text"
                  : modelSpec().engine === 'parakeet'
                    ? 'Parakeet detects the spoken language; this is only a source for translation and speech'
                    : 'Whisper detects the spoken language'}
            >
              {detectedLang()
                ? languageLabel(detectedLang()!)
                : listening() ? 'detecting' : 'auto'}
            </span>
          </Show>

          <select
            class="h-6 min-w-[86px] bg-sdr-base border border-border rounded-sm px-1
                   text-[9px] font-mono text-text-secondary
                   focus:outline-none focus:border-[var(--sdr-accent)] cursor-pointer disabled:opacity-50"
            value={translateTo()}
            disabled={!translationAvailable || !!busy()}
            onChange={(e) => changeTranslate(e.currentTarget.value)}
            title={translationAvailable
              ? 'Translate settled lines to this language on this device'
              : 'On-device translation requires a browser with the Translator API'}
          >
            <option value="" selected={translateTo() === ''}>Translate: off</option>
            <Show when={translateChoices().browser.length > 0}>
              <optgroup label="Browser">
                <For each={translateChoices().browser}>
                  {(option) => (
                    <option value={option.tag} selected={option.tag === translateTo()}>{option.label}</option>
                  )}
                </For>
              </optgroup>
            </Show>
            <optgroup label="All languages">
              <For each={translateChoices().rest}>
                {(option) => (
                  <option value={option.tag} selected={option.tag === translateTo()}>{option.label}</option>
                )}
              </For>
            </optgroup>
          </select>

          <button
            class={`h-6 px-2 rounded-sm border text-[9px] font-mono uppercase tracking-wider transition-colors
              ${listening()
                ? 'border-[var(--color-status-error)]/60 text-[var(--color-status-error)] hover:bg-[var(--color-status-error)]/10'
                : 'border-[var(--sdr-accent)]/60 text-[var(--sdr-accent)] hover:bg-[var(--sdr-accent)]/10'}
              disabled:opacity-40`}
            disabled={!listening() && (!ready() || !!busy())}
            onClick={() => { if (listening()) stop(); else void start(); }}
            title={listening() ? 'Stop transcribing and release the model' : 'Start transcribing the receiver audio'}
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
              if (!next && 'speechSynthesis' in window) {
                try { window.speechSynthesis.cancel(); } catch { /* no voices */ }
                setSpeakingLineId(null);
              }
            }}
            title="Read settled lines aloud with the browser's speech synthesiser"
          >
            Speak
          </button>
          <button
            class="px-1.5 h-5 rounded-sm border border-border text-[8px] font-mono uppercase tracking-wider
                   text-text-dim hover:text-text-secondary transition-colors"
            onClick={() => {
              translationEpoch += 1;
              setLines([]);
              setLive('');
              setSpeakingLineId(null);
              if ('speechSynthesis' in window) {
                try { window.speechSynthesis.cancel(); } catch { /* no voices */ }
              }
            }}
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
        <Show when={!translationAvailable}>
          <div class="text-[8px] font-mono text-text-dim leading-snug">
            On-device translation requires Chrome's Translator API.
          </div>
        </Show>
        <Show when={translateProgress() !== null}>
          <div class="text-[8px] font-mono text-[var(--sdr-accent)] leading-snug">
            Translation model… {Math.round((translateProgress() ?? 0) * 100)}%
          </div>
        </Show>
        <Show when={translateNote()}>
          <div class="text-[9px] font-mono text-amber leading-snug">{translateNote()}</div>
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
            <div
              class={`flex gap-2 py-0.5 border-l-2 pl-1.5 transition-colors ${
                line.id === speakingLineId()
                  ? 'border-[var(--sdr-accent)] bg-[var(--sdr-accent)]/10'
                  : 'border-transparent'
              }`}
              title={line.id === speakingLineId() ? 'Being read aloud' : undefined}
            >
              <Show when={timestamps()}>
                <span class="shrink-0 text-[9px] text-text-dim tabular-nums">{clock(line.at)}</span>
              </Show>
              <span
                class="min-w-0 text-text-primary"
                title={line.translated ? `Original: ${line.text}` : undefined}
              >
                {line.translated ?? line.text}
              </span>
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
