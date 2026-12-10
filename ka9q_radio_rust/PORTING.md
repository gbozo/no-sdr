# Porting map: C → Rust

The reference C tree is the upstream `ka9q-radio` sources.  This document
tracks where each subsystem lives in the Rust port and what remains.

## Core daemon

| C file(s) | Rust module | Notes |
|-----------|-------------|-------|
| `main.c` | `src/bin/radiod.rs`, `src/radiod.rs` | Argument parsing, signal handling, daemon loop |
| `radio.c` | `src/channel.rs`, `src/radiod.rs` | Channel creation, tuning, command/status plumbing |
| `modes.c`, `defaults.h`, `share/presets.conf` | `src/modes.rs`, `data/presets.conf` | Preset tables, defaults, sample-rate rounding |
| `filter.c`, `filter.h` | `src/dsp/filter.rs` | Shared forward FFT and per-channel bin-select/IFFT |
| `fft-gen.c` | `src/bin/fft_gen.rs` | Plans/benchmarks filter FFT sizes |
| `window.c` | `src/dsp/window.rs` | All window functions, Kaiser I0 |
| `nco.h`, `sincospi*.c` | `src/dsp/nco.rs` | 64-bit phase accumulator, mixdown/chirp |
| `pll.c` | `src/dsp/pll.rs` | Second-order loop with limits |
| `iir.c` | `src/dsp/iir.rs` | Lowpass, notch, DC block, Goertzel |
| `n0.c` | `src/dsp/noise.rs` | 10th-percentile noise estimator |
| `linear.c` | `src/demod/linear.rs` | AM/DSB/SSB/CW/IQ, AGC, PLL, squelch |
| `fm.c` | `src/demod/fm.rs` | NBFM/PM, threshold extension, CTCSS |
| `wfm.c` | `src/demod/wfm.rs` | Pilot recovery, stereo matrix, de-emphasis |
| `rdsd.c` (decoder) | `src/demod/rds.rs` | 57 kHz BPSK, biphase, BCH sync, groups 0A/2A/4A |
| `spectrum.c` | `src/demod/spectrum.rs` | Windowed FFT averaging, byte bins |
| `radio_status.c` | `src/status.rs` | TLV encode/decode |
| `decode_status.c` | `src/status.rs` (`ChannelStatus::apply`) | Status consumer |
| `multicast.c` | `src/multicast.rs` | SO_REUSEADDR/PORT, TTL, TOS, SSM |
| `rtp.c`, `rtp.h` | `src/rtp.rs` | Payload table, headers, RTCP, μ-law/A-law, Opus rates |
| `audio.c` | `src/audio.rs`, `src/netaudio.rs` | PCM/Opus formatting, stream reception |
| `opusd.c` | `src/bin/opusd.rs` | PCM → Opus transcoder |

## Front ends

| C driver | Rust |
|----------|------|
| `sig_gen.c` | `src/frontend/sig_gen.rs` (noise, carriers, FM/AM modulation) |
| IQ file (not upstream) | `src/frontend/file.rs` (WAV/raw) |
| `rtl_tcp` (not upstream) | `src/frontend/rtl_tcp.rs` |
| `rtlsdr.c` | `src/frontend/librtlsdr.rs` (runtime `dlopen`) |
| `soapy.c` | `src/frontend/soapy.rs` (runtime `dlopen`) |
| `airspy*.c`, `hackrf.c`, `hydrasdr.c`, `bladerf.c`, `fobos.c`, `lime.c`, `pluto.c`, `sdrplay.c`, `rx888.c`, `funcube.c`, `elad.c` | Native drivers reused from `serverrs` via `frontend/native.rs`; BladeRF/Funcube still fall back to SoapySDR |

## User programs

| C program | Rust | Status |
|-----------|------|--------|
| `control` | `src/bin/control.rs` | Tune, mode, filters, squelch, gain, encoding, interactive mode |
| `monitor` | `src/bin/monitor.rs` | WAV/stdout/`--exec` player |
| `pcmrecord` | `src/bin/pcmrecord.rs` | WAV/Ogg Opus/stdout/exec |
| `pcmcat` | `src/bin/pcmcat.rs` | stdout/exec |
| `pcmsend` | `src/bin/pcmsend.rs` | WAV → RTP |
| `opussend` | `src/bin/opussend.rs` | WAV → Opus RTP |
| `metadump` | `src/bin/metadump.rs` | Raw and decoded status |
| `powers` | `src/bin/powers.rs` | CSV |
| `tune` | `src/bin/tune.rs` | One-shot |
| `fft-gen` | `src/bin/fft_gen.rs` | Benchmarks and `fft.log` |
| band configs | `config/bands/*.conf`, `scripts/gen_band_configs.py` | 160 m through 70 cm, generated from one table |
| `ctcss` | `src/bin/ctcss.rs` | Tone generator/detector |
| `wait-for-lan` | `src/bin/wait_for_lan.rs` | Interface/multicast readiness |
| `aprs`, `aprsfeed`, `packetd` | `src/ax25.rs`, `src/afsk.rs`, corresponding bins | 1200 baud AFSK, HDLC, AX.25 and APRS position/status parsing |
| `cwd` | — | CW/Morse decoder not yet ported |
| `jt-decoded`, `wd-record` | `src/bin/decoderd.rs` | Native FT8/FT4/FST4/Q65/JT65/JT9/WSPR/MSK144 decoding from PCM RTP; helper aliases are not needed |
| `rdsd`, `stereod` | — | RDS/stereo DSP exists inside `radiod`; standalone daemons are not needed for the native path |
| `pcmspawn` | covered by `pcmcat --exec` / `pcmrecord --exec` | Functional equivalent |

`pcmrecord --ogg` muxes the exact RTP Opus payloads into Ogg Opus
(`OpusHead`/`OpusTags`, 48 kHz granule positions, `.opus` names and
segmentation).  Non-Opus streams still use the decoded-WAV path, which keeps
the SDR Console `auxi` chunk.  A pre-skip of zero is used because a live
capture starts mid-stream; some validators warn about a low pre-skip.

## Wire compatibility

Everything on the wire is intentionally compatible:

* RTP payload types and encodings (`rtp.c` table reproduced in `rtp.rs`).
* RTCP SR/RR/SDES/BYE.
* TLV status/command packets, including zero-length integer compression,
  extended lengths, socket encoding (6/18 bytes), and optional `COMMAND_TAG`.
* Frequency/sampling values are exchanged as floating-point bit patterns in
  big-endian order, exactly like `encode_float`/`encode_double`.
* Opus always uses the 48 kHz virtual clock and PT 111.

## Known gaps / next steps

1. **Threaded channels.**  Implemented in `src/pipeline.rs`, mirroring
   `demod_thread`/`run_fft`: a front-end reader thread, `fft-threads`
   forward-FFT workers, a shared completed-input ring (`ring` slots, per-slot
   job numbers, condvar wakeups and drop accounting), and one worker thread
   per channel with its own command queue.  `radiod` itself only creates and
   reaps channels and handles front-end commands.  CPU affinity/priority
   (`sched.c` `affinity`/`prio`) is the remaining scheduling difference.
2. **Wideband spectrum algorithm.**  Implemented: `SPECT_DEMOD`/
   `SPECT2_DEMOD` read the shared front-end FFT directly (`SpectrumDemod::
   process_input`) and report a full-span bin vector.
3. **Native vendor drivers.**  Implemented for RTL-SDR, Airspy, Airspy HF+,
   HackRF, HydraSDR, ELAD, RX-888, Pluto, SDRplay, Lime and Fobos by reusing
   the pure-Rust drivers from the `serverrs` crate (`frontend/native.rs`).
   BladeRF and Funcube still use the SoapySDR path.
4. **Aux decoders.**  APRS/AX.25 and Bell 202 AFSK are native (`ax25.rs`,
   `afsk.rs`, `packetd`, `aprs`, `aprsfeed`).  The WSJT family is native via
   `decoderd` and `mfsk-core`, and `radiod` can run a decoder on any channel
   with `decoder = ft8` (etc.).  ADS-B/AIS/VDL2/HFDL/ISM/NAVTEX/SSTV/WEFAX
   are native workers (`rawdecoders.rs`) fed from the raw front-end stream;
   results are persisted in `decoder-db` and published as JSON on
   `decoder-data`.
5. **FFTW wisdom parity.**  Implemented as a rustfft plan cache keyed by FFT
   size, with `prewarm()` and `prewarm_from_file()` reading `cfN` lines from a
   wisdom file.  `radiod` pre-warms the shared input and every channel output
   size at startup.
6. **WAV sample-rate conversion.**  `pcmsend --rate` now resamples with the
   shared `LinearResampler`, and `opussend` already resamples to 48 kHz.
7. **Decimation parity.**  `FilterInput` now uses the exact C geometry
   `M = L / (overlap - 1) + 1`, `N = L + M - 1` (no "round up to a nice FFT
   size"), so `N / L = overlap / (overlap - 1)` and each rounded output rate is
   an exact number of output bins.  `filter2` is implemented as the same
   secondary fast-convolution stage as `set_channel_filter()` in radio.c, and
   the WFM composite filter bank (L+R, pilot, L-R, RDS → 48 kHz) replaces the
   old boxcar decimator.
