//! A Rust port of Phil Karn's `ka9q-radio`.
//!
//! The crate mirrors the original C package:
//!
//! * `radiod` — the multichannel SDR daemon (fast-convolution downconverter,
//!   demodulators, RTP multicast output, status beacons, command channel).
//! * `control`, `monitor`, `pcmrecord`, `pcmsend`, `pcmcat`, `opussend`,
//!   `metadump`, `powers`, `tune`, `fft-gen`, `sig_gen`, `ctcss` — the
//!   user-space utilities.
//!
//! The wire formats (RTP payload mappings, RTCP, and the ka9q-radio TLV
//! status/command protocol) are kept byte-compatible with the C package.
#![allow(non_snake_case)]

pub mod afsk;
pub mod audio;
pub mod ax25;
pub mod channel;
pub mod config;
pub mod control;
pub mod decoders;
pub mod demod;
pub mod dsp;
pub mod dump;
pub mod error;
pub mod frontend;
pub mod modes;
pub mod multicast;
pub mod netaudio;
pub mod oggopus;
pub mod pipeline;
pub mod radiod;
pub mod rawdecoders;
pub mod record;
pub mod report;
pub mod rtp;
pub mod status;
pub mod util;

pub use error::{Error, Result};

/// Package version reported by `--version` and in status metadata.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Git revision baked in at build time (best effort).
pub const GIT_VERSION: &str = match option_env!("KA9Q_GIT_VERSION") {
    Some(v) => v,
    None => "unknown",
};

/// Seconds between the NTP epoch (1900-01-01) and the Unix epoch (1970-01-01).
pub const NTP_EPOCH: u64 = 2_208_988_800;

/// The GPS epoch (1980-01-06) as Unix seconds.  GPS time ignores leap
/// seconds; the original code tracks the leap-second table separately.
pub const GPS_EPOCH_UNIX: i64 = 315_964_800;

/// GPS is ahead of UTC by the current leap-second offset (18 s since 2017).
pub const GPS_UTC_OFFSET: u64 = 18;

/// Default operating block time in seconds (20 ms, a legal Opus frame).
pub const DEFAULT_BLOCKTIME: f64 = 0.020;

/// Maximum number of statically configured channels.
pub const MAX_CHANNELS: usize = 2000;

/// Default multicast control/status port.
pub const DEFAULT_MCAST_PORT: u16 = 5004;
pub const DEFAULT_RTP_PORT: u16 = 5004;
pub const DEFAULT_RTCP_PORT: u16 = 5005;
pub const DEFAULT_STAT_PORT: u16 = 5006;

/// Maximum UDP datagram we will build (IPv4 jumbograms are larger, but every
/// practical ka9q-radio deployment stays below this).
pub const PKTSIZE: usize = 65536;

/// Length of the boot-time GPS/Unix offset used by status packets.
pub fn gps_epoch_ns() -> i128 {
    (GPS_EPOCH_UNIX as i128) * 1_000_000_000
}
