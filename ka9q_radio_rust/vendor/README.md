# Vendored `serverrs`

This directory contains the pure-Rust pieces of the no-sdr `serverrs` crate
that `ka9q_radio_rust` reuses:

* `dongle/` — native RTL-SDR, Airspy, Airspy HF+, HackRF, HydraSDR, ELAD,
  RX-888, Pluto, SDRplay, Lime and Fobos drivers.
* `decoders/` — ADS-B, AIS, VDL2, HFDL, ISM, NAVTEX, SSTV, WEFAX and the
  WSJT-family decoder infrastructure.
* `ws/`, `config.rs`, `dsp/`, `demod/` — supporting types used by those
  modules.

It is a copy of `serverrs/` from the no-sdr repository at the time of the
port.  Keeping it here makes `ka9q_radio_rust` build independently of the
parent tree.  Upstream is GPL-3.0-or-later; see the top-level `LICENSE`.

`vendor/sdroxide-dsp` is the small DSP shim used by the sdroxide drivers; the
root `Cargo.toml` patches the git `sdroxide-dsp` dependency to it.
