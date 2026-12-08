# AGENTS.md — no-sdr

## What This Is

Multi-user WebSDR. Streams RF spectrum + audio from RTL-SDR dongles to browsers.

Rust backend (`serverrs/`, axum + tokio + rustfft). It does FFT (shared) +
per-client IQ extraction + optional server-side demod/Opus. The
SolidJS/TypeScript client does demodulation + audio rendering.

The original Go backend was removed from this branch; `serverrs/` is now the
only server implementation.

## Quick Orientation

```
serverrs/              → Rust backend (axum, tokio, rustfft; features `opus`, `rtlsdr`, `bias-t`)
  src/api/             → axum REST/admin router, bandplan, identify/recognizer, bookmarks
  src/ws/              → WebSocket protocol, client state, manager, rate limiting
  src/dsp/             → rustfft FFT, IQ extractor, NCO, FIR, decimation, IQ correction
  src/demod/           → FM mono/stereo+RDS, AM, SSB, CW, SAM, C-QUAM
  src/dongle/          → demo/rtl_tcp/native rtlsdr/manager/Opus/recorder/notifications
    rtlsdr/            → native RTL2832U + R82xx USB driver (nusb)
  src/codec/           → ADPCM, deflate (zlib-rs), Opus (feature gated)
  src/config.rs        → YAML config + defaults/validation/version
  bands/               → embedded band plans (bands.json, bands-r1..r3.json)
client/src/shared/     → Protocol constants, binary codec, types, modes, ADPCM decoder
client/src/engine/     → DSP: demodulators, RDS, noise reduction, audio worklet, renderers
client/src/components/ → SolidJS UI: ControlPanel, WaterfallDisplay, FrequencyDisplay
client/src/admin/      → Admin page: AdminPage, admin-store, sections/
client/src/store/      → SolidJS reactive state
client/src/styles/     → Tailwind v4 @theme (design tokens in CSS, no JS config)
desktop/               → Electron shell + electron-builder packaging for Win/macOS/Linux
config/config.yaml     → Dongle + profile definitions
packaging/             → portable release archive builder + launchers + udev rule
scripts/               → background release server + local nginx TLS helpers
docker/Dockerfile.rust → multi-CPU Rust image (amd64 v1-v4, arm64 Pi cores)
```

## Architecture (data flow)

```
Dongle (uint8 IQ @ 2.4 MSPS, demo/rtl_tcp/local USB)
  ├─► FftProcessor (1× per dongle) → Float32 dB → codec encode → broadcast all clients
  ├─► DecoderManager (1× per dongle) → channel IQ → 12 kHz slots → FT8/FT4/FT2 → MSG_DECODER
  └─► IqExtractor (1× per client) → NCO + Butterworth + decimate → Int16 sub-band
        ├─► Foreground decoder (FT8/FT4/FT2) → MSG_DECODER → that client + SQLite
        ├─► ADPCM/raw → WS → client demod (FM/AM/SSB/CW/SAM/C-QUAM) → audio
        └─► OpusPipeline → server demod + Opus encode → WS → client decode → audio
```

Background and foreground decoder results both persist to `decoders.sqlite`
(`decoder_messages`); `/api/decoder/messages` and `/api/decoder/stats` read it.

`serverrs/src/dongle/manager.rs` owns the dongle loop. Optional
`iqCorrection` runs on the raw device stream before recording/FFT/client
pipelines.

## Tech Stack

| Layer | Technology |
|-------|-----------|
| Backend | Rust 1.85+, axum 0.8, tokio, rustfft, serde, tracing |
| Native USB | `nusb` (pure Rust; no librtlsdr/libusb) |
| Frontend | SolidJS, TypeScript, Vite, Tailwind v4 |
| Desktop | Electron 45 + electron-builder (Windows/macOS/Linux) |
| Shared types | TypeScript, merged into `client/src/shared/` |
| Build | npm workspaces (client + desktop), Cargo crate (serverrs) |
| Dev reload | Vite HMR (client), concurrently; Rust runs as a normal process |
| Config | YAML; `serverrs/src/config.rs` |
| Optional deps | libopus (`opus`); FreeDV RADE (`rade`, container images only); native RTL-SDR (`rtlsdr`); bias-T (`bias-t`); HackRF (`hackrf`); Airspy R2/Mini (`airspy`); Airspy HF+ (`airspyhf`); HydraSDR (`hydrasdr`); ELAD (`elad`); RX-888 (`rx888`); Pluto (`pluto`); SDRplay (`sdrplay`); LimeSDR (`lime`); Fobos (`fobos`); background decoders (`decoders`, `mfsk-core`, `adsb`, `ais`, `vdl2`, `hfdl`, `aprs`, `navtex`, `ism`, `packet`, `wefax`, `sstv`, `hell`, `text`, `meteor`, `wspr`, `pi4`, `js8`, `time`). All except `rade` are default Cargo features |

## Key Files (by responsibility)

| File | What it does | Hot path? |
|------|-------------|-----------|
| `serverrs/src/dongle/manager.rs` | Dongle lifecycle, client pipelines, FFT broadcast | YES |
| `serverrs/src/dsp/fft_processor.rs` | rustfft wrapper, windowing, rate cap, averaging | YES |
| `serverrs/src/dsp/iq_extractor.rs` | Rust NCO + Butterworth + polyphase decimation | YES |
| `serverrs/src/dsp/iq_correct.rs` | DC blocker + I/Q imbalance correction | YES (optional) |
| `serverrs/src/dongle/rtlsdr/` | Native RTL2832U USB driver (nusb) + source, feature `rtlsdr` | Per dongle |
| `serverrs/src/demod/fm.rs` | Server-side FM demodulator (stereo + RDS) | Per Opus-client |
| `serverrs/src/dongle/opus_pipeline.rs` | Server-side demod + Opus encode per client | Per Opus-client |
| `serverrs/src/codec/adpcm.rs` | IMA-ADPCM encoder/decoder (4:1 lossy) | Every IQ/FFT frame |
| `serverrs/src/decoders/mod.rs` | OpenWebRX-style decoder workers: slotted FT8/FT4/FT2/FST4/Q65/JT65/JT9, raw-IQ ADS-B/AIS/VDL2/HFDL/ISM, APRS/NAVTEX/PACKET/WEFAX/SSTV/HELL/OLIVIA/THOR/FSQ/PSK31/RTTY/MSK144/FSK441/JS8 audio and DCF77/ALS162 time signals | YES (per dongle) |
| `serverrs/src/decoders/scope.rs` | Per-client secondary FFT for decoder and signal-analysis subscriptions | Per subscribed client |
| `serverrs/src/ws/manager.rs` | WS lifecycle, broadcast, aggregate traffic stats | YES |
| `serverrs/src/ws/protocol.rs` | Binary WS protocol: pack/unpack, message types, client commands | Every WS message |
| `serverrs/src/api/router.rs` | axum routes, admin API, static SPA, WebSocket upgrade | Request handler |
| `client/src/engine/sdr-engine.ts` | Client orchestrator (god object) | Dispatches all client work |
| `client/src/engine/demodulators.ts` | All demod classes: FM stereo, AM, C-QUAM, SAM, SSB, CW | Per audio frame |
| `client/src/engine/audio.ts` | AudioWorklet + 5-band EQ + jitter buffer | Per audio frame |
| `client/src/shared/protocol.ts` | Binary WS protocol: client-side pack/unpack, codec helpers | Every WS message |
| `client/src/shared/adpcm.ts` | IMA-ADPCM decoder (TypeScript, browser-side) | Every IQ/FFT frame |
| `desktop/main.cjs` | Electron shell: user config, free port, spawns bundled serverrs, opens client | Startup |
| `desktop/scripts/stage-runtime.cjs` | Copies the host `serverrs` binary into the Electron package | Build |

## GPU Acceleration (planned)

Offload DSP to GPU via Vulkan + VkFFT for CPU core liberation and higher
throughput. The original design notes were written against the former Go
backend and live in `docs/gpu-offload-plan.md`; the Rust implementation will
live under `serverrs/src/gpu/` behind a `gpu_vulkan` feature.

| Operation | GPU Library | Per-Client | Priority |
|-----------|-------------|------------|----------|
| FFT (65536 @ 30fps) | VkFFT | No (shared) | **Critical** |
| Butterworth LPF (4th-order) | Vulkan Compute Shader | Yes | High |
| NCO Frequency Shift | Vulkan Compute Shader | Yes | High |
| Decimation (integer) | Vulkan Compute Shader | Yes | High |
| FM Stereo FIR (2×51-tap) | Vulkan Compute Shader | Yes | **Critical** |

## Binary Protocol (Server → Client)

| Byte | Name | Payload |
|------|------|---------|
| `0x01` | FFT | Float32Array (dB magnitudes) |
| `0x04` | FFT_COMPRESSED | Int16(minDb) + Int16(maxDb) + Uint8[N] |
| `0x08` | FFT_ADPCM | ADPCM on Int16(dB×100) |
| `0x0B` | FFT_DEFLATE | Int16(minDb) + Int16(maxDb) + Uint32(binCount) + deflate bytes (DEFAULT) |
| `0x0D` | FFT_HISTORY | Waterfall history burst |
| `0x0E` | DECODER_SCOPE | Opt-in zoom FFT for a foreground decoder, scoped to the decoder bandwidth: `Uint8(version) + Uint8(flags) + Uint16(reserved) + Float64(startHz) + Uint32(binCount) + Float32(hzPerBin) + Int16(minDb) + Int16(maxDb) + Uint8[N]` |
| `0x0F` | ANALYSIS_SCOPE | Per-client zoom FFT for Signal Analysis, scoped to the demodulator bandwidth. Same body as `0x0E`, independent subscription. |
| `0x10` | FFT_RANGE | Int16(minDb) + Int16(maxDb) + Uint32(binCount) + range-coded bytes |
| `0x02` | IQ | Uint32(sampleRate) + Uint8(channels=2) + Uint8(reserved) + Int16 interleaved I/Q |
| `0x09` | IQ_ADPCM | Uint32(sampleCount) + Uint32(sampleRate) + Uint8(channels=2) + Uint8(reserved) + ADPCM bytes (DEFAULT) |
| `0x0C` | AUDIO_OPUS | Uint16(sampleCount) + Uint8(channels) + Opus packet |
| `0x03` | META | UTF-8 JSON (ServerMeta) |
| `0x05` | AUDIO | Int16Array mono samples |
| `0x06` | DECODER | JSON-encoded decoder messages |
| `0x07` | SIGNAL_LEVEL | Float32 dB value |
| `0x0A` | RDS | UTF-8 JSON (RDS data: ps, rt, ptyName, pi, pty, synced, optional clock) |

FFT messages (`0x01/0x04/0x08/0x0B/0x0D/0x10`) are always full-span frames: every
frame carries `fftSize` bins covering the dongle's whole sample rate. The
client zooms by cropping/decimating that single bin set — there is no
segmented/tiled waterfall mode.

Client → Server: JSON text commands (`subscribe`, `tune`, `mode`, `bandwidth`, `codec`, `audio_enabled`, `stereo_enabled`, `decoder_scope`, `analysis_scope`, etc.). The two scope subscriptions are per-client secondary FFTs; they never change the main waterfall frame set.

`META` (0x03) also carries `server_stats` every 2 s:
`{cpuPercent, memMb, clients, wsBytesPerSec}` — `wsBytesPerSec` is the
aggregate outbound WebSocket rate for all connected clients.

RDS JSON may include `clock` (group 4A): `{year, month, day, hour, minute, offsetHalfHours}`.

## Build & Dev

```bash
npm install                        # Install client deps
npm run build                      # client tsc/vite → cargo release build (order matters)
npm run dev                        # Dev: Rust server (port 3000) + Vite (port 3001, proxies to 3000)
npm run dev:demo                   # Dev with simulated signals (no hardware needed)
```

### Default local dev with real USB hardware (HTTPS)

Browser audio capture, microphone/STT and other secure-context APIs require
HTTPS. For real dongle work use the release server behind the bundled nginx
TLS proxy as the default local environment:

```bash
npm run build                  # client + release server binary
npm run start:bg:ssl           # serverrs on 127.0.0.1:3100 + nginx on https://<host>:8443
npm run server:status:ssl      # show both PIDs and the HTTPS URL
npm run stop:ssl               # stop nginx then serverrs
```

- `scripts/server-ssl.sh` generates a throwaway nginx config and a
  self-signed certificate under `serverrs/target/nginx/`.
  - Certificate CN: `no-sdr.local`
  - SAN: `localhost`, `127.0.0.1`, and the first host IPv4
  - Accept the certificate once in the browser; audio then works.
- Requires `nginx` and `openssl` on `PATH`.
- Defaults: HTTP `127.0.0.1:3100`, HTTPS `0.0.0.0:8443`.
  Override with `SERVER_PORT`, `TLS_PORT`, `TLS_CN`, `TLS_SAN_IP`;
  `TLS_REGENERATE=1` rebuilds the certificate.
- The Rust server is forced to loopback; nginx is the only LAN-facing
  listener. Logs: `serverrs/target/server.log` and
  `serverrs/target/nginx/error.log`.
- `npm run start:bg` / `stop` / `server:status` are the same server without
  TLS. `npm run dev` remains the Vite + debug-cargo loop for frontend work;
  it is not the hardware default because it is plain HTTP.

Use `npm run start:bg:ssl -- --demo` for the full TLS path with simulated
signals.

### Real RTL-SDR over USB

`serverrs` talks to RTL2832U/R82xx dongles directly through `nusb` — no
librtlsdr, no `rtl_tcp`.

1. **Permissions** (Linux):

   ```bash
   sudo cp packaging/60-serverrs-rtlsdr.rules /usr/lib/udev/rules.d/
   sudo udevadm control --reload
   # headless/no active seat:
   sudo groupadd -f plugdev && sudo usermod -aG plugdev "$USER"
   ```

   Log out/in (or replug) after installing the rule.

2. **Config**: leave `source.type: local` and set `deviceIndex`/`serial`:

   ```yaml
   dongles:
     - id: dongle-local
       enabled: true
       autoStart: true
       source:
         type: local
         deviceIndex: 0
         serial: ''
       sampleRate: 3200000
       gain: 0.0
       profiles:
         - id: hf-20m
           name: 20m USB
           centerFrequency: 14074000
           sampleRate: 2400000
           fftSize: 8192
           fftFps: 12
           defaultMode: usb
           directSampling: 2   # 0 = tuner (VHF/UHF), 1 = I, 2 = Q (HF)
   ```

   `profile.directSampling` overrides the dongle-level value when non-zero.
   HF below the R820T tuner floor needs direct sampling (`2` = Q branch,
   `1` = I branch).

3. **Build and start**:

   ```bash
   npm run build
   cargo run --manifest-path serverrs/Cargo.toml --example rtlsdr_probe  # USB smoke test
   npm run start:bg:ssl
   ```

4. Open `https://<host>:8443`, accept the self-signed certificate, then check
   the FFT/waterfall and audio. `HOST`/`PORT` env vars only affect the server,
   not the nginx listener.

### Rust commands

```bash
npm run test:rust                  # cargo test (all default features)
npm run build:rust                 # release build (all default features)
npm run build:rust:opus            # minimal build, server-side Opus only
npm run build:rust:full            # release build with --all-features
npm run build:rust:native          # --all-features with target-cpu=native
npm run start:rust                 # run built Rust binary
npm run start:rust:demo            # demo source, no hardware
npm run start:desktop              # run the Electron shell against local builds
npm run build:desktop:linux        # AppImage + deb (also :mac, :win on their hosts)
```

Manual:
```bash
cd serverrs
cargo test                          # default features (opus + rtlsdr + bias-t)
cargo test --no-default-features    # dependency-free
cargo build --release               # full binary
cargo run --example rtlsdr_probe    # hardware smoke test
```

### Production

```bash
npm run start                      # Run built binary (serves static + API on port 3000)
npm run start:demo                 # Same but demo mode (simulated signals)
```

### Environment variables

| Variable | Default | Purpose |
|----------|---------|---------|
| `CONFIG_PATH` | `../config/config.yaml` | Path to YAML config |
| `STATIC_DIR` | `../client/dist` | Path to built client assets |
| `BOOKMARKS_DIR` | `../bookmarks` | Bookmark JSON directory |
| `HOST` | config `server.host` | Override bind host (Electron uses `127.0.0.1`) |
| `PORT` | config `server.port` | Override bind port (Electron uses a free loopback port) |
| `NODE_SDR_DEMO` | unset | Set to `1` to force demo mode |

## Common Modifications

| Task | Files to touch |
|------|---------------|
| New demod mode | `serverrs/src/config.rs` + `serverrs/src/demod/` + `serverrs/src/dongle/opus_pipeline.rs`; client `demodulators.ts`, `client/src/shared/{types,modes}.ts`, `ControlPanel.tsx` |
| New codec | `serverrs/src/ws/protocol.rs` + `serverrs/src/codec/` + `serverrs/src/dongle/manager.rs`; `client/src/shared/protocol.ts` + `sdr-engine.ts` |
| New REST endpoint | `serverrs/src/api/router.rs` |
| New admin endpoint | `serverrs/src/api/admin.rs` |
| New UI panel | `client/src/components/` + import in `App.tsx` |
| New dongle source | `serverrs/src/dongle/source.rs` trait + `<source>.rs`, wire into `create_source` |
| New native SDR driver | `serverrs/src/dongle/<radio>/` (nusb; model on `rtlsdr/` or `hackrf/`), wire into `manager.rs`; see `docs/native-sdr-drivers.md` |
| New background decoder | `serverrs/src/decoders/mod.rs` + `config.rs`; emit `MSG_DECODER` via `ws::pack_decoder_message`; see `docs/decoders.md` |
| Config changes | `serverrs/src/config.rs` + `config/config.yaml` |
| DSP block | `serverrs/src/dsp/` (`ProcessorBlock` trait) |

## Design System

- Dark blue-black background (`#07090e` → `#1a2435`)
- Single accent variable `--sdr-accent`: cyan (default) / green (CRT) / amber (VFD)
- Military/aviation button aesthetic (`.mil-btn`): beveled, LED indicator, matte gradient
- Monospace everywhere (JetBrains Mono), uppercase + tracking on labels
- Tailwind v4 with `@theme` in `client/src/styles/app.css`
- See `DESIGN.md` for full token reference

## Rust Package Conventions

- Modules: `serverrs/src/{config,codec,dsp,demod,ws,dongle,api}`.
- Wire formats and JSON field names must stay byte-compatible with
  `client/src/shared/protocol.ts`.
- Hot paths avoid allocation: preallocated buffers, slices, and `rustfft`
  plans are reused.
- Feature flags gate optional deps: `opus` (libopus via `audiopus_sys`),
  `rtlsdr` (native RTL2832U via `nusb`, no C library), `bias-t` (bias-T GPIO
  support, implies `rtlsdr`), `hackrf` (native HackRF via the pinned sdroxide
  driver), `airspy` (native Airspy R2/Mini), `airspyhf` (native Airspy HF+) and
  `hydrasdr` (native HydraSDR RFOne), `elad` (native ELAD FDM), `rx888`
  (native RX-888 Mk2), `pluto` (PlutoSDR over IIOD), `sdrplay` (SDRplay RSP via
  the vendor API service), `lime` (LimeSDR via LimeSuite) and `fobos`
  (RigExpert Fobos via libfobos). All are **enabled by default** except
  `rade`, which is built only in the container images;
  use `--no-default-features` for a dependency-free build and add features
  back explicitly. Container images build with `--features rade`; binary and
  Electron release targets use the default features. The
  `hackrf`/`airspy`/`airspyhf`/`hydrasdr`/`elad`/`rx888`/`pluto`/`sdrplay`/
  `lime`/`fobos` drivers use the pinned `sdroxide` git crates and a local
  `sdroxide-dsp` shim under `serverrs/vendor/`. The last three open their
  vendor library (SDRplay API service, LimeSuite, libfobos) at runtime with
  `dlopen`; no SDK is required to build.
- `cargo test` runs the full default-feature suite; `cargo test
  --no-default-features` verifies the dependency-free stub build;
  `--no-default-features --features opus` covers Opus-only platforms, and
  `--features "rtlsdr bias-t"` covers the native USB driver without libopus.
- In this environment use `CARGO_HOME=/home/opencode/.cargo` for Cargo.
- Binary/CI releases are built by GitHub Actions (`Rust Binaries`,
  `Docker Publish`). `Rust Binaries` also builds Electron packages for Linux
  (AppImage/deb), macOS (dmg/zip) and Windows (NSIS/portable). Pushes to `main`
  publish `latest` and `main`; releases add plain semver tags, with historical
  `<version>-rust` / `latest-rust` aliases.
- CI caching: native binary jobs use `sccache` + `Swatinem/rust-cache`
  (crates only; compilation objects are shared via sccache). The Docker
  workflow builds amd64 and arm64 on native runners with per-architecture
  GHA layer caches, then merges the digests into one manifest.

## Releases & Versioning

The version is `MAJOR.MINOR.PATCH` and lives in **six hand-maintained places**
(nothing links them — `npm version` alone is not enough, and
`desktop/scripts/sync-version.cjs` only rewrites `desktop/package.json`
during Electron builds):

| File | What to change |
|------|----------------|
| `package.json` | `"version"` |
| `package-lock.json` | 4 occurrences: root, `client`, `desktop` workspace entries |
| `client/package.json` | `"version"` |
| `desktop/package.json` | `"version"` (also used for artifact names) |
| `serverrs/Cargo.toml` | `version` (this is what the binary/META report) |
| `serverrs/Cargo.lock` | the `name = "serverrs"` package entry only |

```bash
OLD=$(sed -n 's/^version = "\(.*\)"/\1/p' serverrs/Cargo.toml)
V=2.23.0
sed -i "s/\"version\": \"$OLD\"/\"version\": \"$V\"/" \
  package.json client/package.json desktop/package.json package-lock.json
sed -i "s/^version = \"$OLD\"/version = \"$V\"/" serverrs/Cargo.toml
sed -i "/^name = \"serverrs\"$/{n;s/^version = \".*\"$/version = \"$V\"/}" serverrs/Cargo.lock
# verify
grep -n "\"version\": \"$V\"" package.json client/package.json desktop/package.json
grep -n "^version = \"$V\"" serverrs/Cargo.toml
sed -n '/name = "serverrs"/,+1p' serverrs/Cargo.lock
```

Semver: **patch** = fixes/chores, **minor** = new features or wire-protocol
additions (client and server must stay compatible within a minor), **major** =
breaking config or protocol changes.

Release procedure:

1. Commit the code change first (`fix(...)` / `feat(...)`), separate from the bump.
2. Bump the six files and commit `chore(release): X.Y.Z`.
3. `git push origin main`.
4. `gh release create vX.Y.Z --target main --title "vX.Y.Z" --generate-notes`.

The tag is always `vX.Y.Z` on `main` and matches the bumped version. Publishing
a release fires `.github/workflows/rust-binaries.yml` (portable archives +
Electron packages) and `docker-publish.yml` (multi-arch images); both attach or
publish their own artifacts — never upload release assets by hand and never
move or reuse a released tag. A plain push to `main` only refreshes the
non-release `latest`/`main` builds.

## Git Rules

1. **Never commit or push** unless explicitly instructed in that message (e.g. "commit", "commit and push"). Working on code does NOT imply permission to commit.
2. **"Wrap up"** shorthand: update TODO.md with changes → `git commit` → `git push`. No release.
3. **"Ship it"** shorthand: full release — bump the version in all six files → `git commit` (`chore(release): X.Y.Z`) → `git push origin main` → `gh release create`. No need to ask again. Leave unrelated working-tree edits (local `config/config.yaml` tweaks, stray build artifacts) uncommitted.
4. **Never create a GitHub release** unless the user asks for one (explicitly or via "ship it").
5. Commit format: `<type>(<scope>): <summary>` (feat/fix/refactor/chore/docs/test/perf)

## Active Work

See [WORK.md](./WORK.md) for the current task backlog and
[rustport.md](./rustport.md) for the Rust port status, verified hardware
results, release packaging and compatibility notes.

