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
use crate::{Result, DEFAULT_RTP_PORT, DEFAULT_STAT_PORT, PKTSIZE};

/// A client session connected to one radiod status group.
///
/// `radiod` publishes status beacons and accepts commands on the same
/// multicast group and port (`group:5006` by default, `DEFAULT_STAT_PORT`).
/// Earlier versions of this client resolved the group on the RTP port and
/// duplicated every command to both 5004 and 5006; that split is gone — all
/// traffic uses the single resolved status group.
pub struct ControlClient {
    cmd: UdpSocket,
    listen: UdpReceiver,
    group: SocketAddr,
    pub frontend: FrontendStatus,
    pub channels: HashMap<u32, ChannelStatus>,
    pub verbose: u8,
}

/// Resolve a `-s/--group`/config `[global] status` value to the status group.
///
/// An explicit `host:port` wins; a bare name or address gets
/// [`DEFAULT_STAT_PORT`], matching `resolve_mcast(target, ..., DEFAULT_STAT_PORT)`
/// in the C tools.  As a last resort a site name is hashed to a multicast
/// group, exactly as radiod does.
pub fn resolve_status_group(status: &str) -> SocketAddr {
    match parse_dest(status, DEFAULT_STAT_PORT) {
        Ok(g) => g,
        Err(_) => {
            let ip = Ipv4Addr::from(make_maddr(status));
            SocketAddr::new(ip.into(), DEFAULT_STAT_PORT)
        }
    }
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
        let group = resolve_status_group(status);
        let wildcard = |port: u16| match group {
            SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port),
        };
        // Commands are sent from an ephemeral port; poll replies are unicast
        // back to this socket as well as to the status group, so the reply
        // port is learned from the command itself (`pkt.source`).
        let cmd = UdpSocket::bind(wildcard(0))?;
        cmd.set_read_timeout(Some(Duration::from_millis(20)))?;
        let _ = cmd.set_multicast_loop_v4(true);
        // Join the status group only for multicast.  For a unicast status
        // address radiod itself owns that port; binding it here with
        // SO_REUSEPORT would let the kernel divert our own command datagrams
        // away from radiod.  Unicast replies arrive on the command socket
        // instead (`pkt.source`), so the listener is unnecessary there.
        let multicast = group.ip().is_multicast();
        let listen = UdpReceiver::bind_source(
            wildcard(if multicast { group.port() } else { 0 }),
            multicast.then_some(group),
            source,
            iface,
        )?;
        let _ = set_multicast_all(listen.socket(), false);
        listen.set_read_timeout(Some(Duration::from_millis(if multicast { 40 } else { 1 })))?;
        let _ = set_multicast_interface(&cmd, group, iface);
        Ok(Self {
            cmd,
            listen,
            group,
            frontend: FrontendStatus::default(),
            channels: HashMap::new(),
            verbose: 0,
        })
    }

    pub fn group(&self) -> SocketAddr {
        self.group
    }

    /// Build a command packet, including the leading packet-type byte.
    ///
    /// Kept separate from the socket so command encoding can be tested (and
    /// reused by tools that batch commands) without a live network.
    pub fn command_packet(ssrc: u32, tag: u64, build: impl FnOnce(&mut Encoder)) -> Vec<u8> {
        let mut e = Encoder::with_capacity(256);
        e.buf.push(PacketType::Command as u8);
        e.int32(StatusType::OUTPUT_SSRC, ssrc);
        if tag != 0 {
            e.int64(StatusType::COMMAND_TAG, tag);
        }
        build(&mut e);
        e.eol();
        e.finish()
    }

    /// Send a packet to the single resolved status group.
    fn send_packet(&self, packet: &[u8]) -> Result<()> {
        self.cmd.send_to(packet, self.group)?;
        Ok(())
    }

    pub fn send_raw(&self, ssrc: u32, tag: u64, build: impl FnOnce(&mut Encoder)) -> Result<()> {
        let packet = Self::command_packet(ssrc, tag, build);
        self.send_packet(&packet)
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

    /// Delete a dynamic channel.
    ///
    /// `radio.c` only counts a lifetime down while it is positive
    /// (`if(chan->lifetime > 0 && --chan->lifetime <= 0)`), so `LIFETIME 0`
    /// means *never expire* — the opposite of a delete.  A lifetime of one
    /// block makes the channel worker tear itself down after the next block.
    pub fn delete_channel(&self, ssrc: u32) -> Result<()> {
        self.set_lifetime(ssrc, 1)
    }

    pub fn set_dest(&self, ssrc: u32, dest: SocketAddr) -> Result<()> {
        self.send_raw(ssrc, 0, |e| {
            e.socket(StatusType::OUTPUT_DATA_DEST_SOCKET, &dest);
        })
    }

    /// Receive one status packet from the passive status group or from a
    /// unicast poll reply, updating `frontend` and `channels`.
    ///
    /// The status group is always serviced first.  If the command-reply
    /// socket were read first it would consume its full timeout on every
    /// call, so an all-channel poll would only collect one channel per
    /// timeout instead of draining the burst of beacons.
    pub fn recv(&mut self) -> Option<StatusEvent> {
        let mut buf = [0u8; PKTSIZE];
        for _ in 0..8 {
            let got = match self.listen.recv(&mut buf) {
                Ok(v) => Some(v),
                Err(_) => self.cmd.recv_from(&mut buf).ok(),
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
    ///
    /// Keeps collecting for the whole window; `recv()` already bounds each
    /// individual socket read, so an all-channel poll has time to stagger its
    /// replies across the connected channels instead of stopping at the first
    /// quiet gap.
    pub fn wait(&mut self, timeout: Duration) -> Vec<StatusEvent> {
        let end = Instant::now() + timeout;
        let mut events = Vec::new();
        while Instant::now() < end {
            if let Some(e) = self.recv() {
                events.push(e);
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

/// Resolve the data group a config section's channels publish on.
///
/// `radiod` uses the section's `data` key, then `[global] data`, then the
/// `<section>.local` convention (`modes.c`/`radio.c`).  Tools use this to map
/// `-c SECTION` onto the channels whose status beacon reports that output
/// group, because the channel name itself is not part of the C status format.
pub fn section_data_group(dict: &Dictionary, section: &str) -> Option<SocketAddr> {
    if let Some(v) = dict.get(section, "data") {
        if let Ok(sa) = parse_dest(v, DEFAULT_RTP_PORT) {
            return Some(sa);
        }
    }
    if let Some(v) = dict.get("global", "data") {
        if let Ok(sa) = parse_dest(v, DEFAULT_RTP_PORT) {
            return Some(sa);
        }
    }
    let name = format!("{}.local", section.replace(' ', "-"));
    if let Ok(sa) = parse_dest(&name, DEFAULT_RTP_PORT) {
        return Some(sa);
    }
    Some(SocketAddr::new(
        Ipv4Addr::from(make_maddr(&name)).into(),
        DEFAULT_RTP_PORT,
    ))
}

/// Deterministically pick one channel from a set of status beacons.
///
/// Selection order:
///
/// 1. an exact (case-insensitive) preset/section match,
/// 2. the config section's output data group, which both resolves sections
///    whose preset differs from the section name and disambiguates duplicate
///    presets,
/// 3. a unique substring match on the preset,
/// 4. the only channel, when no section was requested.
///
/// Anything else is an error naming the candidates and their SSRCs.  A plain
/// `HashMap` iteration order is never used, so repeated invocations always
/// choose the same channel.  The caller should present `--ssrc` as the
/// escape hatch.
pub fn select_channel(
    channels: &HashMap<u32, ChannelStatus>,
    section: Option<&str>,
    data_group: Option<SocketAddr>,
) -> std::result::Result<u32, String> {
    if channels.is_empty() {
        return Err(
            "no channels found (is radiod running and publishing status on this group?)".into(),
        );
    }
    let Some(section) = section.map(str::trim).filter(|s| !s.is_empty()) else {
        if channels.len() == 1 {
            return Ok(*channels.keys().next().unwrap());
        }
        let ssrcs = sorted_ssrcs(channels);
        return Err(format!(
            "multiple channels are visible; select one with -c SECTION or --ssrc HEX ({})",
            describe_channels(channels, &ssrcs)
        ));
    };
    let needle = section.to_ascii_lowercase();

    // 1. Exact preset/section name.
    let exact = matching(channels, |c| c.preset.eq_ignore_ascii_case(&needle));
    if let [one] = exact.as_slice() {
        return Ok(*one);
    }

    // 2. Output data group from the config section.  This disambiguates
    //    sections that share a preset (e.g. two "fm" sections), and resolves
    //    sections whose preset differs from the config section name.
    if let Some(group) = data_group {
        let on_group = matching(channels, |c| {
            c.output_dest.map(|d| d.ip() == group.ip()).unwrap_or(false)
        });
        if exact.len() > 1 {
            let narrowed: Vec<u32> = exact
                .iter()
                .copied()
                .filter(|ssrc| on_group.contains(ssrc))
                .collect();
            return match narrowed.as_slice() {
                [one] => Ok(*one),
                [] => Err(ambiguous(section, &exact, channels)),
                many => Err(ambiguous(section, many, channels)),
            };
        }
        if let [one] = on_group.as_slice() {
            return Ok(*one);
        }
        if on_group.len() > 1 {
            return Err(format!(
                "section '{section}' data group {} matches {} channels; use --ssrc HEX ({})",
                group.ip(),
                on_group.len(),
                describe_channels(channels, &on_group)
            ));
        }
    }

    if exact.len() > 1 {
        return Err(ambiguous(section, &exact, channels));
    }

    // 3. Unique substring match (e.g. preset "wfms" for -c wfm).
    let partial = matching(channels, |c| {
        c.preset.to_ascii_lowercase().contains(&needle)
    });
    if let [one] = partial.as_slice() {
        return Ok(*one);
    }
    if partial.len() > 1 {
        return Err(ambiguous(section, &partial, channels));
    }

    let ssrcs = sorted_ssrcs(channels);
    Err(format!(
        "no channel matches section '{section}'; visible channels: {}",
        describe_channels(channels, &ssrcs)
    ))
}

fn ambiguous(section: &str, matches: &[u32], channels: &HashMap<u32, ChannelStatus>) -> String {
    format!(
        "section '{section}' matches {} channels; use --ssrc HEX ({})",
        matches.len(),
        describe_channels(channels, matches)
    )
}

fn matching<F>(channels: &HashMap<u32, ChannelStatus>, pred: F) -> Vec<u32>
where
    F: Fn(&ChannelStatus) -> bool,
{
    let mut out: Vec<u32> = channels
        .iter()
        .filter(|(_, c)| pred(c))
        .map(|(&ssrc, _)| ssrc)
        .collect();
    out.sort_unstable();
    out
}

fn sorted_ssrcs(channels: &HashMap<u32, ChannelStatus>) -> Vec<u32> {
    let mut out: Vec<u32> = channels.keys().copied().collect();
    out.sort_unstable();
    out
}

fn describe_channels(channels: &HashMap<u32, ChannelStatus>, ssrcs: &[u32]) -> String {
    ssrcs
        .iter()
        .filter_map(|ssrc| channels.get(ssrc).map(|c| (*ssrc, c)))
        .map(|(ssrc, c)| {
            let preset = if c.preset.is_empty() {
                "-"
            } else {
                c.preset.as_str()
            };
            format!("{ssrc:08x} {preset} {:.6} MHz", c.tune_freq / 1e6)
        })
        .collect::<Vec<_>>()
        .join(", ")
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

    fn channel(ssrc: u32, preset: &str, freq: f64) -> ChannelStatus {
        ChannelStatus {
            ssrc,
            preset: preset.to_string(),
            tune_freq: freq,
            ..Default::default()
        }
    }

    fn channel_map(items: &[(u32, &str, f64)]) -> HashMap<u32, ChannelStatus> {
        items
            .iter()
            .map(|&(ssrc, preset, freq)| (ssrc, channel(ssrc, preset, freq)))
            .collect()
    }

    #[test]
    fn status_group_defaults_to_5006_and_keeps_explicit_ports() {
        assert_eq!(resolve_status_group("239.1.2.3").port(), DEFAULT_STAT_PORT);
        assert_eq!(resolve_status_group("127.0.0.1").port(), DEFAULT_STAT_PORT);
        assert_eq!(resolve_status_group("239.1.2.3:5004").port(), 5004);
        // An unknown site name still hashes to a multicast group on 5006.
        let hashed = resolve_status_group("definitely-not-a-host.invalid");
        assert_eq!(hashed.port(), DEFAULT_STAT_PORT);
        assert!(hashed.ip().is_multicast());
    }

    #[test]
    fn select_single_channel_without_section() {
        let chans = channel_map(&[(0x1234, "usb", 14.074e6)]);
        assert_eq!(select_channel(&chans, None, None), Ok(0x1234));
    }

    #[test]
    fn select_without_section_and_multiple_is_an_error() {
        let chans = channel_map(&[(0x20, "usb", 14.074e6), (0x10, "fm", 145.0e6)]);
        let err = select_channel(&chans, None, None).unwrap_err();
        assert!(err.contains("multiple channels"), "{err}");
        // Candidates are listed in SSRC order, not HashMap order.
        let a = err.find("00000010").unwrap();
        let b = err.find("00000020").unwrap();
        assert!(a < b, "{err}");
    }

    #[test]
    fn select_matches_section_case_insensitively() {
        let chans = channel_map(&[(0x20, "usb", 14.074e6), (0x10, "hf-20m", 14.074e6)]);
        assert_eq!(select_channel(&chans, Some("HF-20M"), None), Ok(0x10));
    }

    #[test]
    fn select_uses_the_section_data_group() {
        let mut chans = channel_map(&[(0x20, "usb", 14.074e6), (0x10, "fm", 145.0e6)]);
        let group: SocketAddr = "239.1.2.6:5004".parse().unwrap();
        chans.get_mut(&0x20).unwrap().output_dest = Some(group);
        // Presets do not carry the config section name; the data group does.
        assert_eq!(
            select_channel(&chans, Some("hf-20m"), Some(group)),
            Ok(0x20)
        );
    }

    #[test]
    fn select_ambiguous_section_lists_candidates() {
        let chans = channel_map(&[(0x20, "usb", 14.074e6), (0x10, "usb", 7.074e6)]);
        let err = select_channel(&chans, Some("usb"), None).unwrap_err();
        assert!(err.contains("matches 2 channels"), "{err}");
        assert!(
            err.contains("00000010") && err.contains("00000020"),
            "{err}"
        );
    }

    #[test]
    fn data_group_disambiguates_duplicate_presets() {
        let mut chans = channel_map(&[(0x20, "fm", 145.0e6), (0x10, "fm", 100.0e6)]);
        let group: SocketAddr = "239.1.2.5:5004".parse().unwrap();
        chans.get_mut(&0x10).unwrap().output_dest = Some(group);
        assert_eq!(select_channel(&chans, Some("FM"), Some(group)), Ok(0x10));

        // A group that matches several channels still errors deterministically.
        let other: SocketAddr = "239.1.2.6:5004".parse().unwrap();
        chans.get_mut(&0x10).unwrap().output_dest = Some(other);
        chans.get_mut(&0x20).unwrap().output_dest = Some(other);
        let err = select_channel(&chans, Some("FM"), Some(other)).unwrap_err();
        assert!(err.contains("matches 2 channels"), "{err}");
    }

    #[test]
    fn select_unknown_section_names_visible_channels() {
        let chans = channel_map(&[(0x20, "usb", 14.074e6)]);
        let err = select_channel(&chans, Some("nope"), None).unwrap_err();
        assert!(err.contains("no channel matches section 'nope'"), "{err}");
        assert!(err.contains("00000020 usb"), "{err}");
    }

    #[test]
    fn select_empty_status_is_an_error() {
        let chans = HashMap::new();
        let err = select_channel(&chans, Some("usb"), None).unwrap_err();
        assert!(err.contains("no channels found"), "{err}");
    }

    #[test]
    fn delete_encodes_lifetime_one() {
        let pkt = ControlClient::command_packet(0x1234_5678, 0, |e| {
            e.int(StatusType::LIFETIME, 1);
        });
        assert_eq!(pkt[0], PacketType::Command as u8);
        let src: SocketAddr = "127.0.0.1:9999".parse().unwrap();
        let decoded = crate::channel::decode_commands(&pkt[1..], src);
        assert_eq!(decoded.ssrc, 0x1234_5678);
        assert!(matches!(
            decoded.commands.as_slice(),
            [crate::channel::ChannelCommand::SetLifetime(1)]
        ));
    }

    /// A unicast status address (`control -s 127.0.0.1`) has no multicast
    /// group to listen on; the poll reply must come back on the command
    /// socket, which is the source address radiod sees in the poll.
    #[test]
    fn unicast_poll_reply_arrives_on_the_command_socket() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let addr = server.local_addr().unwrap();
        let mut client = ControlClient::connect(&addr.to_string(), None).unwrap();
        client.poll_all(0x1234).unwrap();

        let mut buf = [0u8; PKTSIZE];
        let (n, requester) = server.recv_from(&mut buf).unwrap();
        assert_eq!(buf[0], PacketType::Command as u8);
        let poll = crate::channel::decode_commands(&buf[1..n], requester);
        assert_eq!(poll.ssrc, u32::MAX);
        assert_eq!(poll.tag, 0x1234);
        assert!(poll.is_poll);

        let frontend = FrontendStatus::default();
        let mut channel = ChannelStatus::default();
        channel.ssrc = 0x00ab_cdef;
        channel.tune_freq = 14_074_000.0;
        let reply = crate::status::encode_channel_status(&frontend, &channel);
        server.send_to(&reply, requester).unwrap();

        let events = client.wait(Duration::from_millis(500));
        assert!(
            events.iter().any(|e| e.ssrc == 0x00ab_cdef),
            "unicast status reply was not decoded: {events:?}"
        );
        assert_eq!(
            client.channels.get(&0x00ab_cdef).map(|c| c.tune_freq),
            Some(14_074_000.0)
        );
    }

    /// `control --list` now also polls the front end; its unicast reply is
    /// decoded from the command socket like any channel reply.
    #[test]
    fn unicast_frontend_poll_reply_updates_frontend() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let addr = server.local_addr().unwrap();
        let mut client = ControlClient::connect(&addr.to_string(), None).unwrap();
        client.poll_frontend().unwrap();

        let mut buf = [0u8; PKTSIZE];
        let (n, requester) = server.recv_from(&mut buf).unwrap();
        let poll = crate::channel::decode_commands(&buf[1..n], requester);
        assert_eq!(poll.ssrc, 0);
        assert!(poll.is_poll);

        let mut frontend = FrontendStatus::default();
        frontend.frequency = 100_100_000.0;
        frontend.samprate = 2_400_000.0;
        frontend.description = "loopback".into();
        let reply = crate::status::encode_frontend_status(&frontend);
        server.send_to(&reply, requester).unwrap();

        let events = client.wait(Duration::from_millis(300));
        assert!(!events.is_empty());
        assert_eq!(client.frontend.frequency, 100_100_000.0);
        assert_eq!(client.frontend.description, "loopback");
    }
}
