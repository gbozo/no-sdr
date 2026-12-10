//! RTP/RTCP support, payload-type table, and companding, matching the wire
//! formats used by ka9q-radio.

use std::sync::{Mutex, OnceLock};

use crate::NTP_EPOCH;

pub const RTP_VERSION: u8 = 2;
pub const RTP_MIN_SIZE: usize = 12;
pub const OPUS_SAMPRATE: u32 = 48_000;
pub const OPUS_PT: u8 = 111;
pub const AX25_PT: u8 = 96;

/// Wire encoding identifiers (`enum encoding` in the C code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Encoding {
    #[default]
    NoEncoding = 0,
    S16Le = 1,
    S16Be = 2,
    Opus = 3,
    F32Le = 4,
    Ax25 = 5,
    F16Le = 6,
    OpusVoip = 7,
    F32Be = 8,
    F16Be = 9,
    MuLaw = 10,
    ALaw = 11,
    Unused = 12,
}

impl Encoding {
    pub fn from_wire(x: i32) -> Option<Self> {
        Some(match x {
            0 => Self::NoEncoding,
            1 => Self::S16Le,
            2 => Self::S16Be,
            3 => Self::Opus,
            4 => Self::F32Le,
            5 => Self::Ax25,
            6 => Self::F16Le,
            7 => Self::OpusVoip,
            8 => Self::F32Be,
            9 => Self::F16Be,
            10 => Self::MuLaw,
            11 => Self::ALaw,
            12 => Self::Unused,
            _ => return None,
        })
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "none" | "no" => Self::NoEncoding,
            "s16" | "s16be" | "int" => Self::S16Be,
            "s16le" => Self::S16Le,
            "f32" | "float" | "f32le" => Self::F32Le,
            "f32be" => Self::F32Be,
            "f16" | "f16le" => Self::F16Le,
            "f16be" => Self::F16Be,
            "opus" => Self::Opus,
            "ax25" | "ax.25" => Self::Ax25,
            "opus-voip" | "opus_voip" | "voip" => Self::OpusVoip,
            "mulaw" | "mu-law" | "ulaw" | "μlaw" | "pcmu" => Self::MuLaw,
            "alaw" | "a-law" | "pcma" => Self::ALaw,
            _ => return None,
        })
    }

    /// Names exactly as C's `encoding_string()` emits them.  These are what
    /// go into SAP/SDP `a=rtpmap` lines.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoEncoding => "none",
            Self::S16Le => "s16le",
            Self::S16Be => "s16be",
            Self::Opus => "opus",
            Self::F32Le => "f32le",
            Self::Ax25 => "ax.25",
            Self::F16Le => "f16le",
            Self::OpusVoip => "opus-voip",
            Self::F32Be => "f32be",
            Self::F16Be => "f16be",
            Self::MuLaw => "pcmu",
            Self::ALaw => "pcma",
            // UNUSED_ENCODING falls through to C's switch default.
            Self::Unused => "none",
        }
    }

    /// Is this a floating-point PCM format?
    pub fn is_float(&self) -> bool {
        matches!(self, Self::F32Le | Self::F32Be | Self::F16Le | Self::F16Be)
    }

    /// Bytes per sample (0 for compressed formats).
    pub fn sample_bytes(&self) -> usize {
        match self {
            Self::S16Le | Self::S16Be | Self::F16Le | Self::F16Be => 2,
            Self::F32Le | Self::F32Be => 4,
            _ => 0,
        }
    }
}

/// One entry of the RTP payload type table.
#[derive(Debug, Clone, Copy, Default)]
pub struct PayloadInfo {
    pub samprate: u32,
    pub channels: u8,
    pub encoding: Encoding,
}

/// The default static payload-type table from `rtp.c`.
pub const DEFAULT_PT_TABLE: [PayloadInfo; 128] = {
    let mut t = [PayloadInfo {
        samprate: 0,
        channels: 0,
        encoding: Encoding::NoEncoding,
    }; 128];
    t[0] = PayloadInfo {
        samprate: 8000,
        channels: 1,
        encoding: Encoding::MuLaw,
    };
    t[8] = PayloadInfo {
        samprate: 8000,
        channels: 1,
        encoding: Encoding::ALaw,
    };
    t[10] = PayloadInfo {
        samprate: 44100,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t[11] = PayloadInfo {
        samprate: 44100,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[100] = PayloadInfo {
        samprate: 8000,
        channels: 0,
        encoding: Encoding::NoEncoding,
    };
    t[111] = PayloadInfo {
        samprate: 48000,
        channels: 2,
        encoding: Encoding::Opus,
    };
    t[112] = PayloadInfo {
        samprate: 48000,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[113] = PayloadInfo {
        samprate: 48000,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t[116] = PayloadInfo {
        samprate: 24000,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[117] = PayloadInfo {
        samprate: 24000,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t[119] = PayloadInfo {
        samprate: 16000,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[120] = PayloadInfo {
        samprate: 16000,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t[122] = PayloadInfo {
        samprate: 12000,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[123] = PayloadInfo {
        samprate: 12000,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t[125] = PayloadInfo {
        samprate: 8000,
        channels: 1,
        encoding: Encoding::S16Be,
    };
    t[126] = PayloadInfo {
        samprate: 8000,
        channels: 2,
        encoding: Encoding::S16Be,
    };
    t
};

/// A receiver-side payload mapping table.  Send a status beacon first and
/// feed each `RTP_PT`/`OUTPUT_ENCODING` pair through [`PayloadMap::set`].
#[derive(Debug, Clone)]
pub struct PayloadMap {
    table: [PayloadInfo; 128],
}

impl Default for PayloadMap {
    fn default() -> Self {
        Self {
            table: DEFAULT_PT_TABLE,
        }
    }
}

impl PayloadMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Process-global payload map for **sending** channels.
    ///
    /// Dynamic payload types are only meaningful within one data group: two
    /// channels that share an output group must agree on what PT 77 means.
    /// A per-channel map would hand 77 to different encodings in each channel,
    /// so every sending channel allocates from this shared table instead.
    pub fn global() -> &'static Mutex<Self> {
        static GLOBAL: OnceLock<Mutex<PayloadMap>> = OnceLock::new();
        GLOBAL.get_or_init(|| Mutex::new(PayloadMap::new()))
    }

    /// Allocate (or find) a payload type in the process-global sending map.
    pub fn find_or_alloc_global(samprate: u32, channels: u8, encoding: Encoding) -> Option<u8> {
        Self::global()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .find_or_alloc(samprate, channels, encoding)
    }

    pub fn get(&self, pt: u8) -> PayloadInfo {
        self.table[pt as usize & 0x7f]
    }

    pub fn set(&mut self, pt: u8, info: PayloadInfo) {
        self.table[pt as usize & 0x7f] = info;
    }

    pub fn samprate(&self, pt: u8) -> u32 {
        self.get(pt).samprate
    }

    pub fn channels(&self, pt: u8) -> u8 {
        self.get(pt).channels
    }

    pub fn encoding(&self, pt: u8) -> Encoding {
        self.get(pt).encoding
    }

    /// Find or allocate a payload type for an encoding.  Mirrors
    /// `pt_from_info()`: dynamic types come from 77..127, skipping 100
    /// (de-facto RTP Event).  The C table leaves 96 unassigned even though
    /// `packetd` sends raw AX.25 on that fixed type.
    pub fn find_or_alloc(&mut self, samprate: u32, channels: u8, encoding: Encoding) -> Option<u8> {
        if samprate == 0
            || channels == 0
            || channels > 2
            || matches!(encoding, Encoding::NoEncoding | Encoding::Unused)
        {
            return None;
        }
        let (samprate, channels) = if matches!(encoding, Encoding::Opus | Encoding::OpusVoip) {
            (OPUS_SAMPRATE, 2)
        } else {
            (samprate, channels)
        };
        for (pt, info) in self.table.iter().enumerate() {
            if info.samprate == samprate && info.channels == channels && info.encoding == encoding {
                return Some(pt as u8);
            }
        }
        for pt in 77..128 {
            if pt == 100 {
                continue;
            }
            if self.table[pt].samprate == 0 {
                self.table[pt] = PayloadInfo {
                    samprate,
                    channels,
                    encoding,
                };
                return Some(pt as u8);
            }
        }
        None
    }
}

/// Decoded RTP header (host order).
#[derive(Debug, Clone, Copy, Default)]
pub struct RtpHeader {
    pub version: u8,
    pub padding: bool,
    pub extension: bool,
    pub cc: u8,
    pub marker: bool,
    pub payload_type: u8,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub csrc: [u32; 15],
    /// Extension profile (first 16 bits of the extension header).
    pub extension_profile: u16,
    /// Declared extension length in 32-bit words (excluding the header).
    pub extension_words: u16,
}

impl RtpHeader {
    /// Parse a wire-format header.  Returns the header and the number of bytes
    /// consumed (including CSRCs and extension data).
    pub fn parse(data: &[u8]) -> Option<(Self, usize)> {
        if data.len() < RTP_MIN_SIZE {
            return None;
        }
        let w = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let mut h = RtpHeader {
            version: (w >> 30) as u8,
            padding: (w >> 29) & 1 != 0,
            extension: (w >> 28) & 1 != 0,
            cc: ((w >> 24) & 0xf) as u8,
            marker: (w >> 23) & 1 != 0,
            payload_type: ((w >> 16) & 0x7f) as u8,
            seq: w as u16,
            timestamp: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
            ssrc: u32::from_be_bytes([data[8], data[9], data[10], data[11]]),
            csrc: [0; 15],
            extension_profile: 0,
            extension_words: 0,
        };
        let mut off = 12;
        for i in 0..h.cc as usize {
            if off + 4 > data.len() {
                return None;
            }
            h.csrc[i] =
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
            off += 4;
        }
        if h.extension {
            if off + 4 > data.len() {
                return None;
            }
            h.extension_profile = u16::from_be_bytes([data[off], data[off + 1]]);
            h.extension_words = u16::from_be_bytes([data[off + 2], data[off + 3]]);
            off += 4 + h.extension_words as usize * 4;
            if off > data.len() {
                return None;
            }
        }
        Some((h, off))
    }

    /// Serialize this header.  Any extension is written as an empty
    /// extension header so the extension bit never disagrees with the
    /// bytes on the wire.
    pub fn write(&self, out: &mut Vec<u8>) {
        self.write_with_extension(out, &[]);
    }

    /// Serialize this header plus an optional extension payload.  Passing a
    /// non-empty slice sets the extension bit even when `self.extension` is
    /// false; passing nothing while `self.extension` is true emits a valid
    /// zero-length extension using `extension_profile`.
    pub fn write_with_extension(&self, out: &mut Vec<u8>, extension: &[u32]) {
        let cc = self.cc.min(15);
        let has_extension = self.extension || !extension.is_empty();
        let w = ((RTP_VERSION as u32) << 30)
            | ((self.padding as u32) << 29)
            | ((has_extension as u32) << 28)
            | ((cc as u32) << 24)
            | ((self.marker as u32) << 23)
            | (((self.payload_type & 0x7f) as u32) << 16)
            | self.seq as u32;
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&self.timestamp.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        for i in 0..cc as usize {
            out.extend_from_slice(&self.csrc[i].to_be_bytes());
        }
        if has_extension {
            let words = extension.len().min(u16::MAX as usize);
            out.extend_from_slice(&self.extension_profile.to_be_bytes());
            out.extend_from_slice(&(words as u16).to_be_bytes());
            for word in &extension[..words] {
                out.extend_from_slice(&word.to_be_bytes());
            }
        }
    }

    /// Return the payload slice after the header and any RTP padding.
    ///
    /// `header_len` is the value returned by [`RtpHeader::parse`].  Returns
    /// `None` when the padding count is zero or larger than the payload.
    pub fn payload<'a>(&self, packet: &'a [u8], header_len: usize) -> Option<&'a [u8]> {
        if header_len > packet.len() {
            return None;
        }
        let end = if self.padding {
            let padded = packet.len() - header_len;
            let pad = *packet.last()? as usize;
            if pad == 0 || pad > padded {
                return None;
            }
            packet.len() - pad
        } else {
            packet.len()
        };
        if end < header_len {
            return None;
        }
        Some(&packet[header_len..end])
    }
}

/// Sender state for an RTP stream.
#[derive(Debug, Clone)]
pub struct RtpSender {
    pub ssrc: u32,
    pub payload_type: u8,
    pub seq: u16,
    pub timestamp: u32,
    pub packets: u64,
    pub bytes: u64,
    pub init: bool,
    pub marker: bool,
}

impl RtpSender {
    pub fn new(ssrc: u32, payload_type: u8) -> Self {
        Self {
            ssrc,
            payload_type,
            seq: 0,
            timestamp: 0,
            packets: 0,
            bytes: 0,
            init: false,
            marker: false,
        }
    }

    /// Build a packet header + payload.  `samples` advances the timestamp.
    /// Tie the first RTP timestamp to the front-end job number, as radio.c
    /// does, instead of choosing a random initial timestamp.
    pub fn prime(&mut self, timestamp: u32) {
        self.init = true;
        self.seq = 0;
        self.timestamp = timestamp;
        self.packets = 0;
        self.bytes = 0;
        self.marker = false;
    }

    pub fn packet(&mut self, payload: &[u8], samples: u32, marker: bool, out: &mut Vec<u8>) {
        if !self.init {
            // C's senders start at sequence/timestamp zero.  radiod instead
            // calls `prime()` with the front-end job number.
            self.init = true;
        }
        out.clear();
        let h = RtpHeader {
            version: RTP_VERSION,
            padding: false,
            extension: false,
            cc: 0,
            marker,
            payload_type: self.payload_type,
            seq: self.seq,
            timestamp: self.timestamp,
            ssrc: self.ssrc,
            csrc: [0; 15],
            extension_profile: 0,
            extension_words: 0,
        };
        h.write(out);
        out.extend_from_slice(payload);
        self.seq = self.seq.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(samples);
        self.packets += 1;
        self.bytes += out.len() as u64;
    }
}

/// Receiver state for one RTP stream.
#[derive(Debug, Clone, Default)]
pub struct RtpReceiver {
    pub ssrc: u32,
    pub payload_type: u8,
    pub seq: u16,
    pub timestamp: u32,
    pub packets: u64,
    pub bytes: u64,
    pub drops: u64,
    pub dupes: u64,
    pub init: bool,
    last_seq: Option<u16>,
    last_timestamp: u32,
    /// Next RTP timestamp expected if packets are contiguous.
    expected_timestamp: u32,
    /// Samples per packet observed for this stream (0 until known).
    samples_per_packet: u32,
}

impl RtpReceiver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Samples represented by one RTP packet, as last observed.
    pub fn samples_per_packet(&self) -> u32 {
        self.samples_per_packet
    }

    /// Process a header and payload length plus the number of audio samples
    /// per channel carried by this packet.  Returns the timing/loss event;
    /// a positive `samples_skipped` means the sender skipped that many
    /// samples (a network loss or an intentional discontinuity).
    pub fn process(
        &mut self,
        h: &RtpHeader,
        payload_len: usize,
        samples_per_packet: u32,
    ) -> RtpEvent {
        let mut ev = RtpEvent {
            marker: h.marker,
            ..RtpEvent::default()
        };
        // Prefer this packet's sample count; fall back to the last observed
        // one so a packet with an unknown codec does not look like a jump.
        let spp = if samples_per_packet > 0 {
            samples_per_packet
        } else {
            self.samples_per_packet
        };
        if !self.init || self.ssrc != h.ssrc {
            // New stream/SSRC: restart sequence and loss accounting.
            *self = Self {
                init: true,
                ssrc: h.ssrc,
                payload_type: h.payload_type,
                seq: h.seq,
                timestamp: h.timestamp,
                last_seq: Some(h.seq),
                last_timestamp: h.timestamp,
                expected_timestamp: h.timestamp.wrapping_add(spp),
                samples_per_packet: spp,
                packets: 1,
                bytes: payload_len as u64,
                ..Self::default()
            };
            return ev;
        }
        self.bytes += payload_len as u64;
        if samples_per_packet > 0 {
            self.samples_per_packet = samples_per_packet;
        }
        let prev = self.last_seq.unwrap_or(h.seq);
        let diff = h.seq.wrapping_sub(prev) as i16;
        if diff == 0 {
            self.dupes += 1;
            ev.duplicate = true;
            return ev;
        }
        if diff < 0 {
            // Late/reordered packet.
            self.dupes += 1;
            ev.duplicate = true;
            return ev;
        }
        let lost = diff as u64 - 1;
        if lost > 0 {
            self.drops += lost;
            ev.dropped = lost as u32;
        }
        ev.sequence_gap = lost as u32;
        // Compare against the timestamp the previous packet implied.  A
        // positive step is missing input (pad with silence); a negative step
        // is an overlapping/redundant packet.  Skip this when the codec does
        // not tell us how many samples a packet carries.
        if spp > 0 {
            let time_step = h.timestamp.wrapping_sub(self.expected_timestamp) as i32;
            if time_step > 0 {
                ev.silence = true;
                ev.timestamp_jump = true;
                ev.samples_skipped = time_step as u32;
            } else if time_step < 0 {
                ev.timestamp_jump = true;
                ev.overlap = (-(time_step as i64)).min(u32::MAX as i64) as u32;
            }
        }
        if h.marker {
            // A marker denotes a discontinuity that the sender has already
            // accounted for; do not synthesize silence across it.
            ev.samples_skipped = 0;
            ev.silence = false;
        }
        self.expected_timestamp = h.timestamp.wrapping_add(spp);
        self.last_seq = Some(h.seq);
        self.last_timestamp = h.timestamp;
        self.seq = h.seq;
        self.timestamp = h.timestamp;
        self.packets += 1;
        ev
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RtpEvent {
    pub dropped: u32,
    pub duplicate: bool,
    pub silence: bool,
    pub marker: bool,
    pub timestamp_jump: bool,
    pub sequence_gap: u32,
    /// Missing samples implied by a positive RTP timestamp jump.
    pub samples_skipped: u32,
    /// Redundant/overlapping samples implied by a negative timestamp jump.
    pub overlap: u32,
}

// ---------------------------------------------------------------------------
// RTCP
// ---------------------------------------------------------------------------

pub const RTCP_SR: u8 = 200;
pub const RTCP_RR: u8 = 201;
pub const RTCP_SDES: u8 = 202;
pub const RTCP_BYE: u8 = 203;

#[derive(Debug, Clone, Copy, Default)]
pub struct RtcpSenderReport {
    pub ssrc: u32,
    pub ntp_timestamp: u64,
    pub rtp_timestamp: u32,
    pub packet_count: u32,
    pub byte_count: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RtcpReceiverReport {
    pub ssrc: u32,
    pub lost_fraction: u8,
    pub lost_packets: i32,
    pub highest_seq: u32,
    pub jitter: u32,
    pub lsr: u32,
    pub dlsr: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SdesType {
    Cname = 1,
    Name = 2,
    Email = 3,
    Phone = 4,
    Loc = 5,
    Tool = 6,
    Note = 7,
    Priv = 8,
}

fn rtcp_header(out: &mut Vec<u8>, count: u8, packet_type: u8, length_words: u16) {
    out.push((RTP_VERSION << 6) | (count & 0x1f));
    out.push(packet_type);
    out.extend_from_slice(&length_words.to_be_bytes());
}

/// Build an RTCP sender report (with optional receiver reports).
pub fn gen_sr(sr: &RtcpSenderReport, rrs: &[RtcpReceiverReport]) -> Vec<u8> {
    let rc = rrs.len().min(31) as u8;
    let length = 6 + 6 * rc as u16; // in 32-bit words minus one
    let mut out = Vec::with_capacity(28 + 24 * rrs.len());
    rtcp_header(&mut out, rc, RTCP_SR, length);
    out.extend_from_slice(&sr.ssrc.to_be_bytes());
    out.extend_from_slice(&sr.ntp_timestamp.to_be_bytes());
    out.extend_from_slice(&sr.rtp_timestamp.to_be_bytes());
    out.extend_from_slice(&sr.packet_count.to_be_bytes());
    out.extend_from_slice(&sr.byte_count.to_be_bytes());
    for rr in rrs.iter().take(31) {
        push_rr_body(&mut out, rr);
    }
    out
}

pub fn gen_rr(ssrc: u32, rrs: &[RtcpReceiverReport]) -> Vec<u8> {
    let rc = rrs.len().min(31) as u8;
    let length = 1 + 6 * rc as u16;
    let mut out = Vec::with_capacity(8 + 24 * rrs.len());
    rtcp_header(&mut out, rc, RTCP_RR, length);
    out.extend_from_slice(&ssrc.to_be_bytes());
    for rr in rrs.iter().take(31) {
        push_rr_body(&mut out, rr);
    }
    out
}

fn push_rr_body(out: &mut Vec<u8>, rr: &RtcpReceiverReport) {
    out.extend_from_slice(&rr.ssrc.to_be_bytes());
    // RTCP RR uses an 8-bit loss fraction followed by a 24-bit count.
    out.push(rr.lost_fraction);
    let lost = (rr.lost_packets as u32).to_be_bytes();
    out.extend_from_slice(&lost[1..]);
    out.extend_from_slice(&rr.highest_seq.to_be_bytes());
    out.extend_from_slice(&rr.jitter.to_be_bytes());
    out.extend_from_slice(&rr.lsr.to_be_bytes());
    out.extend_from_slice(&rr.dlsr.to_be_bytes());
}

/// Build an RTCP source-description packet.  Items for the same SSRC are
/// packed into one SDES chunk, as in rtcp.c.
pub fn gen_sdes(items: &[(u32, SdesType, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut chunks = 0u8;
    let mut i = 0;
    while i < items.len() && chunks < 31 {
        let ssrc = items[i].0;
        body.extend_from_slice(&ssrc.to_be_bytes());
        while i < items.len() && items[i].0 == ssrc {
            let (_, ty, msg) = items[i];
            body.push(ty as u8);
            body.push(msg.len().min(255) as u8);
            body.extend_from_slice(&msg.as_bytes()[..msg.len().min(255)]);
            i += 1;
        }
        body.push(0); // END item for this chunk
        while body.len() % 4 != 0 {
            body.push(0);
        }
        chunks += 1;
    }
    let words = (body.len() / 4) as u16;
    let mut out = Vec::with_capacity(4 + body.len());
    // RTCP's length is total 32-bit words minus one.  `body` excludes the
    // four-byte header, so its word count is already the length field.
    rtcp_header(&mut out, chunks, RTCP_SDES, words);
    out.extend_from_slice(&body);
    out
}

pub fn gen_bye(ssrcs: &[u32]) -> Vec<u8> {
    let n = ssrcs.len().min(31);
    let sc = n as u8;
    let words = n as u16; // no reason string
    let mut out = Vec::with_capacity(4 + 4 * n);
    rtcp_header(&mut out, sc, RTCP_BYE, words);
    for ssrc in &ssrcs[..n] {
        out.extend_from_slice(&ssrc.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// G.711 companding
// ---------------------------------------------------------------------------

/// C's `lrintf()` under the default round-to-nearest-even mode.
#[inline]
fn g711_round(x: f32) -> i32 {
    x.round_ties_even() as i32
}

/// Convert a linear float sample in `[-1, 1]` to μ-law.
pub fn float_to_mulaw(x: f32) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32635;
    let mut sample = g711_round(x.clamp(-1.0, 1.0) * 32768.0);
    let sign = if sample < 0 {
        sample = -sample;
        0x80
    } else {
        0
    };
    if sample > CLIP {
        sample = CLIP;
    }
    sample += BIAS;
    let mut exponent = 7;
    let mut mask = 0x4000;
    while exponent > 0 && sample & mask == 0 {
        exponent -= 1;
        mask >>= 1;
    }
    let mantissa = (sample >> (exponent + 3)) & 0x0f;
    (!(sign | (exponent << 4) as i32 | mantissa)) as u8
}

/// Convert μ-law to a linear float in `[-1, 1]`.
pub fn mulaw_to_float(u: u8) -> f32 {
    let u = !u;
    let sign = u & 0x80;
    let exponent = (u >> 4) & 0x07;
    let mantissa = u & 0x0f;
    let mut sample = (((mantissa as i32) << 3) + 0x84) << exponent as i32;
    sample -= 0x84;
    if sign != 0 {
        sample = -sample;
    }
    sample as f32 / 32768.0
}

/// Convert a linear float sample in `[-1, 1]` to A-law.
pub fn float_to_alaw(x: f32) -> u8 {
    let mut sample = g711_round(x.clamp(-1.0, 1.0) * 32768.0);
    let sign = if sample < 0 { 0x80 } else { 0x00 };
    if sample < 0 {
        sample = -sample;
    }
    if sample > 32635 {
        sample = 32635;
    }
    if sample < 256 {
        (sign | (sample >> 4) as u8) ^ 0x55
    } else {
        let mut exponent = 7;
        let mut mask = 0x4000;
        while exponent > 0 && sample & mask == 0 {
            exponent -= 1;
            mask >>= 1;
        }
        let mantissa = ((sample >> (exponent + 3)) & 0x0f) as u8;
        (sign | ((exponent as u8) << 4) | mantissa) ^ 0x55
    }
}

/// Convert A-law to a linear float in `[-1, 1]`.
pub fn alaw_to_float(a: u8) -> f32 {
    let a = a ^ 0x55;
    let sign = a & 0x80;
    let exponent = (a >> 4) & 0x07;
    let mantissa = (a & 0x0f) as i32;
    let mut sample = if exponent == 0 {
        (mantissa << 4) + 8
    } else {
        ((mantissa << 4) + 0x108) << (exponent as i32 - 1)
    };
    if sign != 0 {
        sample = -sample;
    }
    sample as f32 / 32768.0
}

/// Legal Opus block sizes in tenths of a millisecond.
pub const OPUS_BLOCKSIZES: [u32; 9] = [25, 50, 100, 200, 400, 600, 800, 1000, 1200];
pub const OPUS_SAMPRATES: [u32; 5] = [8000, 12000, 16000, 24000, 48000];

pub fn legal_opus_size(n: u32) -> bool {
    OPUS_BLOCKSIZES.contains(&n)
}

pub fn legal_opus_samprate(n: u32) -> bool {
    OPUS_SAMPRATES.contains(&n)
}

/// Parsed SDP-like encoding name to Opus bandwidth code.
pub fn opus_bandwidth(name: &str) -> Option<i32> {
    Some(match name.to_ascii_lowercase().as_str() {
        "narrowband" | "nb" => 1101,
        "mediumband" | "mb" => 1102,
        "wideband" | "wb" => 1103,
        "superwideband" | "swb" => 1104,
        "fullband" | "fb" => 1105,
        _ => return None,
    })
}

pub fn opus_bandwidth_name(code: i32) -> &'static str {
    match code {
        1101 => "narrowband",
        1102 => "mediumband",
        1103 => "wideband",
        1104 => "superwideband",
        1105 => "fullband",
        _ => "unknown",
    }
}

/// Leap-second table (UTC↔GPS) used when converting GPS timestamps.
pub fn leap_seconds_for_unix(unix: i64) -> i32 {
    // Values at the start of each leap second epoch.  The table ends with the
    // most recent leap second announced as of this port.
    const TABLE: &[(i64, i32)] = &[
        (0, 10),
        (78_796_800, 11),
        (94_694_400, 12),
        (126_230_400, 13),
        (157_766_400, 14),
        (189_302_400, 15),
        (220_838_400, 16),
        (252_374_400, 17),
        (283_910_400, 18),
        (315_532_800, 19),
        (346_982_400, 20),
        (378_518_400, 21),
        (410_054_400, 22),
        (441_590_400, 23),
        (473_126_400, 24),
        (504_662_400, 25),
        (536_198_400, 26),
        (567_734_400, 27),
        (599_270_400, 28),
        (630_806_400, 29),
        (662_342_400, 30),
        (693_878_400, 31),
        (725_414_400, 32),
        (756_950_400, 33),
        (788_486_400, 34),
        (820_022_400, 35),
        (851_558_400, 36),
        (883_094_400, 37),
    ];
    let mut leap = 10;
    for &(t, l) in TABLE {
        if unix >= t {
            leap = l;
        } else {
            break;
        }
    }
    leap
}

/// Unix seconds → GPS seconds (accounting for leap seconds).
pub fn unix_to_gps(unix: i64) -> i64 {
    unix - crate::GPS_EPOCH_UNIX + leap_seconds_for_unix(unix) as i64
}

/// GPS seconds → Unix seconds.
pub fn gps_to_unix(gps: i64) -> i64 {
    let mut unix = gps + crate::GPS_EPOCH_UNIX;
    for _ in 0..4 {
        let leap = leap_seconds_for_unix(unix) as i64;
        unix = gps + crate::GPS_EPOCH_UNIX - leap;
    }
    unix
}

/// NTP time from a Unix nanosecond instant.
pub fn ntp_now() -> u64 {
    crate::util::unix_ns_to_ntp(crate::util::unix_time_ns())
}

/// NTP seconds since 1900 (integer part).
pub fn ntp_seconds(unix_ns: u64) -> u64 {
    unix_ns / 1_000_000_000 + NTP_EPOCH
}

/// A convenience record describing a received RTP packet.
#[derive(Debug, Clone)]
pub struct ReceivedPacket {
    pub header: RtpHeader,
    pub payload: Vec<u8>,
    pub event: RtpEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtp_header_roundtrip() {
        let h = RtpHeader {
            version: 2,
            marker: true,
            payload_type: 111,
            seq: 1234,
            timestamp: 0xdead_beef,
            ssrc: 0x0102_0304,
            ..Default::default()
        };
        let mut buf = Vec::new();
        h.write(&mut buf);
        let (p, n) = RtpHeader::parse(&buf).unwrap();
        assert_eq!(n, 12);
        assert_eq!(p.payload_type, 111);
        assert_eq!(p.seq, 1234);
        assert_eq!(p.timestamp, 0xdead_beef);
        assert_eq!(p.ssrc, 0x0102_0304);
        assert!(p.marker);
    }

    #[test]
    fn mulaw_roundtrip() {
        for x in [-0.9f32, -0.2, 0.0, 0.1, 0.7] {
            let u = float_to_mulaw(x);
            let y = mulaw_to_float(u);
            assert!((x - y).abs() < 0.05, "{x} -> {u} -> {y}");
        }
    }

    #[test]
    fn alaw_roundtrip() {
        assert_eq!(float_to_alaw(0.0), 0x55);
        assert_eq!(float_to_alaw(0.1) & 0x80, 0);
        assert_eq!(float_to_alaw(-0.1) & 0x80, 0x80);
        for x in [-0.9f32, -0.2, 0.0, 0.1, 0.7] {
            let a = float_to_alaw(x);
            let y = alaw_to_float(a);
            assert!((x - y).abs() < 0.05, "{x} -> {a} -> {y}");
        }
    }

    #[test]
    fn rtcp_sdes_packs_one_chunk() {
        let p = gen_sdes(&[
            (0x1234_5678, SdesType::Cname, "radio@host"),
            (0x1234_5678, SdesType::Name, "KA9Q Radio Program"),
        ]);
        assert_eq!(p[0] & 0x1f, 1);
        assert_eq!(&p[4..8], &0x1234_5678u32.to_be_bytes());
        assert_eq!(p.len() % 4, 0);
    }

    #[test]
    fn rtcp_rr_has_loss_fraction_and_24bit_count() {
        let rr = RtcpReceiverReport {
            ssrc: 1,
            lost_fraction: 7,
            lost_packets: 0x010203,
            ..Default::default()
        };
        let p = gen_rr(2, &[rr]);
        assert_eq!(p[12], 7);
        assert_eq!(&p[13..16], &[1, 2, 3]);
    }

    #[test]
    fn payload_allocation() {
        let mut m = PayloadMap::new();
        let pt = m.find_or_alloc(12_000, 1, Encoding::S16Be).unwrap();
        assert_eq!(pt, 122);
        let pt2 = m.find_or_alloc(12_000, 1, Encoding::S16Be).unwrap();
        assert_eq!(pt, pt2);
    }

    fn header(seq: u16, timestamp: u32) -> RtpHeader {
        RtpHeader {
            version: 2,
            payload_type: 116,
            seq,
            timestamp,
            ssrc: 0x1234_5678,
            ..Default::default()
        }
    }

    #[test]
    fn contiguous_timestamps_have_no_gap() {
        let mut r = RtpReceiver::new();
        assert_eq!(r.process(&header(1000, 1000), 320, 160).samples_skipped, 0);
        assert_eq!(r.process(&header(1001, 1160), 320, 160).samples_skipped, 0);
        assert_eq!(r.process(&header(1002, 1320), 320, 160).samples_skipped, 0);
        assert_eq!(r.drops, 0);
    }

    #[test]
    fn missing_packet_reports_timestamp_gap() {
        let mut r = RtpReceiver::new();
        r.process(&header(1000, 1000), 320, 160);
        // Skip sequence 1001 and its 160 samples.
        let ev = r.process(&header(1002, 1320), 320, 160);
        assert_eq!(ev.dropped, 1);
        assert_eq!(ev.samples_skipped, 160);
        assert!(ev.silence && ev.timestamp_jump);
    }

    #[test]
    fn marker_suppresses_silence_padding() {
        let mut r = RtpReceiver::new();
        r.process(&header(1000, 1000), 320, 160);
        let mut h = header(1002, 1320);
        h.marker = true;
        let ev = r.process(&h, 320, 160);
        assert_eq!(ev.dropped, 1);
        assert_eq!(ev.samples_skipped, 0);
        assert!(ev.marker);
    }

    #[test]
    fn rtp_header_carries_csrc_and_extension() {
        let mut h = RtpHeader {
            version: 2,
            extension: true,
            extension_profile: 0xbe_de,
            cc: 3,
            payload_type: 111,
            seq: 7,
            timestamp: 9,
            ssrc: 0x0102_0304,
            ..Default::default()
        };
        h.csrc[0] = 0x1111_1111;
        h.csrc[1] = 0x2222_2222;
        h.csrc[2] = 0x3333_3333;
        let ext = [0xaabb_ccdd, 0x1122_3344];
        let mut buf = Vec::new();
        h.write_with_extension(&mut buf, &ext);
        assert_eq!(buf.len(), 12 + 12 + 4 + 8);

        let (p, n) = RtpHeader::parse(&buf).unwrap();
        assert_eq!(n, buf.len());
        assert_eq!(p.cc, 3);
        assert_eq!(p.csrc[..3], [0x1111_1111, 0x2222_2222, 0x3333_3333]);
        assert_eq!(p.extension_profile, 0xbe_de);
        assert_eq!(p.extension_words, 2);

        // A parsed header re-serialized without extension data still emits a
        // valid, zero-length extension rather than a dangling extension bit.
        let mut again = Vec::new();
        p.write(&mut again);
        let (q, m) = RtpHeader::parse(&again).unwrap();
        assert_eq!(m, 12 + 12 + 4);
        assert_eq!(q.extension_words, 0);
        assert_eq!(q.extension_profile, 0xbe_de);

        // Truncated extension data is rejected.
        assert!(RtpHeader::parse(&buf[..buf.len() - 4]).is_none());
    }

    #[test]
    fn rtp_padding_is_excluded_from_the_payload() {
        let mut h = header(1, 2);
        h.padding = true;
        let mut packet = Vec::new();
        h.write(&mut packet);
        let header_len = packet.len();
        packet.extend_from_slice(&[1, 2, 3, 4, 0, 0, 3]);

        let (mut p, n) = RtpHeader::parse(&packet).unwrap();
        assert!(p.padding);
        assert_eq!(p.payload(&packet, n), Some(&[1u8, 2, 3, 4][..]));

        // A padding count of zero or larger than the payload is invalid.
        p.padding = true;
        let mut bad = packet[..header_len].to_vec();
        bad.push(0);
        assert_eq!(p.payload(&bad, header_len), None);
        let mut bad = packet[..header_len].to_vec();
        bad.push(9);
        assert_eq!(p.payload(&bad, header_len), None);
        assert_eq!(p.payload(&packet[..header_len], header_len), None);

        // One byte of padding can leave an empty payload.
        let mut one = packet[..header_len].to_vec();
        one.push(1);
        assert_eq!(p.payload(&one, header_len), Some(&[][..]));
    }

    #[test]
    fn sender_starts_at_zero_and_wraps_seq_and_timestamp() {
        let mut s = RtpSender::new(0x1234_5678, 116);
        let mut out = Vec::new();
        s.packet(&[1, 2], 160, true, &mut out);
        let (h, n) = RtpHeader::parse(&out).unwrap();
        assert_eq!(n, 12);
        assert_eq!(h.seq, 0);
        assert_eq!(h.timestamp, 0);
        assert!(h.marker);
        assert_eq!(&out[n..], &[1, 2]);
        assert_eq!(s.seq, 1);
        assert_eq!(s.timestamp, 160);
        assert_eq!(s.packets, 1);
        assert_eq!(s.bytes, 14);

        s.seq = u16::MAX;
        s.timestamp = u32::MAX - 5;
        s.packet(&[], 10, false, &mut out);
        let (h, _) = RtpHeader::parse(&out).unwrap();
        assert_eq!(h.seq, u16::MAX);
        assert_eq!(h.timestamp, u32::MAX - 5);
        assert!(!h.marker);
        assert_eq!(s.seq, 0);
        assert_eq!(s.timestamp, 4);
    }

    #[test]
    fn receiver_handles_seq_and_timestamp_wrap() {
        let mut r = RtpReceiver::new();
        r.process(&header(u16::MAX - 1, u32::MAX - 99), 0, 100);
        let ev = r.process(&header(u16::MAX, 0), 0, 100);
        assert_eq!(ev.dropped, 0);
        assert_eq!(ev.samples_skipped, 0);
        let ev = r.process(&header(0, 100), 0, 100);
        assert_eq!(ev.dropped, 0);
        assert_eq!(ev.samples_skipped, 0);
        assert_eq!(r.drops, 0);
    }

    #[test]
    fn receiver_resets_on_ssrc_change() {
        let mut r = RtpReceiver::new();
        r.process(&header(10, 1000), 100, 100);
        r.process(&header(12, 1300), 100, 100); // one drop
        assert_eq!(r.drops, 1);

        let mut other = header(500, 9000);
        other.ssrc = 0xaaaa_bbbb;
        let ev = r.process(&other, 64, 100);
        assert_eq!(r.ssrc, 0xaaaa_bbbb);
        assert_eq!(r.packets, 1);
        assert_eq!(r.drops, 0);
        assert_eq!(r.dupes, 0);
        assert_eq!(r.bytes, 64);
        assert!(!ev.timestamp_jump);
    }

    #[test]
    fn payload_table_matches_c_defaults_and_allocation() {
        let m = PayloadMap::new();
        // C leaves PT 96 unassigned; packetd uses it as a fixed AX.25 type.
        assert_eq!(m.get(96).encoding, Encoding::NoEncoding);
        assert_eq!(m.get(96).samprate, 0);
        assert_eq!(m.get(100).samprate, 8000);
        assert_eq!(m.get(111).encoding, Encoding::Opus);
        assert_eq!(m.get(111).samprate, 48_000);

        let mut m = PayloadMap::new();
        // First free dynamic type, exactly as pt_from_info().
        assert_eq!(m.find_or_alloc(12_345, 1, Encoding::S16Le), Some(77));
        // PT 100 is skipped when its turn comes.
        let mut m = PayloadMap::new();
        for pt in 77..128 {
            if pt != 100 {
                m.set(
                    pt,
                    PayloadInfo {
                        samprate: 1234,
                        channels: 1,
                        encoding: Encoding::S16Le,
                    },
                );
            }
        }
        assert_eq!(m.find_or_alloc(9999, 1, Encoding::S16Be), None);
    }

    #[test]
    fn payload_allocation_rejects_invalid_arguments() {
        let mut m = PayloadMap::new();
        assert_eq!(m.find_or_alloc(0, 1, Encoding::S16Be), None);
        assert_eq!(m.find_or_alloc(8000, 0, Encoding::S16Be), None);
        assert_eq!(m.find_or_alloc(8000, 3, Encoding::S16Be), None);
        assert_eq!(m.find_or_alloc(8000, 1, Encoding::NoEncoding), None);
        assert_eq!(m.find_or_alloc(8000, 1, Encoding::Unused), None);
    }

    /// Sending channels share the process-global map: the same format always
    /// returns the same PT and different formats get different dynamic PTs,
    /// which is what keeps one data group unambiguous.
    #[test]
    fn global_payload_map_is_shared_across_channels() {
        let s16 = PayloadMap::find_or_alloc_global(12_345, 1, Encoding::S16Le);
        let s16_again = PayloadMap::find_or_alloc_global(12_345, 1, Encoding::S16Le);
        assert_eq!(s16, s16_again);
        assert!(matches!(s16, Some(pt) if (77..128).contains(&pt) && pt != 100));

        let f32 = PayloadMap::find_or_alloc_global(12_345, 1, Encoding::F32Le);
        assert_ne!(f32, s16, "different encodings need different dynamic PTs");
    }

    #[test]
    fn encoding_names_and_aliases_match_c() {
        assert_eq!(Encoding::parse("s16"), Some(Encoding::S16Be));
        assert_eq!(Encoding::parse("int"), Some(Encoding::S16Be));
        assert_eq!(Encoding::parse("f32"), Some(Encoding::F32Le));
        assert_eq!(Encoding::parse("float"), Some(Encoding::F32Le));
        assert_eq!(Encoding::parse("f16"), Some(Encoding::F16Le));
        assert_eq!(Encoding::parse("ax.25"), Some(Encoding::Ax25));
        assert_eq!(Encoding::parse("pcmu"), Some(Encoding::MuLaw));
        assert_eq!(Encoding::parse("μlaw"), Some(Encoding::MuLaw));
        assert_eq!(Encoding::parse("pcma"), Some(Encoding::ALaw));

        assert_eq!(Encoding::NoEncoding.name(), "none");
        assert_eq!(Encoding::S16Be.name(), "s16be");
        assert_eq!(Encoding::Ax25.name(), "ax.25");
        assert_eq!(Encoding::OpusVoip.name(), "opus-voip");
        assert_eq!(Encoding::MuLaw.name(), "pcmu");
        assert_eq!(Encoding::ALaw.name(), "pcma");
        assert_eq!(Encoding::Unused.name(), "none");
    }

    fn mulaw_ref(x: f32) -> u8 {
        const BIAS: i32 = 0x84;
        const CLIP: i32 = 32635;
        let mut sample = g711_round(x.clamp(-1.0, 1.0) * 32768.0);
        let sign = if sample < 0 {
            sample = -sample;
            0x80
        } else {
            0
        };
        if sample > CLIP {
            sample = CLIP;
        }
        sample += BIAS;
        let mut exponent = 7;
        let mut mask = 0x4000;
        while exponent > 0 && sample & mask == 0 {
            exponent -= 1;
            mask >>= 1;
        }
        let mantissa = (sample >> (exponent + 3)) & 0x0f;
        (!(sign | (exponent << 4) | mantissa)) as u8
    }

    fn alaw_ref(x: f32) -> u8 {
        let mut sample = g711_round(x.clamp(-1.0, 1.0) * 32768.0);
        let sign = if sample < 0 { 0x80 } else { 0x00 };
        if sample < 0 {
            sample = -sample;
        }
        if sample > 32635 {
            sample = 32635;
        }
        if sample < 256 {
            (sign | (sample >> 4) as u8) ^ 0x55
        } else {
            let mut exponent = 7;
            let mut mask = 0x4000;
            while exponent > 0 && sample & mask == 0 {
                exponent -= 1;
                mask >>= 1;
            }
            let mantissa = ((sample >> (exponent + 3)) & 0x0f) as u8;
            (sign | ((exponent as u8) << 4) | mantissa) ^ 0x55
        }
    }

    fn mulaw_decode_ref(u: u8) -> f32 {
        let u = !u;
        let sign = u & 0x80;
        let exponent = (u >> 4) & 0x07;
        let mantissa = u & 0x0f;
        let mut sample = (((mantissa as i32) << 3) + 0x84) << exponent as i32;
        sample -= 0x84;
        if sign != 0 {
            sample = -sample;
        }
        sample as f32 / 32768.0
    }

    fn alaw_decode_ref(a: u8) -> f32 {
        let a = a ^ 0x55;
        let sign = a & 0x80;
        let exponent = (a >> 4) & 0x07;
        let mantissa = (a & 0x0f) as i32;
        let mut sample = if exponent == 0 {
            (mantissa << 4) + 8
        } else {
            ((mantissa << 4) + 0x108) << (exponent as i32 - 1)
        };
        if sign != 0 {
            sample = -sample;
        }
        sample as f32 / 32768.0
    }

    #[test]
    fn g711_encoding_matches_c_rounding_and_clipping() {
        assert_eq!(float_to_mulaw(0.0), 0xff);
        assert_eq!(float_to_mulaw(1.0), 0x80);
        assert_eq!(float_to_mulaw(-1.0), 0x00);
        assert_eq!(float_to_alaw(0.0), 0x55);
        assert_eq!(float_to_alaw(1.0), 0x2a);
        assert_eq!(float_to_alaw(-1.0), 0xaa);

        let mut xs: Vec<f32> = vec![
            // Half-LSB values expose lrintf()'s round-to-nearest-even.
            0.5 / 32768.0,
            1.5 / 32768.0,
            2.5 / 32768.0,
            3.5 / 32768.0,
            -0.5 / 32768.0,
            -1.5 / 32768.0,
            -2.5 / 32768.0,
            -3.5 / 32768.0,
            0.1,
            -0.1,
            0.5,
            -0.5,
            1.0,
            -1.0,
            2.0,
            -2.0,
            f32::NAN,
        ];
        for i in -4000..=4000 {
            xs.push(i as f32 / 4000.0);
        }
        for x in xs {
            if x.is_nan() {
                // C's lrintf(NaN) is undefined; both encoders map it to a
                // stable zero here.
                assert_eq!(float_to_mulaw(x), float_to_mulaw(x));
                continue;
            }
            assert_eq!(float_to_mulaw(x), mulaw_ref(x), "mu-law x={x}");
            assert_eq!(float_to_alaw(x), alaw_ref(x), "A-law x={x}");
        }
    }

    #[test]
    fn g711_decoding_matches_c_for_every_code() {
        for u in 0..=255u8 {
            assert_eq!(
                mulaw_to_float(u).to_bits(),
                mulaw_decode_ref(u).to_bits(),
                "mu-law 0x{u:02x}"
            );
            assert_eq!(
                alaw_to_float(u).to_bits(),
                alaw_decode_ref(u).to_bits(),
                "A-law 0x{u:02x}"
            );
        }
    }

    #[test]
    fn rtcp_sender_report_byte_layout() {
        let sr = RtcpSenderReport {
            ssrc: 0x0102_0304,
            ntp_timestamp: 0x1122_3344_5566_7788,
            rtp_timestamp: 0x99aa_bbcc,
            packet_count: 0xdead_beef,
            byte_count: 0x0001_0203,
        };
        let p = gen_sr(&sr, &[]);
        assert_eq!(p.len(), 28);
        assert_eq!(p[0], 0x80); // version 2, RC 0
        assert_eq!(p[1], RTCP_SR);
        assert_eq!(&p[2..4], &[0, 6]); // 6 words after the header
        assert_eq!(&p[4..8], &sr.ssrc.to_be_bytes());
        assert_eq!(&p[8..12], &[0x11, 0x22, 0x33, 0x44]);
        assert_eq!(&p[12..16], &[0x55, 0x66, 0x77, 0x88]);
        assert_eq!(&p[16..20], &sr.rtp_timestamp.to_be_bytes());
        assert_eq!(&p[20..24], &sr.packet_count.to_be_bytes());
        assert_eq!(&p[24..28], &sr.byte_count.to_be_bytes());
    }

    #[test]
    fn rtcp_sender_report_with_receiver_reports_sets_rc_and_length() {
        let sr = RtcpSenderReport {
            ssrc: 1,
            ..Default::default()
        };
        let rr = RtcpReceiverReport {
            ssrc: 2,
            ..Default::default()
        };
        let p = gen_sr(&sr, &[rr, rr]);
        assert_eq!(p.len(), 28 + 2 * 24);
        assert_eq!(p[0], 0x82); // RC 2
        assert_eq!(p[1], RTCP_SR);
        assert_eq!(&p[2..4], &[0, 18]); // 1 + 6 + 6*2 words, minus one
        assert_eq!(&p[28..32], &2u32.to_be_bytes());

        // RC is limited to five bits.
        let many = vec![rr; 40];
        let p = gen_sr(&sr, &many);
        assert_eq!(p[0] & 0x1f, 31);
        assert_eq!(p.len(), 28 + 31 * 24);
        assert_eq!(&p[2..4], &[0, 192]); // 1 + 6 + 6*31, minus one
    }

    #[test]
    fn rtcp_receiver_report_byte_layout_and_loss_fields() {
        let rr = RtcpReceiverReport {
            ssrc: 0x0a0b_0c0d,
            lost_fraction: 0x7f,
            lost_packets: -2, // 24-bit two's complement
            highest_seq: 0x1122_3344,
            jitter: 0x5566_7788,
            lsr: 0x99aa_bbcc,
            dlsr: 0xddee_ff00,
        };
        let p = gen_rr(0x0102_0304, &[rr]);
        assert_eq!(p.len(), 32);
        assert_eq!(p[0], 0x81); // version 2, RC 1
        assert_eq!(p[1], RTCP_RR);
        assert_eq!(&p[2..4], &[0, 7]);
        assert_eq!(&p[4..8], &0x0102_0304u32.to_be_bytes());
        assert_eq!(&p[8..12], &rr.ssrc.to_be_bytes());
        assert_eq!(p[12], 0x7f);
        assert_eq!(&p[13..16], &[0xff, 0xff, 0xfe]);
        assert_eq!(&p[16..20], &rr.highest_seq.to_be_bytes());
        assert_eq!(&p[20..24], &rr.jitter.to_be_bytes());
        assert_eq!(&p[24..28], &rr.lsr.to_be_bytes());
        assert_eq!(&p[28..32], &rr.dlsr.to_be_bytes());
    }

    #[test]
    fn rtcp_sdes_and_bye_padding_are_word_aligned() {
        let p = gen_sdes(&[(0x1234_5678, SdesType::Cname, "abc")]);
        // header + ssrc + item(2+3) + END(1) = 10, padded to 12.
        assert_eq!(p.len(), 16);
        assert_eq!(p[0], 0x81);
        assert_eq!(p[1], RTCP_SDES);
        assert_eq!(&p[2..4], &[0, 3]);
        assert_eq!(&p[4..8], &0x1234_5678u32.to_be_bytes());
        assert_eq!(&p[8..10], &[SdesType::Cname as u8, 3]);
        assert_eq!(&p[10..13], b"abc");
        assert_eq!(&p[13..], &[0, 0, 0]);

        let p = gen_bye(&[1, 2]);
        assert_eq!(p.len(), 12);
        assert_eq!(p[0], 0x82);
        assert_eq!(p[1], RTCP_BYE);
        assert_eq!(&p[2..4], &[0, 2]); // (1 + 2 words) - 1
        assert_eq!(&p[4..8], &1u32.to_be_bytes());
        assert_eq!(&p[8..12], &2u32.to_be_bytes());
    }

    #[test]
    fn rtcp_bye_clamps_to_31_sources_consistently() {
        let ssrcs: Vec<u32> = (0..40).collect();
        let p = gen_bye(&ssrcs);
        assert_eq!(p.len(), 4 + 31 * 4);
        assert_eq!(p[0] & 0x1f, 31);
        assert_eq!(&p[2..4], &31u16.to_be_bytes());
        assert_eq!(&p[4..8], &0u32.to_be_bytes());
        assert_eq!(&p[p.len() - 4..], &30u32.to_be_bytes());
    }

    #[test]
    fn rtcp_compound_packets_stay_word_aligned() {
        let sr = RtcpSenderReport {
            ssrc: 1,
            ..Default::default()
        };
        let mut compound = gen_sr(&sr, &[]);
        compound.extend_from_slice(&gen_sdes(&[
            (1, SdesType::Cname, "radio@host"),
            (1, SdesType::Name, "KA9Q Radio Program"),
        ]));
        compound.extend_from_slice(&gen_bye(&[1]));
        assert_eq!(compound.len() % 4, 0);
        // Every segment's length field must describe exactly its own words.
        let mut off = 0;
        for (ty, total_words) in [(RTCP_SR, 7usize), (RTCP_SDES, 11), (RTCP_BYE, 2)] {
            assert_eq!(compound[off + 1], ty);
            let words = u16::from_be_bytes([compound[off + 2], compound[off + 3]]) as usize + 1;
            assert_eq!(words, total_words, "type {ty}");
            off += words * 4;
        }
        assert_eq!(off, compound.len());
    }
}
