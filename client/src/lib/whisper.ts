// ============================================================
// Whisper speech-to-text — browser WASM models and worker client
// ============================================================
// The page-side half of ka9q_ubersdr's browser Whisper engine (GPL-3.0):
// model downloads kept in IndexedDB, and a small protocol over the classic
// worker in public/whisper-worker.js. Audio is 16 kHz mono PCM16.

export interface WhisperModelPin {
  id: 'tiny' | 'base' | 'small';
  label: string;
  size: number;
  url: string;
  /** Shown before the download and while the model is selected. */
  warning?: string;
}

// Sizes are checked against the pinned Hugging Face revision; downloadWhisperModel
// rejects a transfer that does not match them exactly.
//
// The worker runs whisper.cpp on one WebAssembly thread. That caps the engine at
// a 2 GiB heap (getHeapMax in whisper-stt.js builds the memory at 2 GiB) and the
// model sits in that heap alongside the decoder state. Measured on one thread,
// tiny takes ~0.3 s and base ~0.7 s of work per second of audio; small is a few
// times base, so it is the largest model that can be offered here — larger
// quantisations cannot keep up with live audio and load too close to the heap
// limit. (A previously pinned large-v3-turbo is retired; installedModelIds
// removes its stored copy.)
export const WHISPER_MODELS: WhisperModelPin[] = [
  {
    id: 'tiny',
    label: 'Tiny',
    size: 32152673,
    url: 'https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-tiny-q5_1.bin',
  },
  {
    id: 'base',
    label: 'Base',
    size: 59707625,
    url: 'https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base-q5_1.bin',
  },
  {
    id: 'small',
    label: 'Small',
    size: 190085487,
    url: 'https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q5_1.bin',
    warning: 'Heavy: 190 MB and slower than real time on one WebAssembly thread, so finals may fall back to interim text. Best on a desktop CPU.',
  },
];

const VAD_PIN = {
  size: 885098,
  url: 'https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin',
};

const DB_NAME = 'node-sdr-whisper';
const DB_STORE = 'models';
const MODEL_PREFIX = 'model:';

let dbPromise: Promise<IDBDatabase> | null = null;

function openDb(): Promise<IDBDatabase> {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve, reject) => {
    const request = indexedDB.open(DB_NAME, 1);
    request.onupgradeneeded = () => {
      request.result.createObjectStore(DB_STORE);
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB failed to open'));
  });
  return dbPromise;
}

function requestResult<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB request failed'));
  });
}

async function idbGet(key: string): Promise<Blob | null> {
  const db = await openDb();
  const tx = db.transaction(DB_STORE, 'readonly');
  return requestResult(tx.objectStore(DB_STORE).get(key) as IDBRequest<Blob | undefined>).then(v => v ?? null);
}

async function idbPut(key: string, value: Blob): Promise<void> {
  const db = await openDb();
  const tx = db.transaction(DB_STORE, 'readwrite');
  tx.objectStore(DB_STORE).put(value, key);
  await new Promise<void>((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('IndexedDB write failed'));
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB write aborted'));
  });
}

async function idbDelete(key: string): Promise<void> {
  const db = await openDb();
  const tx = db.transaction(DB_STORE, 'readwrite');
  tx.objectStore(DB_STORE).delete(key);
  await new Promise<void>((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('IndexedDB delete failed'));
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB delete aborted'));
  });
}

async function idbKeys(): Promise<string[]> {
  const db = await openDb();
  const tx = db.transaction(DB_STORE, 'readonly');
  const keys = await requestResult(tx.objectStore(DB_STORE).getAllKeys());
  return keys.map(String);
}

export function speechModelsSupported(): boolean {
  try {
    return typeof Worker === 'function' && typeof indexedDB !== 'undefined' && typeof WebAssembly === 'object';
  } catch {
    return false;
  }
}

export async function installedModelIds(): Promise<string[]> {
  if (!speechModelsSupported()) return [];
  try {
    const keys = await idbKeys();
    const offered = new Set(WHISPER_MODELS.map(m => MODEL_PREFIX + m.id));
    const installed = [...offered]
      .filter(key => keys.includes(key))
      .map(key => key.slice(MODEL_PREFIX.length));
    // Drop copies of models this build no longer offers (the retired large
    // model), so they do not sit in storage forever with no way to select them.
    for (const key of keys) {
      if (key.startsWith(MODEL_PREFIX) && !offered.has(key)) await idbDelete(key);
    }
    return installed;
  } catch {
    return [];
  }
}

export async function hasVadModel(): Promise<boolean> {
  if (!speechModelsSupported()) return false;
  try {
    return (await idbKeys()).includes('vad');
  } catch {
    return false;
  }
}

export async function readModelBuffer(id: string): Promise<ArrayBuffer | null> {
  try {
    const blob = await idbGet(MODEL_PREFIX + id);
    return blob ? await blob.arrayBuffer() : null;
  } catch {
    return null;
  }
}

export async function readVadBuffer(): Promise<ArrayBuffer | null> {
  try {
    const blob = await idbGet('vad');
    return blob ? await blob.arrayBuffer() : null;
  } catch {
    return null;
  }
}

async function fetchPinned(url: string, size: number, signal: AbortSignal | undefined, onBytes: (n: number) => void): Promise<Blob> {
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error(`The download failed (HTTP ${response.status}).`);
  const parts: ArrayBuffer[] = [];
  let received = 0;
  const reader = response.body?.getReader();
  if (reader) {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) {
        const copy = new Uint8Array(value.byteLength);
        copy.set(value);
        parts.push(copy.buffer);
        received += value.length;
        onBytes(value.length);
      }
    }
  } else {
    const all = await response.arrayBuffer();
    parts.push(all);
    received = all.byteLength;
    onBytes(all.byteLength);
  }
  if (received !== size) throw new Error(`The download stopped short (${received} of ${size} bytes).`);
  return new Blob(parts, { type: 'application/octet-stream' });
}

/** Download the VAD (if needed) and one speech model into IndexedDB. */
export async function downloadWhisperModel(
  id: string,
  onProgress: (progress: { received: number; total: number }) => void,
  signal?: AbortSignal,
): Promise<void> {
  const model = WHISPER_MODELS.find(m => m.id === id);
  if (!model) throw new Error('Unknown speech model.');
  const needVad = !(await hasVadModel());
  const total = model.size + (needVad ? VAD_PIN.size : 0);
  let received = 0;
  const onBytes = (n: number) => {
    received += n;
    onProgress({ received, total });
  };

  if (needVad) {
    const vad = await fetchPinned(VAD_PIN.url, VAD_PIN.size, signal, onBytes);
    await idbPut('vad', vad);
  }
  const blob = await fetchPinned(model.url, model.size, signal, onBytes);
  await idbPut(MODEL_PREFIX + model.id, blob);
  try {
    await navigator.storage?.persist?.();
  } catch {
    /* best effort */
  }
}

export interface WhisperResult {
  text: string;
  final: boolean;
}

export interface WhisperCallbacks {
  onResult(result: WhisperResult): void;
  onError(error: { code?: string; message: string; fatal?: boolean }): void;
  onEnd(): void;
  /** The session's language vote for an ``auto`` START. */
  onLanguage?(event: { code: string; settled: boolean }): void;
}

type Reply = { resolve: (value: unknown) => void; reject: (error: Error) => void };

/**
 * The page-side worker client. Every call is queued behind the worker's module
 * init, and line results from an older session are discarded.
 */
export class WhisperWorker {
  private worker: Worker | null = null;
  private calls = new Map<number, Reply>();
  private nextCall = 1;
  private epoch = 0;
  private session = 0;
  private cbs: WhisperCallbacks | null = null;
  private failed: string | null = null;

  private ensure(): Worker {
    if (this.worker) return this.worker;
    if (typeof Worker !== 'function') throw new Error('Web Workers are not available.');

    const worker = new Worker('/whisper-worker.js');
    this.worker = worker;

    worker.onmessage = (event) => {
      if (this.worker !== worker) return;
      const message = event.data ?? {};
      if (message.type === 'reply') {
        const call = this.calls.get(message.id);
        if (!call) return;
        this.calls.delete(message.id);
        if (message.ok) call.resolve(message.value);
        else call.reject(new Error(String(message.error ?? 'Speech worker call failed')));
      } else if (message.type === 'line') {
        this.line(message);
      } else if (message.type === 'language') {
        this.language(message);
      } else if (message.type === 'failed') {
        this.fail(String(message.message ?? 'The speech model failed to load'));
      }
    };

    worker.onerror = (event) => {
      if (this.worker !== worker) return;
      event.preventDefault?.();
      this.fail(String(event.message ?? 'The speech worker crashed'));
    };

    worker.postMessage({
      type: 'init',
      moduleUrl: '/whisper/whisper-stt.js',
      wasmUrl: '/whisper/whisper-stt.wasm',
      // Verbose is what makes the session emit its language vote on the note
      // channel (see whisper-worker.js); it forwards nothing else from it.
      verbose: true,
    });
    return worker;
  }

  private language(message: { epoch?: number; settled?: boolean; code?: string }) {
    if (message.epoch !== this.epoch || !this.cbs?.onLanguage) return;
    const code = String(message.code ?? '').trim().toLowerCase();
    if (!code) return;
    this.cbs.onLanguage({ code, settled: !!message.settled });
  }

  private line(message: { epoch?: number; line?: string }) {
    if (message.epoch !== this.epoch || !this.cbs) return;
    let parsed: {
      type?: string;
      text?: string;
      final?: boolean;
      session?: number;
      code?: string;
      message?: string;
      fatal?: boolean;
    };
    try {
      parsed = JSON.parse(String(message.line ?? ''));
    } catch {
      return;
    }
    if (!parsed) return;
    if (parsed.session != null && parsed.session !== this.session) return;
    if (parsed.type === 'result') {
      this.cbs.onResult({ text: String(parsed.text ?? ''), final: !!parsed.final });
    } else if (parsed.type === 'error') {
      this.cbs.onError({
        code: parsed.code,
        message: String(parsed.message ?? 'Speech recognition failed'),
        fatal: !!parsed.fatal,
      });
      if (parsed.fatal) {
        const cbs = this.cbs;
        this.cbs = null;
        cbs?.onEnd();
      }
    }
  }

  private fail(message: string) {
    this.failed = message;
    for (const call of this.calls.values()) call.reject(new Error(message));
    this.calls.clear();
    const cbs = this.cbs;
    this.cbs = null;
    cbs?.onError({ message, fatal: true });
    cbs?.onEnd();
    try {
      this.worker?.terminate();
    } catch {
      /* already gone */
    }
    this.worker = null;
  }

  private call(op: string, extra: Record<string, unknown> = {}, transfer: Transferable[] = []): Promise<unknown> {
    if (this.failed) return Promise.reject(new Error(this.failed));
    let worker: Worker;
    try {
      worker = this.ensure();
    } catch (error) {
      return Promise.reject(error);
    }
    const id = this.nextCall++;
    return new Promise((resolve, reject) => {
      this.calls.set(id, { resolve, reject });
      worker.postMessage({ type: 'call', id, op, ...extra }, transfer);
    });
  }

  async languages(): Promise<string[]> {
    const value = await this.call('languages');
    return Array.isArray(value) ? value.map(String) : [];
  }

  async load(model: ArrayBuffer, vad: ArrayBuffer): Promise<void> {
    await this.call('load', { model, vad }, [model, vad]);
  }

  start(lang: string, callbacks: WhisperCallbacks): void {
    this.cbs = callbacks;
    this.epoch += 1;
    this.session += 1;
    const worker = this.ensure();
    worker.postMessage({
      type: 'start',
      epoch: this.epoch,
      json: JSON.stringify({ lang, session: this.session }),
    });
  }

  push(pcm: Int16Array): void {
    if (!this.worker || !this.cbs || !pcm.length) return;
    this.worker.postMessage({ type: 'audio', epoch: this.epoch, pcm }, [pcm.buffer]);
  }

  reset(): void {
    if (!this.worker) return;
    this.epoch += 1;
    this.worker.postMessage({ type: 'reset', epoch: this.epoch });
  }

  stop(): void {
    this.cbs = null;
    if (!this.worker) return;
    this.epoch += 1;
    this.worker.postMessage({ type: 'stop', epoch: this.epoch });
  }

  terminate(): void {
    this.cbs = null;
    const worker = this.worker;
    this.worker = null;
    try {
      worker?.terminate();
    } catch {
      /* already gone */
    }
    for (const call of this.calls.values()) call.reject(new Error('Speech worker stopped'));
    this.calls.clear();
  }
}
