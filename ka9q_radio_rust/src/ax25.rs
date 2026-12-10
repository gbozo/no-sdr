//! AX.25 frame handling, HDLC deframing and a small APRS parser.
//!
//! This covers the packet-radio path used by the `packetd`, `aprs` and
//! `aprsfeed` utilities: 1200 baud Bell 202 AFSK (in [`crate::afsk`]) →
//! HDLC → AX.25 → APRS.

use std::fmt;

/// AX.25 address (callsign + SSID + digipeater flags).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub call: String,
    pub ssid: u8,
    pub repeated: bool,
    pub command_response: bool,
}

impl Address {
    pub fn new(call: &str, ssid: u8) -> Self {
        Self {
            call: call.trim().to_ascii_uppercase(),
            ssid: ssid & 0x0f,
            repeated: false,
            command_response: false,
        }
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 7 {
            return None;
        }
        let mut call = String::new();
        for &b in &bytes[..6] {
            let c = b >> 1;
            // get_callsign() stops at the first space; the rest is padding.
            if c == b' ' {
                break;
            }
            call.push(c as char);
        }
        let ssid_byte = bytes[6];
        Some(Self {
            call: call.trim().to_ascii_uppercase(),
            ssid: (ssid_byte >> 1) & 0x0f,
            repeated: ssid_byte & 0x80 != 0,
            command_response: ssid_byte & 0x40 != 0,
        })
    }

    fn encode(&self, last: bool) -> [u8; 7] {
        let mut out = [b' ' << 1; 7];
        for (i, ch) in self.call.chars().take(6).enumerate() {
            out[i] = (ch.to_ascii_uppercase() as u8) << 1;
        }
        let mut ssid = (self.ssid & 0x0f) << 1;
        if last {
            ssid |= 1;
        } else {
            ssid |= 0;
        }
        if self.repeated {
            ssid |= 0x80;
        }
        if self.command_response {
            ssid |= 0x40;
        }
        out[6] = ssid;
        out
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ssid == 0 {
            write!(f, "{}", self.call)
        } else {
            write!(f, "{}-{}", self.call, self.ssid)
        }
    }
}

/// A decoded AX.25 UI/other frame.
#[derive(Debug, Clone)]
pub struct Ax25Frame {
    pub destination: Address,
    pub source: Address,
    pub digipeaters: Vec<Address>,
    pub control: u8,
    pub pid: Option<u8>,
    pub info: Vec<u8>,
}

/// Remove a trailing 16-bit FCS when it validates.
///
/// `packetd` (like the C tool) forwards whole HDLC frames including the FCS,
/// while KISS/APRS tools usually hand over frames with it already stripped.
/// Accepting both keeps `aprsfeed` working against either producer.
pub fn strip_fcs(data: &[u8]) -> &[u8] {
    let n = data.len();
    if n > 2 {
        let got = u16::from_le_bytes([data[n - 2], data[n - 1]]);
        if got == crc_x25(&data[..n - 2]) {
            return &data[..n - 2];
        }
    }
    data
}

impl Ax25Frame {
    /// Parse a frame (addresses/control/info, optionally followed by a valid
    /// two-byte FCS).
    pub fn parse(data: &[u8]) -> Option<Self> {
        let data = strip_fcs(data);
        if data.len() < 14 {
            return None;
        }
        let mut off = 0;
        let destination = Address::parse(data.get(off..off + 7)?)?;
        let dest_last = data[off + 6] & 1 != 0;
        off += 7;
        let source = Address::parse(data.get(off..off + 7)?)?;
        let src_last = data[off + 6] & 1 != 0;
        off += 7;
        let mut digis = Vec::new();
        let mut last = dest_last || src_last;
        while !last {
            let digi = Address::parse(data.get(off..off + 7)?)?;
            last = data[off + 6] & 1 != 0;
            off += 7;
            if digis.len() < 8 {
                digis.push(digi);
            }
        }
        if off >= data.len() {
            return None;
        }
        let control = data[off];
        off += 1;
        let mut pid = None;
        // UI frames (0x03/0x13) and I frames carry a PID.
        if control & 0x01 == 0 || (control & 0xef) == 0x03 {
            if off < data.len() {
                pid = Some(data[off]);
                off += 1;
            }
        }
        Some(Self {
            destination,
            source,
            digipeaters: digis,
            control,
            pid,
            info: data[off..].to_vec(),
        })
    }

    /// Encode into an AX.25 frame without flags or FCS.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(14 + 7 * self.digipeaters.len() + self.info.len() + 2);
        out.extend_from_slice(&self.destination.encode(self.digipeaters.is_empty()));
        out.extend_from_slice(&self.source.encode(self.digipeaters.is_empty()));
        let n = self.digipeaters.len();
        for (i, d) in self.digipeaters.iter().enumerate() {
            out.extend_from_slice(&d.encode(i + 1 == n));
        }
        out.push(self.control);
        if let Some(pid) = self.pid {
            out.push(pid);
        }
        out.extend_from_slice(&self.info);
        let fcs = crc_x25(&out);
        out.extend_from_slice(&fcs.to_le_bytes());
        out
    }

    /// TNC2 monitor format: `SRC>DEST,DIGI:info`.
    pub fn tnc2(&self) -> String {
        let mut s = format!("{}>{}", self.source, self.destination);
        for d in &self.digipeaters {
            s.push(',');
            s.push_str(&d.to_string());
            if d.repeated {
                s.push('*');
            }
        }
        s.push(':');
        s.push_str(&String::from_utf8_lossy(&self.info));
        s
    }
}

/// CRC-16/X.25 (poly 0x1021, init 0xFFFF, reflected).
pub fn crc_x25(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0x8408;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Largest frame accepted, matching `struct hdlc.frame[16384]` in the C tool.
pub const MAX_HDLC_FRAME_BYTES: usize = 16384;

/// HDLC bit-level deframer.  Feed bits (LSB first) from an AFSK demodulator.
///
/// This follows `hdlc_process()` in `packetd.c`: a flag must be seen before
/// data bits are collected, seven consecutive ones abort the frame, and the
/// stuffed zero after five ones is dropped.  `frames` holds FCS-stripped
/// payloads (what `Ax25Frame::parse` wants), `frames_full` holds the same
/// frames including the two FCS bytes (what the C tool re-multicasts).
#[derive(Debug, Default, Clone)]
pub struct HdlcDecoder {
    /// Last eight raw bits, used for the flag/abort/stuff patterns.
    last_bits: u8,
    flag_seen: bool,
    frame: Vec<u8>,
    /// Number of data bits written to `frame`, including the seven leading
    /// bits of the flag that closes it (as in the C counter).
    frame_bits: usize,
    /// Completed frames without the FCS.
    pub frames: Vec<Vec<u8>>,
    /// Completed frames including the FCS, ready to re-multicast.
    pub frames_full: Vec<Vec<u8>>,
    pub good_frames: u64,
    pub bad_frames: u64,
    pub aborts: u64,
}

impl HdlcDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Push one bit.  Returns true when a valid frame completed.
    pub fn push_bit(&mut self, bit: bool) -> bool {
        self.last_bits = (self.last_bits << 1) | bit as u8;

        // 01111110 - flag.  The seven leading bits were already stored as
        // data, matching the C bit counter.
        if self.last_bits == 0x7e {
            let completed = self.finish_flag_frame();
            self.frame.clear();
            self.frame_bits = 0;
            self.flag_seen = true;
            return completed;
        }
        if !self.flag_seen {
            // Discard bits until the first flag establishes framing.
            return false;
        }
        // .1111111 - seven consecutive ones: abort and wait for a flag.
        if self.last_bits & 0x7f == 0x7f {
            self.frame.clear();
            self.frame_bits = 0;
            self.flag_seen = false;
            self.aborts += 1;
            return false;
        }
        // ..111110 - the zero stuffed after five ones is not data.
        if self.last_bits & 0x3f == 0x3e {
            return false;
        }
        if self.frame_bits >= MAX_HDLC_FRAME_BYTES * 8 {
            // Overlong frame: drop it and resynchronise on the next flag.
            self.frame.clear();
            self.frame_bits = 0;
            self.flag_seen = false;
            self.aborts += 1;
            return false;
        }
        if self.frame_bits & 7 == 0 {
            self.frame.push(0);
        }
        self.frame[self.frame_bits >> 3] |= (bit as u8) << (self.frame_bits & 7);
        self.frame_bits += 1;
        false
    }

    /// Complete the frame delimited by a flag.
    fn finish_flag_frame(&mut self) -> bool {
        // The flag's first seven bits sit in `frame`; count only whole data
        // bytes before them.
        let bytes = self.frame_bits.saturating_sub(7) >> 3;
        if self.flag_seen && bytes > 2 {
            return self.complete(bytes);
        }
        false
    }

    /// Validate `bytes` bytes of `frame` (including FCS) and publish it.
    fn complete(&mut self, bytes: usize) -> bool {
        if bytes < 3 || bytes > self.frame.len() {
            return false;
        }
        let got = u16::from_le_bytes([self.frame[bytes - 2], self.frame[bytes - 1]]);
        let want = crc_x25(&self.frame[..bytes - 2]);
        if got == want {
            self.good_frames += 1;
            self.frames.push(self.frame[..bytes - 2].to_vec());
            self.frames_full.push(self.frame[..bytes].to_vec());
            true
        } else {
            self.bad_frames += 1;
            false
        }
    }

    /// Force a frame boundary (e.g. at end of input).  Partial bits are
    /// discarded, as they would be at a flag.
    pub fn flush(&mut self) -> bool {
        let bytes = self.frame_bits >> 3;
        let done = if bytes > 2 {
            self.complete(bytes)
        } else {
            false
        };
        self.frame.clear();
        self.frame_bits = 0;
        done
    }
}

/// A decoded APRS position/status packet.
#[derive(Debug, Clone, Default)]
pub struct AprsPacket {
    pub source: String,
    pub destination: String,
    pub path: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub symbol_table: char,
    pub symbol: char,
    pub comment: String,
    pub dti: char,
    pub raw: String,
}

impl AprsPacket {
    /// Parse the information field of an APRS UI frame.
    pub fn parse(frame: &Ax25Frame) -> Option<Self> {
        if frame.pid != Some(0xf0) && !frame.info.is_empty() {
            // APRS always uses PID 0xF0; tolerate absent PID from some TNCs.
        }
        let text = String::from_utf8_lossy(&frame.info).to_string();
        let mut p = AprsPacket {
            source: frame.source.to_string(),
            destination: frame.destination.to_string(),
            path: frame
                .digipeaters
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(","),
            raw: text.clone(),
            ..Default::default()
        };
        let bytes = frame.info.as_slice();
        let dti = *bytes.first()? as char;
        p.dti = dti;
        match dti {
            '!' | '=' => {
                p.parse_position(&bytes[1..]);
            }
            '/' | '@' => {
                // Timestamp is 7 bytes (DDHHMMz or HHMMSSh), position follows.
                if bytes.len() > 8 {
                    p.parse_position(&bytes[8..]);
                }
            }
            '>' => {
                p.comment = String::from_utf8_lossy(&bytes[1..]).to_string();
            }
            ':' => {
                // Addressee (9 chars) + message text.
                if bytes.len() > 11 {
                    p.comment = format!(
                        "to {}: {}",
                        String::from_utf8_lossy(&bytes[1..10]).trim(),
                        String::from_utf8_lossy(&bytes[11..])
                    );
                }
            }
            _ => {
                p.comment = String::from_utf8_lossy(bytes).to_string();
            }
        }
        Some(p)
    }

    fn parse_position(&mut self, b: &[u8]) {
        if b.len() < 19 {
            self.comment = String::from_utf8_lossy(b).to_string();
            return;
        }
        let lat = parse_lat(&b[0..8]);
        let sym_table = b[8] as char;
        let lon = parse_lon(&b[9..18]);
        let sym = b[18] as char;
        self.latitude = lat;
        self.longitude = lon;
        self.symbol_table = sym_table;
        self.symbol = sym;
        if b.len() > 19 {
            self.comment = String::from_utf8_lossy(&b[19..]).to_string();
        }
    }

    /// Format a position report in TNC2/APRS-IS form.
    pub fn tnc2(&self) -> String {
        if self.path.is_empty() {
            format!("{}>{}:{}", self.source, self.destination, self.raw)
        } else {
            format!(
                "{}>{},{}:{}",
                self.source, self.destination, self.path, self.raw
            )
        }
    }
}

fn parse_lat(b: &[u8]) -> Option<f64> {
    if b.len() < 8 {
        return None;
    }
    let s = String::from_utf8_lossy(b);
    let hemi = b[7] as char;
    let deg: f64 = s.get(0..2)?.parse().ok()?;
    let min: f64 = s.get(2..7)?.parse().ok()?;
    let mut v = deg + min / 60.0;
    if hemi == 'S' {
        v = -v;
    }
    Some(v)
}

fn parse_lon(b: &[u8]) -> Option<f64> {
    if b.len() < 9 {
        return None;
    }
    let s = String::from_utf8_lossy(b);
    let hemi = b[8] as char;
    let deg: f64 = s.get(0..3)?.parse().ok()?;
    let min: f64 = s.get(3..8)?.parse().ok()?;
    let mut v = deg + min / 60.0;
    if hemi == 'W' {
        v = -v;
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known() {
        let crc = crc_x25(b"123456789");
        assert_eq!(crc, 0x906e);
    }

    #[test]
    fn frame_roundtrip() {
        let f = Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 7),
            digipeaters: vec![Address::new("WIDE1", 1), Address::new("WIDE2", 2)],
            control: 0x03,
            pid: Some(0xf0),
            info: b">hello".to_vec(),
        };
        let enc = f.encode();
        assert_eq!(
            &enc[enc.len() - 2..],
            &crc_x25(&enc[..enc.len() - 2]).to_le_bytes()
        );
        let parsed = Ax25Frame::parse(&enc[..enc.len() - 2]).unwrap();
        assert_eq!(parsed.source.call, "N0CALL");
        assert_eq!(parsed.digipeaters.len(), 2);
        assert_eq!(parsed.info, b">hello");
    }

    #[test]
    fn aprs_position() {
        let f = Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 0),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: b"!4903.50N/07201.75W-Test".to_vec(),
        };
        let p = AprsPacket::parse(&f).unwrap();
        assert!((p.latitude.unwrap() - 49.0583).abs() < 0.01);
        assert!((p.longitude.unwrap() + 72.0292).abs() < 0.01);
        assert_eq!(p.comment, "Test");
    }

    #[test]
    fn hdlc_flag_delivers_frame() {
        let f = Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 1),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: b"test".to_vec(),
        };
        let data = f.encode();
        // Bit-stuff.
        let mut bits = Vec::new();
        let mut ones = 0;
        for byte in data {
            for i in 0..8 {
                let bit = (byte >> i) & 1 != 0;
                bits.push(bit);
                if bit {
                    ones += 1;
                    if ones == 5 {
                        bits.push(false);
                        ones = 0;
                    }
                } else {
                    ones = 0;
                }
            }
        }
        let mut stream = Vec::new();
        for _ in 0..8 {
            stream.push(false);
        }
        stream.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        stream.extend_from_slice(&bits);
        stream.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        stream.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        let mut dec = HdlcDecoder::new();
        for b in stream {
            dec.push_bit(b);
        }
        assert!(
            !dec.frames.is_empty(),
            "bad={} good={}",
            dec.bad_frames,
            dec.good_frames
        );
    }

    /// Stuff and flag-delimit one AX.25 frame (FCS included).
    fn hdlc_bits(data: &[u8], lead_flags: usize) -> Vec<bool> {
        let flag = [false, true, true, true, true, true, true, false];
        let mut bits = Vec::new();
        for _ in 0..lead_flags {
            bits.extend_from_slice(&flag);
        }
        let mut ones = 0;
        for &byte in data {
            for i in 0..8 {
                let bit = (byte >> i) & 1 != 0;
                bits.push(bit);
                if bit {
                    ones += 1;
                    if ones == 5 {
                        bits.push(false);
                        ones = 0;
                    }
                } else {
                    ones = 0;
                }
            }
        }
        for _ in 0..2 {
            bits.extend_from_slice(&flag);
        }
        bits
    }

    fn sample_frame(info: &[u8]) -> Ax25Frame {
        Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 1),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: info.to_vec(),
        }
    }

    #[test]
    fn hdlc_escaped_bytes_roundtrip() {
        // 0x7e and 0x7d in the information field must survive bit stuffing;
        // a byte-oriented "escape" scheme would mangle them.
        let info: Vec<u8> = vec![0x7e, 0x7d, 0x7e, 0x00, 0xff, 0x7e];
        let data = sample_frame(&info).encode();
        let mut dec = HdlcDecoder::new();
        for b in hdlc_bits(&data, 2) {
            dec.push_bit(b);
        }
        assert_eq!(dec.frames.len(), 1, "bad={}", dec.bad_frames);
        assert_eq!(dec.frames[0], data[..data.len() - 2]);
        assert_eq!(dec.frames_full[0], data);
        let parsed = Ax25Frame::parse(&dec.frames_full[0]).unwrap();
        assert_eq!(parsed.info, info);
    }

    #[test]
    fn hdlc_back_to_back_frames_share_flags() {
        let a = sample_frame(b"one").encode();
        let b = sample_frame(b"two").encode();
        let mut bits = Vec::new();
        for _ in 0..2 {
            bits.push(false);
            bits.extend_from_slice(&[true, true, true, true, true, true, false]);
        }
        let stuff = |data: &[u8], bits: &mut Vec<bool>| {
            let mut ones = 0;
            for &byte in data {
                for i in 0..8 {
                    let bit = (byte >> i) & 1 != 0;
                    bits.push(bit);
                    if bit {
                        ones += 1;
                        if ones == 5 {
                            bits.push(false);
                            ones = 0;
                        }
                    } else {
                        ones = 0;
                    }
                }
            }
        };
        stuff(&a, &mut bits);
        // Single shared flag between the frames.
        bits.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        stuff(&b, &mut bits);
        bits.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        let mut dec = HdlcDecoder::new();
        for bit in bits {
            dec.push_bit(bit);
        }
        assert_eq!(dec.frames.len(), 2);
        assert_eq!(dec.frames[0], a[..a.len() - 2]);
        assert_eq!(dec.frames[1], b[..b.len() - 2]);
    }

    #[test]
    fn hdlc_abort_discards_partial_frame() {
        let data = sample_frame(b"aborted").encode();
        let mut bits = hdlc_bits(&data, 1);
        // Replace the closing flags with an abort burst (8 ones), then send a
        // good frame.  The aborted partial must not be merged with it.
        let good = sample_frame(b"good").encode();
        let mut tail = hdlc_bits(&good, 1);
        bits.truncate(bits.len() - 16); // drop two trailing flags
        bits.extend_from_slice(&[true; 12]);
        bits.append(&mut tail);
        let mut dec = HdlcDecoder::new();
        for bit in bits {
            dec.push_bit(bit);
        }
        assert_eq!(dec.frames.len(), 1);
        assert_eq!(dec.frames[0], good[..good.len() - 2]);
        assert!(dec.aborts > 0);
    }

    #[test]
    fn hdlc_requires_leading_flag() {
        let data = sample_frame(b"no flag").encode();
        // Stuff the frame but omit the opening flag.  Closing flags are
        // present, but no frame should be delivered.
        let bits = hdlc_bits(&data, 1);
        let mut dec = HdlcDecoder::new();
        for &bit in &bits[8..] {
            dec.push_bit(bit);
        }
        assert!(dec.frames.is_empty());
    }

    #[test]
    fn hdlc_bad_crc_counted() {
        let mut data = sample_frame(b"corrupt").encode();
        let n = data.len();
        data[n - 1] ^= 0xff;
        let mut dec = HdlcDecoder::new();
        for bit in hdlc_bits(&data, 2) {
            dec.push_bit(bit);
        }
        assert!(dec.frames.is_empty());
        assert!(dec.bad_frames >= 1);
    }

    #[test]
    fn hdlc_oversize_frame_aborts_and_resyncs() {
        let good = sample_frame(b"good").encode();
        let mut bits = Vec::new();
        for _ in 0..2 {
            bits.extend_from_slice(&[false, true, true, true, true, true, true, false]);
        }
        // 16385 bytes of zeroes (never five ones, so no stuffing).
        bits.extend(std::iter::repeat(false).take((MAX_HDLC_FRAME_BYTES + 1) * 8));
        // Abort and then a good frame.
        bits.extend_from_slice(&[true; 12]);
        bits.extend_from_slice(&hdlc_bits(&good, 1));
        let mut dec = HdlcDecoder::new();
        for bit in bits {
            dec.push_bit(bit);
        }
        assert_eq!(dec.frames, vec![good[..good.len() - 2].to_vec()]);
        assert!(dec.aborts >= 1);
    }

    #[test]
    fn parse_strips_valid_fcs_only() {
        let data = sample_frame(b"with crc").encode();
        let f = Ax25Frame::parse(&data).unwrap();
        assert_eq!(f.info, b"with crc");
        // A frame without an FCS whose tail does not validate is untouched.
        let body = &data[..data.len() - 2];
        let f = Ax25Frame::parse(body).unwrap();
        assert_eq!(f.info, b"with crc");
        // A wrong FCS is not silently removed; the two bytes stay in `info`.
        let mut corrupt = data.clone();
        let n = corrupt.len();
        corrupt[n - 1] ^= 1;
        let f = Ax25Frame::parse(&corrupt).unwrap();
        assert_eq!(f.info.len(), b"with crc".len() + 2);
    }

    #[test]
    fn flush_completes_unterminated_frame() {
        let data = sample_frame(b"tail").encode();
        let mut bits = hdlc_bits(&data, 1);
        bits.truncate(bits.len() - 16);
        let mut dec = HdlcDecoder::new();
        for bit in bits {
            dec.push_bit(bit);
        }
        assert!(dec.frames.is_empty());
        assert!(dec.flush());
        assert_eq!(dec.frames[0], data[..data.len() - 2]);
    }
}
