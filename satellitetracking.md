# SatTrack Bridge — native serial-to-CAT/PTT daemon plan

Status: **plan only** — no implementation yet.

## 1. Purpose

Build a small native companion app that lets an external satellite tracker
(no-sdr, an embedded controller, or any USB-serial host) control a real radio:

```
USB serial command source
        │  newline-delimited JSON
        ▼
┌───────────────────────┐
│ SatTrack Bridge       │
│  serial reader        │
│  state reducer        │
│  rig worker / queue   │
└───────────┬───────────┘
            │ TCP, line-oriented ASCII
            ▼
   skycatd  or  rigctld
      (RX and/or TX rig)
```

The bridge is not a satellite propagator and does not duplicate no-sdr. It only
turns externally supplied tune/mode/PTT state into the commands understood by
SkyCAT or Hamlib.

The recommended implementation language is **Rust** because it fits the no-sdr
stack, has mature serial/TCP crates, and can produce a single self-contained
binary for Windows, macOS, and Linux.

## 2. Goals and non-goals

### Goals

- Receive commands over a USB CDC-ACM serial port.
- Reconnect serial and TCP automatically.
- Drive `skycatd` (preferred for Icom/SkyCAT) or `rigctld` (Hamlib fallback).
- Support separate RX and TX CAT endpoints, shared-endpoint simplex, split,
  crossband, and duplex operation.
- Tune RX/TX in Hz, set mode, CTCSS tone, and PTT.
- Read back the physical dial/PTT state and publish it as serial status.
- Fail safe: never leave a transmitter keyed after a disconnect.
- Provide a tray/configuration UI and a headless CLI mode.

### Non-goals

- Satellite orbit propagation or Doppler calculation (no-sdr continues to do
  that).
- Antenna rotator control.
- Audio routing.
- Replacing rigctld/SkyCAT or implementing a radio driver from scratch.
- Browser integration. Browsers cannot open raw TCP or arbitrary serial ports;
  this app is the native bridge for that.

## 3. Serial protocol

### Transport

- USB CDC-ACM (or a configurable serial port).
- UTF-8, **newline-delimited JSON** (NDJSON), `\n` terminated.
- Maximum frame: 4096 bytes. Oversized/malformed lines are rejected and
  counted; they never affect the last valid state.
- Recommended baud: 115200 (CDC baud is often ignored, but keep a configurable
  value).
- Optional `crc32` field for noisy links; when present it covers the canonical
  JSON payload excluding the `crc32` field.
- Serial framing is deliberately request/response for writes and asynchronous
  for status. A sequence number lets the source match acknowledgements.

### Envelope

```json
{"v":1,"seq":42,"cmd":"tune","rx_hz":145800000,"tx_hz":435000000,"mode":"FM","split":false}
```

Response:

```json
{"v":1,"seq":42,"ok":true,"state":{"serial":true,"rx_connected":true,"tx_connected":true,"rx_hz":145800000,"tx_hz":435000000,"mode":"FM","ptt":false,"split":false}}
```

Error:

```json
{"v":1,"seq":42,"ok":false,"error":"rig_timeout","detail":"no reply from rigctld"}
```

### Commands

| Command | Fields | Behaviour |
|---|---|---|
| `hello` | `v` | Handshake; returns protocol version, app version, serial/rig capabilities |
| `status` | — | Returns current cached state |
| `tune` | `rx_hz`, optional `tx_hz`, optional `mode` | Tune one or both VFOs. Values in Hz |
| `mode` | `mode` | Set RX mode; set TX mode when split/second endpoint exists |
| `split` | `split`, optional `tx_hz` | Enable/disable split or duplex |
| `ctcss` | `ctcss_hz` | Encode tone in tenths of Hz for CAT; `0` disables |
| `ptt` | `ptt` | Key/unkey TX; default-deny unless `rig.allow_ptt` |
| `config` | partial config object | Runtime change of non-dangerous settings |
| `ping` | — | Liveness check |
| `stop` | — | Force PTT off and stop following |

Supported mode names on the serial side: `FM`, `NFM`, `AM`, `USB`, `LSB`,
`CW`, `CWR`, `DATA`, `DATA-USB`, `DATA-LSB`. The adapter maps these to backend
mode names/codes. Unknown modes are an error, not a guess.

### Status messages

Unsolicited status (1 Hz or on change):

```json
{"v":1,"type":"status","serial":true,"rx_connected":true,"tx_connected":true,"rx_hz":145800000,"tx_hz":145800000,"mode":"FM","ptt":false,"split":false,"rig":"rigctld","dial_source":"rig"}
```

Physical dial events (when readback is enabled and the radio's dial moved
independently):

```json
{"v":1,"type":"dial","rx_hz":145799120,"seq":0}
```

The controller should treat this as an operator override, not as a Doppler
update. If it wants to own the dial, it can configure `ignore_dial=true`.

### Coalescing and ordering

- The serial reader never writes directly to the rig socket.
- It updates a single **desired state** and wakes the rig worker.
- Tune updates are coalesced: only the latest frequency matters.
- PTT and split are not coalesced; they use an explicit queue and response.
- Maximum command processing rate to the rig: 10 Hz (configurable).
- Serial ACK is sent when the desired state is accepted, and a second
  asynchronous status reflects whether the rig applied it. This keeps the
  serial link responsive when the rig is slow.

## 4. Rig backends

### Selection

`rig.backend`: `auto`, `skycatd`, or `rigctld`.

- `auto`: try SkyCAT capability discovery (`a`); if it returns a valid
  capability document, use SkyCAT. Otherwise fall back to rigctld.
- Explicit selection is recommended once a station is configured.
- RX and TX endpoints are configured independently:
  - Same host/port: one connection and one engine.
  - Different host/port: two connections; RX and TX commands are routed to the
    appropriate engine.

### Connection

- `skycatd`: default `127.0.0.1:4532`; preferred SkyCAT daemon.
- `rigctld`: default `127.0.0.1:4532`; Hamlib fallback.
- Line-oriented ASCII, `\n` terminated.
- Write success is `RPRT 0`. Read replies are numeric or text lines.
- Timeouts:
  - connect: 2 s
  - send: 1 s
  - receive: 3 s
  - reconnect delay: 5 s with exponential backoff capped at 30 s
- Poll interval: 500 ms default, configurable 100–5000 ms.
- Read-back is disabled by default for `rigctld` if the radio is known to
  reject reads; otherwise enabled.
- The bridge caches last known state and reports `connected:false` rather than
  blocking the serial link.

### Command mapping

The adapter layer owns backend differences.

| Action | SkyCAT | rigctld |
|---|---|---|
| Read RX frequency | `f` | `f` |
| Read TX frequency | `i` | `f` on TX endpoint |
| Set RX frequency | `F <hz>` | `F <hz>` |
| Set TX frequency | `I <hz>` | `F <hz>` on TX endpoint |
| Set RX mode | `M <mode> 0` | `M <mode> 0` |
| Set TX mode | `X <mode> 0` | `M <mode> 0` on TX endpoint |
| Read PTT | `t` | `t` |
| Set PTT | `T 1` / `T 0` | `T 1` / `T 0` |
| CTCSS | `C <tenths_hz>` / `U TONE 0|1` | `C <tenths_hz>` where supported |
| Simplex/split setup | `U Simplex` / `U Split` / `U Duplex` | `V VFOA`, `S 0 VFOB`, `V VFOA` |
| Capabilities | `a` → JSON | known by config |

Mode values must be validated against the backend capability document or a
static mapping table. No silent fallback to FM.

### Dial and PTT safety

- PTT is disabled by default.
- If enabled, a watchdog unkeys after `ptt_timeout_sec` (default 120 s).
- Unkey immediately on:
  - serial disconnect
  - rig TCP disconnect
  - process shutdown or crash
  - malformed `ptt` command
  - `stop` command
- Never replay a cached `ptt:true` after reconnect. Frequency/mode may be
  reapplied, but PTT always comes back off.
- Optional TX frequency allowlist/denylist to prevent accidental out-of-band
  transmission.

## 5. Configuration

Recommended TOML (YAML/JSON also acceptable; choose one and keep it stable):

```toml
[serial]
port = "auto"          # or COM7 / /dev/ttyACM0
baud = 115200
reconnect_ms = 2000
max_frame = 4096

[rig]
backend = "auto"       # auto | skycatd | rigctld
poll_ms = 500
tune_rate_hz = 10
ignore_dial = false
ptt_timeout_sec = 120
allow_ptt = false

[rig.rx]
host = "127.0.0.1"
port = 4532

[rig.tx]
host = "127.0.0.1"     # same endpoint = simplex/shared engine
port = 4532

[ui]
start_minimized = true
launch_at_login = false
```

Secrets are not expected (rigctld/SkyCAT are local). If a future TCP backend
adds authentication, store it in the OS credential store, not plain TOML.

## 6. Native application design

### Recommended stack

- **Core:** Rust + Tokio.
- **Serial:** `tokio-serial` (or `serialport` with a dedicated blocking task).
- **TCP:** Tokio.
- **Config:** `serde` + TOML.
- **CLI:** `clap`.
- **Logging:** `tracing` + rolling file logs.
- **UI:** **Tauri 2** tray/config shell over the same Rust core, or a first
  milestone of CLI-only daemon. Tauri provides native installers, tray support,
  and a small configuration window without duplicating the bridge logic.
- **Single-instance guard:** OS mutex/lock file so two bridges cannot fight over
  one serial port.

### Components

```
src/
  main.rs                 CLI / app bootstrap
  config.rs               validation + defaults
  serial/
    reader.rs             NDJSON framing, CRC, reconnect
    protocol.rs           command/response structs
  rig/
    mod.rs                backend trait + shared state
    skycat.rs             SkyCAT adapter
    rigctld.rs            Hamlib adapter
    state.rs              desired/current state, coalescing
    safety.rs             PTT watchdog and interlocks
  ui/                     Tauri commands, tray status, config
  logging.rs
```

### Threading / ownership

- One async serial reader task.
- One rig supervisor task per RX/TX endpoint.
- Shared `watch` channel for desired state, `mpsc` for PTT/split commands.
- No unbounded queues.
- All serial output is serialized through one writer task.

### UI / tray

- Status icon: green = serial + rig connected; amber = degraded; red = error.
- Status panel:
  - serial port and connection
  - backend and RX/TX endpoint state
  - cached RX/TX frequency, mode, split, PTT
  - last command, last error, reconnect count
- Configuration:
  - serial port + baud + auto-detect
  - backend auto/SkyCAT/rigctld
  - RX/TX host/port and shared-endpoint indicator
  - poll rate, tune rate, ignore dial
  - allow PTT (with explicit warning/confirmation), PTT timeout
  - test buttons: read frequency, set test frequency, read PTT
- Logs window with a "copy diagnostics" button.

## 7. Packaging and platform notes

### Windows

- Single `.exe` plus portable zip; optional NSIS/MSI installer.
- CDC-ACM appears as `COMx`; enumerate friendly names via WMI.
- Code-sign if distributing publicly.
- Optional start-at-login via registry/task scheduler.

### macOS

- `.app` + `.dmg`; notarization recommended for distribution.
- CDC-ACM appears as `/dev/cu.usbmodem*`; prefer `cu.*` over `tty.*`.
- Tray menu bar item; launch-at-login via Login Items.

### Linux

- AppImage and `.deb`.
- udev rule for stable serial symlink, e.g.
  `/dev/serial/by-id/...`; document group permissions (`dialout`).
- systemd user service for headless mode.
- Tray support depends on desktop environment; CLI mode remains available.

## 8. Failure handling

| Failure | Behaviour |
|---|---|
| Serial unplug | Unkey PTT, keep process alive, retry serial every 2 s, status red |
| Rig TCP down | Keep serial alive, report error, retry with backoff, do not key PTT |
| Rig timeout on tune | Keep latest desired frequency, retry once, report degraded |
| Rig timeout on PTT | Force unkey, report error, require explicit re-key |
| Malformed serial line | Ignore line, increment counter, optional error reply with sequence |
| Duplicate sequence | Idempotently acknowledge, do not replay PTT |
| Physical dial moved | Emit `dial` event unless `ignore_dial`; do not fight the knob |
| App crash | OS/serial close should drop PTT; watchdog in rig? document that PTT safety ultimately depends on radio/CAT timeout |

## 9. Test plan

### Unit

- NDJSON parser: fragmentation, oversize, invalid UTF-8, CRC, duplicate seq.
- Command validation and mode mapping.
- State reducer: tune coalescing, split/duplex transitions, PTT watchdog.
- Adapter formatting for every command on both backends.
- Reconnect/backoff state machine.

### Integration without hardware

- Mock `rigctld`/`skycatd` TCP server (Rust test or Python script).
- `socat` PTY pair as the serial device; feed NDJSON and assert TCP command
  sequences.
- Fault injection: delays, dropped TCP, `RPRT -1`, malformed replies,
  disconnect while PTT is on.
- Latency benchmark: serial command → TCP write, target p95 < 50 ms on a local
  host; tune coalescing must keep up with 10 Hz updates.

### Hardware

- Icom radio via `skycatd`: tune/mode/split/PTT/CTCSS/readback.
- Non-Icom radio via `rigctld`.
- Separate RX and TX radios/endpoints.
- USB unplug/replug, app restart, radio power cycle.
- Verify PTT unkeys on bridge kill (`SIGKILL`) within CAT timeout or sooner.

## 10. Milestones

1. **Protocol + config spec** (0.5 day)
   - Freeze NDJSON envelope, command set, mode names, error codes.
2. **Headless Rust core** (1–2 days)
   - Serial reader, state reducer, config, logging, `rigctld` adapter.
3. **SkyCAT adapter + dual RX/TX** (1–2 days)
   - Capability discovery, split/duplex, CTCSS, dial readback.
4. **Safety + integration tests** (1 day)
   - PTT watchdog, disconnect handling, mock daemons, PTY tests.
5. **Tray/config UI** (1–2 days)
   - Tauri shell, status, config, test buttons, launch-at-login.
6. **Packaging + hardware validation** (1–2 days)
   - Windows/macOS/Linux artifacts, udev/systemd docs, real rig tests.

Total estimate: roughly **6–10 working days** for a production-quality first
release, assuming at least one real rig and both CAT daemons are available for
testing. A CLI-only prototype can be ready in 2–3 days.

## 11. Open questions

1. What is the exact USB serial device and protocol source? A CDC-ACM adapter
   from a PC, or an embedded controller? Are VID/PID filters needed?
2. Which OS is the primary target for the first release?
3. Which radio(s) must be supported at launch: Icom/SkyCAT, Yaesu/rigctld,
   both?
4. Is PTT in scope for the first release, or should it ship RX-only and add TX
   after hardware validation?
5. Does the controller need to receive physical dial movements, or should the
   bridge always own the frequency (`ignore_dial=true`)?
6. Is a server-side CAT bridge also wanted for no-sdr (browser → server →
   rigctld), or is the native USB-serial app the only path?
7. Rotator control: explicitly out of scope for now, but should the protocol
   reserve fields for future azimuth/elevation commands?

## 12. Reference: SkyRoof CAT behaviour

SkyRoof's Sky View panel is display-only; rig control is its separate CAT
layer. It uses an external daemon over TCP, not direct serial or in-process
Hamlib:

- Preferred: `skycatd` (SkyCAT).
- Fallback: `rigctld` (Hamlib).
- Default endpoint: `127.0.0.1:4532`.
- Defaults: 500 ms command delay, 1000 ms send timeout, 3000 ms receive
  timeout, 5000 ms reconnect delay, 10 Hz tuning step.
- RX and TX CAT settings can share one endpoint or use two radios.
- Reads/writes: `f`/`i`, `F`/`I`, `M`/`X`, `T`, `t`, `C`, `U`.
- SkyCAT capability discovery uses `a` and returns a JSON capability document.
- Supports RxOnly, TxOnly, Simplex, Split, Duplex, crossband, dial read-back,
  transverter offsets, and PTT.

This plan keeps the same separation of concerns but makes the serial protocol
explicit and adds fail-safe PTT handling and cross-platform packaging.
