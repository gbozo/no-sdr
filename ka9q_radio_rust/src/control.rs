//! Client-side control API for radiod, plus the status decoder used by
//! `control`, `monitor`, `pcmrecord`, etc.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::config::Dictionary;
use crate::modes::{make_maddr, ChannelConfig};
use crate::multicast::{parse_dest, set_multicast_all, set_multicast_interface, UdpReceiver};
use crate::rtp::Encoding;
use crate::status::{
    decode_status, ChannelStatus, DemodType, Encoder, FrontendStatus, PacketType, StatusType,
};
use crate::util::power2dB;
use crate::{Result, DEFAULT_MCAST_PORT, DEFAULT_STAT_PORT, PKTSIZE};

/// A client session connected to one radiod status group.
pub struct ControlClient {
    cmd: UdpSocket,
    listen: UdpReceiver,
    /// Passive channel-status beacons arrive on `group:5006` in the C tools.
    /// The Rust radiod also binds commands on the configured group port, so
    /// the two addresses are kept separate here.
    status_listen: Option<UdpReceiver>,
    group: SocketAddr,
    /// Legacy/C-compatible command destination (`group:5006`).
    compat_dest: Option<SocketAddr>,
    pub frontend: FrontendStatus,
    pub channels: HashMap<u32, ChannelStatus>,
    pub verbose: u8,
}

impl ControlClient {
    /// Connect to the status group named by `status` (a literal multicast
    /// address or a site name hashed to a multicast group, as radiod does).
    pub fn connect(status: &str, iface: Option<&str>) -> Result<Self> {
        Self::connect_filtered(status, iface, None)
    }

    /// Like [`connect`](Self::connect), but request source-specific
    /// multicast when `source` names the sender.  The kernel join is
    /// best-effort; callers can still filter returned events by source.
    pub fn connect_filtered(
        status: &str,
        iface: Option<&str>,
        source: Option<IpAddr>,
    ) -> Result<Self> {
        let group = match parse_dest(status, DEFAULT_MCAST_PORT) {
            Ok(g) => g,
            Err(_) => {
                let ip = Ipv4Addr::from(make_maddr(status));
                SocketAddr::new(ip.into(), DEFAULT_MCAST_PORT)
            }
        };
        let bind = match group {
            SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
        };
        let cmd = UdpSocket::bind(bind)?;
        cmd.set_read_timeout(Some(Duration::from_millis(500)))?;
        let _ = cmd.set_multicast_loop_v4(true);
        let local = SocketAddr::new(
            match group {
                SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            },
            group.port(),
        );
        let listen = UdpReceiver::bind_source(
            local,
            group.ip().is_multicast().then_some(group),
            source,
            iface,
        )?;
        let _ = set_multicast_all(listen.socket(), false);
        listen.set_read_timeout(Some(Duration::from_millis(250)))?;
        let _ = set_multicast_interface(&cmd, group, iface);
        // The C tools resolve the status group with DEFAULT_STAT_PORT (5006),
        // while this port binds commands on the configured port (usually
        // 5004).  Join 5006 for passive channel beacons unless the caller
        // already asked for it, and send commands to both defaults so the
        // tool works with either daemon.
        let status_listen = if group.port() != DEFAULT_STAT_PORT {
            let status_local = match group {
                SocketAddr::V4(_) => {
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_STAT_PORT)
                }
                SocketAddr::V6(_) => {
                    SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), DEFAULT_STAT_PORT)
                }
            };
            let status_group = group
                .ip()
                .is_multicast()
                .then(|| SocketAddr::new(group.ip(), DEFAULT_STAT_PORT));
            UdpReceiver::bind_source(status_local, status_group, source, iface)
                .ok()
                .map(|r| {
                    let _ = set_multicast_all(r.socket(), false);
                    let _ = r.set_read_timeout(Some(Duration::from_millis(250)));
                    r
                })
        } else {
            None
        };
        let compat_dest = (group.port() == DEFAULT_MCAST_PORT)
            .then(|| SocketAddr::new(group.ip(), DEFAULT_STAT_PORT));
        Ok(Self {
            cmd,
            listen,
            status_listen,
            group,
            compat_dest,
            frontend: FrontendStatus::default(),
            channels: HashMap::new(),
            verbose: 0,
        })
    }

    pub fn group(&self) -> SocketAddr {
        self.group
    }

    fn send_encoder(&self, enc: Encoder, dest: Option<SocketAddr>) -> Result<()> {
        let packet = enc.finish();
        match dest {
            Some(d) => {
                self.cmd.send_to(&packet, d)?;
            }
            None => {
                self.cmd.send_to(&packet, self.group)?;
                if let Some(d) = self.compat_dest {
                    if d != self.group {
                        // The C daemon listens on the status port; the Rust
                        // daemon listens on the configured control port.
                        let _ = self.cmd.send_to(&packet, d);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn send_raw(&self, ssrc: u32, tag: u64, build: impl FnOnce(&mut Encoder)) -> Result<()> {
        let mut e = Encoder::with_capacity(256);
        e.buf.push(PacketType::Command as u8);
        e.int32(StatusType::OUTPUT_SSRC, ssrc);
        if tag != 0 {
            e.int64(StatusType::COMMAND_TAG, tag);
        }
        build(&mut e);
        e.eol();
        self.send_encoder(e, None)
    }

    pub fn poll_frontend(&self) -> Result<()> {
        self.send_raw(0, 0, |_| {})
    }

    pub fn poll_all(&self, tag: u64) -> Result<()> {
        self.send_raw(0xffff_ffff, tag, |_| {})
    }

    pub fn poll(&self, ssrc: u32, tag: u64) -> Result<()> {
        self.send_raw(ssrc, tag, |_| {})
    }

    pub fn tune(&self, ssrc: u32, hz: f64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.double(StatusType::RADIO_FREQUENCY, hz);
        })
    }

    pub fn set_shift(&self, ssrc: u32, hz: f64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.double(StatusType::SHIFT_FREQUENCY, hz);
        })
    }

    pub fn set_samprate(&self, ssrc: u32, rate: u32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::OUTPUT_SAMPRATE, rate);
        })
    }

    pub fn set_demod(&self, ssrc: u32, demod: DemodType) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::DEMOD_TYPE, demod as i32 as i64);
        })
    }

    pub fn set_filter(&self, ssrc: u32, low: f32, high: f32, beta: Option<f32>) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::LOW_EDGE, low);
            e.float(StatusType::HIGH_EDGE, high);
            if let Some(b) = beta {
                e.float(StatusType::KAISER_BETA, b);
            }
        })
    }

    pub fn set_squelch(&self, ssrc: u32, open_db: f32, close_db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::SQUELCH_OPEN, open_db);
            e.float(StatusType::SQUELCH_CLOSE, close_db);
        })
    }

    pub fn set_snr_squelch(&self, ssrc: u32, on: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::SNR_SQUELCH, on);
        })
    }

    pub fn set_pll(&self, ssrc: u32, on: bool, square: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::PLL_ENABLE, on || square);
            e.boolean(StatusType::PLL_SQUARE, square);
        })
    }

    pub fn set_agc(&self, ssrc: u32, on: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::AGC_ENABLE, on);
        })
    }

    pub fn set_gain(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::GAIN, db);
        })
    }

    /// Front-end RF gain / attenuation (`RF_GAIN` / `RF_ATTEN`).
    pub fn set_rf_gain(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::RF_GAIN, db);
        })
    }

    pub fn set_rf_attenuation(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::RF_ATTEN, db.abs());
        })
    }

    pub fn set_headroom(&self, ssrc: u32, db: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::HEADROOM, db);
        })
    }

    pub fn set_encoding(&self, ssrc: u32, enc: Encoding) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_ENCODING, enc as i32 as i64);
        })
    }

    pub fn set_channels(&self, ssrc: u32, channels: u8) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_CHANNELS, channels as i64);
        })
    }

    pub fn set_ttl(&self, ssrc: u32, ttl: u8) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::OUTPUT_TTL, ttl as i64);
        })
    }

    pub fn set_resolution_bw(&self, ssrc: u32, hz: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::RESOLUTION_BW, hz.abs());
        })
    }

    pub fn set_bin_count(&self, ssrc: u32, bins: u32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::BIN_COUNT, bins.max(1));
        })
    }

    pub fn set_crossover(&self, ssrc: u32, hz: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::CROSSOVER, hz.abs());
        })
    }

    pub fn set_spectrum_window(&self, ssrc: u32, window: u32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::WINDOW_TYPE, window as i64);
        })
    }

    pub fn set_spectrum_avg(&self, ssrc: u32, avg: u32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::SPECTRUM_AVG, avg.max(1));
        })
    }

    pub fn set_spectrum_overlap(&self, ssrc: u32, overlap: f32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.float(StatusType::SPECTRUM_OVERLAP, overlap.clamp(0.0, 0.95));
        })
    }

    pub fn set_filter2(&self, ssrc: u32, blocks: i32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::FILTER2, blocks.abs().min(10) as i64);
        })
    }

    pub fn set_maxdelay(&self, ssrc: u32, frames: i32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::MAXDELAY, frames.unsigned_abs().min(12));
        })
    }

    pub fn set_update(&self, ssrc: u32, frames: i32) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int32(StatusType::STATUS_INTERVAL, frames.unsigned_abs());
        })
    }

    pub fn set_sweep(
        &self,
        ssrc: u32,
        rate: Option<f64>,
        duration: Option<f64>,
        period: Option<f64>,
        start: Option<f64>,
    ) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            if let Some(v) = rate {
                e.double(StatusType::SWEEP_RATE, v);
            }
            if let Some(v) = duration {
                e.double(StatusType::SWEEP_DURATION, v.abs());
            }
            if let Some(v) = period {
                e.double(StatusType::SWEEP_PERIOD, v.abs());
            }
            if let Some(v) = start {
                e.double(StatusType::SWEEP_START, v);
            }
        })
    }

    pub fn set_independent_sideband(&self, ssrc: u32, on: bool) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.boolean(StatusType::INDEPENDENT_SIDEBAND, on);
        })
    }

    pub fn set_preset(&self, ssrc: u32, preset: &str) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.string(StatusType::PRESET, preset);
        })
    }

    pub fn set_lifetime(&self, ssrc: u32, blocks: i64) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.int(StatusType::LIFETIME, blocks);
        })
    }

    pub fn set_dest(&self, ssrc: u32, dest: SocketAddr) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.socket(StatusType::OUTPUT_DATA_DEST_SOCKET, &dest);
        })
    }

    /// Receive one status packet from the command reply socket, the passive
    /// channel-status group, or the configured status group, updating
    /// `frontend` and `channels`.
    pub fn recv(&mut self) -> Option<StatusEvent> {
        let mut buf = [0u8; PKTSIZE];
        for _ in 0..8 {
            let got = match self.cmd.recv_from(&mut buf) {
                Ok(v) => Some(v),
                Err(_) => match self.status_listen.as_ref() {
                    Some(r) => match r.recv(&mut buf) {
                        Ok(v) => Some(v),
                        Err(_) => self.listen.recv(&mut buf).ok(),
                    },
                    None => self.listen.recv(&mut buf).ok(),
                },
            };
            let Some((n, src)) = got else {
                return None;
            };
            if n < 2 || buf[0] != PacketType::Status as u8 {
                continue;
            }
            let mut ch = ChannelStatus::default();
            if decode_status(&buf[..n], &mut self.frontend, &mut ch).is_ok() {
                if ch.ssrc != 0 {
                    self.channels.insert(ch.ssrc, ch.clone());
                }
                return Some(StatusEvent {
                    source: src,
                    ssrc: ch.ssrc,
                    frontend: self.frontend.clone(),
                    channel: if ch.ssrc != 0 { Some(ch) } else { None },
                });
            }
        }
        None
    }

    /// Wait up to `timeout` for status events.
    pub fn wait(&mut self, timeout: Duration) -> Vec<StatusEvent> {
        let end = Instant::now() + timeout;
        let mut events = Vec::new();
        while Instant::now() < end {
            if let Some(e) = self.recv() {
                events.push(e);
            } else {
                break;
            }
        }
        events
    }
}

#[derive(Debug, Clone)]
pub struct StatusEvent {
    pub source: SocketAddr,
    pub ssrc: u32,
    pub frontend: FrontendStatus,
    pub channel: Option<ChannelStatus>,
}

/// Resolve the status/data name from a config file.
pub fn status_name_from_config(path: &std::path::Path) -> Result<String> {
    let d = Dictionary::load(path)?;
    Ok(d.get_string("global", "status", "radiod.local").to_string())
}

/// Resolve a channel data group from a config section.
pub fn data_group_from_config(path: &std::path::Path, section: &str) -> Result<Option<SocketAddr>> {
    let d = Dictionary::load(path)?;
    let Some(v) = d.get(section, "data") else {
        return Ok(None);
    };
    Ok(parse_dest(v, crate::DEFAULT_RTP_PORT).ok())
}

/// Build a status/data name from channel config (used by tools).
pub fn channel_data_name(cfg: &ChannelConfig) -> String {
    cfg.data
        .clone()
        .unwrap_or_else(|| format!("{}.local", cfg.name.replace(' ', "-")))
}

/// Parse a frequency argument (`14.074m`, `14m074`, or plain Hz).
pub fn parse_frequency_arg(s: &str) -> Option<f64> {
    crate::config::parse_number(s)
}

/// Parse an SSRC argument.  `0x`/`0X` selects hexadecimal, everything else is
/// decimal; this matches the C `pcmcat` documentation ("hex ssrc requires 0x
/// prefix") and avoids treating a plain decimal SSRC as hexadecimal.
pub fn parse_ssrc(s: &str) -> Option<u32> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u32>().ok()
    }
}

/// Derived channel signal-to-noise ratio in dB, matching `gen_locals()` in
/// `control.c`: signal power is the baseband power less the noise power in
/// the filter bandwidth, and S/N is that ratio divided by the noise
/// bandwidth.
pub fn channel_snr(c: &ChannelStatus) -> f32 {
    let noise_bw = (c.filter_high - c.filter_low).abs();
    if !(noise_bw > 0.0) || !(c.n0 > 0.0) {
        return f32::NEG_INFINITY;
    }
    let noise = c.n0 * noise_bw;
    let sig = (c.bb_power - noise).max(0.0);
    power2dB(sig / noise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrc_accepts_decimal_and_hex() {
        assert_eq!(parse_ssrc("12345678"), Some(12_345_678));
        assert_eq!(parse_ssrc("0xbc614e"), Some(12_345_678));
        assert_eq!(parse_ssrc("0XBC614E"), Some(12_345_678));
        assert_eq!(parse_ssrc("nope"), None);
    }

    #[test]
    fn derived_snr_subtracts_noise_bandwidth() {
        let mut c = ChannelStatus::default();
        c.bb_power = 2.0;
        c.n0 = 1e-6;
        c.filter_low = 0.0;
        c.filter_high = 2400.0;
        // (2 - 0.0024) / 0.0024 ≈ 832.3 -> 29.2 dB
        let snr = channel_snr(&c);
        assert!((snr - 29.2).abs() < 0.1, "snr = {snr}");
    }

    #[test]
    fn derived_snr_is_neg_inf_for_zero_noise() {
        let mut c = ChannelStatus::default();
        c.bb_power = 1.0;
        c.n0 = 0.0;
        c.filter_low = -100.0;
        c.filter_high = 100.0;
        assert!(channel_snr(&c).is_infinite());
    }
}
