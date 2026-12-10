//! Minimal Ogg Opus muxer (RFC 3533 container, RFC 7845 mapping).
//!
//! `pcmrecord` receives one Opus packet per RTP payload, so recording a
//! stream losslessly only needs the Ogg framing: an `OpusHead` BOS page, an
//! `OpusTags` page, then audio pages whose granule positions count decoded
//! 48 kHz samples.  Keeping the muxer here (instead of linking a media
//! container library) keeps the recording path dependency-free and makes the
//! page layout testable with `cargo test --lib`.
//!
//! Granule positions are in 48 kHz samples per channel, as required by
//! RFC 7845.  A live stream capture starts at an arbitrary point in the
//! encoder's output, so the identification header uses a pre-skip of 0: the
//! captured packets contain only real audio, and no leading encoder delay
//! belongs to this recording.  (Some validators warn about a low pre-skip;
//! the duration and granule arithmetic remain exact.)

use std::io::{self, Write};

/// Maximum number of lacing values in one Ogg page.
const MAX_PAGE_SEGMENTS: usize = 255;
/// Flush an audio page once its payload reaches roughly this size.  With
/// 20 ms Opus frames this is about 0.8 s of audio per page.
const DEFAULT_PAGE_BYTES: usize = 4096;

/// The Ogg CRC-32 polynomial (RFC 3533, polynomial 0x04C11DB7, no
/// reflection, initial value 0, no final XOR).
const CRC_POLY: u32 = 0x04c1_1db7;

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            r = if r & 0x8000_0000 != 0 {
                (r << 1) ^ CRC_POLY
            } else {
                r << 1
            };
            bit += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 as used by Ogg pages.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc = (crc << 8) ^ CRC_TABLE[(((crc >> 24) as u8) ^ byte) as usize];
    }
    crc
}

/// Frame duration in 48 kHz samples for an Opus TOC configuration.
fn opus_config_samples(config: u8) -> u32 {
    const SILK: [u32; 4] = [480, 960, 1920, 2880]; // 10/20/40/60 ms
    const HYBRID: [u32; 2] = [480, 960]; // 10/20 ms
    const CELT: [u32; 4] = [120, 240, 480, 960]; // 2.5/5/10/20 ms
    match config {
        0..=3 => SILK[(config & 3) as usize],
        4..=7 => SILK[(config & 3) as usize],
        8..=11 => SILK[(config & 3) as usize],
        12..=13 => HYBRID[(config - 12) as usize],
        14..=15 => HYBRID[(config - 14) as usize],
        16..=19 => CELT[(config - 16) as usize],
        20..=23 => CELT[(config - 20) as usize],
        24..=27 => CELT[(config - 24) as usize],
        28..=31 => CELT[(config - 28) as usize],
        _ => 960,
    }
}

/// Standard Opus silence packets, in ascending duration.
///
/// These are the exact packets `pcmrecord.c` writes for RTP timestamp gaps and
/// DTX (`OpusSilence25` through `OpusSilence60`): CELT fullband, code 0 for
/// 2.5–20 ms and code 1/3 for 40/60 ms.  The durations are in 48 kHz samples
/// per channel.
pub const OPUS_SILENCE_PACKETS: [(u32, &[u8]); 6] = [
    (120, &[0xe0, 0xff, 0xfe]),                                // 2.5 ms
    (240, &[0xe8, 0xff, 0xfe]),                                // 5 ms
    (480, &[0xf0, 0xff, 0xfe]),                                // 10 ms
    (960, &[0xf8, 0xff, 0xfe]),                                // 20 ms
    (1920, &[0xf9, 0xff, 0xfe, 0xff, 0xfe]),                   // 40 ms (2 x 20 ms)
    (2880, &[0xfb, 0x03, 0xff, 0xfe, 0xff, 0xfe, 0xff, 0xfe]), // 60 ms (3 x 20 ms)
];

/// Largest silence packet that fits in `samples`, mirroring C
/// `emit_opus_silence()`.  A remainder shorter than 2.5 ms still emits a
/// 2.5 ms packet, so the padding may overshoot the requested duration by up
/// to 119 samples (as the C tool does).
pub fn opus_silence_packet(samples: u32) -> (u32, &'static [u8]) {
    for &(duration, packet) in OPUS_SILENCE_PACKETS.iter().rev() {
        if samples >= duration {
            return (duration, packet);
        }
    }
    OPUS_SILENCE_PACKETS[0]
}

/// Upper bound on silence inserted for one RTP timestamp gap.  A corrupt or
/// wildly discontinuous timestamp must not turn a recording into hours of
/// silence; DTX pauses are normally seconds, not minutes.
pub const MAX_OPUS_GAP_SAMPLES: u32 = 48_000 * 300;

/// Convert an RTP timestamp gap at `rate` Hz into 48 kHz Opus samples.
pub fn gap_to_opus_samples(gap: u32, rate: u32) -> u32 {
    if gap == 0 {
        return 0;
    }
    let rate = if rate == 0 { 48_000 } else { rate };
    if rate == 48_000 {
        return gap;
    }
    let scaled = (gap as u64 * 48_000 + rate as u64 / 2) / rate as u64;
    scaled.min(u32::MAX as u64) as u32
}

/// Silence samples to insert before a packet when muxing into Ogg Opus.
///
/// `announced` is the RTP timestamp jump reported by the receiver, which is
/// suppressed at marker bits.  `expected_end` is the timestamp the previous
/// packet implied, so a DTX/talkspurt marker still leaves a hole that the
/// recording must fill to keep its duration and synchronisation.
pub fn opus_gap_frames(
    announced: u32,
    rate: u32,
    timestamp: u32,
    expected_end: Option<u32>,
) -> u32 {
    let from_receiver = gap_to_opus_samples(announced, rate);
    let from_timestamps = expected_end
        .and_then(|end| {
            let step = timestamp.wrapping_sub(end) as i32;
            (step > 0).then_some(step as u32)
        })
        .map(|step| gap_to_opus_samples(step, 48_000))
        .unwrap_or(0);
    from_receiver.max(from_timestamps).min(MAX_OPUS_GAP_SAMPLES)
}

/// Write `samples` of standard Opus silence into an Ogg Opus stream.
///
/// Returns the number of 48 kHz samples actually emitted (the last packet may
/// overshoot by less than 2.5 ms, exactly like `emit_opus_silence()`).
pub fn write_opus_silence<W: Write>(
    writer: &mut OggOpusWriter<W>,
    samples: u32,
) -> io::Result<u32> {
    let mut left = samples;
    let mut written = 0u32;
    while left > 0 {
        let (duration, packet) = opus_silence_packet(left);
        writer.write_packet(packet, duration)?;
        written = written.saturating_add(duration);
        left = left.saturating_sub(duration);
    }
    Ok(written)
}

/// Number of decoded 48 kHz samples per channel represented by one Opus
/// packet (RFC 6716 §3.1).  Returns `None` for an empty or malformed packet.
pub fn opus_packet_samples(packet: &[u8]) -> Option<u32> {
    let toc = *packet.first()?;
    let config = toc >> 3;
    let code = toc & 0x03;
    let frame = opus_config_samples(config);
    let frames = match code {
        0 => 1,
        1 | 2 => 2,
        3 => {
            let count = (*packet.get(1)? & 0x3f) as u32;
            if count == 0 {
                return None;
            }
            count
        }
        _ => return None,
    };
    Some(frame * frames)
}

/// Decoded channel count implied by an Opus packet's TOC byte.  The stream
/// mapping is negotiated outside the packet, but radiod always uses a
/// one-to-one mapping, so the TOC stereo flag is authoritative.
pub fn opus_packet_channels(packet: &[u8]) -> Option<u8> {
    let toc = *packet.first()?;
    Some(if toc & 0x04 != 0 { 2 } else { 1 })
}

/// Options for a new [`OggOpusWriter`].
#[derive(Debug, Clone)]
pub struct OggOpusOptions {
    /// Ogg bitstream serial number.  It only has to be unique among the
    /// streams that are multiplexed together, but using a per-file value is
    /// conventional.
    pub serial: u32,
    /// Opus channel count (1 or 2, mapping family 0).
    pub channels: u8,
    /// Samples to trim from the start of the stream.  Zero for live captures.
    pub pre_skip: u16,
    /// Original input sample rate, informational only (RFC 7845).
    pub input_rate: u32,
    pub vendor: String,
    pub comments: Vec<String>,
}

impl OggOpusOptions {
    pub fn new(serial: u32, channels: u8) -> Self {
        Self {
            serial,
            channels,
            pre_skip: 0,
            input_rate: 48_000,
            vendor: "ka9q-radio pcmrecord".into(),
            comments: Vec::new(),
        }
    }
}

/// Write a single Ogg Opus logical bitstream.
///
/// The writer emits the identification and comment headers on construction,
/// buffers audio packets into pages, and writes the EOS flag in [`finish`].
///
/// [`finish`]: Self::finish
pub struct OggOpusWriter<W: Write> {
    inner: W,
    serial: u32,
    channels: u8,
    pre_skip: u16,
    input_rate: u32,
    page_seq: u32,
    pending_segments: Vec<u8>,
    pending_data: Vec<u8>,
    pending_complete: bool,
    cont_next: bool,
    total_samples: u64,
    page_bytes: usize,
    bytes_written: u64,
    audio_bytes: u64,
}

impl<W: Write> OggOpusWriter<W> {
    /// Create the writer and immediately emit `OpusHead` and `OpusTags`.
    pub fn new(inner: W, options: OggOpusOptions) -> io::Result<Self> {
        let mut writer = Self {
            inner,
            serial: options.serial,
            channels: options.channels.clamp(1, 2),
            pre_skip: options.pre_skip,
            input_rate: if options.input_rate == 0 {
                48_000
            } else {
                options.input_rate
            },
            page_seq: 0,
            pending_segments: Vec::with_capacity(MAX_PAGE_SEGMENTS),
            pending_data: Vec::with_capacity(DEFAULT_PAGE_BYTES),
            pending_complete: false,
            cont_next: false,
            total_samples: 0,
            page_bytes: DEFAULT_PAGE_BYTES,
            bytes_written: 0,
            audio_bytes: 0,
        };
        let head = writer.opus_head();
        writer.write_header_page(&head, 0x02)?;
        let tags = writer.opus_tags(&options.vendor, &options.comments);
        writer.write_header_page(&tags, 0x00)?;
        Ok(writer)
    }

    /// Total compressed payload bytes accepted so far (excluding Ogg headers).
    pub fn audio_bytes(&self) -> u64 {
        self.audio_bytes
    }

    /// Total bytes written to the underlying writer, including Ogg headers.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Decoded 48 kHz samples per channel written so far.
    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    fn opus_head(&self) -> Vec<u8> {
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1); // version
        head.push(self.channels);
        head.extend_from_slice(&self.pre_skip.to_le_bytes());
        head.extend_from_slice(&self.input_rate.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        head.push(0); // channel mapping family
        head
    }

    fn opus_tags(&self, vendor: &str, comments: &[String]) -> Vec<u8> {
        let mut tags = Vec::with_capacity(
            16 + vendor.len() + comments.iter().map(|c| c.len() + 4).sum::<usize>(),
        );
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor.as_bytes());
        tags.extend_from_slice(&(comments.len() as u32).to_le_bytes());
        for comment in comments {
            tags.extend_from_slice(&(comment.len() as u32).to_le_bytes());
            tags.extend_from_slice(comment.as_bytes());
        }
        tags
    }

    fn write_header_page(&mut self, packet: &[u8], header_type: u8) -> io::Result<()> {
        self.pending_segments.clear();
        self.pending_data.clear();
        self.append_packet(packet)?;
        // Header pages always carry granule position 0.
        self.pending_complete = true;
        self.flush_page_granule(header_type, Some(0))
    }

    /// Append one packet's lacing values and payload, splitting across pages
    /// when necessary.  A packet whose length is an exact multiple of 255 is
    /// terminated by a zero lacing value (RFC 3533 §6).
    fn append_packet(&mut self, packet: &[u8]) -> io::Result<()> {
        let mut pos = 0;
        let terminator = packet.len() % 255 == 0;
        loop {
            if self.pending_segments.len() == MAX_PAGE_SEGMENTS {
                // A page that runs out mid-packet is followed by a page with
                // the "continued packet" flag.  The same applies while the
                // zero terminator is still outstanding.
                let mid_packet = pos > 0;
                self.flush_page(0x00)?;
                self.cont_next = mid_packet;
            }
            if pos < packet.len() {
                let take = (packet.len() - pos).min(255);
                self.pending_segments.push(take as u8);
                self.pending_data
                    .extend_from_slice(&packet[pos..pos + take]);
                pos += take;
            } else {
                if terminator {
                    self.pending_segments.push(0);
                }
                break;
            }
        }
        Ok(())
    }

    /// Append one Opus packet.  `samples` is the packet's duration in 48 kHz
    /// samples per channel (see [`opus_packet_samples`]).
    pub fn write_packet(&mut self, packet: &[u8], samples: u32) -> io::Result<()> {
        if packet.is_empty() {
            return Ok(());
        }
        self.append_packet(packet)?;
        self.audio_bytes += packet.len() as u64;
        self.total_samples += samples as u64;
        self.pending_complete = true;
        if self.pending_segments.len() >= MAX_PAGE_SEGMENTS
            || self.pending_data.len() >= self.page_bytes
        {
            self.flush_page(0x00)?;
        }
        Ok(())
    }

    /// Flush buffered packets without ending the stream.
    pub fn flush(&mut self) -> io::Result<()> {
        self.flush_page(0x00)?;
        self.inner.flush()
    }

    /// Finish the stream with an EOS page and return the inner writer.
    pub fn finish(mut self) -> io::Result<W> {
        if self.pending_segments.is_empty() && self.pending_data.is_empty() {
            // The last audio page was already flushed; an empty EOS page with
            // the final granule position closes the logical stream cleanly.
            self.pending_complete = true;
        }
        self.flush_page(0x04)?;
        self.inner.flush()?;
        Ok(self.inner)
    }

    fn flush_page(&mut self, header_type: u8) -> io::Result<()> {
        self.flush_page_granule(header_type, None)
    }

    fn flush_page_granule(
        &mut self,
        header_type: u8,
        granule_override: Option<u64>,
    ) -> io::Result<()> {
        if self.pending_segments.is_empty() && self.pending_data.is_empty() && header_type == 0 {
            return Ok(());
        }
        let flag = header_type | if self.cont_next { 0x01 } else { 0x00 };
        self.cont_next = false;
        let granule = granule_override.unwrap_or(if self.pending_complete {
            // Granule positions count all decoded samples, including any
            // pre-skip samples that players discard.
            self.total_samples
        } else {
            u64::MAX
        });

        let mut page =
            Vec::with_capacity(27 + self.pending_segments.len() + self.pending_data.len());
        page.extend_from_slice(b"OggS");
        page.push(0); // stream structure version
        page.push(flag);
        page.extend_from_slice(&granule.to_le_bytes());
        page.extend_from_slice(&self.serial.to_le_bytes());
        page.extend_from_slice(&self.page_seq.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
        page.push(self.pending_segments.len() as u8);
        page.extend_from_slice(&self.pending_segments);
        page.extend_from_slice(&self.pending_data);
        let crc = crc32(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());

        self.inner.write_all(&page)?;
        self.bytes_written += page.len() as u64;
        self.page_seq = self.page_seq.wrapping_add(1);
        self.pending_segments.clear();
        self.pending_data.clear();
        self.pending_complete = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ogg_crc_known_vectors() {
        // Checked against an independent bit-by-bit implementation.
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0x89a1_897f);
        assert_eq!(crc32(b"OggS"), 0x5fb0_a94f);
    }

    #[test]
    fn opus_toc_durations() {
        // config 9 = SILK wideband; 20 ms = 960 samples.
        assert_eq!(opus_packet_samples(&[9 << 3]), Some(960));
        // code 1: two equal frames.
        assert_eq!(opus_packet_samples(&[(9 << 3) | 1]), Some(1920));
        // code 2: two frames with different sizes, same duration.
        assert_eq!(opus_packet_samples(&[(9 << 3) | 2]), Some(1920));
        // code 3: explicit frame count (3) in the second byte.
        assert_eq!(opus_packet_samples(&[(9 << 3) | 3, 3]), Some(2880));
        // CELT 2.5 ms (config 16) and CELT fullband 20 ms (config 31).
        assert_eq!(opus_packet_samples(&[16 << 3]), Some(120));
        assert_eq!(opus_packet_samples(&[31 << 3]), Some(960));
        // 60 ms SILK.
        assert_eq!(opus_packet_samples(&[11 << 3]), Some(2880));
        // A zero frame count is invalid, and an empty packet has no TOC.
        assert_eq!(opus_packet_samples(&[(9 << 3) | 3, 0]), None);
        assert_eq!(opus_packet_samples(&[]), None);
    }

    #[test]
    fn opus_toc_channels() {
        assert_eq!(opus_packet_channels(&[8 << 3]), Some(1));
        assert_eq!(opus_packet_channels(&[(8 << 3) | 0x04]), Some(2));
        assert_eq!(opus_packet_channels(&[]), None);
    }

    #[test]
    fn silence_packets_have_the_standard_durations() {
        for &(samples, packet) in &OPUS_SILENCE_PACKETS {
            assert_eq!(
                opus_packet_samples(packet),
                Some(samples),
                "silence packet {packet:02x?} duration"
            );
            // Every packet is mono CELT, matching the C constants.
            assert_eq!(opus_packet_channels(packet), Some(1));
        }
        assert_eq!(
            OPUS_SILENCE_PACKETS
                .iter()
                .map(|(s, _)| *s)
                .collect::<Vec<_>>(),
            vec![120, 240, 480, 960, 1920, 2880]
        );
    }

    #[test]
    fn silence_choice_matches_emit_opus_silence() {
        let pick = |samples| opus_silence_packet(samples);
        assert_eq!(pick(1).0, 120);
        assert_eq!(pick(119).0, 120);
        assert_eq!(pick(120).0, 120);
        assert_eq!(pick(239).0, 120);
        assert_eq!(pick(240).0, 240);
        assert_eq!(pick(479).0, 240);
        assert_eq!(pick(480).0, 480);
        assert_eq!(pick(959).0, 480);
        assert_eq!(pick(960).0, 960);
        assert_eq!(pick(1919).0, 960);
        assert_eq!(pick(1920).0, 1920);
        assert_eq!(pick(2879).0, 1920);
        assert_eq!(pick(2880).0, 2880);
        assert_eq!(pick(100_000).0, 2880);
    }

    #[test]
    fn gap_conversion_uses_48k_opus_clock() {
        assert_eq!(gap_to_opus_samples(0, 48_000), 0);
        assert_eq!(gap_to_opus_samples(960, 48_000), 960);
        assert_eq!(gap_to_opus_samples(480, 24_000), 960);
        assert_eq!(gap_to_opus_samples(240, 12_000), 960);
        // A marker suppresses the receiver's jump, but the expected timestamp
        // still reconstructs the DTX hole.
        assert_eq!(opus_gap_frames(0, 48_000, 10_000, Some(9_040)), 960);
        assert_eq!(opus_gap_frames(960, 48_000, 10_000, Some(10_000)), 960);
        assert_eq!(opus_gap_frames(0, 48_000, 10_000, Some(11_000)), 0);
        // Pathological jumps are capped.
        assert_eq!(
            opus_gap_frames(u32::MAX, 48_000, 0, None),
            MAX_OPUS_GAP_SAMPLES
        );
    }

    #[test]
    fn silence_padding_advances_granules() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(0x42, 1)).unwrap();
        writer.write_packet(&[9 << 3, 1, 2, 3], 960).unwrap();
        // 2400 samples = 40 ms + 10 ms, no overshoot.
        let written = write_opus_silence(&mut writer, 2400).unwrap();
        assert_eq!(written, 2400);
        writer.write_packet(&[9 << 3, 4, 5, 6], 960).unwrap();
        assert_eq!(writer.total_samples(), 4320);
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        let last_audio = pages.iter().rev().find(|p| granule(p) != u64::MAX).unwrap();
        assert_eq!(granule(last_audio), 4320);
        let packets = packets(&pages);
        assert_eq!(&packets[2], &[9 << 3, 1, 2, 3]);
        assert_eq!(&packets[3], OPUS_SILENCE_PACKETS[4].1);
        assert_eq!(&packets[4], OPUS_SILENCE_PACKETS[2].1);
        assert_eq!(&packets[5], &[9 << 3, 4, 5, 6]);
    }

    /// 2.5 ms remainder overshoots like C, and the granules reflect the
    /// samples actually written.
    #[test]
    fn silence_padding_overshoots_short_remainders() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(0x43, 1)).unwrap();
        writer.write_packet(&[8 << 3], 960).unwrap();
        assert_eq!(write_opus_silence(&mut writer, 1_000).unwrap(), 1_080);
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        let last_audio = pages.iter().rev().find(|p| granule(p) != u64::MAX).unwrap();
        assert_eq!(granule(last_audio), 2_040);
    }

    fn pages(data: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos + 27 <= data.len() {
            assert_eq!(&data[pos..pos + 4], b"OggS", "bad capture pattern");
            assert_eq!(data[pos + 4], 0);
            let n = data[pos + 26] as usize;
            let header = 27 + n;
            let payload: usize = data[pos + 27..pos + header]
                .iter()
                .map(|&v| v as usize)
                .sum();
            let end = pos + header + payload;
            assert!(end <= data.len(), "truncated page");
            out.push(&data[pos..end]);
            pos = end;
        }
        assert_eq!(pos, data.len(), "trailing bytes");
        out
    }

    fn page_crc_ok(page: &[u8]) -> bool {
        let want = u32::from_le_bytes(page[22..26].try_into().unwrap());
        let mut copy = page.to_vec();
        copy[22..26].fill(0);
        crc32(&copy) == want
    }

    fn granule(page: &[u8]) -> u64 {
        u64::from_le_bytes(page[6..14].try_into().unwrap())
    }

    fn serial(page: &[u8]) -> u32 {
        u32::from_le_bytes(page[14..18].try_into().unwrap())
    }

    fn seq(page: &[u8]) -> u32 {
        u32::from_le_bytes(page[18..22].try_into().unwrap())
    }

    /// Reassemble the packets carried by a page sequence.
    fn packets(pages: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        let mut partial: Option<Vec<u8>> = None;
        for page in pages {
            let n = page[26] as usize;
            let mut pos = 27 + n;
            for &lace in &page[27..27 + n] {
                let len = lace as usize;
                match partial.as_mut() {
                    Some(buf) => buf.extend_from_slice(&page[pos..pos + len]),
                    None => partial = Some(page[pos..pos + len].to_vec()),
                }
                pos += len;
                if len < 255 {
                    out.push(partial.take().unwrap());
                }
            }
        }
        out
    }

    fn options(serial: u32, channels: u8) -> OggOpusOptions {
        let mut o = OggOpusOptions::new(serial, channels);
        o.vendor = "test".into();
        o.comments = vec!["TITLE=test".into()];
        o
    }

    #[test]
    fn writes_headers_and_audio_pages() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(0x1234_5678, 1)).unwrap();
        writer.write_packet(&[(9 << 3), 1, 2, 3], 960).unwrap();
        writer.write_packet(&[(9 << 3), 4, 5, 6], 960).unwrap();
        let data = writer.finish().unwrap();

        let pages = pages(&data);
        assert!(pages.len() >= 3);
        for page in &pages {
            assert!(page_crc_ok(page), "bad CRC");
            assert_eq!(serial(page), 0x1234_5678);
        }
        assert!(pages[0][5] & 0x02 != 0, "first page must be BOS");
        assert!(
            pages.last().unwrap()[5] & 0x04 != 0,
            "last page must be EOS"
        );

        let packets = packets(&pages);
        assert!(packets[0].starts_with(b"OpusHead"));
        assert!(packets[1].starts_with(b"OpusTags"));
        assert_eq!(packets[2], vec![(9 << 3), 1, 2, 3]);
        assert_eq!(packets[3], vec![(9 << 3), 4, 5, 6]);

        let head = &packets[0];
        assert_eq!(head[8], 1); // version
        assert_eq!(head[9], 1); // channels
        assert_eq!(u16::from_le_bytes([head[10], head[11]]), 0); // pre-skip
        assert_eq!(
            u32::from_le_bytes([head[12], head[13], head[14], head[15]]),
            48_000
        );
        assert_eq!(head[18], 0); // mapping family

        // Granule positions count decoded samples and are monotonically
        // non-decreasing; the audio ends at 1920 samples.
        let mut last = 0u64;
        for page in &pages[2..] {
            let g = granule(page);
            if g != u64::MAX {
                assert!(g >= last);
                last = g;
            }
        }
        assert_eq!(last, 1920);
        assert_eq!(pages.iter().map(|p| p.len()).sum::<usize>(), data.len());
    }

    #[test]
    fn page_sequence_and_flush_end() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(7, 1)).unwrap();
        writer.write_packet(&[8 << 3], 960).unwrap();
        writer.write_packet(&[8 << 3], 960).unwrap();
        writer.flush().unwrap();
        writer.write_packet(&[8 << 3], 960).unwrap();
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(seq(page), i as u32);
            assert!(page_crc_ok(page));
        }
        let audio: Vec<_> = pages[2..].to_vec();
        // First flushed page ends at 1920, last packet page at 2880.
        assert_eq!(granule(audio[0]), 1920);
        assert_eq!(granule(*audio.last().unwrap()), 2880);
    }

    #[test]
    fn large_packet_uses_continuation_page() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(9, 1)).unwrap();
        let packet: Vec<u8> = (0..70_000u32).map(|i| i as u8).collect();
        writer.write_packet(&packet, 960).unwrap();
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        // The packet spans multiple pages; the first audio page has no
        // completed packet (granule -1) and the continuation page is flagged.
        let audio: Vec<_> = pages[2..].iter().copied().filter(|p| p[26] > 0).collect();
        assert!(audio.len() >= 2);
        assert_eq!(granule(audio[0]), u64::MAX);
        assert!(audio[1][5] & 0x01 != 0, "continuation flag missing");
        let packets = packets(&pages);
        assert_eq!(packets[2], packet);
        for page in &pages {
            assert!(page_crc_ok(page));
        }
    }

    #[test]
    fn packets_multiple_of_255_are_terminated() {
        let mut writer = OggOpusWriter::new(Vec::new(), options(11, 1)).unwrap();
        let lengths = [255usize, 510, 256];
        let mut expected = Vec::new();
        for len in lengths {
            let packet: Vec<u8> = (0..len).map(|i| i as u8).collect();
            writer.write_packet(&packet, 960).unwrap();
            expected.push(packet);
        }
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        let packets = packets(&pages);
        assert_eq!(&packets[2..], expected.as_slice());
    }

    #[test]
    fn empty_stream_still_has_eos() {
        let writer = OggOpusWriter::new(Vec::new(), options(1, 2)).unwrap();
        let data = writer.finish().unwrap();
        let pages = pages(&data);
        assert_eq!(pages.len(), 3);
        assert!(pages[2][5] & 0x04 != 0);
        assert_eq!(pages[2][26], 0);
        assert_eq!(granule(pages[2]), 0);
        for page in &pages {
            assert!(page_crc_ok(page));
        }
    }
}
