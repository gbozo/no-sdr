// ============================================================
// Transcript cleanup — remove model/tokenizer artifacts
// ============================================================
// Parakeet's vocabulary carries special tokens that are not words:
//   <unk> (id 0), <pad>, <blk> (the transducer blank), <s>/<s>, and a family of
//   <|...|> control tags (language codes, <|audioseparator|>, ...).
// Whisper writes annotations in brackets and music notes; its C++ session
// (whisper_core.cpp cleanTranscript) already removes those, but the notes can
// slip through Parakeet. Strip the artifacts here so nothing reaches the
// transcript, translation or speech synthesis.

const SPECIAL_TOKENS = new Set(['<unk>', '<pad>', '<blk>', '<s>', '</s>']);

/** A single vocabulary token that should never be shown as text. */
export const isSpecialToken = (token: string): boolean => {
  const trimmed = token.trim();
  return SPECIAL_TOKENS.has(trimmed) || (trimmed.startsWith('<|') && trimmed.endsWith('|>'));
};

/** Remove special tokens, control tags, music notes and replacement chars. */
export function cleanTranscriptText(text: string): string {
  return text
    .replace(/<\|[^|>]*\|>/g, ' ')
    .replace(/<\/?(?:unk|pad|blk|s)>/gi, ' ')
    .replace(/[\u2669-\u266F]/g, ' ')
    .replace(/\uFFFD/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}
