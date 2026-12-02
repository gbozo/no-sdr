// ============================================================
// On-device spoken-language detection for Speech to Text
// ============================================================
// Whisper auto-detects the language internally. This small wrapper uses
// Chrome's built-in LanguageDetector API on settled transcript text so the
// UI can name the detected language and use it as the translation/TTS source
// without sending any audio or text off the device.

import { translatorTag } from './translate.js';

export interface DetectedLanguage {
  detectedLanguage: string;
  confidence: number;
}

interface DetectorMonitor {
  addEventListener(type: 'downloadprogress', listener: (event: { loaded: number }) => void): void;
}

interface CreatedDetector {
  detect(text: string): Promise<DetectedLanguage[]> | DetectedLanguage[];
  destroy?(): void;
}

interface LanguageDetectorApi {
  create(options?: {
    monitor?: (monitor: DetectorMonitor) => void;
  }): Promise<CreatedDetector>;
}

const api = (): LanguageDetectorApi | undefined | null =>
  (window as unknown as { LanguageDetector?: LanguageDetectorApi }).LanguageDetector;

export function languageDetectorSupported(): boolean {
  try {
    return typeof api()?.create === 'function';
  } catch {
    return false;
  }
}

let detector: CreatedDetector | null = null;
let detectorPromise: Promise<CreatedDetector | null> | null = null;
let broken = false;

/**
 * Create the detector. Call from the Start click where possible, because the
 * browser may need a user gesture before downloading its detection model.
 */
export function prepareLanguageDetector(): Promise<CreatedDetector | null> {
  if (detector) return Promise.resolve(detector);
  if (detectorPromise) return detectorPromise;
  if (broken) return Promise.resolve(null);

  const languageDetector = api();
  if (!languageDetector?.create) return Promise.resolve(null);

  detectorPromise = languageDetector.create().then(
    (created) => {
      detector = created;
      detectorPromise = null;
      return created;
    },
    () => {
      detectorPromise = null;
      broken = true;
      return null;
    },
  );
  return detectorPromise;
}

/** Return a normalized primary language tag for the text, or null. */
export async function detectSpokenLanguage(text: string): Promise<string | null> {
  const sample = text.replace(/\s+/g, ' ').trim();
  // Too little text is mostly guessing; leave the previous result in place.
  if (sample.length < 4 || broken) return null;

  const created = await prepareLanguageDetector();
  if (!created) return null;

  try {
    const results = await created.detect(sample);
    let best: DetectedLanguage | null = null;
    for (const result of results ?? []) {
      const confidence = Number(result?.confidence);
      if (!Number.isFinite(confidence)) continue;
      if (!best || confidence > best.confidence) {
        best = { detectedLanguage: String(result.detectedLanguage || ''), confidence };
      }
    }
    if (!best || best.confidence < 0.4) return null;
    return translatorTag(best.detectedLanguage) || null;
  } catch {
    return null;
  }
}

/** Release the detector model when the STT session ends. */
export function destroyLanguageDetector(): void {
  try {
    detector?.destroy?.();
  } catch {
    /* already gone */
  }
  detector = null;
  detectorPromise = null;
  broken = false;
}
