# Speech-to-Text engines

The STT panel (`client/src/components/SpeechToText.tsx`) drives two engines.
Both run in a worker on the listener's machine; audio never leaves the device.

| Engine | Models | Runtime | Status |
| --- | --- | --- | --- |
| `whisper` | Tiny, Base | whisper.cpp WASM (`client/public/whisper/`), single thread | Shipping, the fallback |
| `parakeet` | Parakeet v3 (25 European languages) | [parakeet.js](https://github.com/ysdede/parakeet.js) + OnnxRuntime Web, int8 encoder on WASM + fp32 TDT decoder | Shipping |

The catalog lives in `client/src/lib/stt-models.ts`.

## Whisper (Tiny / Base)

- whisper.cpp compiled to WASM, models downloaded once into IndexedDB
  (`node-sdr-whisper`) by `client/src/lib/whisper.ts`.
- Runs single-threaded: Tiny is real-time, Base is borderline on continuous
  talk and falls behind on long utterances on this class of machine.
- Models no longer offered (e.g. Small) are deleted from IndexedDB by
  `installedModelIds()`.

## Parakeet v3 (int8)

- Model: `ysdede/parakeet-tdt-0.6b-v3-onnx`, downloaded and cached by
  parakeet.js in `parakeet-cache-db` (IndexedDB). About **730 MB**: int8 encoder
  (652 MB), fp32 TDT decoder (73 MB), preprocessor.
- **WASM only.** The encoder is int8 and runs on the WASM backend; there is no
  WebGPU path. OnnxRuntime's loader could not fit the 1.24 GB fp16 encoder in
  its 32-bit heap on the machines we tested, so that attempt (and its 1.24 GB
  cache entry) was removed; the worker prunes stale `.fp16.` objects from the
  parakeet cache on load.
- Parakeet is an utterance model: audio is segmented by a small energy VAD
  (20 ms frames, 0.35 s end silence, 15 s max utterance) and each utterance is
  transcribed independently. Continuous state would drift into another
  language and ramble.
- Measured on the development machine (Chrome, Windows, AMD RDNA4): **RTF
  ~3.0–3.7** on Greek talk radio, so it lags real time and drops utterances
  under sustained speech. It is a quality/language-coverage option, not the
  real-time default.
- Language: auto-detected per utterance; the panel's language selection only
  sets the translation/TTS source.

## Shared behaviour

- **Release on Stop.** Stop terminates the engine worker, so its WASM heap,
  sessions and buffers are freed. The model stays in browser storage and the
  next Start reloads it (a few seconds for Parakeet int8). Internal restarts
  (language/translate changes) keep the worker alive.
- **Language detection / translation / speech** are engine-agnostic: the
  catalog supplies each engine's language list, the browser language detector
  fills in the label when Whisper has not voted, and on-device translation/TTS
  operate on settled text.
- **Non-Latin word spacing.** parakeet.js's tokenizer removed spaces before
  `[^\w\s]`, and JavaScript's `\w` is ASCII-only, so Greek/Cyrillic/Arabic lost
  their word spaces. The worker replaces the model's `decode` with a
  Unicode-aware variant (`\p{L}\p{N}` lookahead) in `patchTokenizer`.
- **Language selection persistence.** The select binds `selected` per option and
  the Whisper language list is not reloaded when its worker is recreated, so
  Start/Stop no longer resets the dropdown to Auto detect.
- **Persisted selections.** The model (`node-sdr:whisperModel`), recognition
  language (`node-sdr:whisperLang`), translate target (`node-sdr:whisperTranslate`)
  and Speak toggle are kept in localStorage and restored on load. A saved
  recognition language that the newly selected engine does not offer is reset
  to Auto detect and persisted; a saved model that this build no longer offers
  falls back to Tiny.
- **Translate targets.** After “Translate: off”, the dropdown lists the
  browser's preferred languages (from `navigator.languages`, normalised and
  deduplicated, in preference order) under a **Browser** group, then the rest of
  the engine's language list under **All languages**. Browser languages outside
  the engine's recognition list are still offered as translation targets.
- **Special tokens.** Parakeet's vocabulary carries `<unk>` (id 0), `<pad>`,
  `<blk>` (the blank) and a family of `<|...|>` control tags (language codes,
  `<|audioseparator|>`), plus music-note glyphs. The worker skips the special
  tokens during decode and both the worker and the panel pass text through
  `cleanTranscriptText` (`client/src/lib/transcript.ts`), which removes any that
  survive, along with U+FFFD. `<unk>` in particular means the int8 model could
  not resolve that piece (noise, rare/non-vocabulary word); stripping it keeps
  the transcript, translation and TTS clean without pretending the word was
  heard. Whisper's C++ session already removes bracketed annotations
  (`[Music]`, `(laughs)`, `*sigh*`) and music notes, so those never reach the
  panel either.
- **Read-aloud marker.** With Speak on, the transcript row currently being read
  by `speechSynthesis` is highlighted (accent left border and tinted row,
  tooltip “Being read aloud”). The marker follows the utterance `start`/`end`
  events, so queued lines advance it one at a time; turning Speak off, Clear and
  retune cancel the reading and clear it.
- **Lag indicator.** While listening on Parakeet, the workspace header shows
  `lag <time>`: the live audio received since the end of the last utterance that
  produced text, so it measures how far the transcript trails the receiver.
  Green below 1 s, amber below 5 s, red above; it disappears on Stop and after a
  retune. Whisper's session does not expose the same audio position, so the
  indicator stays hidden for that engine.
- **Load watchdog.** A Parakeet load with no progress for 90 s is terminated and
  reported instead of hanging the panel.

## Licences

Whisper (MIT) / whisper.cpp (MIT); Parakeet v3 (CC-BY-4.0, NVIDIA);
parakeet.js (MIT). Attribution for the CC-BY-4.0 Parakeet model is recorded here.
