# ka9q-radio — Rust port

This is a Rust port of Phil Karn's [ka9q-radio](https://github.com/ka9q/ka9q-radio)
multichannel software-defined radio.  The wire protocols (RTP payload mappings,
RTCP, and the ka9q-radio TLV status/command protocol) are byte-compatible with
the C implementation, so Rust and C components can share a LAN.

The port currently builds one library (`ka9q_radio`) and the following
programs:

| Program | Purpose |
|---------|---------|
| `radiod` | Multichannel downconverter/demodulator daemon |
| `control` | Tune/configure channels, interactive and one-shot |
| `monitor` | Receive/record an audio RTP stream (WAV, stdout, or `--exec` player) |
| `pcmrecord` | Record PCM/Opus RTP to WAV, Ogg Opus, raw stdout, or a child process |
| `pcmcat` | Pipe an RTP PCM stream to stdout or a player |
| `pcmsend` | Send a WAV file as PCM over RTP |
| `opussend` | Send a WAV file as Opus over RTP |
| `opusd` | Transcode a PCM RTP stream to Opus RTP |
| `metadump` | Dump status beacons and TLVs |
| `powers` | Log power/SNR measurements as CSV |
| `tune` | One-shot frequency change |
| `fft-gen` | Plan/benchmark FFT sizes used by the filters |
| `sig_gen` | Standalone synthetic IQ generator |
| `ctcss` | CTCSS tone generator/detector and tone table |
| `packetd` | Decode 1200 baud AFSK AX.25 from PCM and re-multicast frames |
| `aprs` | Decode APRS from PCM and optionally feed APRS-IS |
| `aprsfeed` | Forward AX.25/APRS RTP frames to APRS-IS |
| `decoderd` | Native FT8/FT4/FST4/Q65/JT65/JT9/WSPR/MSK144 decoder |
| raw decoders | Native ADS-B, AIS, VDL2, HFDL, ISM, NAVTEX, SSTV and WEFAX workers inside `radiod` |
| `wait-for-lan` | Block until an interface and multicast group are ready |

## Build

```bash
cargo build --release
cargo test
```

The default features include Opus (`libopus` must be present).  A
dependency-free build is:

```bash
cargo build --release --no-default-features
```

Optional features not requiring C libraries:

* `json` — serde-based status output (reserved for tooling).

The native drivers for RTL-SDR, Airspy, Airspy HF+, HackRF, HydraSDR, ELAD,
RX-888, Pluto, SDRplay, Lime and Fobos live under `vendor/serverrs` together
with the raw-IQ decoder workers.  This folder is therefore self-contained: it
has no dependency on a sibling `serverrs` checkout.  BladeRF and Funcube use
SoapySDR; that library is opened at run time with `dlopen`, so **no SDR SDK is
required to compile**.

## Quick start (synthetic front end)

```bash
./target/release/radiod config/radiod.conf
./target/release/control -s 239.1.2.3 --list
./target/release/control -s 239.1.2.3 --tune 100.1m --preset usb
./target/release/monitor -d 239.1.2.6 --duration 5 -o usb.wav
```

The example config declares a synthetic 2.4 MHz front end on 100 MHz with an
FM channel, a 2.7 kHz-wide USB channel, a spectrum channel, an Opus channel,
and an inline FT8 decoder.

### Band configurations

`config/bands/` contains one ready-to-edit radiod configuration per amateur
band from **160 m through 70 cm**: 160, 80, 60, 40, 30, 20, 17, 15, 12, 10, 6,
4, 2, 1.25 m and 70 cm.  Each file has a wideband spectrum channel plus CW,
FT8, SSB, FM and WSPR sections where applicable.  The files default to
SoapySDR devices (`driver=rx888` for HF/70 cm, `driver=airspy` for VHF/UHF);
change `[soapy] device` to match your receiver.  See `config/bands/README.md`
for the band/centre/driver table.

## Architecture

```
sig_gen / librtlsdr / SoapySDR / rtl_tcp / IQ file
        │  blocking Source::read()          (radio input thread)
        ▼
FilterInput  ──► TimeBlock ──► forward FFT   (1..N `fft-threads`)
        │  completed-input ring (`ring` slots)
        ▼
SharedInput: jobnum + per-slot completion counter + condvar
        │  FrameCursor (one per channel)
        ├─► channel worker thread #1          (demod_thread)
        │     ├─ FilterOutput: bin shift + Kaiser response + IFFT
        │     ├─ optional filter2 secondary stage (1:1, sharper skirts)
        │     ├─ Demod: linear/AM/SSB/CW, NBFM, WFM stereo+RDS, spectrum
        │     └─ RTP packetiser (PCM, μ-law/A-law, float, Opus)
        ├─► channel worker thread #2 ...
        ├─► raw-IQ decoder thread (ADS-B/AIS/...)
        └─► status beacons (TLV) + command channel (multicast UDP)
```

The FFT filter bank follows Mark Borgerding's overlap-save multiband method
used by the C program: a single forward FFT per input block is shared, and each
channel selects an independent frequency slice and inverse-transforms it at its
own output rate.  This gives independent tuning, bandwidth, sample rate and
mode for every channel.  As in the C version, the block geometry is exactly
`M = L / (overlap - 1) + 1`, `N = L + M - 1`, so `N / L` is the rational
overlap ratio and every rounded output rate is an exact number of FFT bins —
that is the decimation mechanism of the filter bank.

`[global]` accepts the C tuning keys:

| Key | Default | Meaning |
|-----|---------|---------|
| `blocktime` | `0.02` | Block duration in seconds |
| `overlap` | `5` | Fast-convolution overlap factor (5 = 20%) |
| `ring` | `4` | Completed-input ring slots (2–16) |
| `fft-threads` | `1` | Independent forward-FFT worker threads (0 = inline) |

Channels preserve the C rate structure: the main output IFFT decimates to the
channel's `samprate`, `filter2` adds the optional 1:1 secondary filter used by
the narrow CW presets, and WFM runs its downconverter at the 256 kHz composite
rate before a four-filter bank (L+R, 19 kHz pilot, 38 kHz L-R, 57 kHz RDS)
decimates to 48 kHz audio.

### Configuration

The INI dialect is the same as iniparser, including `;`/`#` comments, quoted
values, `k`/`m`/`g` multipliers, and frequency shorthand (`14m074000`).
`radiod` reads `config.conf` plus an optional `config.conf.d/*.conf` tree.

Presets are loaded from `data/presets.conf` (the original `presets.conf`).
Set `mode-file = /path/to/presets.conf` in `[global]` to override.

### Status and control

Status packets start with byte 0 and commands with byte 1, followed by
big-endian TLVs.  Integers suppress leading zero bytes; strings/vectors use the
high-bit length extension.  `control` and `metadump` decode the same packet
format as the C tools.

## Hardware

| Front end | How it is opened |
|-----------|------------------|
| `sig_gen` / `demo` | Built in |
| IQ file (WAV/raw) | Built in |
| `rtl_tcp` | Built in TCP client |
| RTL-SDR | `dlopen("librtlsdr.so.0")` |
| RTL-SDR, Airspy, Airspy HF+, HackRF, HydraSDR, ELAD, RX-888, PlutoSDR, SDRplay, LimeSDR, Fobos | Native pure-Rust drivers from `serverrs` |
| BladeRF, Funcube | `dlopen("libSoapySDR.so")` |

Set `hardware = rtlsdr` or `hardware = soapy`; Soapy arguments can be given as
`device = driver=airspy,serial=...`.

## Differences / current limitations

* The front end, forward FFT and each channel run on their own threads, like
  the C version.
* FFT planning is dynamic (`rustfft`), so there is no FFTW wisdom file.  The
  `fft-gen` tool measures the same sizes and writes `fft.log`.
* Audio playback is delegated to a player (`monitor --exec 'aplay ...'`) or a
  WAV file instead of linking PortAudio.
* Optional RTCP SR/SDES reports and SAP/SDP announcements are available with
  `[global] rtcp = yes` and `[global] sap = yes`.
* `[global] prio = N` opts into SCHED_FIFO priorities and
  `[global] affinity = yes` pins threads round-robin across online CPUs.
* Spectrum analysis implements both wideband and narrowband paths with the C
  `goodchoice`/lcm setup; wideband history is reconstructed from recent
  blocks rather than the front-end A/D ring.
* RDS decoding is integrated in WFM but is not a full standalone `rdsd`
  behavioral match.  Ring-lap drops emit one zero block to preserve RTP
  timestamp continuity.

See [PORTING.md](PORTING.md) for a file-by-file map from the C sources.

## License

GPL-3.0-or-later, matching the original ka9q-radio.
