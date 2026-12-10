//! Shared RTCP and SAP/SDP reporting helpers.
//!
//! `radiod` sends one compound RTCP sender report plus SDES per channel and an
//! experimental SAP/SDP announcement when `rtcp`/`sap` are enabled.  The same
//! wire formats are useful for the tools (`packetd` in particular), so the
//! builders live here instead of in the pipeline worker.  The module also has
//! the shared DNS-SD/Avahi advertisement helper: it uses the `avahi-publish-*`
//! command line tools or static `/etc/avahi` records, so no Avahi library is
//! linked.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use crate::rtp::{
    gen_bye, gen_rr, gen_sdes, gen_sr, RtcpReceiverReport, RtcpSenderReport, SdesType, RTCP_BYE,
    RTCP_RR, RTCP_SDES, RTCP_SR,
};
use crate::util::{unix_ns_to_ntp, unix_time_ns};
use crate::NTP_EPOCH;

/// Well-known SAP (session announcement) multicast group and port.
pub const SAP_GROUP: Ipv4Addr = Ipv4Addr::new(224, 2, 127, 254);
pub const SAP_PORT: u16 = 9875;

/// The SAP announcement destination.
pub fn sap_destination() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(SAP_GROUP), SAP_PORT)
}

/// Best-effort local hostname, used in RTCP CNAME and SDP origin lines.
pub fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return "localhost".into();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Fields for one compound RTCP SR + SDES packet.
pub struct RtcpReport<'a> {
    pub ssrc: u32,
    /// RTP timestamp corresponding to the report instant.  The C tools start
    /// at zero and advance with wall-clock seconds.
    pub rtp_timestamp: u32,
    pub packet_count: u32,
    pub byte_count: u32,
    /// Host part of `radio@host` in the CNAME item.
    pub cname_host: &'a str,
    /// SDES NAME item.  radiod uses "KA9Q Radio Program"; tools pass `--name`.
    pub session_name: &'a str,
}

/// Build a compound RTCP sender report and source description, matching
/// `rtcp_send()` in `rtcp.c`: SR then SDES with CNAME, NAME, EMAIL and TOOL.
pub fn rtcp_compound(report: &RtcpReport<'_>) -> Vec<u8> {
    let sr = RtcpSenderReport {
        ssrc: report.ssrc,
        ntp_timestamp: unix_ns_to_ntp(unix_time_ns()),
        rtp_timestamp: report.rtp_timestamp,
        packet_count: report.packet_count,
        byte_count: report.byte_count,
    };
    let mut packet = gen_sr(&sr, &[]);
    push_sdes(
        &mut packet,
        report.ssrc,
        report.cname_host,
        report.session_name,
    );
    packet
}

/// Append the CNAME/NAME/EMAIL/TOOL SDES chunk used by every RTCP compound
/// packet, matching `rtcp_send()`.
fn push_sdes(packet: &mut Vec<u8>, ssrc: u32, cname_host: &str, session_name: &str) {
    let cname = format!("radio@{cname_host}");
    packet.extend_from_slice(&gen_sdes(&[
        (ssrc, SdesType::Cname, &cname),
        (ssrc, SdesType::Name, session_name),
        (ssrc, SdesType::Email, "karn@ka9q.net"),
        (ssrc, SdesType::Tool, session_name),
    ]));
}

/// Build a compound RTCP receiver report plus SDES.
///
/// `reporter_ssrc` identifies the receiving endpoint (packetd has no RTP SSRC
/// of its own, so it uses a stable per-process value), and each entry in
/// `reports` describes one incoming stream.  SR/RR compound packets must carry
/// an SDES CNAME, so the same SDES chunk as [`rtcp_compound`] is appended.
pub fn rtcp_receiver_report(
    reporter_ssrc: u32,
    reports: &[RtcpReceiverReport],
    cname_host: &str,
    session_name: &str,
) -> Vec<u8> {
    let mut packet = gen_rr(reporter_ssrc, reports);
    push_sdes(&mut packet, reporter_ssrc, cname_host, session_name);
    packet
}

/// Build an RTCP BYE for one or more output SSRCs.
///
/// Matches `gen_bye()` in `rtcp.c`: no reason string, at most 31 SSRCs.
pub fn rtcp_bye(ssrcs: &[u32]) -> Vec<u8> {
    gen_bye(ssrcs)
}

/// One parsed RTCP segment.  Receiver reports are the only segments packetd
/// consumes; the other variants are kept so a compound packet can be
/// validated end to end.
#[derive(Debug, Clone)]
pub enum RtcpPacket {
    SenderReport {
        report: RtcpSenderReport,
        receivers: Vec<RtcpReceiverReport>,
    },
    ReceiverReport {
        /// SSRC of the endpoint that sent the report.
        ssrc: u32,
        receivers: Vec<RtcpReceiverReport>,
    },
    Sdes {
        chunks: Vec<RtcpSdesChunk>,
    },
    Bye {
        ssrcs: Vec<u32>,
        reason: Option<String>,
    },
    Other {
        packet_type: u8,
        payload: Vec<u8>,
    },
}

/// One SSRC chunk inside an RTCP SDES packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtcpSdesChunk {
    pub ssrc: u32,
    pub items: Vec<(SdesType, String)>,
}

/// Why [`parse_rtcp_compound`] rejected a datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtcpParseError {
    Empty,
    Truncated,
    BadVersion(u8),
    BadLength,
    BadReport,
    BadSdes,
    BadBye,
    UnknownSdesType(u8),
}

impl fmt::Display for RtcpParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty RTCP packet"),
            Self::Truncated => write!(f, "truncated RTCP packet"),
            Self::BadVersion(v) => write!(f, "unsupported RTCP version {v}"),
            Self::BadLength => write!(f, "invalid RTCP length"),
            Self::BadReport => write!(f, "invalid RTCP sender/receiver report"),
            Self::BadSdes => write!(f, "invalid RTCP SDES"),
            Self::BadBye => write!(f, "invalid RTCP BYE"),
            Self::UnknownSdesType(t) => write!(f, "unknown SDES item type {t}"),
        }
    }
}

impl std::error::Error for RtcpParseError {}

/// Parse a compound RTCP datagram into its individual segments.
///
/// This is deliberately strict about the header length fields so a malformed
/// or truncated datagram cannot be mistaken for valid receiver feedback.
/// Each segment's length is checked against the containing datagram, the
/// version must be 2, and the report/SDES/BYE bodies must exactly fill their
/// declared length.
pub fn parse_rtcp_compound(buf: &[u8]) -> Result<Vec<RtcpPacket>, RtcpParseError> {
    if buf.is_empty() {
        return Err(RtcpParseError::Empty);
    }
    let mut packets = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        if buf.len() - off < 4 {
            return Err(RtcpParseError::Truncated);
        }
        let b0 = buf[off];
        let version = b0 >> 6;
        if version != 2 {
            return Err(RtcpParseError::BadVersion(version));
        }
        let count = (b0 & 0x1f) as usize;
        let padding = b0 & 0x20 != 0;
        let packet_type = buf[off + 1];
        let words = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize + 1;
        let len = words.checked_mul(4).ok_or(RtcpParseError::BadLength)?;
        if len < 4 || off + len > buf.len() {
            return Err(RtcpParseError::BadLength);
        }
        let mut body = &buf[off + 4..off + len];
        if padding {
            let pad = *body.last().ok_or(RtcpParseError::BadLength)? as usize;
            if pad == 0 || pad > body.len() {
                return Err(RtcpParseError::BadLength);
            }
            body = &body[..body.len() - pad];
        }
        packets.push(match packet_type {
            RTCP_SR => parse_sr(body, count)?,
            RTCP_RR => parse_rr(body, count)?,
            RTCP_SDES => parse_sdes(body, count)?,
            RTCP_BYE => parse_bye(body, count)?,
            _ => RtcpPacket::Other {
                packet_type,
                payload: body.to_vec(),
            },
        });
        off += len;
    }
    Ok(packets)
}

fn be_u32(buf: &[u8], off: usize) -> Result<u32, RtcpParseError> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or(RtcpParseError::Truncated)?
        .try_into()
        .map_err(|_| RtcpParseError::Truncated)?;
    Ok(u32::from_be_bytes(bytes))
}

fn parse_rr_block(body: &[u8], off: &mut usize) -> Result<RtcpReceiverReport, RtcpParseError> {
    if body.len().saturating_sub(*off) < 24 {
        return Err(RtcpParseError::BadReport);
    }
    let ssrc = be_u32(body, *off)?;
    let lost_fraction = body[*off + 4];
    let raw =
        ((body[*off + 5] as u32) << 16) | ((body[*off + 6] as u32) << 8) | body[*off + 7] as u32;
    // The loss count is a 24-bit two's-complement field.
    let lost_packets = if raw & 0x0080_0000 != 0 {
        (raw | 0xff00_0000) as i32
    } else {
        raw as i32
    };
    let rr = RtcpReceiverReport {
        ssrc,
        lost_fraction,
        lost_packets,
        highest_seq: be_u32(body, *off + 8)?,
        jitter: be_u32(body, *off + 12)?,
        lsr: be_u32(body, *off + 16)?,
        dlsr: be_u32(body, *off + 20)?,
    };
    *off += 24;
    Ok(rr)
}

fn parse_sr(body: &[u8], count: usize) -> Result<RtcpPacket, RtcpParseError> {
    if body.len() < 24 {
        return Err(RtcpParseError::BadReport);
    }
    let ssrc = be_u32(body, 0)?;
    let ntp_timestamp = ((be_u32(body, 4)? as u64) << 32) | be_u32(body, 8)? as u64;
    let report = RtcpSenderReport {
        ssrc,
        ntp_timestamp,
        rtp_timestamp: be_u32(body, 12)?,
        packet_count: be_u32(body, 16)?,
        byte_count: be_u32(body, 20)?,
    };
    let mut off = 24usize;
    let mut receivers = Vec::with_capacity(count);
    for _ in 0..count {
        receivers.push(parse_rr_block(body, &mut off)?);
    }
    if off != body.len() {
        return Err(RtcpParseError::BadReport);
    }
    Ok(RtcpPacket::SenderReport { report, receivers })
}

fn parse_rr(body: &[u8], count: usize) -> Result<RtcpPacket, RtcpParseError> {
    if body.len() < 4 {
        return Err(RtcpParseError::BadReport);
    }
    let ssrc = be_u32(body, 0)?;
    let mut off = 4usize;
    let mut receivers = Vec::with_capacity(count);
    for _ in 0..count {
        receivers.push(parse_rr_block(body, &mut off)?);
    }
    if off != body.len() {
        return Err(RtcpParseError::BadReport);
    }
    Ok(RtcpPacket::ReceiverReport { ssrc, receivers })
}

fn sdes_type_from_u8(value: u8) -> Option<SdesType> {
    Some(match value {
        1 => SdesType::Cname,
        2 => SdesType::Name,
        3 => SdesType::Email,
        4 => SdesType::Phone,
        5 => SdesType::Loc,
        6 => SdesType::Tool,
        7 => SdesType::Note,
        8 => SdesType::Priv,
        _ => return None,
    })
}

fn parse_sdes(body: &[u8], count: usize) -> Result<RtcpPacket, RtcpParseError> {
    let mut chunks = Vec::with_capacity(count);
    let mut off = 0usize;
    for _ in 0..count {
        if body.len().saturating_sub(off) < 4 {
            return Err(RtcpParseError::BadSdes);
        }
        let ssrc = be_u32(body, off)?;
        off += 4;
        let mut items = Vec::new();
        loop {
            let item_type = *body.get(off).ok_or(RtcpParseError::BadSdes)?;
            off += 1;
            if item_type == 0 {
                // END item, then zero padding to the next 32-bit boundary.
                while off % 4 != 0 {
                    if off >= body.len() {
                        return Err(RtcpParseError::BadSdes);
                    }
                    off += 1;
                }
                break;
            }
            let ty =
                sdes_type_from_u8(item_type).ok_or(RtcpParseError::UnknownSdesType(item_type))?;
            let len = *body.get(off).ok_or(RtcpParseError::BadSdes)? as usize;
            off += 1;
            let text = body.get(off..off + len).ok_or(RtcpParseError::BadSdes)?;
            items.push((ty, String::from_utf8_lossy(text).into_owned()));
            off += len;
        }
        chunks.push(RtcpSdesChunk { ssrc, items });
    }
    if off != body.len() {
        return Err(RtcpParseError::BadSdes);
    }
    Ok(RtcpPacket::Sdes { chunks })
}

fn parse_bye(body: &[u8], count: usize) -> Result<RtcpPacket, RtcpParseError> {
    let ssrc_bytes = count.checked_mul(4).ok_or(RtcpParseError::BadBye)?;
    if body.len() < ssrc_bytes {
        return Err(RtcpParseError::BadBye);
    }
    let mut ssrcs = Vec::with_capacity(count);
    for i in 0..count {
        ssrcs.push(be_u32(body, i * 4)?);
    }
    let rest = &body[ssrc_bytes..];
    let reason = if rest.is_empty() {
        None
    } else {
        let len = rest[0] as usize;
        let text = rest.get(1..1 + len).ok_or(RtcpParseError::BadBye)?;
        Some(String::from_utf8_lossy(text).into_owned())
    };
    Ok(RtcpPacket::Bye { ssrcs, reason })
}

/// RFC 3550 receiver statistics for one incoming RTP stream.
///
/// Keeps the extended highest sequence number, interval/cumulative loss and
/// the interarrival jitter estimate, which are exactly the fields an RTCP
/// receiver report needs.  `lsr`/`dlsr` stay zero because the tools do not
/// listen for the sender's SR packets; RFC 3550 permits that when no SR has
/// been received.
#[derive(Debug, Clone)]
pub struct RtcpReceiverStats {
    ssrc: u32,
    clock_rate: u32,
    start: Option<Instant>,
    last_arrival: f64,
    last_rtp: u32,
    base: u32,
    highest: u32,
    received: u64,
    expected_prior: u64,
    received_prior: u64,
    jitter: f64,
}

impl RtcpReceiverStats {
    pub fn new(ssrc: u32, clock_rate: u32) -> Self {
        Self {
            ssrc,
            clock_rate: clock_rate.max(1),
            start: None,
            last_arrival: 0.0,
            last_rtp: 0,
            base: 0,
            highest: 0,
            received: 0,
            expected_prior: 0,
            received_prior: 0,
            jitter: 0.0,
        }
    }

    pub fn ssrc(&self) -> u32 {
        self.ssrc
    }

    pub fn clock_rate(&self) -> u32 {
        self.clock_rate
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// Note that an RTP packet arrived.  `seq` and `rtp_timestamp` come from
    /// the packet header; `arrival` is the local receive instant.
    pub fn observe(&mut self, seq: u16, rtp_timestamp: u32, arrival: Instant) {
        if self.start.is_none() {
            self.start = Some(arrival);
            self.base = seq as u32;
            self.highest = seq as u32;
            self.last_rtp = rtp_timestamp;
            self.received = 1;
            return;
        }
        // Unwrap the 16-bit sequence number into the RFC 3550 extended
        // sequence space, tolerating reordering within half the window.
        let base16 = self.highest & !0xffff;
        let mut ext = base16 | seq as u32;
        if ext.wrapping_add(0x8000) < self.highest {
            ext = ext.wrapping_add(0x1_0000);
        } else if ext > self.highest.wrapping_add(0x8000) && ext >= 0x1_0000 {
            ext -= 0x1_0000;
        }
        let start = self.start.expect("start set above");
        let arrival_ticks =
            arrival.saturating_duration_since(start).as_secs_f64() * self.clock_rate as f64;
        if self.received > 0 {
            // D(i,j) = (arrival - previous arrival) - (RTP timestamp delta),
            // both in timestamp units.
            let delta_rtp = rtp_timestamp.wrapping_sub(self.last_rtp) as i32 as f64;
            let d = (arrival_ticks - self.last_arrival) - delta_rtp;
            self.jitter += (d.abs() - self.jitter) / 16.0;
        }
        self.last_arrival = arrival_ticks;
        self.last_rtp = rtp_timestamp;
        if ext > self.highest {
            self.highest = ext;
        }
        self.received += 1;
    }

    /// Produce a report block and roll the interval counters forward.
    pub fn report(&mut self) -> RtcpReceiverReport {
        let expected = self.highest.wrapping_sub(self.base).wrapping_add(1) as u64;
        let lost = expected as i64 - self.received as i64;
        let expected_interval = expected.saturating_sub(self.expected_prior);
        let received_interval = self.received.saturating_sub(self.received_prior);
        self.expected_prior = expected;
        self.received_prior = self.received;
        // 8-bit fixed-point fraction of packets lost during the interval.
        let fraction = if expected_interval == 0 {
            0
        } else {
            (expected_interval.saturating_sub(received_interval) * 256 / expected_interval).min(255)
                as u8
        };
        RtcpReceiverReport {
            ssrc: self.ssrc,
            lost_fraction: fraction,
            lost_packets: lost.clamp(-0x80_0000, 0x7f_ffff) as i32,
            highest_seq: self.highest,
            jitter: self.jitter.round().clamp(0.0, u32::MAX as f64) as u32,
            lsr: 0,
            dlsr: 0,
        }
    }
}

/// SAP media kind for the `m=` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SapMediaKind {
    Audio,
    Application,
}

impl SapMediaKind {
    fn as_str(self) -> &'static str {
        match self {
            SapMediaKind::Audio => "audio",
            SapMediaKind::Application => "application",
        }
    }
}

/// `m=`/`a=rtpmap` description for a SAP announcement.
pub struct SapMedia<'a> {
    pub kind: SapMediaKind,
    pub port: u16,
    pub payload_type: u8,
    pub encoding: &'a str,
    pub rate: u32,
    pub channels: u8,
}

/// Fields for one SAP/SDP announcement.
pub struct SapSession<'a> {
    /// 16-bit session identifier (changes when the session description does).
    pub id: u16,
    /// Announcing IPv4 address.  Non-IPv4 sources are sent as 0.0.0.0, which
    /// is what the C code's zeroed `sockaddr_in` effectively produced.
    pub source_ip: IpAddr,
    pub user: &'a str,
    pub hostname: &'a str,
    /// NTP-seconds start time (`utc_time_sec() + NTP_EPOCH` in C).
    pub start_time: u64,
    pub session_name: &'a str,
    pub info: &'a str,
    pub dest: SocketAddr,
    pub ttl: u8,
    pub media: SapMedia<'a>,
}

/// Build a SAP v1 announcement carrying an SDP body, matching
/// `sap_send()` in `rtcp.c`.
pub fn sap_packet(session: &SapSession<'_>) -> Vec<u8> {
    let src = match session.source_ip {
        IpAddr::V4(ip) => ip.octets(),
        IpAddr::V6(_) => [0, 0, 0, 0],
    };
    let c_ip = match session.dest.ip() {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(_) => "0.0.0.0".into(),
    };
    let mut out = Vec::with_capacity(1024);
    out.push(0x20); // SAP v1, IPv4, announce, uncompressed
    out.push(0); // no authentication
    out.extend_from_slice(&session.id.to_be_bytes());
    out.extend_from_slice(&src);
    out.extend_from_slice(b"application/sdp\0");
    let sdp = format!(
        "v=0\r\n\
         o={user} {start} 1 IN IP4 {host}\r\n\
         s={name}\r\n\
         i={info}\r\n\
         c=IN IP4 {c_ip}/{ttl}\r\n\
         t={start} 0\r\n\
         m={kind} {port}/1 RTP/AVP {pt}\r\n\
         a=rtpmap:{pt} {enc}/{rate}/{channels}\r\n",
        user = session.user,
        start = session.start_time,
        host = session.hostname,
        name = session.session_name,
        info = session.info,
        c_ip = c_ip,
        ttl = session.ttl,
        kind = session.media.kind.as_str(),
        port = session.media.port,
        pt = session.media.payload_type,
        enc = session.media.encoding,
        rate = session.media.rate,
        channels = session.media.channels,
    );
    out.extend_from_slice(sdp.as_bytes());
    out
}

/// NTP seconds for a SAP `t=` line, as the C code computes it.
pub fn sap_start_time() -> u64 {
    unix_time_ns() / 1_000_000_000 + NTP_EPOCH
}

// ---------------------------------------------------------------------------
// Zeroconf / Avahi advertisement
// ---------------------------------------------------------------------------

/// DNS-SD service type for the radiod status/command socket.
pub const KA9Q_RADIO_SERVICE: &str = "_ka9q-radio._udp";
/// Historical service type used by upstream radiod for the same socket.
pub const KA9Q_CTL_SERVICE: &str = "_ka9q-ctl._udp";
/// DNS-SD service type for packetd's AX.25 output.
pub const AX25_SERVICE: &str = "_ax25._udp";

/// Default directory for static Avahi service records (`[global] static`).
pub const AVAHI_SERVICES_DIR: &str = "/etc/avahi/services";
/// Default file for static Avahi host records.
pub const AVAHI_HOSTS_FILE: &str = "/etc/avahi/hosts";

/// One DNS-SD service advertisement.
///
/// This mirrors `avahi_start()` in the C tools: the runtime path runs the
/// `avahi-publish-service` and `avahi-publish-address` command line tools, so
/// no Avahi library or Rust dependency is required.  With `static` set the
/// same data is written to `/etc/avahi/services` (and `/etc/avahi/hosts`).
pub struct AvahiService<'a> {
    /// Service instance name.
    pub name: &'a str,
    /// Service type such as [`AX25_SERVICE`].
    pub service_type: &'a str,
    pub port: u16,
    /// Host name the service belongs to.
    pub dns_name: &'a str,
    /// Optional address record to publish alongside the service.
    pub address: Option<IpAddr>,
    /// TXT records, each already in `key=value` or free-text form.
    pub txt: &'a [String],
}

/// Handle for successfully started publisher subprocesses.
///
/// Dropping the handle stops the child processes, which withdraws the
/// advertisement.  Static mode has no children.
#[derive(Debug, Default)]
pub struct AvahiAdvertisement {
    children: Vec<Child>,
    /// Non-fatal failures (for example an address record that could not be
    /// published after the service record succeeded).
    pub warnings: Vec<String>,
}

impl Drop for AvahiAdvertisement {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl AvahiAdvertisement {
    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }
}

/// Publish a service through the Avahi command line tools, or write static
/// records when `static_mode` is set.
pub fn publish_avahi(
    service: &AvahiService<'_>,
    static_mode: bool,
) -> io::Result<AvahiAdvertisement> {
    if static_mode {
        let path = write_static_avahi_service(service, Path::new(AVAHI_SERVICES_DIR))?;
        if let Some(address) = service.address {
            let _ = add_static_avahi_host(Path::new(AVAHI_HOSTS_FILE), service.dns_name, address);
        }
        return Ok(AvahiAdvertisement {
            children: Vec::new(),
            warnings: vec![format!("static Avahi record {}", path.display())],
        });
    }
    publish_avahi_runtime(service)
}

/// Run `avahi-publish-service`/`avahi-publish-address` without a library.
pub fn publish_avahi_runtime(service: &AvahiService<'_>) -> io::Result<AvahiAdvertisement> {
    let mut cmd = Command::new("avahi-publish-service");
    cmd.arg("--no-fail")
        .arg(format!("--host={}", service.dns_name))
        .arg(service.name)
        .arg(service.service_type)
        .arg(service.port.to_string());
    for txt in service.txt {
        cmd.arg(txt);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let service_child = cmd.spawn()?;

    let mut advertisement = AvahiAdvertisement {
        children: vec![service_child],
        warnings: Vec::new(),
    };
    if let Some(address) = service.address {
        let mut cmd = Command::new("avahi-publish-address");
        cmd.arg("--no-fail")
            .arg(service.dns_name)
            .arg(address.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => advertisement.children.push(child),
            Err(e) => advertisement
                .warnings
                .push(format!("avahi-publish-address: {e}")),
        }
    }
    Ok(advertisement)
}

/// Render the XML body of an Avahi `.service` file.
pub fn avahi_service_xml(service: &AvahiService<'_>) -> String {
    let mut out = String::new();
    out.push_str("<service-group>\n");
    out.push_str(&format!("  <name>{}</name>\n", xml_escape(service.name)));
    out.push_str("  <service protocol=\"ipv4\">\n");
    out.push_str(&format!(
        "    <host-name>{}</host-name>\n",
        xml_escape(service.dns_name)
    ));
    out.push_str(&format!(
        "    <type>{}</type>\n",
        xml_escape(service.service_type)
    ));
    out.push_str(&format!("    <port>{}</port>\n", service.port));
    for txt in service.txt {
        out.push_str(&format!(
            "    <txt-record>{}</txt-record>\n",
            xml_escape(txt)
        ));
    }
    out.push_str("  </service>\n");
    out.push_str("</service-group>\n");
    out
}

/// Remove characters that are awkward in an Avahi file name, matching
/// `sanitize_filename()` in `avahi.c`.
pub fn avahi_sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.trim_start().chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if matches!(c, ' ' | '_' | '-' | '@') {
            out.push('-');
        } else if c == '.' {
            out.push('.');
        }
    }
    while out
        .chars()
        .last()
        .is_some_and(|c| c == '-' || c.is_whitespace())
    {
        out.pop();
    }
    out
}

/// Path of the static `.service` record for `service` under `dir`.
pub fn avahi_static_service_path(dir: &Path, service: &AvahiService<'_>) -> PathBuf {
    dir.join(format!(
        "{}-{}.service",
        avahi_sanitize_filename(service.name),
        avahi_sanitize_filename(service.service_type)
    ))
}

/// Write (or replace) a static Avahi service record.
pub fn write_static_avahi_service(service: &AvahiService<'_>, dir: &Path) -> io::Result<PathBuf> {
    let path = avahi_static_service_path(dir, service);
    let tmp = path.with_extension(format!("service.tmp{}", std::process::id()));
    fs::write(&tmp, avahi_service_xml(service))?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Add an address to an Avahi `hosts` file if an identical line is absent.
///
/// Returns `true` when a line was appended.  Only IPv4 is supported because
/// the C Avahi helper only publishes IPv4 address records.
pub fn add_static_avahi_host(file: &Path, name: &str, address: IpAddr) -> io::Result<bool> {
    let IpAddr::V4(address) = address else {
        return Ok(false);
    };
    let file_handle = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(file)?;
    let fd = file_handle.as_raw_fd();
    if unsafe { libc::flock(fd, libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut contents = String::new();
    let found = match (&file_handle).read_to_string(&mut contents) {
        Ok(_) => contents.lines().any(|line| {
            let mut fields = line.split_whitespace();
            matches!(
                (fields.next(), fields.next()),
                (Some(addr), Some(host))
                    if addr.parse::<Ipv4Addr>().ok() == Some(address) && host == name
            )
        }),
        Err(e) => {
            unsafe {
                libc::flock(fd, libc::LOCK_UN);
            }
            return Err(e);
        }
    };
    let result = if found {
        Ok(false)
    } else {
        (&file_handle)
            .write_all(format!("{address} {name}\n").as_bytes())
            .map(|_| true)
    };
    unsafe {
        libc::flock(fd, libc::LOCK_UN);
    }
    result
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn rtcp_compound_starts_with_sr_then_sdes() {
        let pkt = rtcp_compound(&RtcpReport {
            ssrc: 0x1234_5678,
            rtp_timestamp: 42,
            packet_count: 7,
            byte_count: 0x0102_0304,
            cname_host: "host",
            session_name: "packetd",
        });
        // SR: version 2, one receiver report count field is zero, PT 200.
        assert_eq!(pkt[0], 0x80);
        assert_eq!(pkt[1], crate::rtp::RTCP_SR);
        assert_eq!(&pkt[4..8], &0x1234_5678u32.to_be_bytes());
        let sr_words = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
        let sdes = &pkt[(sr_words + 1) * 4..];
        assert_eq!(sdes[1], crate::rtp::RTCP_SDES);
        assert_eq!(&sdes[4..8], &0x1234_5678u32.to_be_bytes());
        assert!(find(&pkt, b"radio@host").is_some());
        assert!(find(&pkt, b"packetd").is_some());
    }

    #[test]
    fn receiver_report_compound_starts_with_rr_then_sdes() {
        let rr = RtcpReceiverReport {
            ssrc: 0x0a0b_0c0d,
            lost_fraction: 12,
            lost_packets: -3,
            highest_seq: 99,
            jitter: 7,
            lsr: 0,
            dlsr: 0,
        };
        let pkt = rtcp_receiver_report(0x1122_3344, &[rr], "host", "packetd");
        assert_eq!(pkt[0], 0x81); // version 2, one report block
        assert_eq!(pkt[1], crate::rtp::RTCP_RR);
        assert_eq!(&pkt[4..8], &0x1122_3344u32.to_be_bytes());
        assert_eq!(&pkt[8..12], &0x0a0b_0c0du32.to_be_bytes());
        let rr_words = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
        let sdes = &pkt[(rr_words + 1) * 4..];
        assert_eq!(sdes[1], crate::rtp::RTCP_SDES);
        assert_eq!(&sdes[4..8], &0x1122_3344u32.to_be_bytes());
        assert!(find(&pkt, b"radio@host").is_some());
        assert!(find(&pkt, b"packetd").is_some());
    }

    #[test]
    fn bye_names_every_ssrc() {
        let pkt = rtcp_bye(&[0x0102_0304, 0x0506_0708]);
        assert_eq!(pkt[0], 0x82);
        assert_eq!(pkt[1], crate::rtp::RTCP_BYE);
        assert_eq!(&pkt[2..4], &2u16.to_be_bytes());
        assert_eq!(&pkt[4..8], &0x0102_0304u32.to_be_bytes());
        assert_eq!(&pkt[8..12], &0x0506_0708u32.to_be_bytes());
        assert_eq!(pkt.len(), 12);
    }

    #[test]
    fn receiver_stats_count_interval_loss() {
        let t0 = Instant::now();
        let mut stats = RtcpReceiverStats::new(0x42, 24_000);
        for (i, seq) in [100u16, 101, 103].into_iter().enumerate() {
            stats.observe(
                seq,
                i as u32 * 480,
                t0 + std::time::Duration::from_millis(20 * i as u64),
            );
        }
        let rr = stats.report();
        assert_eq!(rr.ssrc, 0x42);
        assert_eq!(rr.highest_seq, 103);
        assert_eq!(rr.lost_packets, 1);
        assert_eq!(rr.lost_fraction, 64); // 1 of 4 expected
        assert_eq!(stats.received(), 3);
        // No packets in the next interval: the fraction resets, the
        // cumulative count does not.
        let rr = stats.report();
        assert_eq!(rr.lost_fraction, 0);
        assert_eq!(rr.lost_packets, 1);
    }

    #[test]
    fn receiver_stats_track_jitter_and_wraparound() {
        let t0 = Instant::now();
        let mut stats = RtcpReceiverStats::new(1, 24_000);
        stats.observe(65_534, 0, t0);
        stats.observe(65_535, 480, t0 + std::time::Duration::from_millis(20));
        stats.observe(
            0,
            960,
            t0 + std::time::Duration::from_millis(40) + std::time::Duration::from_millis(5),
        );
        let rr = stats.report();
        assert_eq!(rr.highest_seq, 65_536);
        assert_eq!(rr.lost_packets, 0);
        // 5 ms of extra delay at 24 kHz is 120 timestamp units; the first
        // jitter update is |D|/16 = 7.5, rounded to 8.
        assert_eq!(rr.jitter, 8);
    }

    #[test]
    fn sap_packet_has_header_sdp_and_media_line() {
        let dest: SocketAddr = "239.1.2.3:5004".parse().unwrap();
        let pkt = sap_packet(&SapSession {
            id: 0xabcd,
            source_ip: "192.0.2.7".parse().unwrap(),
            user: "ka9q",
            hostname: "radio.example",
            start_time: 3_900_000_000,
            session_name: "packetd radio",
            info: "AX.25 frames",
            dest,
            ttl: 10,
            media: SapMedia {
                kind: SapMediaKind::Application,
                port: 5004,
                payload_type: 96,
                encoding: "ax.25",
                rate: 8000,
                channels: 1,
            },
        });
        assert_eq!(&pkt[..2], &[0x20, 0x00]);
        assert_eq!(&pkt[2..4], &0xabcdu16.to_be_bytes());
        assert_eq!(&pkt[4..8], &[192, 0, 2, 7]);
        let ctype_end = find(&pkt, b"application/sdp\0").expect("content type");
        let sdp = &pkt[ctype_end + b"application/sdp\0".len()..];
        let text = std::str::from_utf8(sdp).unwrap();
        assert!(text.starts_with("v=0\r\n"));
        assert!(text.contains("s=packetd radio\r\n"));
        assert!(text.contains("c=IN IP4 239.1.2.3/10\r\n"));
        assert!(text.contains("m=application 5004/1 RTP/AVP 96\r\n"));
        assert!(text.contains("a=rtpmap:96 ax.25/8000/1\r\n"));
    }

    #[test]
    fn compound_sr_and_sdes_round_trip() {
        let pkt = rtcp_compound(&RtcpReport {
            ssrc: 0x1234_5678,
            rtp_timestamp: 42,
            packet_count: 7,
            byte_count: 0x0102_0304,
            cname_host: "host",
            session_name: "packetd",
        });
        let parsed = parse_rtcp_compound(&pkt).expect("compound SR+SDES parses");
        assert_eq!(parsed.len(), 2);
        match &parsed[0] {
            RtcpPacket::SenderReport { report, receivers } => {
                assert_eq!(report.ssrc, 0x1234_5678);
                assert_eq!(report.packet_count, 7);
                assert_eq!(report.byte_count, 0x0102_0304);
                assert!(receivers.is_empty());
            }
            other => panic!("expected SR, got {other:?}"),
        }
        match &parsed[1] {
            RtcpPacket::Sdes { chunks } => {
                assert_eq!(chunks.len(), 1);
                assert_eq!(chunks[0].ssrc, 0x1234_5678);
                assert_eq!(
                    chunks[0].items[0],
                    (SdesType::Cname, "radio@host".to_string())
                );
                assert!(chunks[0]
                    .items
                    .iter()
                    .any(|(ty, text)| *ty == SdesType::Name && text == "packetd"));
            }
            other => panic!("expected SDES, got {other:?}"),
        }
    }

    #[test]
    fn receiver_report_round_trips_loss_and_jitter() {
        let rr = RtcpReceiverReport {
            ssrc: 0x0a0b_0c0d,
            lost_fraction: 0x7f,
            lost_packets: -2,
            highest_seq: 0x1122_3344,
            jitter: 0x5566_7788,
            lsr: 0x99aa_bbcc,
            dlsr: 0xddee_ff00,
        };
        let pkt = rtcp_receiver_report(0x0102_0304, &[rr], "host", "packetd");
        let parsed = parse_rtcp_compound(&pkt).expect("compound RR+SDES parses");
        assert_eq!(parsed.len(), 2);
        match &parsed[0] {
            RtcpPacket::ReceiverReport { ssrc, receivers } => {
                assert_eq!(*ssrc, 0x0102_0304);
                assert_eq!(receivers.len(), 1);
                assert_eq!(receivers[0].ssrc, rr.ssrc);
                assert_eq!(receivers[0].lost_fraction, rr.lost_fraction);
                assert_eq!(receivers[0].lost_packets, rr.lost_packets);
                assert_eq!(receivers[0].highest_seq, rr.highest_seq);
                assert_eq!(receivers[0].jitter, rr.jitter);
                assert_eq!(receivers[0].lsr, rr.lsr);
                assert_eq!(receivers[0].dlsr, rr.dlsr);
            }
            other => panic!("expected RR, got {other:?}"),
        }
        assert!(matches!(parsed[1], RtcpPacket::Sdes { .. }));
    }

    #[test]
    fn bye_round_trips_without_reason() {
        let pkt = rtcp_bye(&[1, 2, 0xffff_ffff]);
        let parsed = parse_rtcp_compound(&pkt).expect("BYE parses");
        assert_eq!(parsed.len(), 1);
        match &parsed[0] {
            RtcpPacket::Bye { ssrcs, reason } => {
                assert_eq!(ssrcs, &[1, 2, 0xffff_ffff]);
                assert!(reason.is_none());
            }
            other => panic!("expected BYE, got {other:?}"),
        }
    }

    #[test]
    fn malformed_rtcp_is_rejected() {
        // Length field claims more words than the datagram contains.
        let mut pkt = rtcp_compound(&RtcpReport {
            ssrc: 1,
            rtp_timestamp: 0,
            packet_count: 0,
            byte_count: 0,
            cname_host: "host",
            session_name: "packetd",
        });
        pkt[2..4].copy_from_slice(&0xffffu16.to_be_bytes());
        assert_eq!(
            parse_rtcp_compound(&pkt).unwrap_err(),
            RtcpParseError::BadLength
        );

        // Truncated header.
        assert_eq!(
            parse_rtcp_compound(&[0x80, 200]).unwrap_err(),
            RtcpParseError::Truncated
        );
        assert_eq!(parse_rtcp_compound(&[]).unwrap_err(), RtcpParseError::Empty);

        // Wrong version.
        let mut bad_version = rtcp_bye(&[1]);
        bad_version[0] = (bad_version[0] & 0x3f) | 0x40;
        assert_eq!(
            parse_rtcp_compound(&bad_version).unwrap_err(),
            RtcpParseError::BadVersion(1)
        );
    }

    #[test]
    fn avahi_service_xml_matches_static_record_format() {
        let txt = vec!["pid=42".to_string(), "pcm-source=239.1.2.3".to_string()];
        let service = AvahiService {
            name: "packetd & friends",
            service_type: AX25_SERVICE,
            port: 5004,
            dns_name: "ax25.local",
            address: Some("239.1.2.3".parse().unwrap()),
            txt: &txt,
        };
        let xml = avahi_service_xml(&service);
        assert!(xml.starts_with("<service-group>\n"));
        assert!(xml.contains("<name>packetd &amp; friends</name>"));
        assert!(xml.contains("<type>_ax25._udp</type>"));
        assert!(xml.contains("<port>5004</port>"));
        assert!(xml.contains("<txt-record>pid=42</txt-record>"));
        assert!(xml.contains("<txt-record>pcm-source=239.1.2.3</txt-record>"));
        assert!(xml.ends_with("</service-group>\n"));
    }

    #[test]
    fn avahi_static_filename_is_sanitized() {
        let txt: Vec<String> = Vec::new();
        let service = AvahiService {
            name: "Packet d/1",
            service_type: AX25_SERVICE,
            port: 5004,
            dns_name: "ax25.local",
            address: None,
            txt: &txt,
        };
        assert_eq!(avahi_sanitize_filename("Packet d/1"), "Packet-d1");
        let path = avahi_static_service_path(Path::new("/etc/avahi/services"), &service);
        // avahi.c maps '_' to '-' but keeps '.', so the service type becomes
        // "-ax25.-udp" and the path has the double hyphen from the separator.
        assert_eq!(
            path,
            Path::new("/etc/avahi/services/Packet-d1--ax25.-udp.service")
        );
    }

    #[test]
    fn avahi_radio_service_type_is_available() {
        let txt: Vec<String> = vec!["TTL=0".to_string()];
        let service = AvahiService {
            name: "radiod status",
            service_type: KA9Q_RADIO_SERVICE,
            port: 5006,
            dns_name: "radio.local",
            address: Some("192.0.2.5".parse().unwrap()),
            txt: &txt,
        };
        let xml = avahi_service_xml(&service);
        assert!(xml.contains("<type>_ka9q-radio._udp</type>"));
        assert!(xml.contains("<port>5006</port>"));
        assert_eq!(KA9Q_CTL_SERVICE, "_ka9q-ctl._udp");
        assert_eq!(AX25_SERVICE, "_ax25._udp");
    }

    #[test]
    fn avahi_host_record_is_deduplicated() {
        let dir = std::env::temp_dir().join(format!(
            "ka9q-avahi-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        fs::write(&hosts, "192.0.2.1 other.local\n").unwrap();
        let address: IpAddr = "192.0.2.9".parse().unwrap();
        assert!(add_static_avahi_host(&hosts, "radio.local", address).unwrap());
        assert!(!add_static_avahi_host(&hosts, "radio.local", address).unwrap());
        let text = fs::read_to_string(&hosts).unwrap();
        assert_eq!(text.matches("192.0.2.9 radio.local").count(), 1);
        assert!(text.contains("192.0.2.1 other.local"));
        let _ = fs::remove_dir_all(&dir);
    }
}
