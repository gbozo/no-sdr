// ============================================================
// Parakeet v3 — browser WASM engine (worker client)
// ============================================================
// The model and the OnnxRuntime sessions live in a module worker
// (../workers/parakeet-worker.ts); the encoder runs int8 on WASM and the TDT
// decoder in fp32. This side forwards audio and the worker's transcript events.

export interface ParakeetHandlers {
  onProgress?(progress: { received: number; total: number; file?: string }): void;
  onStatus?(message: string): void;
  onResult?(result: { text: string; final: boolean; rtf?: number }): void;
  onLag?(seconds: number | null): void;
  onError?(error: { message: string; fatal: boolean }): void;
  onEnd?(): void;
}

type WorkerMessage =
  | { type: 'status'; message: string }
  | { type: 'progress'; received: number; total: number; file?: string }
  | { type: 'ready' }
  | { type: 'lag'; seconds: number | null }
  | { type: 'result'; text: string; final: boolean; rtf?: number }
  | { type: 'error'; message: string; fatal: boolean }
  | { type: 'end' };

// A model load that stops reporting progress for this long is treated as hung.
const LOAD_IDLE_TIMEOUT_MS = 90_000;
const LOAD_WATCHDOG_MS = 10_000;

export class ParakeetClient {
  private worker: Worker | null = null;
  private handlers: ParakeetHandlers = {};
  private loaded = false;
  private loading: Promise<void> | null = null;
  private pending: { resolve: () => void; reject: (error: Error) => void } | null = null;
  private activityAt = 0;
  private watchdog: ReturnType<typeof setInterval> | null = null;

  use(handlers: ParakeetHandlers): void {
    this.handlers = handlers;
  }

  isLoaded(): boolean {
    return this.loaded;
  }

  private ensure(): Worker {
    if (this.worker) return this.worker;
    const worker = new Worker(
      new URL('../workers/parakeet-worker.ts', import.meta.url),
      { type: 'module' },
    );
    worker.onmessage = (event: MessageEvent<WorkerMessage>) => this.handle(event.data);
    worker.onerror = (event) => {
      const message = event.message || 'The Parakeet worker crashed.';
      this.rejectPending(new Error(message));
      this.handlers.onError?.({ message, fatal: true });
      this.handlers.onEnd?.();
      this.worker?.terminate();
      this.worker = null;
      this.loaded = false;
    };
    this.worker = worker;
    return worker;
  }

  private markActivity(): void {
    this.activityAt = Date.now();
  }

  private startWatchdog(): void {
    this.stopWatchdog();
    this.markActivity();
    this.watchdog = setInterval(() => {
      if (!this.loading) {
        this.stopWatchdog();
        return;
      }
      if (Date.now() - this.activityAt < LOAD_IDLE_TIMEOUT_MS) return;
      this.stopWatchdog();
      this.terminate();
      this.handlers.onError?.({
        message: 'Parakeet stopped responding while loading. Press Start again.',
        fatal: true,
      });
    }, LOAD_WATCHDOG_MS);
  }

  private stopWatchdog(): void {
    if (this.watchdog === null) return;
    clearInterval(this.watchdog);
    this.watchdog = null;
  }

  private handle(message: WorkerMessage): void {
    switch (message.type) {
      case 'status':
        this.markActivity();
        this.handlers.onStatus?.(message.message);
        break;
      case 'progress':
        this.markActivity();
        this.handlers.onProgress?.({ received: message.received, total: message.total, file: message.file });
        break;
      case 'ready':
        this.stopWatchdog();
        this.loaded = true;
        this.pending?.resolve();
        this.pending = null;
        break;
      case 'lag':
        this.handlers.onLag?.(message.seconds);
        break;
      case 'result':
        this.handlers.onResult?.({ text: message.text, final: message.final, rtf: message.rtf });
        break;
      case 'error':
        if (!this.loaded) {
          this.stopWatchdog();
          this.rejectPending(new Error(message.message));
        }
        this.handlers.onError?.({ message: message.message, fatal: message.fatal });
        break;
      case 'end':
        this.handlers.onEnd?.();
        break;
    }
  }

  private rejectPending(error: Error): void {
    const pending = this.pending;
    this.pending = null;
    pending?.reject(error);
  }

  /** Download/initialise the model; resolves when the sessions are ready. */
  load(): Promise<void> {
    if (this.loaded) return Promise.resolve();
    if (this.loading) return this.loading;
    const worker = this.ensure();
    this.startWatchdog();
    this.loading = new Promise<void>((resolve, reject) => {
      this.pending = { resolve, reject };
      worker.postMessage({ type: 'load' });
    }).finally(() => {
      this.loading = null;
      this.stopWatchdog();
    });
    return this.loading;
  }

  start(language: string): void {
    this.ensure().postMessage({ type: 'start', language });
  }

  push(pcm: Float32Array): void {
    if (!this.worker || !pcm.length) return;
    this.worker.postMessage({ type: 'pcm', pcm }, [pcm.buffer]);
  }

  stop(): void {
    this.worker?.postMessage({ type: 'stop' });
  }

  reset(): void {
    this.worker?.postMessage({ type: 'reset' });
  }

  terminate(): void {
    this.stopWatchdog();
    this.worker?.terminate();
    this.worker = null;
    this.loaded = false;
    this.loading = null;
    this.rejectPending(new Error('Parakeet stopped.'));
  }
}
