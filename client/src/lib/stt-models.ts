// ============================================================
// Speech-to-Text model catalog and engine routing
// ============================================================
// Two engines, both running entirely in the browser:
//   whisper  — whisper.cpp WASM (ka9q build), Tiny and Base
//   parakeet — NVIDIA Parakeet v3 via parakeet.js, int8 encoder on WASM
// Audio never leaves the device.

import { WHISPER_MODELS } from './whisper.js';

export type SttEngineId = 'whisper' | 'parakeet';

export interface SttModelSpec {
  id: string;
  engine: SttEngineId;
  label: string;
  /** Download size in bytes. */
  size: number;
  /** BCP-47 recognition languages, or 'whisper' to ask the worker for its list. */
  languages: 'whisper' | readonly string[];
}

// 25 European languages (NVIDIA Parakeet TDT 0.6B v3).
const PARAKEET_LANGUAGES = [
  'bg', 'hr', 'cs', 'da', 'nl', 'en', 'et', 'fi', 'fr', 'de', 'el', 'hu', 'it',
  'lv', 'lt', 'mt', 'pl', 'pt', 'ro', 'sk', 'sl', 'es', 'sv', 'ru', 'uk',
] as const;

export const STT_MODELS: SttModelSpec[] = [
  {
    id: 'parakeet-v3',
    engine: 'parakeet',
    label: 'Parakeet v3',
    // int8 encoder (652 MB) + fp32 TDT decoder (73 MB) + preprocessor.
    size: 730_000_000,
    languages: PARAKEET_LANGUAGES,
  },
  ...WHISPER_MODELS.map((model): SttModelSpec => ({
    id: model.id,
    engine: 'whisper',
    label: model.label,
    size: model.size,
    languages: 'whisper',
  })),
];

export const sttModelSpec = (id: string): SttModelSpec =>
  STT_MODELS.find(model => model.id === id) ?? STT_MODELS[0];

/** Display label for a language tag, via Intl where the tag is known. */
export const languageName = (tag: string): string => {
  if (!tag || tag === 'auto') return 'Auto detect';
  try {
    return new Intl.DisplayNames(['en'], { type: 'language' }).of(tag) ?? tag.toUpperCase();
  } catch {
    return tag.toUpperCase();
  }
};
