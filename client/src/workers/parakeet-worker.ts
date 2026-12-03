// ============================================================
// Parakeet v3 worker — int8 encoder + fp32 decoder on WASM
// ============================================================
// parakeet.js downloads the model from the Hub (cached in IndexedDB) and runs
// OnnxRuntime Web. The encoder is int8 (652 MB) on the WASM backend and the
// fp32 TDT decoder (73 MB) is cheap. WebGPU/fp16 is not used: OnnxRuntime's
// loader could not fit the 1.24 GB fp16 encoder in its 32-bit heap on the
// machines we tested, and int8/WASM is the path that works.
//
// Parakeet is an utterance model, so audio is segmented by a small energy VAD
// and each utterance is transcribed independently. Feeding continuous audio
// through a stateful stream makes the decoder drift into another language and
// ramble; independent utterances stay anchored to the audio.
//
// Out: status, progress, ready, result {text, final}, error, end.

import { fromHub } from 'parakeet.js';
import type { ParakeetModel } from 'parakeet.js';
import { cleanTranscriptText, isSpecialToken } from '../lib/transcript.js';

const RATE = 16000;
const FRAME = 320; // 20 ms
const FRAME_SEC = FRAME / RATE;
const ONSET_FRAMES = 2;
const END_FRAMES = Math.ceil(0.35 / FRAME_SEC);
const PRE_FRAMES = Math.ceil(0.30 / FRAME_SEC);
const MIN_SPEECH_SEC = 0.5;
const MAX_UTTERANCE_SEC = 15;
const MIN_SPEECH_SAMPLES = Math.floor(MIN_SPEECH_SEC * RATE);
const MAX_UTTERANCE_SAMPLES = Math.floor(MAX_UTTERANCE_SEC * RATE);
const MAX_BACKLOG_SAMPLES = RATE * 20;
const MAX_QUEUED_UTTERANCES = 3;

// Outbound messages this worker posts to the page-side client.
type Outbound =
  | { type: 'status'; message: string }
  | { type: 'progress'; received: number; total: number; file?: string }
  | { type: 'ready' }
  | { type: 'lag'; seconds: number | null }
  | { type: 'result'; text: string; final: boolean; rtf?: number }
  | { type: 'error'; message: string; fatal: boolean }
  | { type: 'end' };

// SAFETY: this module only ever runs as a dedicated worker, where `self` is a
// DedicatedWorkerGlobalScope. TypeScript's DOM lib types it as Window, so the
// worker-only members are declared here.
const scope = self as unknown as {
  onmessage: ((event: MessageEvent) => void) | null;
  postMessage(message: Outbound, transfer?: Transferable[]): void;
};
const post = (message: Outbound, transfer?: Transferable[]) => scope.postMessage(message, transfer);

let model: ParakeetModel | null = null;
let loading: Promise<void> | null = null;
let running = false;
// Text lag: audio received vs. the end of the latest utterance that produced
// text, so the header can show how far the transcript trails the receiver.
let samplesPushed = 0;
let lastResultEndSample: number | null = null;
let lastLagPost = 0;

// --- audio segmentation -----------------------------------------------------

let pending: Float32Array[] = [];
let pendingLength = 0;
let preRoll: Float32Array[] = [];
let utterance: Float32Array[] = [];
let utteranceLength = 0;
let speechSamples = 0;
let inSpeech = false;
let onsetRun = 0;
let endRun = 0;
let noiseDb = -55;
let backlogWarned = false;
let queuedUtterances = 0;
let transcriptionChain: Promise<void> = Promise.resolve();

interface TokenizerLike {
  blankId: number;
  sanitizedTokens: string[];
  decode(ids: number[]): string;
  __unicodeSpaces?: boolean;
}

/**
 * parakeet.js's tokenizer removes whitespace before anything matching
 * `[^\w\s]`, but JavaScript's `\w` is ASCII-only: Greek, Cyrillic, Arabic and
 * every other non-Latin letter match that class, so all of their word spaces
 * are stripped (`Καλημέρα σας` -> `Καλημέρασας`). English is unaffected. The
 * decoder output is fine; only the final normalisation is wrong, so patch the
 * instance's decode with the same algorithm and a Unicode-aware lookahead.
 */
function patchTokenizer(model: ParakeetModel): void {
  // SAFETY: parakeet.js keeps the tokenizer on the model instance but does not
  // declare it in its public types; only the fields decode() uses are named.
  const tokenizer = (model as unknown as { tokenizer?: TokenizerLike }).tokenizer;
  if (!tokenizer || tokenizer.__unicodeSpaces) return;
  tokenizer.decode = function decode(this: TokenizerLike, ids: number[]): string {
    const tokens: string[] = [];
    for (const id of ids) {
      if (id === this.blankId) continue;
      const token = this.sanitizedTokens[id];
      if (token === undefined || isSpecialToken(token)) continue;
      tokens.push(token);
    }
    return tokens.join('')
      .replace(/^\s+/, '')
      .replace(/\s+(?=[^\p{L}\p{N}\s])/gu, '')
      .replace(/\s+/g, ' ')
      .trim();
  };
  tokenizer.__unicodeSpaces = true;
}

async function pruneOldCache(): Promise<void> {
  if (typeof indexedDB === 'undefined') return;
  try {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open('parakeet-cache-db', 1);
      request.onupgradeneeded = () => request.result.createObjectStore('file-store');
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    const tx = db.transaction('file-store', 'readwrite');
    const store = tx.objectStore('file-store');
    const keys = await new Promise<IDBValidKey[]>((resolve, reject) => {
      const request = store.getAllKeys();
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    // The retired fp16 encoder is 1.24 GB and is never loaded again.
    for (const key of keys) {
      if (typeof key === 'string' && key.includes('.fp16.')) store.delete(key);
    }
    await new Promise<void>((resolve) => {
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
      tx.onabort = () => resolve();
    });
    db.close();
  } catch {
    /* best effort: the old fp16 copy is only wasted space */
  }
}

async function ensureModel(): Promise<void> {
  if (model) return;
  if (loading) return loading;
  loading = (async () => {
    post({ type: 'status', message: 'Loading Parakeet v3 (int8)…' });
    await pruneOldCache();
    model = await fromHub('parakeet-tdt-0.6b-v3', {
      backend: 'wasm',
      encoderQuant: 'int8',
      decoderQuant: 'fp32',
      progress: (progress) => post({
        type: 'progress',
        received: progress.loaded,
        total: progress.total,
        file: progress.file,
      }),
    });
    patchTokenizer(model);
    post({ type: 'ready' });
  })();
  try {
    await loading;
  } finally {
    loading = null;
  }
}

// --- utterance transcription ------------------------------------------------

function resetSegmentation(): void {
  pending = [];
  pendingLength = 0;
  preRoll = [];
  utterance = [];
  utteranceLength = 0;
  speechSamples = 0;
  inSpeech = false;
  onsetRun = 0;
  endRun = 0;
  backlogWarned = false;
}

function takeSamples(count: number): Float32Array {
  const out = new Float32Array(count);
  let offset = 0;
  while (offset < count) {
    const head = pending[0];
    const needed = count - offset;
    if (head.length <= needed) {
      out.set(head, offset);
      offset += head.length;
      pending.shift();
    } else {
      out.set(head.subarray(0, needed), offset);
      pending[0] = head.subarray(needed);
      offset += needed;
    }
  }
  pendingLength -= count;
  return out;
}

function startUtterance(first: Float32Array): void {
  inSpeech = true;
  onsetRun = 0;
  endRun = 0;
  utterance = [...preRoll, first];
  utteranceLength = utterance.reduce((total, frame) => total + frame.length, 0);
  speechSamples = first.length;
  preRoll = [];
}

function finishUtterance(): void {
  const samples = new Float32Array(utteranceLength);
  let offset = 0;
  for (const frame of utterance) {
    samples.set(frame, offset);
    offset += frame.length;
  }
  const enough = speechSamples >= MIN_SPEECH_SAMPLES;
  utterance = [];
  utteranceLength = 0;
  speechSamples = 0;
  inSpeech = false;
  onsetRun = 0;
  endRun = 0;
  if (enough) transcribe(samples, samplesPushed);
}

function transcribe(samples: Float32Array, endSample: number): void {
  if (!model) return;
  if (queuedUtterances >= MAX_QUEUED_UTTERANCES) {
    if (!backlogWarned) {
      backlogWarned = true;
      post({
        type: 'error',
        message: 'Parakeet is falling behind the audio; some utterances were skipped. A smaller model keeps up better.',
        fatal: false,
      });
    }
    return;
  }
  queuedUtterances += 1;
  transcriptionChain = transcriptionChain
    .then(async () => {
      // `running` is already false when this is the utterance flushed by stop();
      // it still has to be transcribed, so do not gate the work on it.
      if (!model) return;
      const result = await model.transcribe(samples, RATE, { returnTimestamps: false });
      const raw = String(result.utterance_text ?? '').replace(/\s+/g, ' ').trim();
      // Some languages (Greek among them) come back without word spaces from the
      // int8 model; its word list is word-level, so fall back to joining that.
      const words = (result.words ?? [])
        .map(word => String(word.text ?? '').trim())
        .filter(Boolean)
        .join(' ')
        .replace(/\s+/g, ' ')
        .trim();
      const text = cleanTranscriptText(raw.includes(' ') || !words ? raw : words);
      const rtf = result.metrics?.rtf;
      if (text) {
        post({ type: 'result', text, final: true, rtf });
        lastResultEndSample = Math.max(lastResultEndSample ?? 0, endSample);
      }
      postLag(true);
    })
    .catch((error) => {
      post({
        type: 'error',
        message: error instanceof Error ? error.message : String(error),
        fatal: false,
      });
    })
    .finally(() => {
      queuedUtterances -= 1;
    });
}

function frameDb(frame: Float32Array): number {
  let sum = 0;
  for (let i = 0; i < frame.length; i++) sum += frame[i] * frame[i];
  const rms = Math.sqrt(sum / frame.length);
  return 20 * Math.log10(rms + 1e-9);
}

function processFrame(frame: Float32Array): void {
  const db = frameDb(frame);
  // Fast down, slow up: tracks the quiet floor without following speech.
  noiseDb = db < noiseDb + 3 ? noiseDb * 0.98 + db * 0.02 : noiseDb * 0.999 + db * 0.001;
  noiseDb = Math.max(-80, Math.min(-25, noiseDb));
  const speech = db > noiseDb + 7 && db > -60;

  if (!inSpeech) {
    preRoll.push(frame);
    if (preRoll.length > PRE_FRAMES) preRoll.shift();
    onsetRun = speech ? onsetRun + 1 : 0;
    if (onsetRun >= ONSET_FRAMES) startUtterance(frame);
    return;
  }

  utterance.push(frame);
  utteranceLength += frame.length;
  if (speech) {
    speechSamples += frame.length;
    endRun = 0;
  } else {
    endRun += 1;
  }
  if (endRun >= END_FRAMES || utteranceLength >= MAX_UTTERANCE_SAMPLES) finishUtterance();
}

function postLag(force = false): void {
  if (!running) return;
  const now = performance.now();
  if (!force && now - lastLagPost < 250) return;
  lastLagPost = now;
  const seconds = lastResultEndSample === null
    ? null
    : Math.max(0, (samplesPushed - lastResultEndSample) / RATE);
  post({ type: 'lag', seconds });
}

function resetTiming(): void {
  samplesPushed = 0;
  lastResultEndSample = null;
  lastLagPost = 0;
}

function push(pcm: Float32Array): void {
  if (!running || !pcm.length) return;
  samplesPushed += pcm.length;
  pending.push(pcm);
  pendingLength += pcm.length;
  if (pendingLength > MAX_BACKLOG_SAMPLES) {
    const drop = pendingLength - MAX_BACKLOG_SAMPLES;
    takeSamples(drop);
    resetSegmentation();
    postConnectionLag();
  }
  while (pendingLength >= FRAME) processFrame(takeSamples(FRAME));
  postLag();
}

let lagWarned = false;
function postConnectionLag(): void {
  if (lagWarned) return;
  lagWarned = true;
  post({
    type: 'error',
    message: 'Parakeet is falling behind the audio; older audio was dropped.',
    fatal: false,
  });
}

function stop(): void {
  if (!running) return;
  running = false;
  // Flush the utterance in progress, then let the queue finish and end.
  if (inSpeech && speechSamples >= MIN_SPEECH_SAMPLES) finishUtterance();
  const finish = () => {
    resetSegmentation();
    post({ type: 'lag', seconds: null });
    post({ type: 'end' });
  };
  void transcriptionChain.then(finish, finish);
}

scope.onmessage = (event: MessageEvent) => {
  const message = event.data as { type?: string; pcm?: Float32Array };
  switch (message.type) {
    case 'load':
      void ensureModel().catch((error) => {
        post({
          type: 'error',
          message: error instanceof Error ? error.message : String(error),
          fatal: true,
        });
        post({ type: 'end' });
      });
      break;
    case 'start':
      resetSegmentation();
      resetTiming();
      lagWarned = false;
      running = true;
      postLag(true);
      break;
    case 'pcm':
      if (message.pcm instanceof Float32Array) push(message.pcm);
      break;
    case 'stop':
      stop();
      break;
    case 'reset':
      resetSegmentation();
      resetTiming();
      postLag(true);
      break;
    default:
      break;
  }
};
