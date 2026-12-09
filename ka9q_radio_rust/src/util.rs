//! Small helpers shared by the port.

use num_complex::Complex32;
use std::net::{IpAddr, SocketAddr};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{GPS_EPOCH_UNIX, GPS_UTC_OFFSET, NTP_EPOCH};

/// Power ratio → dB.
#[inline]
pub fn power2dB(x: f32) -> f32 {
    if x > 0.0 {
        10.0 * x.log10()
    } else {
        f32::NEG_INFINITY
    }
}

/// dB → power ratio.
#[inline]
pub fn dB2power(x: f32) -> f32 {
    10.0f32.powf(x / 10.0)
}

/// Voltage ratio → dB.
#[inline]
pub fn voltage2dB(x: f32) -> f32 {
    if x > 0.0 {
        20.0 * x.log10()
    } else {
        f32::NEG_INFINITY
    }
}

/// dB → voltage ratio.
#[inline]
pub fn dB2voltage(x: f32) -> f32 {
    10.0f32.powf(x / 20.0)
}

/// Wrapped phase divided by 2π, i.e. the `cargpif()` helper in the C code.
#[inline]
pub fn cargpif(z: Complex32) -> f32 {
    z.arg() / std::f32::consts::PI
}

/// Phase of a complex number in cycles, in `(-0.5, 0.5]`.
#[inline]
pub fn phase_cycles(z: Complex32) -> f32 {
    cargpif(z)
}

/// Unwrap a phase difference in cycles into `(-0.5, 0.5]`.
#[inline]
pub fn wrap_cycles(x: f32) -> f32 {
    x - x.round()
}

/// Complex exponential from cycles.
#[inline]
pub fn cis_cycles(cycles: f32) -> Complex32 {
    let a = cycles * std::f32::consts::TAU;
    Complex32::new(a.cos(), a.sin())
}

/// Normalized sinc: sin(πx)/(πx).
#[inline]
pub fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let a = std::f64::consts::PI * x;
        a.sin() / a
    }
}

/// Round a requested sample rate to one of the rates the original code
/// prefers: multiples of 1 kHz up to 48 kHz, or integer multiples of 10 kHz.
pub fn round_samprate(x: u32) -> u32 {
    const LEGAL: [u32; 11] = [
        1000, 2000, 4000, 8000, 12000, 16000, 24000, 32000, 44100, 48000, 96000,
    ];
    for r in LEGAL {
        if x <= r + r / 10 {
            return r;
        }
    }
    // Otherwise snap to a multiple of 100 Hz, at least 1 kHz.
    ((x + 50) / 100 * 100).max(1000)
}

/// Current time in nanoseconds since the Unix epoch.
pub fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// Current time in nanoseconds since the GPS epoch (1980-01-06), ignoring
/// leap seconds as the original code does.
pub fn gps_time_ns() -> u64 {
    unix_time_ns()
        .saturating_add((GPS_EPOCH_UNIX as u64) * 1_000_000_000)
        .saturating_add(GPS_UTC_OFFSET * 1_000_000_000)
}

/// NTP timestamp (seconds since 1900, 32.32 fixed point) for an instant
/// expressed as Unix nanoseconds.
pub fn unix_ns_to_ntp(ns: u64) -> u64 {
    let secs = ns / 1_000_000_000 + NTP_EPOCH;
    let frac = ((ns % 1_000_000_000) as u128 * (1u128 << 32) / 1_000_000_000) as u64;
    (secs << 32) | frac
}

/// NTP short form (seconds since 1900, 16.16 fixed point) used by RTCP LSR.
pub fn unix_ns_to_ntp_short(ns: u64) -> u32 {
    let secs = (ns / 1_000_000_000 + NTP_EPOCH) as u32;
    let frac = ((ns % 1_000_000_000) as u128 * (1u128 << 16) / 1_000_000_000) as u32;
    (secs << 16) | frac
}

/// Parse an IPv4/IPv6 address and optional port.  Accepts `host:port`,
/// `[v6]:port` and bare addresses (port 0).  Hostnames are resolved through
/// the system resolver.
pub fn parse_socket(spec: &str) -> std::io::Result<SocketAddr> {
    if let Ok(sa) = spec.parse::<SocketAddr>() {
        return Ok(sa);
    }
    use std::net::ToSocketAddrs;
    spec.to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no address"))
}

/// Format a socket the way the C programs do (`ip:port`, brackets for IPv6).
pub fn format_socket(sa: &SocketAddr) -> String {
    match sa.ip() {
        IpAddr::V4(v4) => format!("{v4}:{}", sa.port()),
        IpAddr::V6(v6) => format!("[{v6}]:{}", sa.port()),
    }
}

/// Convert a finite `f32` to `i16` with saturation.
#[inline]
pub fn f32_to_i16_sat(x: f32) -> i16 {
    // Match import.h: clamp to ±32767, then round (not truncate).
    let y = x.clamp(-32767.0, 32767.0);
    y.round() as i16
}

/// Convert a finite `f32` to `i8` with saturation.
#[inline]
pub fn f32_to_i8_sat(x: f32) -> i8 {
    let y = x.clamp(-128.0, 127.0);
    y.round() as i8
}

/// A two-pole resonator gain helper used by the CTCSS and RDS code.
#[inline]
pub fn resonator_alpha(freq: f64, sample_rate: f64) -> f64 {
    (-2.0 * std::f64::consts::PI * freq / sample_rate).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_roundtrip() {
        assert!((dB2power(power2dB(3.0)) - 3.0).abs() < 1e-5);
    }

    #[test]
    fn phase_wrapping() {
        for x in [-1.7f32, -0.5, 0.0, 0.49, 0.5, 1.9] {
            let w = wrap_cycles(x);
            assert!(w >= -0.5 && w < 0.5 + 1e-6);
        }
    }

    #[test]
    fn rates() {
        assert_eq!(round_samprate(11_500), 12_000);
        assert_eq!(round_samprate(44_000), 44_100);
    }
}
