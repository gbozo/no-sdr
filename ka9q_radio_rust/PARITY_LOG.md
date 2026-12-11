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
| Linear / FM / WFM / RDS / spectrum demods | mostly | RDS group parser now handles sync correction, 2A/2B, AF/clock/DI/ECC/PTYN |
| WFM stereo pilot, squelch, RDS feed | done | pilot-cubed coherent RDS feed |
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
- `b048ba9` front-end stream buffering, sig-gen absolute RF gain/atten,
  startup gain/atten/bias application.
- `ba5dcef` direct sampling forwarded to native front ends.
- `b8ac25d` RDS group sync/correction + pilot-cubed feed.
- `a4613d6` config/modes/status defaults and TLVs.
- `8a6516b` tool status/payload handling.
- `8206b3a` AFSK NRZI, GPS+18 s, channel/front-end commands.
- `7c76bfa` status fields, presets, maxdelay/filter2, RDS/WFM details.
- `30c3682` RDS EON/language/character tables.
- `02d72d4` powers spectrum CSV, RTP gap padding, packetd SSRC/rate.
- `294fe04` Soapy/native front-end parity, IF-power scaling.
- `ad45594` direct sampling/offset tuning at startup.
- `046523a` linear AGC, FM PLL, spectrum window/scale parity.
- `d81c92b` zero-frequency mute + pcmcat byte order.
- `5f603bc` spectrum negative-shift/averaging parity.
- `75965f8` metadump polling, powers SSM, WAV auxi.
- `df8d2a6` RDS EON variants and ODA registry.
- `449a0bb` template sample-rate fallback + mono squelch silence.
- `8fe9273` pcmrecord sessions/segmentation, metadump packet time, multicast isolation.
- `10e592c` RDS AF Method B, LF/MF tables, ODA routing.
- `c3e81c1` Soapy rate/gain, scale_AD, driver gain tables.
- `c910376` WFM tuned frequency -> RDS AF classification.
- `5a7389a` Ogg Opus recording.
- `6ba3e87` A-law/RTCP/status/channel lifecycle parity.
- `0860416` Opus encoder settings + DTX clock.
- `5a60093` RDS region-2 AF and RT+ ODA.
- `3e8d53b` frequency-less sections and dynamic defaults.
- `1a609a9` RTP epoch from job number + static startup LO.
- `b686863` colon config separators.
- `1639836` real-input filter bin selection.
- `f9c84e8` RDS RT+ slicing + basic TMC.
- `f00ef83` pcmrecord default Ogg/exact raw/exec substitutions.
- `de47b64` spectrum base/step commands.
- `343c84d` status/RTP/RTCP wire parity.
- `e1f455b` remaining front-end attenuation controls.
- `2caad60` Opus reset after silence.
- `210a41b` config/global/preset completeness + beam weights.
- `5cb8816` global TOS on sockets.
- `2ecd2c5` control filter2/sweep/ISB options.
- `df7875c` HDLC/AFSK/decoder/packetd parity.
- `0f2f529` filter2 Kaiser beta.
- `46d6ff4` control maxdelay/update options.
- `c0e2894` RDS TMC events/locations/system info.
- `c62d4c6` foreground decode persistence + AFSK bandpass.
- `87a9fc7` packetd RTCP/SAP, float WAV, metadump formatting.
- `42dbaea` control port/polls/stream edge fixes.
- `3324e89` monitor raw payload encoding.
- `6e885ab` adaptive AFSK clock recovery + analytic filter.
- `481efe9` squelch-tail cadence + staggered all-channel polls.
- `cef5346` dns=no destination/status resolution.
- `c411f28` radiod Avahi/DNS-SD advertisements.
- `7c80863` packetd RTCP RR/BYE + Avahi.
- `745ba0d` nonblocking packetd/sub-12k decoders.
- `b042be1` monitor/pcmcat output + control selection.
- `ad19e03` live cfg, Opus rebuilds, RDS status TLVs.
- `f2292e1` wideband spectrum output channels.
- `ee2780b` front-end read retry + status interval.
- `e226d06` opus tool defaults, pcmcat latch, pipe mixing.
- `8efa0b8` multicast TTL, status ports, dynamic groups.
- `cec7bdc` Ogg gap padding + unicast polls.
- `8b486be` real WFM mono, PT sync, in-place commands, ISB.
- `6be79ee` channel generation IDs.
- `bb20fc7` deterministic packetd join retry.
- `4c4cb66` global payload map, decoder reset, TTL sockets.
- `babfb9e` multicast status socket device binding fix.

## Open items

1. RDS: EON/ODA/AF/RT+/TMC subsets are in and core PI/PTY/PS/RT/AF/clock are
   exposed via extension TLVs; full ISO databases, TMC decryption, RDS2/UCS-2
   and a standalone `rdsd` remain.
2. Config/modes: beam weights and GlobalConfig are parsed; beam combining is
   not used by the single-input filter.  `advertise`/`dns`/`static` are wired
   to the Avahi helper, with static mode requiring write access to /etc/avahi.
3. Tools: powers/monitor/pcmrecord/pcmcat/packetd/metadump/opusd/opussend
   now cover the main C flows, including RTCP/SAP/Avahi, TTL defaults, pipe
   mixing, exact payloads and deterministic control selection. Remaining:
   F16 WAV uses C's nonstandard format, locale grouping is approximate, and
   monitor pipe mixing is packet-arrival driven rather than PortAudio-clocked.
4. Front-end backends: Soapy rate snapping/per-element gain and scale_AD are
   in; SDRplay/Airspy HF+/ELAD remain attenuator-only, and Airspy real-ADC
   absolute IF-power accounting differs by 3 dB.  `if_power_max` has no C TLV.
5. Packetd now follows per-SSRC sessions, status-driven input joins/rate
   changes, RTCP SR/RR/SDES/BYE, SAP and Avahi; only unicast RTCP feedback
   needs a source-port model upstream does not provide.
6. Receiver: bounded RTP gap padding is in monitor/pcmrecord/pcmcat/packetd;
   full reorder/resequence queues are not.  AFSK now uses Gardner-style clock
   recovery and a 900-2500 Hz analytic filter; native decoder results persist
   to SQLite.
7. Spectrum wideband now handles negative-shift inversion, mirror blanking,
   averaging clamps and full-span groups; it still reconstructs history from
   overlap-save blocks rather than a front-end raw-A/D ring.
8. Real-input filter bin selection, RTP epoch, static startup LO, C control
   port 5006, fresh poll responses, raw tool payloads, squelch-tail/poll
   cadence, DNS gating, Avahi, TTL-0 loopback and IGMP output joins now match C.
   A dedicated metadata socket for split data/status interfaces is still absent.
9. Convergence audit found no remaining P0/P1 issues.  Residual P2s:
   per-sender receiver payload maps, full RDS databases/rdsd, beam combining,
   SDRplay/Airspy HF+ gain, F16 WAV, approximate locale formatting, and
   packet-arrival-driven monitor mixing.
10. Tests: 418 lib tests plus all bin/integration targets pass.
