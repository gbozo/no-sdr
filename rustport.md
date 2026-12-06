# Rust port tracking (`serverrs`)

Port of the original Go backend to Rust, wire-compatible with the existing
SolidJS client (`client/src/shared/protocol.ts`). The Go backend (`serverng/`)
has been removed from this branch; `serverrs/` is now the only server.

Target: `serverrs/` Cargo crate, binary `serverrs` (same HTTP/WS API + binary
protocol as before).

## Current status (2.21.1)

- Rust backend is feature-complete for the existing client: FFT/IQ streaming,
  ADPCM/deflate/Opus codecs, all demodulators, RDS (incl. group 4A clock),
  WebSocket manager, admin/REST API, band plan, bookmarks, music recognition,
  IQ recording, history and SPA serving.
- Dongle sources: `demo`, `rtl_tcp`, `airspy_tcp`/`hfp_tcp`/`rsp_tcp`
  (rtl_tcp-compatible), and **local USB `rtlsdr`** (feature `rtlsdr`).
  Local RTL2838/R820T hardware verified: streaming, FFT, Opus WFM, RDS,
  profile switch, MW direct sampling, stop/start.
- Features: `opus` (server-side audio), `rtlsdr` (native direct USB via
  `nusb`, no librtlsdr/libusb), `bias-t` (bias-T GPIO support), `hackrf`
  (native HackRF), `airspy` (native Airspy R2/Mini), `airspyhf` (native
  Airspy HF+), `hydrasdr` (native HydraSDR RFOne), `elad` (native ELAD FDM)
  `rx888` (native RX-888 Mk2), `pluto` (PlutoSDR over IIOD), `sdrplay`
  (SDRplay RSP via the vendor API service), `lime` (LimeSDR via LimeSuite) and
  `fobos` (RigExpert Fobos via libfobos), `decoders` (background
  FT8/FT4/FT2/FST4/Q65/JT65/JT9 via `mfsk-core`), `adsb` (raw-IQ 1090 MHz), `ais` (marine VHF), `vdl2`
  (VHF datalink), `hfdl` (ARINC 635 HF datalink), `aprs` (VHF AX.25),
  `navtex` (SITOR-B), `ism` (868 MHz sensors/meters), `packet` (AX.25
  1200/9600 packet), `wefax` (HF weather fax), `sstv` (slow-scan TV) and
  `hell` (Hellschreiber raster), `text` (Olivia/THOR/FSQ/PSK31/RTTY) and
  `meteor` (MSK144/FSK441), `wspr` (WSPR), `pi4` (PI4 beacons), `js8`
  (JS8Call messaging) and `time` (DCF77/ALS162 time signals) are **default
  features**. The three vendor drivers load their
  library at runtime; no SDK is needed to build.
  The `bias-t` feature decides whether the GPIO path is compiled in; the
  dongle's `biasT` setting still decides whether it is energized. Use `--no-default-features` to build without optional
  dependencies. Every release artifact, including macOS and Windows, uses
  `--all-features`.
- CI: `.github/workflows/rust-binaries.yml` builds Linux amd64 v1-v4, Linux
  arm64 Cortex-A53/A72/A76, macOS arm64/Intel, Windows 11 and portable release
  archives. `docker/Dockerfile.rust` builds the multi-CPU Alpine image.
- Latest published release: `v2.21.1`. Native USB reliability: the bulk
  endpoint is now armed only after the profile's startup command batch, and
  endpoint-resetting commands (direct sampling) quiesce the queue first — an
  HF/MW profile first in the list used to reset the endpoint under 16 armed
  transfers, which stalled in a loop on older hosts until the dongle
  watchdog restarted it. Stall recovery is bounded (10) with an actionable
  error, the USB link speed is logged and warned about, `source.settings`
  `transfers`/`transferKib` are honoured, and a claim fallback covers
  pre-4.6 kernels whose `USBDEVFS_DISCONNECT_CLAIM` is missing. Gain is
  resolved once (profile > dongle > auto), shares one routine between start
  and profile switch (the switch used to skip the digital AGC), rounds
  instead of truncating, and the native driver logs the snapped hardware
  step (23.0 dB requested -> 22.9 dB on an R820T). Client: decoder Admin
  pickers keep their selection and show stored modes that are not in the
  catalog; ADS-B/AIS/VDL2/HFDL tables update in place instead of rebuilding
  every row twice a second. CI: the release job now generates a portable
  `SHA256SUMS` and a separate `SHA256SUMS.desktop` (the old duplicate name
  failed the v2.21.0 release job).
- Previous release: `v2.21.0`. Tiered (segmented) waterfall: the
  server keeps one octave fold ladder per dongle (1..=8 tiers, auto-sized from
  `fftSize/effectiveTileBins`), encodes only the tiles a client's viewport
  overlaps, and folds them once per frame; frames carry a V1 `verFlags` byte
  plus a 6-byte tier/tile block on the existing FFT/history messages. Clients
  stitch and crop strips, request a screen-sized view from the first frame
  (including the full span), and re-request on resize or on a
  `waterfall_refresh` event (admin config change, dongle restart or manual
  trigger). New config keys `waterfallTileBins`, `waterfallTileHistoryFrames`
  and `waterfallTierCount` are validated and editable from the admin page.
  Measured on an rtl_tcp dongle at 16384 bins: 55.9 KB/s legacy vs 6.7-9.0
  KB/s tiled. Also fixes a whole-server deadlock in the waterfall-view
  handler, bounds tiered history memory and folds each tier once per frame.
- Previous release: `v2.20.0`. Background decoder history: curated
  mode catalog and admin CRUD, per-decoder retention with 30-minute
  maintenance purges, SQLite history/summary/modes APIs filtered by the
  configured decoders, rolling-snapshot dedupe for VDL2/HFDL/ISM, and a client
  History panel with merged live/persisted FT8-family decodes plus ADS-B/AIS
  entity history. Admin: OpenStreetMap receiver location with Nominatim
  address search, click-to-pin and draggable marker, and an OpenWeatherMap API
  key setting for the future cloud/weather overlay. The existing display-only
  `server.location` text is unchanged.
- Previous release: `v2.19.0`. Decoder workspace: foreground decoders
  report their exact RF window, live status and slot summaries; the client
  draws the handled band, dial, decode markers, slot countdown and micro
  tuning; an opt-in `0x0E` zoom spectrum is tapped from the mfsk/JS8 channel
  (no second decimator); JS8 gains the FT8-style scope; decode rows expose
  FEC/CRC/confidence stats. The foreground channel time contract is now
  nanoseconds for every decoder family, and startup slot boundaries are padded
  so the first FT8/FT4/JS8/meteor slot is not lost. Adds a full-path FT8
  channel regression test.
- Release before that: `v2.18.0`. Client: compact controls with a single-line
  control box and a 9px minimum type floor across classes, canvas labels and
  maps; admin header branded NO-SDR. Desktop: app/product renamed NO-SDR with
  a one-time migration of the legacy NO(DE)-SDR user-data folder.
- Release before that: `v2.17.0`. Client: client-side signal identifier
  using full-span FFT plus a secondary 300 kHz raw-IQ WebSocket, ranked decoder
  candidates with confidence and direct Open actions; WEFAX invalid-subcarrier
  warnings, recent-chart history and row diagnostics. Admin: `identifyEnabled`
  switch hides/closes the identifier client-side. Server: RAW mode now honours
  1–300 kHz IQ bandwidth; WEFAX event regression coverage.
- Earlier release: `v2.16.0`. Client: Signal Analysis workspace
  (zoom, markers, channel power, AM/AMS carrier analysis, drift, exports),
  per-decoder reference cards with typical frequencies and waterfall previews,
  station identity in the header, responsive decoder picker, and progressive
  Adaptive NR. Server: dongle-rate capping, full decoder bookmark-mode mapping
  (including `fax`/`sitorb`/`rtty450` aliases), and bookmark implementation
  coverage for every decoder.
- Earlier release: `v2.15.0`. It completes the requested decoder
  suite with HFDL, APRS, NAVTEX, ISM, AX.25 packet, WEFAX, SSTV,
  Hellschreiber, Olivia/THOR/FSQ, PSK31/RTTY, MSK144/FSK441, FST4/Q65,
  JT65/JT9, WSPR/PI4, JS8, DCF77 and ALS162 — all with
  foreground/background operation, WebSocket result transport, SQLite history
  and dedicated client panels. The previous release, `v2.14.0`, was a
  noise-reduction and filter overhaul: corrected WDSP LMS constants, a mapped
  noise-blanker threshold restore, a one-sided SSB passband, a rate-scaled
  pre-filter blanker, a decimating FIR for WFM stereo, polyphase client
  upsampling, selectable 50/75 µs FM de-emphasis and auto hi-blend.
  `v2.13.0` added ADS-B, ACARS, VDL2 and AIS; `v2.12.0` added Electron
  desktop packages and the expanded native/vendor SDR driver set.
- Release `v2.11.0-rust` (prerelease): portable archives + multi-arch image
  `ghcr.io/gbozo/no-sdr:2.11.0-rust`. The Docker workflow also publishes a
  rolling `latest-rust` tag.

## Ground rules

- Do not change the client protocol. Existing client must work unmodified.
- No commits unless explicitly requested.
- Real-hardware test (USB RTL-SDR) happens only after user provides a dongle —
  **ask the user first**.

## Milestones

- [x] Branch `rustport` created
- [x] Cargo crate scaffold + dependencies
- [x] `config` (YAML/JSON, defaults, validation, ConfigVersion)
- [x] `codec` (ADPCM, FFT quantize/delta, deflate, opus feature stub)
- [x] `dsp` (FFT, windows, FFT processor, NCO, Butterworth, decimation,
      noise blanker, DC block, pipeline, fanout, IQ extractor)
- [x] `demod` (FM mono/stereo, AM, SSB, CW, SAM, C-QUAM, RDS)
- [x] `ws` (binary protocol, client, manager, rate limiting)
- [x] `dongle` (demo, rtl_tcp, local rtlsdr feature, manager, Opus pipeline,
      recorder, notifications, system stats)
- [x] `api` (router, admin, bandplan, identify/recognizer, bookmarks, static,
      system)
- [x] `history` (FFT waterfall ring buffer)
- [x] `main` wiring + graceful shutdown
- [x] `cargo test` unit tests mirroring Go tests
- [x] client end-to-end (in-app browser + raw WebSocket client) for demo,
      rtl_tcp and local USB sources
- [x] optional feature: `opus` (verified live: AUDIO_OPUS + RDS messages)
- [x] optional feature: `rtlsdr` (native nusb direct USB; no librtlsdr; hardware-verified on RTL2838/R820T)
- [x] real USB dongle hardware test

## Notes / compatibility decisions

- Wire formats copied 1:1 from the original Go backend (`serverng/internal/ws/protocol.go`, now removed).
- Deflate uses `flate2` with the `zlib-rs` backend; the quantized+delta
  streams are byte-identical to Go, and zlib-rs typically compresses slightly
  better than Go's `compress/flate`.
- YAML config uses the Go YAML key names (`defaultBandwidth`, `defaultMode`,
  `defaultTuneOffset`); JSON API uses the Go JSON tags (`bandwidth`, `mode`,
  `tuneOffset`). Conversion is done at the YAML boundary.
- Go quirk reproduced for parity: `applyDefaults` forces `enabled`/`autoStart`
  to `true` for every dongle after load.
- `opusComplexity` < 0 means "use 5" at load time; **0 is valid and selects
  the fastest encoder setting**.

## Build / run

```bash
cd serverrs
cargo test                                       # full default suite
cargo test --no-default-features                 # dependency-free stub build
cargo test --no-default-features --features opus # Opus-only build
cargo build --release                            # full binary (default features)
CONFIG_PATH=../config/config.yaml STATIC_DIR=../client/dist ./target/release/serverrs
```

npm helpers: `npm run test:rust`, `build:rust`, `build:rust:opus`,
`build:rust:full`, `start:rust`, `start:rust:demo`.

## Status log

- 2026-11-17: Per-client secondary FFT subscriptions. `decoder_scope` now
  scopes its frame to the decoder's actual bandwidth (instead of the wider
  display hint) and trims the tap to that span. New `analysis_scope`
  subscription feeds Signal Analysis from a separate FFT scoped to the
  demodulator bandwidth; the 2×/5×/10×/FULL span multipliers were removed.
  Decoder and analysis scopes are independent of each other and of the main
  full-span waterfall. New wire message `0x0F` (ANALYSIS_SCOPE, same body as
  `0x0E`). The secondary frame rate is a persisted client setting (1–24 fps,
  default 16) and the zoomed waterfall scrolls by one row per frame instead of
  repainting, removing black seams/flicker. Admin profile FFT-size choices now
  include 32768, 65536 and 131072 (the config validator already accepted
  131072).

- 2026-11-17: Reverted the tiered (segmented) waterfall introduced in
  v2.21.0 back to the legacy single full-span FFT frame. The tiled path lost
  spectrum/tuning/waterfall alignment when zoomed and did not expose which
  bins were in use. Removed the per-dongle octave fold ladder, tile
  encoders/history, V1 tiled framers (`0x11` + tier/tile block), the
  `waterfall_view` command, `waterfall_refresh` event, and the
  `waterfallTileBins`/`waterfallTileHistoryFrames`/`waterfallTierCount`
  config keys. Clients again receive every FFT bin on every frame and zoom
  client-side.

- 2026-11-17: Version 2.21.1. Native rtlsdr reliability and gain diagnostics: startup command batch applied before the endpoint is armed (rtl_tcp order), direct-sampling changes cancel/drain the bulk queue first, bounded stall recovery with an actionable error, USB link speed logged and checked against the sample rate, pre-4.6 kernel claim fallback, and `source.settings.transfers`/`transferKib` honoured. Gain resolves profile > dongle > auto through one shared routine (profile switches now re-apply the digital AGC), rounds tenths, and logs the snapped hardware step plus its origin. rtl_tcp logs commands at debug and reports the gain-table size rather than a bogus gain. Client: decoder admin pickers keep their selection (and show unknown stored modes), and ADS-B/AIS/VDL2/HFDL tables use positional rows so 2 Hz snapshots no longer rebuilt every row. CI: portable and desktop checksum manifests are distinct.
- 2026-11-16: Version 2.21.0. Tiered segmented waterfall. Per-dongle octave fold ladder (1..=8 tiers, auto from `fftSize`/`effectiveTileBins`), per-tile encoders and history rings allocated lazily with refcounts, V1 tiled framers for `0x01/0x04/0x08/0x0B/0x0D` (`verFlags = 0x11` + 6-byte tier/tile block), encode-once-per-`(tier,tile,codec)` broadcast, per-tile history prefill, hot ladder rebuild on admin edits and a `waterfall_refresh` meta event (config change, dongle restart, or manual trigger). Client stitches/crops tiles, validates tags against the advertised ladder, requests a screen-sized view from the first frame, re-requests on resize and refresh, and falls back to legacy frames for servers without the protocol. Config: `waterfallTileBins` (1024), `waterfallTileHistoryFrames` (256), `waterfallTierCount` (0 = auto), all admin-editable. Fixes a server-wide deadlock in `handle_waterfall_view`, ~4x tiered history memory reduction, single fold per frame per tier, tile refcount release on profile switch, and the Signal Analysis pane no longer leaves the waterfall zoom hijacked. Measured on a real rtl_tcp dongle at 16384 bins: 55.9 KB/s legacy vs 6.7-9.0 KB/s tiled.
- 2026-11-15: Version 2.20.0. Background decoder admin/history: curated mode catalog, decoder CRUD with immediate worker reload, per-decoder retention and 30-minute purges, SQLite history/summary/modes APIs with configured-decoder filtering and `includeUnconfigured` audit mode, VDL2/HFDL/ISM snapshot dedupe, client History panel with merged live/persisted tables, and ADS-B/AIS entity history. Admin: OpenStreetMap receiver location with Nominatim search/click/drag pin, plus an OpenWeatherMap API key setting for the future cloud overlay.
- 2026-11-15: Version 2.19.0. Foreground decoder scope and stats: exact window metadata, live status/slot events, opt-in `0x0E` zoom spectrum tapped from the mfsk/JS8 channel, FT8-style JS8 waterfall, decode markers, micro tuning, FEC/CRC/confidence columns and a full-path FT8 channel regression test. Fixes the foreground nanosecond/millisecond mismatch and pads startup slot boundaries for FT8/FT4/JS8/meteor.
- 2026-11-15: Version 2.18.0. UI compaction and readability: controls use a 0.5 line-height, all `text-[Npx]` sizes are raised by 1px and 7/8px text is lifted to a 9px floor (including canvas fonts and APRS map labels); admin header branded NO-SDR. Desktop app/product renamed NO-SDR, with a one-time migration of the legacy NO(DE)-SDR user-data directory.
- 2026-11-13: DCF77 (77.5 kHz amplitude pulse-width) and ALS162 (162 kHz phase-modulated) time-signal decoders added. Both share a 59-bit BCD/parity minute parser with CET/CEST, DST, leap-second, holiday and clock-change flags; raw-IQ envelope/phase receivers feed foreground/background workers and a dedicated time-signal panel.
- 2026-11-13: JT65 and JT9 weak-signal decoders added through mfsk-core's 60-second slot decoders, with the shared foreground/background worker, SQLite persistence and weak-signal decode table.
- 2026-11-13: FST4 and Q65 weak-signal decoders added. mfsk-core registry sub-modes (FST4-15…1800, Q65-15A…300A) map through the shared 12 kHz slot worker; the table reports text, RF/audio frequency, DT, SNR and slot period, with the same foreground/background and SQLite path as the other slotted modes.
- 2026-11-13: WSPR (120 s mfsk-core slots) and PI4 (one-minute 4-FSK beacon search, local adaptation of `sdroxide-digi`) added to the weak-signal workspace. WSPR rows show text/frequency/DT/SNR; PI4 rows add variant, fit and hard-error count.
- 2026-11-13: MSK144 and FSK441 meteor-scatter decoders added. MSK144 uses mfsk-core's 15 s sliding-window receiver at 12 kHz; FSK441 adapts `sdroxide-dsp`'s 11 025 Hz ping search with 15/30 s periods. Burst table shows time, text, RF, DT, SNR, duration and confidence; foreground/background operation.
- 2026-11-14: Version 2.17.0. Client-side signal identifier: captures full-span FFT and a short raw-IQ sample over a second WebSocket at 300 kHz, scores every supported decoder by frequency, occupied bandwidth, activity, burstiness, symmetry and spectral flatness, and offers direct Open actions. Excludes ADS-B/VDL2/AIS; packet is scored as a bursty narrowband candidate. Adds the `identifyEnabled` admin switch (default on) that hides the Identify controls and closes an open identifier. Server RAW mode now follows its 1–300 kHz bandwidth for the IQ sub-band. WEFAX adds invalid-subcarrier detection, a NO WEFAX SUBCARRIER state, recent-chart history and row diagnostics.
- 2026-11-14: Version 2.16.0. Added the Signal Analysis workspace (zoomed spectrum/waterfall, draggable A/B markers, measurement bandwidth, channel power/C/N, occupied bandwidth, AM/AMS carrier/sideband/sync-lock metrics, peak drift, activity/event log, trace averaging/min/max hold, history scrub, dBm calibration, CSV/PNG export), decoder reference cards with typical frequencies and illustrative waterfall previews, station identity header/meta, responsive decoder selection, progressive Adaptive NR strength, dongle-rate capping, and complete decoder bookmark-mode mapping.
- 2026-11-13: PSK31 and RTTY added to the text-mode decoder family. Local `sdroxide-dsp` PSK/RTTY receivers adapted; USB audio channel at 8 kHz, BPSK31 Varicode, RTTY Baudot with configurable baud/shift/AFC/reverse, streaming text and status (baud, shift, AFC, tone sense) in the shared text workspace.
- 2026-11-13: Hellschreiber decoder added. `sdroxide-dsp` HellRx/hell font adapted locally; USB audio channel at 12 kHz, Feld/Slow/X5/X9/FSK245/FSK105/Hell80 variants, print-sync/slant-aware dot raster, base64 column transport and a scrolling canvas panel; foreground/background operation.
- 2026-11-13: Olivia/THOR/FSQ text decoders added. `sdroxide-dsp` MFSK/Olivia/THOR/FSQ receivers and Varicode tables adapted locally; USB audio channel resampled to 8 kHz, configurable Olivia tones/bandwidth and THOR/FSQ baud, streamed text chunks and status; shared text workspace with running log and chunk table.
- 2026-11-13: SSTV decoder added. `sdroxide-dsp` SSTV receiver adapted locally; USB audio channel at 12 kHz, VIS auto-detection for Scottie/Martin/Robot/Wraase/PD modes, progressive RGB row transport, FSK callsign ID, mode/progress/signal status and a colour canvas with a 12-picture history; foreground/background operation.
- 2026-11-13: Weather fax (WEFAX) decoder added. `sdroxide-dsp` WefaxRx adapted locally; USB audio channel at 12 kHz, start/phasing/line/complete events, IOC 576/288, 60-240 LPM, slant trim, line-by-line base64 image transport and a canvas image viewer with receiver status; foreground/background operation.
- 2026-11-13: AX.25 PACKET decoder added. 1200 baud Bell 202 and 9600 baud G3RUH over an NBFM/48 kHz audio channel, `sdroxide-ax25` HDLC/FCS and packet codec, packet monitor table with raw-frame inspector. Select 9600 with `settings.baud: 9600`; foreground/background operation.
- 2026-11-13: ISM 868 MHz decoder added. Raw-IQ window to the native ISM lane, native weather/meter/home-automation families, device table with readings, channel plan/status, foreground/background operation, device table panel.
- 2026-12-06: ISM replaced with an in-tree native rtl_433 port. OOK pulse detector, PPM/PWM/PCM/Manchester slicers, bit buffer, CRC helpers, device registry; 20+ protocols across 315/433/868/915 MHz. No C or external ISM crate.
- 2026-11-13: NAVTEX decoder added. SITOR-B at 518/490/4209.5 kHz, 100 baud, 170 Hz shift, CCIR 476 with time-diversity FEC; USB audio path, ZCZC/NNNN framing with repeat replacement, message table and full-text panel, foreground and background.
- 2026-11-13: Version 2.15.0. Decoder suite completion: HFDL, APRS, NAVTEX, ISM, AX.25 packet, WEFAX, SSTV, Hellschreiber, Olivia/THOR/FSQ, PSK31/RTTY, MSK144/FSK441, FST4/Q65, JT65/JT9, WSPR/PI4, JS8, DCF77 and ALS162. Foreground/background workers, `MSG_DECODER` transport, SQLite history and decoder-specific client panels.
- 2026-11-13: JS8 decoder added. The JS8Call-derived 8-FSK protocol/varicode/frame/assembler layers are local to `serverrs/src/decoders/js8/`; the channel supports NORMAL/FAST/TURBO/SLOW speeds, directed/group message assembly, heard-station status and a message-table client panel.
- 2026-11-13: APRS decoder added. 1200 baud Bell 202 AX.25 on the regional VHF channel: NBFM/48 kHz audio path, local AFSK receiver, `sdroxide-ax25` HDLC/FCS and `sdroxide-aprs` information-field parser. Packet table plus Leaflet/OSM map for position reports; foreground/background, with events persisted through `decoder_messages`.
- 2026-11-13: Version 2.14.0. Noise-reduction and filter overhaul. Client: WDSP ANR/ANF constants restored (`den_mult` 6.25e-10, `lidx` ranges and +1/−3 ramp, 64-tap/16-delay auto-notch) — the old quartic leakage inverted the leak factor every sample and the "NR" added ~17 dB of gain; noise-blanker threshold now mapped when re-sent after a reconnect (sending the raw 0–1 level blanked every sample); polyphase windowed-sinc upsampling replaces linear interpolation for SSB/CW (−100 dB images vs −55 dB); selectable 50/75 µs FM de-emphasis; auto hi-blend that tracks signal level; dead spectral NR / audio NB code removed. Server: one-sided extractor bandwidth for USB/LSB (a 2400 Hz SSB request no longer halves the passband), sample-rate-scaled pre-filter noise blanker (2 ms average, 100 µs guard), decimating FIR for WFM stereo (proper 24–34 kHz rejection, cheaper than the old LPF+drop chain), block-form audio LPFs, `{cmd:'deemphasis'}` per-client de-emphasis, 0.45 anti-alias cutoff.
- 2026-11-13: Version 2.13.0. Digital decoder expansion: ADS-B raw-IQ decoder with aircraft table and Leaflet/OSM map (DC-blocked IQ, gated/ungated 1-bit CRC repair, aircraft entity persistence, `/api/decoder/aircraft`); ACARS/ARINC 618 VHF AM receiver and table; AIS vessel table + map with `decoder_entities` (kind `vessel`, `/api/decoder/vessels`); VDL Mode 2 message log + station table. Shared decoder worker gained raw-IQ channel kinds, per-profile sample-rate fixes, and bookmarks now capture/restore decoder modes. CPU: FFT transforms are rate-capped and DC-removed in the display path; decoder-only clients with audio off skip NCO/FIR/Opus; chunk-path allocations removed.
- 2026-11-12: Decoder subsystem extended with foreground per-client decoding (`{"cmd":"decoder","mode":"ft8"}`) and SQLite result persistence with `/api/decoder/messages` and `/api/decoder/stats`. Background decoder work remains the OpenWebRX-style path.
- 2026-11-12: Background decoder subsystem added (OpenWebRX-style). Each configured decoder gets a per-dongle `mfsk-core` IQ channelizer and UTC-aligned 12 kHz slot receiver; FT8, FT4 and FT2 decode results are broadcast as `MSG_DECODER`. Configured under top-level `decoders:` in `config/config.yaml`; see `docs/decoders.md`.
- 2026-11-12: Version 2.12.0. Electron desktop packages for Linux (AppImage/deb), macOS (dmg/zip) and Windows (NSIS/portable), alongside the portable server archives on the GitHub release. Adds native and runtime-loaded vendor SDR source expansion, admin device scanning and source controls.
- 2026-11-12: Electron desktop packaging for Linux (AppImage/deb), macOS (dmg/zip) and Windows (NSIS/portable). The app bundles the platform `serverrs`, client and default config; it starts the server on a free loopback port and keeps config/logs in the per-user data directory. Release CI builds each target alongside the portable server archives.
- 2026-11-12: SDRplay RSP, LimeSDR and RigExpert Fobos SDR sources added through the pinned sdroxide crates. All three vendor libraries are `dlopen`'d at runtime, so default builds need no SDK. Admin exposes LNA/IF gain, AGC, notches, antenna/tuner, Lime gain/channel/filter/calibration and Fobos port/gain/clock controls. Receive only; not yet hardware-tested.
- 2026-11-12: Admin device scan now enumerates RTL-SDR, HackRF, Airspy, Airspy HF+, HydraSDR, ELAD, RX-888, Pluto, SDRplay, LimeSDR and Fobos without opening a device, and fills the serial/index/address from the picker. Open-time settings now trigger a dongle reinit.
- 2026-11-12: PlutoSDR source added over the IIOD network protocol (RX gain, AGC, RF bandwidth, RX port, buffer size, 521 kSPS–5 MSPS). No USB/libusb/libiio; not yet hardware-tested.
- 2026-11-12: RX-888 Mk2 native USB source added (FX3 firmware upload, WOLA DDC, VGA/attenuator/PGA/dither, tuner gain/AGC, HF/VHF bias-T). Uses the extended `sdroxide-dsp` shim; not yet hardware-tested.
- 2026-11-12: ELAD FDM-DUO/S2/S1 native USB source added (attenuator/preselector, 192 kSPS–6.144 MSPS). Rate changes reopen the receiver; not yet hardware-tested.
- 2026-11-12: HydraSDR RFOne native USB source added (gain step/curve, LNA/Mixer AGC, three RF ports, DC block, 2.5–12 MSPS). Uses the pinned sdroxide crates; not yet hardware-tested.
- 2026-11-12: Airspy HF+ native USB source added (AGC/attenuator/LNA/host DSP/calibration, 192–912 kSPS). Uses the same pinned sdroxide crates; not yet hardware-tested.
- 2026-11-12: Airspy R2/Mini native USB source added (gain step/curve, LNA/Mixer AGC, DC block, 2.5–10 MSPS). Shares the pinned sdroxide driver set and `sdroxide-dsp` shim; not yet hardware-tested.
- 2026-11-12: HackRF One/Pro native USB source added. Uses pinned `sdroxide-hackrf` with a local `sdroxide-dsp` shim; HTTP admin exposes source type, serial, LNA/VGA/filter/RF-amp and HackRF sample rates. Not yet hardware-tested.
- 2026-11-12: Version 2.11.8. Rust-only branch: native nusb RTL-SDR driver, bias-T feature, Go backend removed. `main` is now the Rust backend and publishes the Docker `latest` tag; `oldgo` keeps the former Go branch.
- 2026-11-12: Go backend (`serverng/`), its Docker image/workflow and Go npm scripts removed from the branch. `serverrs/` is now the only server; docs and package scripts are Rust-only.
- 2026-11-07: branch created; Go backend surveyed; Rust crate scaffolded.
- 2026-11-07: config, codec and dsp modules ported; `cargo test` green
  (41 tests). Cargo registry had to use `CARGO_HOME=$HOME/.cargo` because
  `/usr/local/cargo/registry` is not writable.
- 2026-11-07: demod completed (FM mono/stereo, AM, SSB, CW, SAM, C-QUAM, RDS).
  FM stereo output verified numerically against the Go implementation with a
  temporary parity test (identical to f32 precision). `cargo test` green
  (63 tests).
- 2026-11-07: `ws` completed (protocol pack/unpack, client state machine,
  bounded drop-oldest write queue, manager with welcome/command/broadcast/
  unsubscribe, stale checker, per-IP rate limiter, axum upgrade handler).
  Includes a real WebSocket end-to-end test (welcome + subscribe + broadcast +
  disconnect). `cargo test` green (87 tests).
- 2026-11-07: `history`, `dongle`, `api` and `main` ported. Demo-mode smoke
  test passes: `/health`, `/api/status`, `/api/dongles`, `/api/capabilities`,
  `/api/bandplan`, admin login/check/clients/system-info, and a live WebSocket
  session receiving welcome META + FFT_COMPRESSED + IQ frames. `cargo test`
  green (98 tests).
- 2026-11-07: API/main verification complete. SPA fallback now returns 200 for
  client-side routes; bandplan weekly refresh tolerates duplicate upstream JSON
  keys (Go behavior). Identify token issue/consume verified end-to-end with the
  Opus PCM snapshot. Opus feature build tested live against the demo source.
  `cargo test` green (105 tests). Warnings clean.
- 2026-11-07: npm scripts added: `build:rust`, `build:rust:opus`,
  `build:rust:full`, `test:rust`, `start:rust`, `start:rust:demo`.
- 2026-11-07: Real-radio verification via `rtl_tcp` at 192.168.1.3:1234 using
  the in-app browser. Confirmed: live spectrum + waterfall, stereo FM with
  server-side Opus audio (RMS ~0.23, AudioContext running at 48 kHz), RDS
  decoding (PI/PTY), tuning/offset changes, and the admin UI (login, SDR
  devices, monitor with live client/stream state). Side-by-side with the Go
  backend, FFT output rate is identical (~19 fps for bursty 16 KiB rtl_tcp
  reads at fftFps=60), confirming this is existing behavior rather than a port
  regression. `cargo test` still green (105 tests).

## FFT compression review (2026-11-07)

- Quantization (`compress_fft`), delta encoding, and the `deflate-floor`
  noise-floor pipeline were compared byte-for-byte against Go using 293 real
  FFT frames captured from the rtl_tcp receiver. The quantized+delta streams are
  **identical**; only the deflate backend differed.
- The original `flate2` default backend (`miniz_oxide`) produced ~2–3% larger
  frames than Go's `compress/flate`. Switched `flate2` to the `zlib-rs` backend
  (pure Rust, no C dependency), which now matches or slightly beats Go:
  - Go (live): deflate 8696 B/frame, floor 8565 B/frame
  - Rust + zlib-rs: deflate 8853 B/frame, floor 8579 B/frame (same signal)
  - Offline 293-frame set: Go 10312 / 9719 B; Rust (zlib-rs) 9874 / 9643 B
- Measured compression ratios vs raw Float32 (bins × 4 B):
  - FM broadcast, 16k FFT: deflate ~7.4–7.5:1, deflate-floor ~7.5:1
  - Aviation, 8k FFT: ~8.2:1
  - Shortwave, 4k FFT: ~10.0:1
- `deflate-floor` gains are small by design: it clamps only bins below the
  5th-percentile noise floor (matches the Go and original Node implementation).
  On quiet bands most of the gain already comes from delta+deflate.
- ADPCM is 4:1 on Int16 IQ/FFT samples (≈8:1 versus raw Float32), so ~8.2 KB
  per 16k FFT frame — it is compressed, not raw.
- 2026-11-07: FFT codec-switch polish. Server flushes queued FFT frames when a
  client changes `fftCodec` (and on profile switch). Client now drops FFT
  frames whose type does not match the selected codec before byte accounting/
  rendering, and resets FFT bandwidth stats on switch, so the compression panel
  stops showing the previous codec immediately. Remaining latency is only the
  kernel/socket backlog of already-written old-codec frames (a few seconds
  after a long high-bandwidth run); new frames render as soon as they arrive.
- 2026-11-07: Fixed two pre-existing client TypeScript errors (`spectrum.ts`
  paused draw returned undefined; `WaterfallDisplay.tsx` called a 0-arg
  handler with an event). `npm run typecheck --workspace=client` is clean.
- 2026-11-08: Replaced the hand-written radix-4 FFT with `rustfft` 6 while
  keeping the `Fft` API (`new`/`size`/`transform`) and unnormalised forward-DSF
  convention. Micro-benchmark (native release, i3-9100): n=8192 ours 218.9 us vs
  rustfft 11.8 us (18.5x); n=16384 ours 528.2 us vs rustfft 29.0 us (18.2x).
  Live server CPU with one Opus client dropped from ~31% to ~19-25% of one core;
  FFT compression ratio unchanged within noise (9.7 -> 9.9:1) and audio/waterfall
  verified working. `rustfft` performs runtime SIMD dispatch, so portable builds
  benefit too.
- 2026-11-08: Restored the two client TypeScript fixes (spectrum paused draw
  returns false; WaterfallDisplay calls the 0-arg handleMouseLeave without an
  event). `npm run typecheck --workspace=client` clean, client rebuilt.
- 2026-11-08: Further FFT-processor optimisation. Split the DC-shift/magnitude
  loop into two contiguous halves (removes the per-bin `(i+half)&mask` wrap),
  and fused the EMA averaging write into the same pass (removed a full 32 KiB
  copy per frame). Micro-benchmark at 293 chunks/s: 75.4 us/chunk (2.21% core)
  -> 49.9 us/chunk (1.46% core), a 34% reduction; rustfft itself is 11.8 us of
  that. Compression ratio unchanged (9.9:1) and live audio/waterfall verified.
- 2026-11-08: IQ-extraction optimisation inspired by sdroxide's techniques
  (independently reimplemented; sdroxide is GPL-3.0-or-later. The project has
  since moved to GPL-3.0-or-later, but these kernels remain our own code):
  * NCO: replaced the 4096-entry sine/cosine table + per-sample interpolation
    with an f64 block phasor recurrence (8 precomputed lanes per block),
    phase-continuous across retunes and renormalised every 65536 samples.
  * Decimator: replaced per-phase circular delay lines and per-tap modulo
    branches with a contiguous input history and a symmetric-prototype dot
    product using 8 independent accumulators (SIMD-friendly, delay-aligned with
    the old output phase). Output length/phase preserved.
  * Micro-benchmark (native, 2.4 MSPS, factor 10, 257 taps): 15.57% -> 1.98% of
    one core (7.9x). Live server CPU with one Opus client dropped from ~23% to
    ~10-13%. FFT 9.9:1 and IQ 23.7:1 unchanged; audio/waterfall verified.
  * sdroxide's half-band cascade was evaluated but not adopted: for a 10x
    decimation the single-stage prototype FIR is cheaper; half-bands pay off at
    large factors (their 16 Msps front end).
- 2026-11-08: `SimpleFir::process_batch` (used by FM stereo's two 51-tap
  low-passes) now lays history + block out contiguously and uses 8 independent
  accumulators; sample-at-a-time `process` keeps the circular buffer. Benchmark
  per 51-tap FIR: 9.36% -> 2.01% of one core at 2.4 MSPS (at the actual 240 kHz
  demod rate that is ~10x less). Live server CPU with one Opus client:
  ~10-13% -> ~7%. Audio/waterfall/ratios unchanged (9.9:1, 23.7:1).
- 2026-11-08: sdroxide review, remaining items:
  * RDS: theirs adds burst error correction, clock-time (MJD) and richer
    group coverage; ours matches Go. CPU cost is negligible, so this is a
    robustness/feature trade-off, not a performance one.
  * Interpolators: theirs uses rubato septic polynomial resampling; our Opus
    path still uses linear interpolation for SSB/CW upsampling. Quality upgrade
    possible at audio rate (cheap), not yet implemented.
  * Noise floor: their per-region median (bit-pattern select_nth) could replace
    the global 5th-percentile clamp in `deflate-floor`. Offline on 293 captured
    16k frames: global 5% = 10.25 KB/frame, region-64 30th pct = 8.87 KB (-13%),
    region-64 median = 7.06 KB (-31%), at the cost of flattening more weak bins.
    Not applied; current behaviour matches Go.
- 2026-11-08: Added a band-limited integer interpolator (`dsp::Interpolator`)
  for the Opus pipeline's SSB/CW 24k/12k -> 48k upsampling: zero-stuffing plus
  a Blackman-Harris windowed-sinc polyphase FIR, gain-compensated and processed
  with 8 accumulators. Linear interpolation remains as a fallback for
  non-integer ratios. Unit tests cover rate/tone preservation and chunk
  equivalence; USB and WFM paths verified live with no client errors.
- 2026-11-08: RDS robustness. Block sync now corrects every 1- and 2-bit
  error burst during tracking using a syndrome->burst table (52 patterns),
  replacing the single-bit-only correction. Acquisition still requires a clean
  offset word, which avoids false sync on noise. Test asserts the table recovers
  every single bit and every adjacent pair for arbitrary blocks. Live RDS still
  decodes (PS/PTY/PI verified). Not ported from sdroxide: clock-time group 4A
  (MJD date) and its wider group coverage.
- 2026-11-08: RDS group 4A (clock time) implemented server-side: MJD ->
  calendar date, UTC hour/minute and signed half-hour offset, exposed as
  `clock` in the RDS JSON. The client formats it as
  `YYYY-MM-DD HH:MM UTC±HH:MM` and shows it in the RDS overlay. Unit test
  decodes MJD 51544 + 12:34 + UTC+02:00. Live stations tested did not emit 4A
  during the check, so the display path is exercised by the unit test only for
  now.
- 2026-11-08: Front-end IQ correction (inspired by sdroxide's iqcorrect,
  independently implemented): per-dongle optional `iqCorrection` applies a
  leaky-mean DC blocker (10 Hz corner) plus the adaptive orthogonalise/normalise
  imbalance loop (16k-sample blocks, 0.35 s time constant, alpha/gain clamps,
  implausible-block rejection) to the raw device stream before recording/FFT/
  client pipelines. Enabled for the test dongle in config.yaml. Live CPU with
  one Opus client unchanged at ~7%; audio, RDS and FFT/IQ ratios verified
  (9.9:1 / 23.7:1). Unit tests cover DC removal, convergence direction and
  reset.
- 2026-11-08: Packaging for CI-only builds (no local Docker builds). Added
  `docker/Dockerfile.rust` + `docker/entrypoint-rust.sh`: amd64 builds x86-64
  v1..v4, arm64 builds Cortex-A53/A72/A76; the entrypoint detects AVX-512/AVX2/
  SSE4.2 or the aarch64 CPU part and execs the best binary. Runtime is Alpine
  with the client dist, config and bookmarks baked in; Opus is built statically
  by audiopus-sys (cmake in the builder). Added
  `.github/workflows/rust-binaries.yml` (Linux amd64/arm64 + macOS arm64/Intel
  artifacts, release attachment) and `.github/workflows/docker-publish.yml`
  (GHCR `no-sdr`, linux/amd64 + linux/arm64) triggered by release/manual.
- 2026-11-08: Version bump to 2.11.0 (`package.json`, client, `serverrs`
  Cargo package, WS `SERVER_VERSION`). Release packaging added:
  `packaging/package.sh` builds portable archives (binary, web client,
  config, bookmarks, LICENSE, launcher scripts, README) for Linux amd64
  v1..v4, Linux arm64 Cortex-A53/A72/A76, macOS arm64/Intel and Windows
  amd64, plus `SHA256SUMS`. The `Rust Binaries` workflow now builds the
  client, packages these archives and attaches them on release. The Rust
  Docker workflow publishes the same GHCR repository with semver
  `-rust` tags only (e.g. `2.11.0-rust`) and never `latest`; the Go Docker
  workflow skips `-rust` release tags so `latest` stays with the main-branch
  Go server.
- 2026-11-08: Released `v2.11.0-rust` (prerelease so it never becomes the
  repository's "Latest"). Rust Binaries CI built and attached ten portable
  archives (Linux amd64 v1-v4, Linux arm64 Cortex-A53/A72/A76, macOS
  arm64/Intel, Windows amd64) plus SHA256SUMS. Docker published
  `ghcr.io/gbozo/no-sdr:2.11.0-rust` as a linux/amd64 + linux/arm64 manifest
  (no `latest`). The Alpine image builds against musl, needs
  `CMAKE_POLICY_VERSION_MINIMUM=3.5` for vendored Opus, and uses per-arch
  cargo cache IDs to avoid buildx cache races. Go Docker publishing is skipped
  for `-rust` release tags so the Go image keeps `latest`.
- 2026-11-08: Status-bar bandwidth now reports the **server-wide total** for
  all connected clients instead of the local client's inbound rate. The Rust
  WebSocket write loop counts every payload byte into a manager-wide atomic
  counter; the 2-second `server_stats` META message includes
  `wsBytesPerSec`, and the client prefers it for the footer meter and
  sparkline (falling back to local counting when absent, e.g. Go backend).
- 2026-11-08: Direct USB RTL-SDR support implemented and hardware-tested.
  New `serverrs/src/dongle/rtlsdr.rs` (feature `rtlsdr`) wraps librtlsdr:
  serial/index selection, enumeration for `/api/admin/devices`, synchronous
  16 KiB reads on a blocking thread, command channel for frequency, sample
  rate, gain/gain-mode, PPM, AGC, direct sampling and offset tuning. The
  configured dongle now uses `type: local`. Verified on an RTL2838/R820T:
  device opens, FFT/waterfall and IQ streams run, server-side Opus WFM audio
  decodes, RDS syncs (`PI:AE6D`, PTY), profile switches reconfigure the tuner,
  MW direct-sampling mode enables/disables cleanly, and stop/start reopens the
  device. `cargo test --features "opus rtlsdr"`: 114 passed. Caveat: the
  `rtl-sdr` 0.1 crate does not expose bias-T, so `biasT` is accepted but not
  applied yet; offset-tuning is ignored by the R820T (librtlsdr returns
  InvalidParam, harmless).
- 2026-11-12: Local USB RTL-SDR no longer links librtlsdr. The `rtlsdr`
  feature now selects a native RTL2832U + R82xx driver in
  `serverrs/src/dongle/rtlsdr/`, built on `nusb` (pure Rust USB). Adapted from
  sdroxide's GPL-3.0 driver, which transcribes osmocom librtlsdr. This adds
  bias-T, ppm correction, Blog V4/R828D support and direct sampling without
  any libusb/librtlsdr package or DLL, and makes the feature buildable on
  macOS and Windows. CI/Docker no longer install `librtlsdr-dev`/`libusb`.
  A new `bias-t` feature gates the GPIO write and is enabled by default;
  build with `--no-default-features --features rtlsdr` for a binary that
  cannot put DC on the feedline. Offset tuning remains unsupported by the
  R82xx hardware. Verified on an
  RTL2838/R820T: enumeration, open, 100 MHz and 433.92 MHz tuner streaming,
  14.074 MHz via direct sampling (Q-ADC), return to the tuner, FFT frames and
  IQ frames through the WebSocket server, and clean shutdown.
- 2026-11-08: `opus` and `rtlsdr` are now **default Cargo features**.
  `cargo build`/`cargo test` therefore produce the full-featured backend on
  systems with libopus. CI/Docker use explicit
  `--no-default-features --features "opus rtlsdr"` on Linux so the defaults
  cannot silently change the build.
- 2026-11-08: CI build caching. Native binary jobs now use sccache (GitHub
  Actions backend) plus cargo registry/cache restore, so the four amd64
  microarchitecture builds and repeat runs reuse compiled dependencies.
  The Docker workflow no longer emulates arm64 under QEMU: amd64 and arm64
  are built on native runners (`ubuntu-latest`, `ubuntu-24.04-arm`) with
  separate GHA layer cache scopes, then the two digests are merged into one
  multi-arch manifest.
- 2026-11-08: Hot-path performance pass (no protocol/API/config changes).
  Added `serverrs/examples/bench.rs`, a dependency-free best-of-5 microbenchmark
  harness (`cargo run --release --example bench`). Re-reviewed sdroxide and
  adopted its runtime-SIMD pattern: the same portable loop is compiled again
  under `#[target_feature(enable = "avx2,fma")]` / AVX-512 and selected once per
  block, so portable release binaries still use wide registers. Added
  `dsp/simd.rs`, explicit AVX2+FMA kernels for the complex decimator dot
  (taps duplicated to match interleaved `re,im`) and the real 51-tap stereo FIR,
  and SIMD dispatch for the NCO block mixer. Removed per-chunk allocations:
  `IqExtractor::process_into` plus in-place NCO/Butterworth and reusable scratch;
  `OpusPipeline` reuses complex/PCM/rate buffers, avoids the WFM stereo clone and
  the per-sample modulo in the capture ring; `FmStereoDemod` reuses its PLL/FIR
  work buffers and `FmMonoDemod::process_into` feeds the composite without a
  copy. Fused the IQ-correction DC + imbalance loops and replaced a per-bin
  division in FFT frame averaging with a reciprocal.
  Microbenchmarks (generic x86-64 release, i3-9100, best of 5):
  decimator 2.4M /10 / 257 taps 78.7 -> 23.1 us per 16 KiB chunk (3.4x);
  IQ extractor 2.4M -> 240k 136.5 -> 60-66 us/chunk (2.1x, ~4.7% -> ~1.9% core);
  2.4M -> 48k 80.6 -> 42 us (1.9x); 51-tap FIR batch 50.7 -> 32-34 us;
  FM stereo 241 -> 205-212 us per 20 ms; Opus WFM pipeline 373 -> 328-341 us
  per 20 ms; IQ correction 35.5 -> 29-30 us per chunk; FFT unchanged
  (~36 us/chunk @8192, ~1.1% core). A `-C target-cpu=native` build measured
  within noise of the runtime-dispatched generic build.
  Live RTL2838/R820T, one Opus WFM client at 100.6 MHz: ~10.2% of one core
  (server_stats average; 10.5% measured externally), 277 FFT frames and 583
  Opus packets over 35 s (34.98 s audio), RDS sync messages present, no client
  errors. The same test on HEAD 6272daf measured 12.3% average (~17% lower after
  the pass). Four concurrent clients: 22.95% of one core, each receiving
  19.9-20.0 s of audio per 20 s. Client pipelines still run sequentially on the
  dongle task; parallelising them is the next step for >8 clients.
  `cargo test` and `cargo test --no-default-features` remain 114/114 green.

- 2026-11-08: Version bump to 2.11.2 and release `v2.11.2-rust` (prerelease):
  portable archives and the multi-CPU Docker image ship the hot-path
  performance pass (SIMD dispatch, allocation-free extractor/Opus path).

- 2026-11-08: Fixed the 2.11.2 WFM regression: the AVX2 complex decimator dot
  folded the real/imaginary lanes together with `hadd`, corrupting the sub-band
  (noise + faint audio). Replaced it with a movehl reduction and added an
  AVX2-vs-portable test over 31/32/33/257 taps. Admin UI now drops back to the
  login form with "Session expired" on a 401 instead of only reporting
  "not authenticated" (in-memory sessions do not survive a server restart).
  Version bump to 2.11.3.

- 2026-11-08: Admin dongle source switch (rtl_tcp -> local) could make the
  immediate `/api/admin/dongles` follow-up return the proxy's 502 page while
  the process stayed healthy: `reinit_dongle` performed the blocking USB
  open on a tokio worker and stopped the old source with an immediate abort.
  Local open and device enumeration now run under `spawn_blocking`, stop
  signals cancellation and awaits the task (2 s) before closing, and the admin
  UI retries transient 5xx from the dongle list. Version bump to 2.11.4.

- 2026-11-08: Follow-up on the admin source-switch stall: moving only the USB
  open was not enough on hosts where the waterfall history allocation is
  expensive. `start_dongle` now also builds the rustfft plan, deflate encoders
  and the 1024-frame FFT history under `spawn_blocking`, and reinit logs its
  elapsed time. The admin UI retries `/api/admin/session` on transient 5xx so a
  proxy 502 during reinit no longer logs the user out, and retries
  `/api/admin/dongles` for up to ~4.5 s. Version bump to 2.11.5.

- 2026-11-09: AM adjacent-channel selectivity. Added a 191-tap linear-phase IF
  FIR to `AmDemod`, ahead of the envelope detector, with cutoff 0.6× bandwidth
  (3.6 kHz for the default 6 kHz AM) and cascaded with the extractor's
  8th-order Butterworth. Synthetic two-station test: at 5 kHz offset and a
  +28 dB interferer, interferer/desired audio drops from +0.5 dB to -20 dB;
  4 kHz remains limited by the interferer's lower sideband overlapping the
  audio passband. Cost ~0.15% of one core per AM client at 48 kHz.
  Also fixed OpusPipeline bandwidth propagation: pipelines were created with
  bandwidth 0 and the manager only forwarded mode bandwidth to the extractor,
  so server-side demod audio/IF filters stayed off until the client sent a
  separate bandwidth command. Creation, mode changes and profile switches now
  call `set_bandwidth`. `cargo test --no-default-features`: 119 passed.

- 2026-11-11: Local USB RTL-SDR lifecycle and admin/runtime fixes. `DeviceGuard`
  now closes the librtlsdr handle only when the last `Arc` is dropped, after
  the blocking `read_sync` loop returns; `run_dongle` waits for the source
  future after cancellation. This fixes a reproducible SIGSEGV in
  `rtlsdr_set_sample_rate` (and malloc heap corruption) during rapid
  stop/start: 100 cycles now pass. Per-dongle start generations prevent an
  older rtl_tcp retry loop from reporting "already running" and overwriting a
  newer successful local start with `state=error`. The admin API now reports
  runtime state in the Devices UI (RUNNING/STOPPED/DISABLED, client count,
  Start/Stop disabled/in-flight states, silent 3 s refresh). Hardware options
  (gain, PPM, direct sampling, bias-T, RTL AGC, offset tuning) are pushed to a
  running dongle through the command channel without reopening USB, and a zero
  gain now explicitly selects automatic tuner gain (both backends). Digital
  AGC was verified end-to-end from the WS IQ stream (RMS 450 on → 74 off →
  455 on); profile DC removal drops IQ mean from −260 to −14 LSB. Profile
  switching now also applies `preFilterNb`/threshold to existing client
  pipelines instead of leaving the previous profile's blanker latched, with an
  extractor impulse regression test (peak 3036 → 1699). Version bump to
  2.11.7 (`package.json`, client, Cargo package).
