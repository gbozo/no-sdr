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

// Short samples make the detector guess. A line shorter than this is ignored
// and the previous result is kept; the caller feeds several lines where it can.
const MIN_SAMPLE = 4;
// Below this the label would flap between languages on noise and music.
const MIN_CONFIDENCE = 0.4;
// Tags that name no language, matching Whisper's own "und" handling.
const NO_LANGUAGE = new Set(['', 'und', 'unknown', 'mul', 'zxx']);

// SAFETY: the LanguageDetector API is not in TypeScript's DOM lib yet, so the
// window property is declared here and its shape checked (a callable create)
// before any call is made.
const api = (): LanguageDetectorApi | undefined | null =>
  (window as unknown as { LanguageDetector?: LanguageDetectorApi }).LanguageDetector;

let detector: CreatedDetector | null = null;
let detectorPromise: Promise<CreatedDetector | null> | null = null;
let broken = false;
// Bumped by destroy so a creation that finishes afterwards cannot turn into a
// detector nobody owns (or keeps the model alive after the panel released it).
let generation = 0;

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

  const epoch = generation;
  detectorPromise = languageDetector.create().then(
    (created) => {
      if (epoch !== generation) {
        try {
          created.destroy?.();
        } catch {
          /* already gone */
        }
        return null;
      }
      detector = created;
      detectorPromise = null;
      return created;
    },
    () => {
      if (epoch === generation) {
        detectorPromise = null;
        broken = true;
      }
      return null;
    },
  );
  return detectorPromise;
}

/** Return a normalized primary language tag for the text, or null. */
export async function detectSpokenLanguage(text: string): Promise<string | null> {
  const sample = text.replace(/\s+/g, ' ').trim();
  // Too little text is mostly guessing; leave the previous result in place.
  if (sample.length < MIN_SAMPLE || broken) return null;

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
    if (!best || best.confidence < MIN_CONFIDENCE) return null;
    const tag = translatorTag(best.detectedLanguage);
    if (NO_LANGUAGE.has(tag.toLowerCase())) return null;
    return tag;
  } catch {
    return null;
  }
}

/** Release the detector model when the STT session ends. */
export function destroyLanguageDetector(): void {
  generation += 1;
  try {
    detector?.destroy?.();
  } catch {
    /* already gone */
  }
  detector = null;
  detectorPromise = null;
  broken = false;
}
