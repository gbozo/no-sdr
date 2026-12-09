# ka9q_radio_rust — task log

## 2026-12-09 — parity audit fixes

### Found and fixed

- **N0 estimator was not the C algorithm.** It now selects at least 1000 bins
  around the channel's FFT shift, takes the 10th percentile, averages bins up
  to 1.5× that value, applies the exponential-distribution correction, uses the
  real/complex master-bin count, and smooths with
  `alpha = 1 - exp(-blocktime/0.2)`. Previously it averaged the whole
  spectrum with no correction.
- **Real front ends were 3 dB low.** `InputSpec.input_real` now applies C's
  `sqrt(2)` correction when the device delivers real samples. `NativeSource`
  also reports the configured `isreal` flag instead of always `false`.
- **WFM audio scaling was wrong.** The discriminator was multiplied by the
  sample rate and then headroom-scaled, causing hard clipping. It now stays in
  half-cycles/sample like `wfm.c` and uses
  `2 * headroom * composite_rate / |max_IF - min_IF|`; `foffset` and
  `peak_deviation` use the C 0.5 scaling.
- **WFM frequency offset was double-scaled / overwritten.** Removed the final
  overwrite and kept the smoothed 0.5-scaled value.
- **ISB was parsed but ignored.** `FilterOutput::isb` now implements C's LSB/USB
  I/Q unpacking; `filter2` (used by the ISB preset) sets it.
- **SSRC allocation differed from C.** Static channels now use
  `round(freq / 1000)` kHz, incrementing on collision, instead of a name hash.
- **`raster`, `freqN`, `except` and `toneN` were ignored.** Static sections now
  expand `raster`/`rasterN`, `freq`/`freqN`, apply `except`/`exceptN`, and take
  tones from `tone`/`pl`/`ctcss` suffixes like `process_section()`.
- **Output-rate rounding hardcoded overlap=5.** `from_section`, `SetSamprate`
  and `fft-gen` now use the configured overlap.
- **Channel sample rate above the front end was accepted.** It is now ignored
  and rounded down like `modes.c`.
- **Bin selection wrapped instead of zeroing outside the master spectrum.**
  Complex→complex selection now matches `filter.c` (zero out-of-range bins),
  which matters when interpolating.
- **RTP marker bit and continuous state.** Marker now marks the first packet
  after a silent period; demod restarts preserve RTP seq/timestamp, tag,
  packets, samples, lifetime and filter-drop counts.
- **Status gain and filter drops.** Status now reports the actual AGC/FM/WFM
  amplitude gain and the ring cursor's dropped-block count.
- **Aux command/status fixes:** setting `GAIN` now disables AGC, `PLL_BW` is
  absolute, `SHIFT` restarts the demod (the NCO lives there), `DELETE` works,
  radio frequency is absolute, and CW shift direction matches C.
- **FM SNR now uses the Rice-distribution amplitude-variance estimator** when
  the squelch is open, instead of always using the simple power/N0 estimate.
- **Linear PLL bandwidth** now honours `pll-bw` instead of a hardcoded 50 Hz.
- **S16 export** clamps to ±32767 (not -32768) like `import.h`.
- **Front-end RF gain/attenuation commands** (`RF_GAIN`, `RF_ATTEN`) are
  decoded and routed through the reader to `Source::set_gain` /
  `set_attenuation`, with the front-end status updated.
- **WFM power squelch** now uses the C hysteresis/tail sequencer
  (`bb_power/(n0*bw)-1`, open/close thresholds, tail) and reports
  `fm_snr` from the same estimate.
- **WFM pilot-presence mono/stereo switch** implemented: the pilot filter
  power selects 1 or 2 output channels, the RTP payload type is reallocated,
  and `DemodStats.output_channels` drives the packetiser/status.
- **Bounded FFT job queue** so multiple FFT workers cannot lap the ring.
- **`make_maddr` now matches C exactly**: FNV-1 (not FNV-1a) plus the
  239.0.0.0/24 and 239.128.0.0/24 alias avoidance.
- **RTCP sender reports**: `[global] rtcp = yes` starts a per-channel 1 s
  SR+SDES compound packet on port 5005, using the C CNAME/NAME/EMAIL/TOOL
  fields and GPS-based RTP timestamp.
- **SAP/SDP announcements**: `[global] sap = yes` sends an immediate and then
  5 s announcement to `224.2.127.254:9875`, matching the C SDP fields.
- **Thread priority**: `[global] prio = N` opts into SCHED_FIFO priority N
  (reader N+2, FFT N+1, channels N); failures fall back silently to normal
  scheduling.
- **CPU affinity**: `[global] affinity = yes` pins reader/FFT/channel threads
  round-robin across the process's online CPU set.
- **Spectrum control TLVs**: `RESOLUTION_BW`, `BIN_COUNT`, `CROSSOVER`,
  `WINDOW_TYPE`, `SPECTRUM_SHAPE`, `SPECTRUM_AVG` and `SPECTRUM_OVERLAP`
  are decoded and restart the spectrum channel; `bin-count`/`resolution-bw`
  work as config keys too.
- **Spectrum BIN_DATA units**: float bins are now linear power like
  `spectrum.c`; the 1-byte format converts with `base = power2dB(min)` and a
  1/256 dB step.
- **Wideband spectrum analysis**: an explicit `resolution-bw` above the
  crossover now selects a windowed `input_rate/rbw` FFT of the time-domain
  input instead of simple bin grouping.
- **Narrowband spectrum mode**: `resolution-bw <= crossover` now builds a
  downconverter at `~bin_count*rbw`, runs the channel filter, and produces
  windowed/averaged bins in C order with byte-spectrum rotation.
- **Spectrum setup/FFT parity**: narrowband FFT size uses C's `goodchoice`
  (2/3/5/7 plus at most one 11/13) and the block-rate/lcm output-rate
  constraint.  Wideband keeps a time-domain history ring, averages
  `spectrum-avg` overlapping windows from it, and uses the +3 dB real-input
  gain.
- **Status completeness**: channel packets now always include
  `OUTPUT_METADATA_PACKETS`, `OUTPUT_DATA_SOURCE_SOCKET` is populated from the
  actual RTP socket, and front-end IQ imbalance/phase are encoded when set.
- **RTP receiver accounting**: `AudioStream.drops` no longer accumulates the
  cumulative `RtpReceiver.drops` on every packet, and a new SSRC resets
  sequence/loss state.
- **First-LO commands sent to a channel** are routed to the front-end reader
  instead of being treated as a channel frequency change.
- **Linear/Doppler sweep**: `sweep-rate`, `sweep-start`, `sweep-duration` and
  `sweep-period` now shift the channel tuning per block using the job number,
  matching radio.c's block-start sweep formula.  The fine-tuning NCO also
  applies C's intra-block chirp (`0.5*slope` offset plus per-sample slope
  increment).
- **RTP packet sizing and queueing**: PCM/float/mu-law/A-law output is split
  at `BYTES_PER_PKT = 1440`; Opus uses legal frame sizes up to 120 ms.
  `buffer`/maxdelay queueing now matches `send_output()`: audio is held until
  a full packet is available or the queue is `buffer` blocks old. Silence
  advances the RTP timestamp without sending packets.
- **`control` front-end gain**: added `--rf-gain DB`, `--rf-atten DB` and
  interactive `rfgain`/`rfatten` commands, wired through `RF_GAIN`/`RF_ATTEN`.

### Remaining known differences

- Spectrum analysis matches the C control surface, `goodchoice`/lcm setup,
  bin ordering, and wideband/narrowband averaging; raw history is reconstructed
  from contiguous blocks rather than the front-end A/D ring.
- Ring-lap drops emit one zero output block to keep RTP timestamps
  continuous; C's split between small-lag zero blocks and large-lag resets is
  approximated.
- `RF_GAIN`/`RF_ATTEN` are decoded and routed, but attenuation depends on the
  backend source supporting it.

## 2026-12-09 — threading, pipeline and decimation parity

### Completed

- **Threaded receive pipeline (`src/pipeline.rs`)**
  - Front-end reader thread owns the blocking `Source`; tuning/gain/shutdown
    are sent over a `SourceCommand` channel so the reader never contends with
    demodulators.
  - `fft-threads` forward-FFT workers (`run_fft` equivalent); `0` runs the FFT
    inline in the reader.
  - Shared completed-input ring with `ring` slots (default 4), per-slot job
    numbers, condvar wakeups, out-of-order completion handling and drop
    accounting (`completed_jobs`/`block_drops` equivalent).
  - One worker thread per channel (`demod_thread` equivalent) with its own
    command queue, status cadence, lifetime handling and restart/rebuild.
  - Raw-IQ decoders now run on their own thread fed by a bounded-by-channel
    queue instead of blocking the receive loop.
  - Controller thread only handles front-end commands, dynamic channel
    create/delete and periodic front-end status.
- **Decimation / FFT-bank parity**
  - `FilterInput` geometry changed to the exact C values
    `M = L / (overlap - 1) + 1`, `N = L + M - 1`; output points are now exact
    integer ratios of the input spectrum.
  - Fine-tuning NCO now includes the C block phase-adjust correction
    (equation 12, Renfors/Yli-Kaakinen/Harris) across bin-shift changes.
  - Implemented `filter2` as a secondary 1:1 fast-convolution stage with the
    C `round2(2 * blocksize)` FFT size and widened roofing main filter.
  - WFM now runs its downconverter at the 256 kHz composite rate and uses a
    four-output fast-convolution filter bank (L+R, 19 kHz pilot, 38 kHz L-R,
    57 kHz RDS) to decimate to 48 kHz, replacing the boxcar decimator.
- **Config**: `[global] ring` and `[global] fft-threads` are parsed, with the
  C defaults (4 and 1).
- **Tests**: added exact filter-geometry/decimation, shared-ring ordering and
  ring-lap drop tests, and a `filter2` output-rate test.

### Verification

- `cargo test --lib`: 50 tests pass.
- `cargo check --all-targets`: clean.
- Demo `radiod` startup/shutdown, `control --list`, PCM `monitor` recording,
  CW `filter2` recording and WFM recording exercised end-to-end.

## 2026-12-04 — initial full port

### Scope

Rust port of Phil Karn's `ka9q-radio`, kept wire-compatible with the C
package (RTP/RTP payload mappings, RTCP, ka9q TLV status/command packets).
The implementation is self-contained under `ka9q_radio_rust/`; the reusable
pure-Rust pieces of the no-sdr `serverrs` crate are vendored under
`vendor/serverrs/`.

### Completed

- **Core daemon**
  - `radiod` with shared forward FFT, per-channel bin selection/IFFT,
    independent tuning/bandwidth/sample rate/mode, RTP output, status
    beacons, multicast control channel, dynamic channel create/delete.
  - Rayon-parallel channel processing; paced real-time demo source.
  - INI config compatible with iniparser semantics, presets, drop-ins.
  - FFT plan cache with startup pre-warm (`prewarm`, `prewarm_from_file`).
  - SIGINT/SIGTERM shutdown.
- **DSP**
  - Overlap-save fast convolution, NCO, PLL, IIR/Goertzel, windows,
    noise-density estimator, WAV/Opus helpers, linear resampler.
- **Demodulators**
  - Linear AM/DSB/SSB/CW/IQ with AGC, PLL and squelch.
  - NBFM/PM with deviation, offset, de-emphasis and CTCSS squelch.
  - WFM stereo with 19 kHz pilot recovery, de-emphasis and RDS
    (BCH sync, PI/PTY/PS/RadioText/clock).
  - Wideband spectrum from the shared front-end FFT.
- **Protocols / networks**
  - RTP headers, payload table, RTP state, RTCP SR/RR/SDES/BYE,
    μ-law/A-law, PCM/float/Opus packetisation.
  - TLV status/command encode/decode; multicast socket options
    (`SO_REUSEADDR`/`SO_REUSEPORT`, TTL, TOS, bind-to-device, SSM).
- **Front ends**
  - `sig_gen` (noise, carriers, FM/AM), IQ WAV/raw file, `rtl_tcp`.
  - Native pure-Rust drivers reused from `vendor/serverrs`: RTL-SDR,
    Airspy, Airspy HF+, HackRF, HydraSDR, ELAD, RX-888, PlutoSDR,
    SDRplay, LimeSDR, Fobos.
  - BladeRF/Funcube through SoapySDR (runtime `dlopen`).
- **Decoders**
  - Native Bell 202 AFSK → HDLC → AX.25 → APRS (`packetd`, `aprs`,
    `aprsfeed`).
  - Native WSJT family via `mfsk-core`: FT8/FT4/FST4/Q65/JT65/JT9/WSPR/
    MSK144 (`decoderd`, or `decoder = ft8` on a channel).
  - Native raw-IQ workers via vendored `serverrs`: ADS-B, AIS, VDL2,
    HFDL, ISM, NAVTEX, SSTV, WEFAX. Results persist to `decoder-db`
    (default `decoders.sqlite`) and can be published as JSON on
    `decoder-data`.
- **Utilities**
  - `control`, `monitor`, `pcmrecord`, `pcmcat`, `pcmsend`, `opussend`,
    `opusd`, `metadump`, `powers`, `tune`, `fft-gen`, `sig_gen`,
    `ctcss`, `packetd`, `aprs`, `aprsfeed`, `decoderd`, `wait-for-lan`.
- **Band configurations**
  - `config/bands/` contains 160 m, 80 m, 60 m, 40 m, 30 m, 20 m, 17 m,
    15 m, 12 m, 10 m, 6 m, 4 m, 2 m, 1.25 m and 70 cm.
  - Each file has a wideband spectrum channel and CW/FT8/SSB/FM/WSPR
    channels where applicable.
  - Generated by `scripts/gen_band_configs.py`.

### Verification

- `cargo test --offline --lib`: 46 tests pass.
- `cargo check --offline --all-targets`: clean.
- `cargo check --offline --no-default-features --bins`: clean.
- `radiod` release startup, channel status, control commands, monitor
  recording, Opus/PCM send/receive, dynamic channel create/delete and
  SIGTERM shutdown tested end-to-end.
- All 15 band configs pass `radiod --validate`.

### Known limitations

- Band switching is currently process-level: each `config/bands/*.conf`
  is a complete standalone radiod configuration. See the recommendation
  below for an in-process profile switch.
- Raw-IQ decoder workers (ADS-B/AIS/VDL2/HFDL/ISM/NAVTEX/SSTV/WEFAX) are
  fed from the raw front-end stream and publish JSON/SQLite results;
  they are not represented as ka9q status TLVs.
- `cwd` (Morse decoder) and the old JT/WSPR helper aliases are not
  separate binaries; WSJT decoding is native in `decoderd`/`radiod`.
- `target/` is intentionally excluded from the repository.

## Recommendation — band switching from a front end

Treat a band as a **front-end profile**, not a new process. This mirrors
no-sdr's `DongleProfile` / `Manager::switch_profile()`.

### no-sdr model

`switch_profile()`:

1. Looks up the profile.
2. Tunes the front end to `center_frequency + oscillator_offset`.
3. Changes the sample rate (`effective_rate = min(dongle, profile)`).
4. Reapplies gain, bias-T, direct sampling, AGC and offset tuning.
5. Rebuilds the FFT processor/history.
6. Resets IQ correction, extractors, Opus pipeline and decoder scopes.
7. Sends `profile_changed` metadata to clients.

### Proposed ka9q_radio_rust model

Introduce `BandProfile`:

```rust
pub struct BandProfile {
    pub name: String,
    pub frontend: FrontendConfig,
    pub sample_rate: f64,
    pub center_hz: f64,
    pub channels: Vec<ChannelConfig>,
    pub input_block_len: usize,
    pub overlap: usize,
}
```

Add a master band table, either:

```ini
[bands]
160m = config/bands/160m.conf
20m  = config/bands/20m.conf
2m   = config/bands/2m.conf
```

or merge the generated band files into one config with `[band 20m]`,
`[band 20m FT8]`, etc.

Add a front-end rate API:

```rust
pub trait Source {
    fn set_sample_rate(&mut self, hz: f64) -> Result<f64>;
}
```

- `sig_gen`: update rate and reset phases.
- `NativeSource`: `CommandHandle::set_sample_rate()`; if the driver
  rejects it, reopen the device.
- `rtl_tcp`: send `CMD_SET_SAMPLE_RATE`.
- File source: reject or reopen.

Add a `BAND` TLV at the end of `StatusType` (next free value, currently
122):

```rust
BAND = 122, // UTF-8 band/profile name, e.g. "20m"
```

Add `ChannelCommand::SetBand(String)` and a `pending_band:
Option<String>` field in `Radiod`. The command handler must only set the
pending value; the switch is applied at a block boundary in
`Radiod::run()`, never from a channel worker.

Sketch:

```rust
fn switch_band(&mut self, name: &str) -> Result<()> {
    let profile = self.profiles.get(name).cloned()?;

    // 1. Stop feeding new frames.
    // 2. Retune / change rate / reopen hardware.
    self.source.set_sample_rate(profile.sample_rate)?;
    self.source.tune(profile.center_hz)?;

    // 3. Rebuild the shared FFT input: N depends on rate.
    self.input = FilterInput::new(
        profile.input_block_len,
        profile.sample_rate,
        profile.overlap,
    );
    dsp::fft::prewarm(&[self.input.points]);

    // 4. Update front-end status.
    self.frontend.samprate = self.source.sample_rate();
    self.frontend.frequency = self.source.frequency();
    self.frontend.filter_blocksize = self.input.block_len as i32;
    self.frontend.filter_fir_length = self.input.impulse_len as i32;

    // 5. Rebuild every channel: FilterOutput, demod, decoder, RTP sender.
    self.channels.clear();
    for cfg in profile.channels {
        self.add_channel(cfg, ...)?;
    }

    // 6. Force fresh status and mark the stream discontinuity.
    self.send_frontend_status(None);
    for ch in &self.channels {
        self.send_channel_status(ch, None);
    }
    Ok(())
}
```

Critical details:

- **Rebuild every `ChannelRuntime`.** `FilterOutput` is sized from the
  shared `FilterInput` FFT length; changing rate invalidates it.
- **Reset decoder buffers.** FT8/WSPR slot alignment must not cross bands.
- **Reset RTP state or mark discontinuity.** Keep the SSRC per channel
  name/band, reset sequence/timestamp and send a marker plus a fresh
  status beacon so clients resync.
- **Do it at a block boundary.** The receive loop must not swap
  `input`/`channels` while channels are using the old frame.
- **Hardware changes need a reopen.** The current band configs split
  RX-888 for HF/70 cm and Airspy for VHF/UHF. A 20 m → 2 m switch
  therefore needs either a single wideband front end for all bands, or
  a `frontend_id` per band and `create_source()` on a hardware change.
- **Wire compatibility:** adding one TLV at the end is safe for clients
  that ignore unknown types; `control` learns `--band`, and `metadump`
  displays it.

Until that is implemented, the supported workflow is to stop one
`radiod` and start the next band config:

```bash
kill <radiod-pid>
./target/release/radiod config/bands/20m.conf
```

That is reliable but drops active RTP streams; the profile switch above
is the proper no-sdr-style replacement.
