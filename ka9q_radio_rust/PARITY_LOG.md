# ka9q_radio_rust parity log

Working rules for this pass:

- Only `ka9q_radio_rust/` is touched.
- No pushes. Commits are local checkpoints.
- Upstream reference: `/tmp/opencode/ka9q-radio/src`.
- Build/test: `PATH=/root/.cargo/bin:$PATH CARGO_HOME=/home/opencode/.cargo cargo test --lib`.
- Every checkpoint: run tests, update this log and `tasks.md`.

## Checklist

| Area | State | Notes |
|---|---|---|
| Threaded reader / FFT pool / ring / channel workers | done | `src/pipeline.rs` |
| Fast-convolution filter, overlap, exact geometry | done | `src/dsp/filter.rs` |
| Noise estimator, real-input gain, IQ correction hooks | done | `src/dsp/noise.rs`, filter |
| Linear / FM / WFM / RDS / spectrum demods | mostly | RDS tail still differs from `rdsd` |
| WFM stereo pilot, squelch, RDS feed | done | `src/demod/wfm.rs` |
| Spectrum wideband/narrowband, goodchoice/lcm, bytes | mostly | history reconstructed from blocks |
| Status encode/decode, RTCP, SAP, RTP queue | done | `src/status.rs`, `src/pipeline.rs` |
| RF gain/atten, sweep, prio, affinity | done | `src/radiod.rs`, `src/channel.rs` |
| Config parser / presets / band plans | audit needed | `src/config.rs`, `src/modes.rs` |
| Front-end drivers | audit needed | `src/frontend/` |
| control / monitor / pcm tools | audit needed | `src/bin/`, `src/control.rs` |
| Raw decoders bridge | audit needed | `src/rawdecoders.rs` |

## Checkpoints

- `b6d0f3b` threaded front end, FFT workers, channel demods.
- `151de32` DSP/config/status alignment with C.
- `5955e3b` RF gain commands, WFM squelch/stereo, C multicast hash.
- `28f2deb` RTCP, spectrum TLVs, MTU-sized RTP.
- `8579867` SAP, SCHED_FIFO, RTP queueing.
- `14650bd` CPU affinity.
- `17d11a9` spectrum BIN_DATA linear power.
- `5d50af5` status completeness + RTP receiver accounting.
- `f4192e7` narrowband/windowed spectrum.
- `cd07d43` goodchoice/lcm + history averaging.
- `f064640` ring-gap blocks + sweep NCO chirp.
- checkpoint: front-end stream buffering, sig-gen absolute RF gain/atten,
  startup gain/atten/bias application.

## Open items

1. RDS: closer behavioral parity with `rdsd`/`rds.c` (group handling, AF,
   clock, RT+ persistence, error correction).
2. Config/modes: verify every C key and default, especially global keys,
   preset expansion, sample-rate rounding, band-plan edges.
3. Tools: `control`, `monitor`, `pcmrecord`, `pcmcat`, `powers`, `metadump`
   option coverage and status decoding.
4. Front-end backends: tuning range, gain/attenuation/AGC, direct sampling,
   bias-T, sample-rate handling per driver.  rtl_tcp/librtlsdr now retain
   partial packet samples; sig_gen gain/attenuation are absolute; configured
   gain/atten/bias applied before reader start; `direct_sampling` config is
   forwarded to native RTL-SDR.  Native/Soapy AGC and per-driver capability
   handling still need audit.
5. Decoder bridge: raw decoder lifecycle, rates, bandwidth, DB retention.
6. Tests: add parity-focused unit/integration tests for each fixed item.
