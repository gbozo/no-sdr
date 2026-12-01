// ============================================================
// On-device translation for Speech to Text
// ============================================================
// Uses Chrome's built-in Translator API (the same browser path as
// ka9q_ubersdr): the model runs on the device, so the transcript never leaves
// the browser. Only settled lines are translated; the live line is rewritten
// too often to queue through a translator.

export interface TranslationPair {
  source: string;
  target: string;
}

interface TranslatorMonitor {
  addEventListener(type: 'downloadprogress', listener: (event: { loaded: number }) => void): void;
}

interface CreatedTranslator {
  translate(text: string): Promise<string> | string;
  destroy?(): void;
}

interface TranslatorApi {
  create(options: {
    sourceLanguage: string;
    targetLanguage: string;
    monitor?: (monitor: TranslatorMonitor) => void;
  }): Promise<CreatedTranslator>;
}

export interface TranslatorLike {
  translate(text: string): Promise<string>;
  destroy?(): void;
}

const api = (): TranslatorApi | undefined | null =>
  (window as unknown as { Translator?: TranslatorApi }).Translator;

export function translatorSupported(): boolean {
  try {
    return typeof api()?.create === 'function';
  } catch {
    return false;
  }
}

/** A Whisper/local language code as a Translator API language tag. */
export function translatorTag(code: string): string {
  const raw = String(code || '').trim();
  if (!raw) return '';
  const [lang, region] = raw.split(/[-_]/);
  const primary = lang.toLowerCase();
  if (primary === 'zh' && region && /^(tw|hk|mo)$/i.test(region)) return 'zh-Hant';
  if (primary === 'no') return 'nb';
  return primary;
}

export function translationPair(source: string, target: string): TranslationPair | null {
  const from = translatorTag(source);
  const to = translatorTag(target);
  if (!from || !to || from === to) return null;
  return { source: from, target: to };
}

export function translationErrorReason(error: unknown): string {
  const name = (error as { name?: string } | null)?.name;
  if (name === 'NotAllowedError') {
    return 'The browser needs a click before it can download a translation model — press Start again.';
  }
  if (name === 'NotSupportedError') return 'This language pair is not supported by on-device translation.';
  if (name === 'QuotaExceededError') return 'The line was too long to translate.';
  if (name === 'OperationError' || name === 'NetworkError') return 'The translation model could not be loaded.';
  return error instanceof Error ? error.message : String(error);
}

/**
 * Open a translator. Call this from the Start click where possible: Chrome may
 * require a user gesture before downloading a translation model.
 */
export async function openTranslator(
  pair: TranslationPair,
  onProgress?: (fraction: number) => void,
): Promise<TranslatorLike> {
  const translatorApi = api();
  if (!translatorApi?.create) throw new Error('On-device translation is not available in this browser.');

  const translator = await translatorApi.create({
    sourceLanguage: pair.source,
    targetLanguage: pair.target,
    monitor(monitor) {
      if (!onProgress || !monitor || typeof monitor.addEventListener !== 'function') return;
      monitor.addEventListener('downloadprogress', (event) => {
        onProgress(Math.max(0, Math.min(1, Number(event?.loaded) || 0)));
      });
    },
  });

  return {
    translate: async (text: string) => String(await translator.translate(text)),
    destroy: () => {
      try {
        translator.destroy?.();
      } catch {
        /* already gone */
      }
    },
  };
}
