//! Receiving and decoding RTP audio streams (shared by `monitor`,
//! `pcmrecord`, `pcmcat`, `powers`, ...).
//!
//! Radiod sends a status beacon for every channel on the channel's data
//! multicast group but on the status port (`DEFAULT_STAT_PORT`, 5006).  The
//! beacon is the authoritative mapping from RTP payload type to sample rate,
//! channel count and encoding, so the receiver joins that group as well and
//! updates its payload table whenever a beacon arrives.  This mirrors
//! `process_status()`/`add_pt()` in the C `pcmrecord`/`monitor` tools.
//!
//! [`AudioStream::raw_payload`] keeps the exact RTP payloads so `pcmrecord`
//! can record a lossless Ogg Opus stream or write the advertised encoding
//! verbatim with `--raw`.  Opus decoding can be kept on with
//! [`AudioStream::set_decode_opus_in_raw`] when a WAV fallback is needed.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use crate::audio::{decode_pcm, OpusDecoder};
use crate::multicast::{join_group_for_input, join_ssm, set_multicast_all, UdpReceiver};
use crate::rtp::{Encoding, PayloadInfo, PayloadMap, RtpHeader, RtpReceiver, RTP_MIN_SIZE};
use crate::status::{decode_status, ChannelStatus, FrontendStatus, PacketType};
use crate::{Error, Result, DEFAULT_STAT_PORT, PKTSIZE};

/// Fixed upper bound on the number of audio frames synthesised for one RTP
/// timestamp gap by the receiver tools (`monitor`, `pcmrecord`, `pcmcat` and
/// `packetd`).
///
/// The cap used to be passed as `pkt.rate`, which meant a one-second gap at
/// whatever rate the sender advertised.  A fixed frame count keeps a bogus
/// timestamp from causing a huge write and makes every tool behave the same:
/// 1920 frames is 40 ms at 48 kHz, 160 ms at 12 kHz, and enough for the C
/// tools' packet-loss padding without ever turning a lost packet into a
/// multi-second silence.  This mirrors `packetd.c`'s `MAX_GAP_PAD`.
pub const MAX_GAP_FRAMES: u32 = 1920;

#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub source: SocketAddr,
    pub ssrc: u32,
    pub payload_type: u8,
    pub sequence: u16,
    pub timestamp: u32,
    pub marker: bool,
    pub rate: u32,
    pub channels: u8,
    pub encoding: Encoding,
    pub samples: Vec<f32>,
    pub payload_len: usize,
    /// Exact RTP payload (padding stripped).  Only populated when
    /// [`AudioStream::raw_payload`] is enabled; otherwise empty.
    pub payload: Vec<u8>,
    /// Missing input samples before this packet, from an RTP timestamp jump.
    pub gap_samples: u32,
}

/// A receiver for one RTP audio stream.
pub struct AudioStream {
    recv: UdpReceiver,
    /// Channel status beacons: one socket on port 5006 joined to the data
    /// group and, optionally, an explicitly configured status group.
    status: Option<UdpReceiver>,
    pub map: PayloadMap,
    pub rtp: RtpReceiver,
    decoder: Option<OpusDecoder>,
    decoder_key: (u8, u32, u8),
    pub rate: u32,
    pub channels: u8,
    pub encoding: Encoding,
    /// Capture exact RTP payloads (used by `pcmrecord` so packets can be
    /// muxed losslessly or written as-is).  PCM encodings are still decoded
    /// so the WAV fallback keeps working.
    pub raw_payload: bool,
    /// Decode Opus packets even when [`raw_payload`](Self::raw_payload) is
    /// set.  `pcmrecord --wav` needs the decoded PCM as a fallback; an
    /// Ogg-only recording can leave this off to save CPU.
    pub decode_opus_in_raw: bool,
    pub ssrc: u32,
    pub packets: u64,
    pub bytes: u64,
    pub drops: u64,
    pub status_packets: u64,
    pub frontend: FrontendStatus,
    /// Most recent status for the data SSRC, if one has been seen.
    pub channel: ChannelStatus,
    /// Most recent status per channel SSRC (status beacons may cover other
    /// channels on the same host/group).
    pub status_channels: HashMap<u32, ChannelStatus>,
    pub last_error: Option<String>,
}

impl AudioStream {
    pub fn join(dest: SocketAddr, iface: Option<&str>, rate: u32, channels: u8) -> Result<Self> {
        Self::join_with_status(dest, None, iface, rate, channels)
    }

    /// Like [`join`](Self::join), but also listen for status beacons on an
    /// explicitly configured status group (for example `[global] status`).
    /// The data group's own `:5006` status group is always included.
    pub fn join_with_status(
        dest: SocketAddr,
        status_group: Option<SocketAddr>,
        iface: Option<&str>,
        rate: u32,
        channels: u8,
    ) -> Result<Self> {
        Self::join_with_status_source(dest, status_group, None, iface, rate, channels)
    }

    /// Join a data stream and optional status group, optionally restricted to
    /// a source address with kernel SSM.
    pub fn join_with_status_source(
        dest: SocketAddr,
        status_group: Option<SocketAddr>,
        source: Option<IpAddr>,
        iface: Option<&str>,
        rate: u32,
        channels: u8,
    ) -> Result<Self> {
        let local = match dest {
            SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), dest.port()),
            SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), dest.port()),
        };
        let recv = UdpReceiver::bind_source(
            local,
            dest.ip().is_multicast().then_some(dest),
            source,
            iface,
        )?;
        let _ = set_multicast_all(recv.socket(), false);
        recv.set_read_timeout(Some(Duration::from_millis(250)))?;
        let status = if dest.port() != DEFAULT_STAT_PORT || status_group.is_some() {
            open_status(dest, status_group, source, iface)
        } else {
            None
        };
        Ok(Self::from_receiver(recv, status, rate, channels))
    }

    pub fn bind(local: SocketAddr, iface: Option<&str>, rate: u32, channels: u8) -> Result<Self> {
        let recv = UdpReceiver::bind(local, None, iface)?;
        let _ = set_multicast_all(recv.socket(), false);
        recv.set_read_timeout(Some(Duration::from_millis(250)))?;
        let status = open_status(local, None, None, iface);
        Ok(Self::from_receiver(recv, status, rate, channels))
    }

    fn from_receiver(
        recv: UdpReceiver,
        status: Option<UdpReceiver>,
        rate: u32,
        channels: u8,
    ) -> Self {
        Self {
            recv,
            status,
            map: PayloadMap::new(),
            rtp: RtpReceiver::new(),
            decoder: None,
            decoder_key: (0, 0, 0),
            rate,
            channels,
            encoding: Encoding::S16Be,
            raw_payload: false,
            decode_opus_in_raw: true,
            ssrc: 0,
            packets: 0,
            bytes: 0,
            drops: 0,
            status_packets: 0,
            frontend: FrontendStatus::default(),
            channel: ChannelStatus::default(),
            status_channels: HashMap::new(),
            last_error: None,
        }
    }

    pub fn socket(&self) -> &UdpReceiver {
        &self.recv
    }

    /// Enable or disable exact-payload capture mode.
    pub fn set_raw_payload(&mut self, enabled: bool) {
        self.raw_payload = enabled;
    }

    /// Keep decoding Opus packets while exact-payload capture is enabled.
    /// Disable this for a pure Ogg Opus copy.
    pub fn set_decode_opus_in_raw(&mut self, enabled: bool) {
        self.decode_opus_in_raw = enabled;
    }

    /// Update the payload mapping from a status beacon.
    pub fn set_payload(&mut self, pt: u8, rate: u32, channels: u8, encoding: Encoding) {
        self.map.set(
            pt,
            crate::rtp::PayloadInfo {
                samprate: rate,
                channels,
                encoding,
            },
        );
    }

    /// Decode one status beacon and apply the payload mapping it carries.
    pub fn apply_status(&mut self, packet: &[u8]) -> bool {
        self.ingest_status(packet)
    }

    fn ingest_status(&mut self, packet: &[u8]) -> bool {
        let mut ch = ChannelStatus::default();
        if !update_payload_map(&mut self.map, &mut self.frontend, &mut ch, packet) {
            return false;
        }
        if ch.ssrc != 0 {
            self.status_channels.insert(ch.ssrc, ch.clone());
            if self.ssrc != 0 && ch.ssrc == self.ssrc {
                self.channel = ch;
            }
        }
        true
    }

    /// Drain pending status beacons without blocking the data path.
    fn poll_status(&mut self) {
        let mut buf = [0u8; PKTSIZE];
        for _ in 0..32 {
            let got = match self.status.as_ref() {
                Some(sock) => sock.recv(&mut buf),
                None => return,
            };
            match got {
                Ok((n, _)) => {
                    if self.ingest_status(&buf[..n]) {
                        self.status_packets += 1;
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return;
                }
                Err(_) => return,
            }
        }
    }

    /// Receive one RTP packet and decode it.  Returns `None` on timeout.
    pub fn recv(&mut self) -> Result<Option<AudioPacket>> {
        let mut buf = [0u8; PKTSIZE];
        let (n, src) = match self.recv.recv(&mut buf) {
            Ok(v) => v,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Ok(None)
            }
            Err(e) => return Err(Error::Io(e)),
        };
        if n < RTP_MIN_SIZE {
            return Ok(None);
        }
        // Beacons can arrive slightly ahead of, or between, data packets.
        // Refresh the payload table before decoding this packet.
        self.poll_status();
        let Some((h, off)) = RtpHeader::parse(&buf[..n]) else {
            return Ok(None);
        };
        if h.version != 2 {
            return Ok(None);
        }
        let mut payload = &buf[off..n];
        if h.padding {
            payload = strip_padding(payload);
        }
        self.packets += 1;
        self.bytes += payload.len() as u64;
        self.ssrc = h.ssrc;
        let info = self.map.get(h.payload_type);
        let mut rate = if info.samprate > 0 {
            info.samprate
        } else {
            self.rate
        };
        let mut channels = if info.channels > 0 {
            info.channels
        } else {
            self.channels
        };
        let mut encoding = info.encoding;
        if encoding == Encoding::NoEncoding {
            encoding = self.encoding;
        }
        let opus = matches!(encoding, Encoding::Opus | Encoding::OpusVoip);
        if opus {
            rate = 48_000;
            if self.raw_payload {
                // The status beacon describes the stream mapping, so prefer
                // it.  Without a beacon, the TOC byte is the authoritative
                // mono/stereo indication; the payload table default for
                // PT 111 is stereo even when radiod sends mono.
                let beacon = self
                    .status_channels
                    .get(&h.ssrc)
                    .map(|status| status.output_channels)
                    .unwrap_or(0);
                if (1..=2).contains(&beacon) {
                    channels = beacon as u8;
                } else if let Some(toc_channels) = crate::oggopus::opus_packet_channels(payload) {
                    channels = toc_channels;
                }
            } else {
                channels = 2;
            }
        }
        let mut samples = Vec::new();
        let mut raw_payload = Vec::new();
        let spp: u32;
        match encoding {
            Encoding::Opus | Encoding::OpusVoip if self.raw_payload && !self.decode_opus_in_raw => {
                // Leave the Opus packet untouched: the recorded Ogg file is
                // bit-exact with the RTP payload.
                spp = crate::oggopus::opus_packet_samples(payload).unwrap_or(0);
            }
            Encoding::Opus | Encoding::OpusVoip => {
                if self.decoder_key != (h.payload_type, rate, channels) {
                    match OpusDecoder::new(rate, channels) {
                        Ok(d) => {
                            self.decoder = Some(d);
                            self.decoder_key = (h.payload_type, rate, channels);
                        }
                        Err(e) => {
                            self.last_error = Some(e.to_string());
                            return Ok(None);
                        }
                    }
                }
                if let Some(dec) = &mut self.decoder {
                    // Opus can carry a mono stream in a stereo decoder; the
                    // returned channel count is authoritative.
                    if let Err(e) = dec.decode(payload, &mut samples, false) {
                        self.last_error = Some(e.to_string());
                        return Ok(None);
                    }
                    if dec.channels == 2 && samples.len() % 2 == 0 {
                        channels = 2;
                    }
                }
                spp = if channels > 0 {
                    (samples.len() / channels as usize) as u32
                } else {
                    0
                };
            }
            _ => {
                decode_pcm(payload, encoding, &mut samples);
                spp = if channels > 0 {
                    (samples.len() / channels as usize) as u32
                } else {
                    0
                };
            }
        }
        if self.raw_payload {
            raw_payload.extend_from_slice(payload);
        }
        self.rate = rate;
        self.channels = channels;
        self.encoding = encoding;
        let ev = self.rtp.process(&h, payload.len(), spp);
        // `rtp.drops` is cumulative, not a per-packet delta.
        self.drops = self.rtp.drops;
        Ok(Some(AudioPacket {
            source: src,
            ssrc: h.ssrc,
            payload_type: h.payload_type,
            sequence: h.seq,
            timestamp: h.timestamp,
            marker: h.marker,
            rate,
            channels,
            encoding,
            samples,
            payload_len: payload.len(),
            payload: raw_payload,
            gap_samples: ev.samples_skipped,
        }))
    }

    /// Make the data socket non-blocking (or restore blocking reads with the
    /// configured timeout).  Non-blocking callers can then use
    /// [`try_recv`](Self::try_recv) to drain everything queued without one
    /// quiet stream stalling the others.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<()> {
        self.recv
            .socket()
            .set_nonblocking(nonblocking)
            .map_err(Error::Io)
    }

    /// Non-blocking receive.  Returns `Ok(None)` immediately when no datagram
    /// is queued (or the socket's read timeout expires).
    pub fn try_recv(&mut self) -> Result<Option<AudioPacket>> {
        self.recv()
    }

    /// Wait until the data socket is readable or the deadline passes.
    ///
    /// This polls the descriptor instead of changing the socket's read
    /// timeout, so a short deadline is not rounded up to the 250 ms blocking
    /// timeout configured by [`join`](Self::join)/[`bind`](Self::bind).  It
    /// also works when the caller has made the socket non-blocking.
    fn wait_readable(&self, timeout: Duration) -> Result<bool> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;

            let end = Instant::now() + timeout;
            let fd = self.recv.socket().as_raw_fd();
            loop {
                let wait_ms = end
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as libc::c_int;
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
                if rc >= 0 {
                    return Ok(rc > 0);
                }
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    return Err(Error::Io(e));
                }
                if Instant::now() >= end {
                    return Ok(false);
                }
            }
        }
        #[cfg(not(unix))]
        {
            // No portable poll(): fall back to the socket timeout.  This path
            // is only used by non-Unix builds, which have no packetd.
            let _ = timeout;
            Ok(true)
        }
    }

    /// Blocking receive with a deadline.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<AudioPacket>> {
        let end = Instant::now() + timeout;
        loop {
            let remaining = end.saturating_duration_since(Instant::now());
            if !self.wait_readable(remaining)? {
                return Ok(None);
            }
            match self.recv()? {
                Some(p) => return Ok(Some(p)),
                None => {
                    if Instant::now() >= end {
                        return Ok(None);
                    }
                }
            }
        }
    }
}

/// Open the per-channel status socket (`group:5006`) used to learn the RTP
/// payload mapping.  Returns `None` when the port is already the data port or
/// the socket cannot be bound; callers then fall back to the static table.
fn open_status(
    dest: SocketAddr,
    status_group: Option<SocketAddr>,
    source: Option<IpAddr>,
    iface: Option<&str>,
) -> Option<UdpReceiver> {
    let local = match dest {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_STAT_PORT),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), DEFAULT_STAT_PORT),
    };
    let recv = UdpReceiver::bind(local, None, iface).ok()?;
    let _ = set_multicast_all(recv.socket(), false);
    // One socket can join both the channel's data group and the configured
    // status group, avoiding SO_REUSEPORT delivery ambiguity on port 5006.
    if dest.ip().is_multicast() {
        join_one(
            recv.socket(),
            SocketAddr::new(dest.ip(), DEFAULT_STAT_PORT),
            source,
            iface,
        );
    }
    if let Some(group) = status_group {
        let group = SocketAddr::new(group.ip(), DEFAULT_STAT_PORT);
        join_one(recv.socket(), group, source, iface);
    }
    // Never let status polling stall the audio path.
    let _ = recv.set_read_timeout(Some(Duration::from_millis(1)));
    let _ = recv.socket().set_nonblocking(true);
    Some(recv)
}

fn join_one(
    socket: &std::net::UdpSocket,
    group: SocketAddr,
    source: Option<IpAddr>,
    iface: Option<&str>,
) {
    if !group.ip().is_multicast() {
        return;
    }
    let ssm = match (group, source) {
        (SocketAddr::V4(a), Some(IpAddr::V4(s))) => join_ssm(socket, *a.ip(), s, iface).is_ok(),
        _ => false,
    };
    if !ssm {
        let _ = join_group_for_input(socket, group, iface);
    }
}

/// Remove RTP padding bytes from the end of a payload (RFC 3550 §5.1).
pub fn strip_padding(payload: &[u8]) -> &[u8] {
    match payload.last() {
        Some(&pad) if pad > 0 && pad as usize <= payload.len() => {
            &payload[..payload.len() - pad as usize]
        }
        _ => payload,
    }
}

/// Interleaved silence for an RTP timestamp gap, capped to `max_frames` so a
/// malformed timestamp cannot make a recorder allocate unbounded memory.
pub fn gap_silence(gap_frames: u32, channels: u8, max_frames: u32) -> Vec<f32> {
    let frames = gap_frames.min(max_frames) as usize;
    vec![0.0; frames * channels.max(1) as usize]
}

/// Apply one status packet to a payload mapping table.
///
/// Only packets that are `STATUS` and carry a channel SSRC update the table;
/// front-end-only beacons leave it untouched.  Returns `true` when the packet
/// was a status beacon.
pub fn update_payload_map(
    map: &mut PayloadMap,
    frontend: &mut FrontendStatus,
    channel: &mut ChannelStatus,
    packet: &[u8],
) -> bool {
    if packet.len() < 2 || packet[0] != PacketType::Status as u8 {
        return false;
    }
    if decode_status(packet, frontend, channel).is_err() {
        return false;
    }
    if channel.ssrc != 0 && channel.rtp_pt != 0 && channel.output_encoding != Encoding::NoEncoding {
        map.set(
            channel.rtp_pt,
            PayloadInfo {
                samprate: channel.output_samprate.max(0) as u32,
                channels: channel.output_channels.clamp(0, 2) as u8,
                encoding: channel.output_encoding,
            },
        );
    }
    true
}

/// Resolve an RTP destination with an optional status group.
pub fn destinations(spec: &str, default_port: u16) -> Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    out.push(crate::multicast::parse_dest(spec, default_port)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{Encoder, StatusType};

    fn status_packet(ssrc: u32, pt: u32, rate: u32, channels: u32, enc: Encoding) -> Vec<u8> {
        let mut e = Encoder::with_capacity(64);
        e.buf.push(PacketType::Status as u8);
        e.int32(StatusType::OUTPUT_SSRC, ssrc);
        e.int32(StatusType::RTP_PT, pt);
        e.int32(StatusType::OUTPUT_SAMPRATE, rate);
        e.int32(StatusType::OUTPUT_CHANNELS, channels);
        e.int32(StatusType::OUTPUT_ENCODING, enc as i32 as u32);
        e.eol();
        e.finish()
    }

    #[test]
    fn strips_rtp_padding() {
        // Two trailing padding bytes, so two octets of payload remain.
        assert_eq!(strip_padding(&[1, 2, 3, 2]), &[1, 2]);
        assert_eq!(strip_padding(&[1, 2, 3, 0]), &[1, 2, 3, 0]);
        // Malformed: more padding than data must not panic.
        assert_eq!(strip_padding(&[1, 9]), &[1, 9]);
        assert_eq!(strip_padding(&[]), &[] as &[u8]);
    }

    #[test]
    fn status_beacon_updates_payload_map() {
        let mut map = PayloadMap::new();
        let mut fe = FrontendStatus::default();
        let mut ch = ChannelStatus::default();
        let pkt = status_packet(0x1234_5678, 118, 96_000, 1, Encoding::F32Le);
        assert!(update_payload_map(&mut map, &mut fe, &mut ch, &pkt));
        let info = map.get(118);
        assert_eq!(info.samprate, 96_000);
        assert_eq!(info.channels, 1);
        assert_eq!(info.encoding, Encoding::F32Le);
        assert_eq!(ch.ssrc, 0x1234_5678);
    }

    #[test]
    fn frontend_only_beacon_does_not_set_payload() {
        let mut map = PayloadMap::new();
        let mut fe = FrontendStatus::default();
        let mut ch = ChannelStatus::default();
        let mut e = Encoder::with_capacity(32);
        e.buf.push(PacketType::Status as u8);
        e.int32(StatusType::RTP_PT, 118);
        e.int32(StatusType::OUTPUT_SAMPRATE, 96_000);
        e.int32(StatusType::OUTPUT_ENCODING, Encoding::F32Le as i32 as u32);
        e.eol();
        assert!(update_payload_map(&mut map, &mut fe, &mut ch, &e.buf));
        // No OUTPUT_SSRC: leave the static table alone.
        assert_eq!(map.get(118).samprate, 0);
    }

    #[test]
    fn gap_silence_is_bounded_and_interleaved() {
        assert_eq!(gap_silence(10, 1, 100).len(), 10);
        assert_eq!(gap_silence(10, 2, 100).len(), 20);
        // A bogus timestamp gap is capped by the consumer.
        assert_eq!(gap_silence(u32::MAX, 2, 100).len(), 200);
        assert!(gap_silence(10, 2, 100).iter().all(|s| *s == 0.0));
    }

    /// Every receiver tool pads at most [`MAX_GAP_FRAMES`] frames, regardless
    /// of the advertised sample rate.
    #[test]
    fn gap_padding_uses_the_fixed_frame_cap() {
        assert_eq!(MAX_GAP_FRAMES, 1920);
        assert_eq!(
            gap_silence(u32::MAX, 2, MAX_GAP_FRAMES).len(),
            2 * MAX_GAP_FRAMES as usize
        );
        assert_eq!(
            gap_silence(MAX_GAP_FRAMES + 1, 1, MAX_GAP_FRAMES).len(),
            MAX_GAP_FRAMES as usize
        );
    }

    fn loopback_stream() -> AudioStream {
        let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
        AudioStream::bind(local, None, 24_000, 1).unwrap()
    }

    #[test]
    fn short_recv_timeout_is_not_rounded_up_by_socket_timeout() {
        let mut stream = loopback_stream();
        // The socket itself has a 250 ms read timeout; a 5 ms deadline must
        // still return in roughly 5 ms.
        let start = Instant::now();
        assert!(stream
            .recv_timeout(Duration::from_millis(5))
            .unwrap()
            .is_none());
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "short recv_timeout took {elapsed:?}"
        );
    }

    #[test]
    fn recv_timeout_wakes_for_a_late_packet() {
        let mut stream = loopback_stream();
        let dest = stream.socket().local_addr().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut sender = crate::rtp::RtpSender::new(0x55, 116);
            sender.prime(0);
            let mut pkt = Vec::new();
            sender.packet(&vec![0u8; 48], 24, false, &mut pkt);
            let _ = tx.send_to(&pkt, dest);
        });
        let p = stream
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .expect("late packet is received");
        assert_eq!(p.ssrc, 0x55);
    }

    #[test]
    fn nonblocking_try_recv_does_not_wait_for_a_quiet_stream() {
        let mut stream = loopback_stream();
        stream.set_nonblocking(true).unwrap();
        let start = Instant::now();
        assert!(stream.try_recv().unwrap().is_none());
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "try_recv blocked for {elapsed:?}"
        );
    }

    #[test]
    fn nonblocking_stream_drains_a_queued_rtp_packet() {
        let mut stream = loopback_stream();
        let dest = stream.socket().local_addr().unwrap();
        stream.set_nonblocking(true).unwrap();

        let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut sender = crate::rtp::RtpSender::new(0x1234_5678, 116);
        sender.prime(1_000);
        let payload = vec![0u8; 48];
        let mut pkt = Vec::new();
        sender.packet(&payload, 24, false, &mut pkt);
        tx.send_to(&pkt, dest).unwrap();

        let mut got = None;
        for _ in 0..100 {
            if let Some(p) = stream.try_recv().unwrap() {
                got = Some(p);
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let p = got.expect("queued packet is received");
        assert_eq!(p.ssrc, 0x1234_5678);
        assert_eq!(p.rate, 24_000);
        assert_eq!(p.channels, 1);
        assert_eq!(p.samples.len(), 24);
    }
}
