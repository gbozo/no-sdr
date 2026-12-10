//! Shared RTCP and SAP/SDP reporting helpers.
//!
//! `radiod` sends one compound RTCP sender report plus SDES per channel and an
//! experimental SAP/SDP announcement when `rtcp`/`sap` are enabled.  The same
//! wire formats are useful for the tools (`packetd` in particular), so the
//! builders live here instead of in the pipeline worker.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::rtp::{gen_sdes, gen_sr, RtcpSenderReport, SdesType};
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
    let cname = format!("radio@{}", report.cname_host);
    packet.extend_from_slice(&gen_sdes(&[
        (report.ssrc, SdesType::Cname, &cname),
        (report.ssrc, SdesType::Name, report.session_name),
        (report.ssrc, SdesType::Email, "karn@ka9q.net"),
        (report.ssrc, SdesType::Tool, report.session_name),
    ]));
    packet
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
}
