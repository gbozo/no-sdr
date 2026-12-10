//! Audio formatting, PCM/Opus conversion and WAV I/O.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::rtp::{alaw_to_float, float_to_alaw, float_to_mulaw, mulaw_to_float, Encoding};
use crate::util::{f32_to_i16_sat, unix_time_ns};
use crate::{Error, Result};
use byteorder_stub::{le_f32, le_i16};

/// Little-endian helpers kept local so the crate does not need a byteorder
/// dependency.
mod byteorder_stub {
    #[inline]
    pub fn le_i16(x: i16) -> [u8; 2] {
        x.to_le_bytes()
    }
    #[inline]
    pub fn le_f32(x: f32) -> [u8; 4] {
        x.to_le_bytes()
    }
}

/// Encode interleaved f32 samples in `[-1, 1]` to the requested wire format.
pub fn encode_pcm(samples: &[f32], encoding: Encoding, out: &mut Vec<u8>) {
    out.clear();
    match encoding {
        Encoding::S16Le => {
            out.reserve(samples.len() * 2);
            for &s in samples {
                out.extend_from_slice(&le_i16(f32_to_i16_sat(s * 32768.0)));
            }
        }
        Encoding::S16Be => {
            out.reserve(samples.len() * 2);
            for &s in samples {
                out.extend_from_slice(&f32_to_i16_sat(s * 32768.0).to_be_bytes());
            }
        }
        Encoding::F32Le => {
            out.reserve(samples.len() * 4);
            for &s in samples {
                out.extend_from_slice(&le_f32(s));
            }
        }
        Encoding::F32Be => {
            out.reserve(samples.len() * 4);
            for &s in samples {
                out.extend_from_slice(&s.to_be_bytes());
            }
        }
        Encoding::MuLaw => {
            out.reserve(samples.len());
            for &s in samples {
                out.push(float_to_mulaw(s));
            }
        }
        Encoding::ALaw => {
            out.reserve(samples.len());
            for &s in samples {
                out.push(float_to_alaw(s));
            }
        }
        Encoding::F16Le | Encoding::F16Be => {
            out.reserve(samples.len() * 2);
            for &s in samples {
                let h = f32_to_f16(s).to_bits();
                if encoding == Encoding::F16Le {
                    out.extend_from_slice(&h.to_le_bytes());
                } else {
                    out.extend_from_slice(&h.to_be_bytes());
                }
            }
        }
        Encoding::Opus | Encoding::OpusVoip | Encoding::Ax25 | Encoding::NoEncoding => {
            // These are handled by the caller (Opus encoder or raw framing).
        }
        Encoding::Unused => {}
    }
}

/// Decode a PCM payload to interleaved f32 samples.
pub fn decode_pcm(payload: &[u8], encoding: Encoding, out: &mut Vec<f32>) {
    out.clear();
    match encoding {
        Encoding::S16Le => {
            out.reserve(payload.len() / 2);
            for c in payload.chunks_exact(2) {
                out.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
            }
        }
        Encoding::S16Be => {
            out.reserve(payload.len() / 2);
            for c in payload.chunks_exact(2) {
                out.push(i16::from_be_bytes([c[0], c[1]]) as f32 / 32768.0);
            }
        }
        Encoding::F32Le => {
            out.reserve(payload.len() / 4);
            for c in payload.chunks_exact(4) {
                out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
        }
        Encoding::F32Be => {
            out.reserve(payload.len() / 4);
            for c in payload.chunks_exact(4) {
                out.push(f32::from_be_bytes([c[0], c[1], c[2], c[3]]));
            }
        }
        Encoding::MuLaw => {
            out.extend(payload.iter().map(|&b| mulaw_to_float(b)));
        }
        Encoding::ALaw => {
            out.extend(payload.iter().map(|&b| alaw_to_float(b)));
        }
        Encoding::F16Le => {
            for c in payload.chunks_exact(2) {
                out.push(f16_to_f32(u16::from_le_bytes([c[0], c[1]])));
            }
        }
        Encoding::F16Be => {
            for c in payload.chunks_exact(2) {
                out.push(f16_to_f32(u16::from_be_bytes([c[0], c[1]])));
            }
        }
        _ => {}
    }
}

/// Convert f32 to IEEE half precision.
pub fn f32_to_f16(x: f32) -> Half {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let mut exp = ((bits >> 23) & 0xff) as i32;
    let mut mant = bits & 0x7f_ffff;
    if exp == 255 {
        return Half(sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 });
    }
    exp = exp - 127 + 15;
    if exp >= 31 {
        return Half(sign | 0x7c00);
    }
    if exp <= 0 {
        if exp < -10 {
            return Half(sign);
        }
        mant |= 0x80_0000;
        let shift = 14 - exp;
        return Half(sign | (mant >> shift) as u16);
    }
    Half(sign | (exp as u16) << 10 | (mant >> 13) as u16)
}

/// Convert IEEE half precision to f32.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = (h >> 10) & 0x1f;
    let mant = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut e = -1i32;
            let mut m = mant;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            sign | (((127 - 15 + e + 1) as u32) << 23) | (m << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | (((exp as i32 - 15 + 127) as u32) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

/// Wrapper so callers can compare/convert half floats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Half(pub u16);
impl Half {
    pub fn to_bits(self) -> u16 {
        self.0
    }
}

/// Sample format written into a WAV file.
///
/// `S16` keeps the historical plain 44-byte header.  `F32` uses the extended
/// `fmt ` layout written by `pcmrecord.c` (40-byte format chunk, `fact` chunk)
/// with `AudioFormat = 3`.  `F16` follows the same C convention but writes
/// `AudioFormat = 0` and 16 bits per sample (there is no standard 16-bit float
/// WAV code); readers that understand the C tool's files use the same
/// convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavSampleFormat {
    S16,
    F32,
    F16,
    MuLaw,
    ALaw,
}

impl WavSampleFormat {
    /// Select the WAV format that preserves the advertised RTP encoding.
    pub fn for_encoding(encoding: Encoding) -> Option<Self> {
        match encoding {
            Encoding::S16Le | Encoding::S16Be => Some(Self::S16),
            Encoding::F32Le | Encoding::F32Be => Some(Self::F32),
            Encoding::F16Le | Encoding::F16Be => Some(Self::F16),
            // Companded streams keep the decoded S16 fallback: zero padding
            // bytes are not silence in mu-law/A-law.
            Encoding::MuLaw | Encoding::ALaw => None,
            _ => None,
        }
    }

    /// Little-endian encoding used for data written through [`encode_pcm`].
    pub fn encoding(self) -> Encoding {
        match self {
            Self::S16 => Encoding::S16Le,
            Self::F32 => Encoding::F32Le,
            Self::F16 => Encoding::F16Le,
            Self::MuLaw => Encoding::MuLaw,
            Self::ALaw => Encoding::ALaw,
        }
    }

    pub fn audio_format(self) -> u16 {
        match self {
            Self::S16 => 1,
            Self::F32 => 3,
            // Same convention as pcmrecord.c: no standard code for binary16.
            Self::F16 => 0,
            Self::MuLaw => 7,
            Self::ALaw => 6,
        }
    }

    pub fn bits(self) -> u16 {
        match self {
            Self::S16 | Self::F16 => 16,
            Self::F32 => 32,
            Self::MuLaw | Self::ALaw => 8,
        }
    }

    pub fn sample_bytes(self) -> u16 {
        self.bits() / 8
    }

    fn is_extended(self) -> bool {
        !matches!(self, Self::S16)
    }
}

/// A minimal WAV header parser/writer (PCM 16-bit or IEEE float 32-bit).
#[derive(Debug, Clone)]
pub struct WavInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits: u16,
    pub is_float: bool,
    /// Binary16 sample format (the C pcmrecord convention of `AudioFormat=0`
    /// with 16 bits per sample).
    pub is_float16: bool,
    pub data_offset: u64,
    pub data_len: u64,
}

impl WavInfo {
    pub fn read<R: Read + Seek>(r: &mut R) -> io::Result<Self> {
        let mut riff = [0u8; 12];
        r.read_exact(&mut riff)?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a WAV file"));
        }
        let mut channels = 0u16;
        let mut sample_rate = 0u32;
        let mut bits = 0u16;
        let mut is_float = false;
        let mut is_float16 = false;
        let mut data_offset = 0u64;
        let mut data_len = 0u64;
        loop {
            let mut hdr = [0u8; 8];
            if r.read_exact(&mut hdr).is_err() {
                break;
            }
            let id = &hdr[0..4];
            let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
            let pos = r.stream_position()?;
            match id {
                b"fmt " => {
                    let mut fmt = vec![0u8; len.min(64) as usize];
                    r.read_exact(&mut fmt)?;
                    if fmt.len() >= 16 {
                        let format = u16::from_le_bytes([fmt[0], fmt[1]]);
                        channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                        sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                        bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                        is_float = format == 3 || (format == 0xfffe && bits == 32);
                        is_float16 = format == 0 && bits == 16;
                    }
                }
                b"data" => {
                    data_offset = pos;
                    data_len = len;
                    break;
                }
                _ => {
                    r.seek(SeekFrom::Current(len as i64))?;
                }
            }
        }
        Ok(Self {
            channels,
            sample_rate,
            bits,
            is_float,
            is_float16,
            data_offset,
            data_len,
        })
    }

    pub fn frame_count(&self) -> u64 {
        let bytes_per = (self.bits as u64 / 8) * self.channels as u64;
        if bytes_per == 0 {
            0
        } else {
            self.data_len / bytes_per
        }
    }

    /// Read all samples as interleaved f32.
    pub fn read_samples<R: Read + Seek>(&self, r: &mut R) -> io::Result<Vec<f32>> {
        r.seek(SeekFrom::Start(self.data_offset))?;
        let mut raw = vec![0u8; self.data_len as usize];
        r.read_exact(&mut raw)?;
        let mut out = Vec::with_capacity(raw.len() / 2);
        if self.bits == 16 {
            if self.is_float16 {
                for c in raw.chunks_exact(2) {
                    out.push(f16_to_f32(u16::from_le_bytes([c[0], c[1]])));
                }
            } else {
                for c in raw.chunks_exact(2) {
                    out.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
                }
            }
        } else if self.bits == 32 {
            if self.is_float {
                for c in raw.chunks_exact(4) {
                    out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                }
            } else {
                for c in raw.chunks_exact(4) {
                    out.push(i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2147483648.0);
                }
            }
        } else if self.bits == 8 {
            for &b in &raw {
                out.push((b as f32 - 128.0) / 128.0);
            }
        }
        Ok(out)
    }
}

/// Write a 16-bit PCM WAV file.
pub fn write_wav_16(
    path: impl AsRef<Path>,
    channels: u16,
    sample_rate: u32,
    samples: &[i16],
) -> io::Result<()> {
    let mut f = File::create(path)?;
    let data_len = (samples.len() * 2) as u32;
    let byte_rate = sample_rate * channels as u32 * 2;
    let block_align = channels * 2;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&sample_rate.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    Ok(())
}

/// Streaming WAV writer, 16-bit PCM by default with optional float formats.
pub struct WavWriter {
    file: File,
    format: WavSampleFormat,
    channels: u16,
    data_bytes: u64,
    data_size_offset: u64,
    /// Offset of the `fact` chunk's sample count (float formats only).
    fact_offset: Option<u64>,
    auxi: Option<AuxiInfo>,
}

#[derive(Debug, Clone, Copy)]
struct AuxiInfo {
    /// File offset of the `auxi` chunk ID.
    offset: u64,
    start_unix_ns: i64,
    center_hz: i32,
}

/// Payload size of the SDR Console `auxi` chunk used by pcmrecord.c.
const AUXI_SIZE: usize = 164;

impl WavWriter {
    pub fn create(path: impl AsRef<Path>, channels: u16, sample_rate: u32) -> io::Result<Self> {
        Self::create_inner(path, channels, sample_rate, None, WavSampleFormat::S16)
    }

    /// Create a WAV file with an explicit sample format.
    pub fn create_with_format(
        path: impl AsRef<Path>,
        channels: u16,
        sample_rate: u32,
        format: WavSampleFormat,
    ) -> io::Result<Self> {
        Self::create_inner(path, channels, sample_rate, None, format)
    }

    /// Create a WAV file with an SDR Console-compatible `auxi` chunk.
    /// `center_hz` is the RF center frequency from the channel status
    /// beacon; the start/stop times are filled from the wall clock.
    pub fn create_with_auxi(
        path: impl AsRef<Path>,
        channels: u16,
        sample_rate: u32,
        center_hz: i64,
    ) -> io::Result<Self> {
        Self::create_with_auxi_at(
            path,
            channels,
            sample_rate,
            center_hz,
            unix_time_ns() as i64,
        )
    }

    /// Like [`create_with_auxi`](Self::create_with_auxi) with an explicit
    /// start time (Unix nanoseconds) so the filename and auxi chunk agree.
    pub fn create_with_auxi_at(
        path: impl AsRef<Path>,
        channels: u16,
        sample_rate: u32,
        center_hz: i64,
        start_unix_ns: i64,
    ) -> io::Result<Self> {
        Self::create_inner(
            path,
            channels,
            sample_rate,
            Some((center_hz, start_unix_ns)),
            WavSampleFormat::S16,
        )
    }

    /// Like [`create_with_auxi_at`](Self::create_with_auxi_at) with an
    /// explicit sample format (float32/float16 recordings).
    pub fn create_with_auxi_at_format(
        path: impl AsRef<Path>,
        channels: u16,
        sample_rate: u32,
        format: WavSampleFormat,
        center_hz: i64,
        start_unix_ns: i64,
    ) -> io::Result<Self> {
        Self::create_inner(
            path,
            channels,
            sample_rate,
            Some((center_hz, start_unix_ns)),
            format,
        )
    }

    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    pub fn format(&self) -> WavSampleFormat {
        self.format
    }

    fn create_inner(
        path: impl AsRef<Path>,
        channels: u16,
        sample_rate: u32,
        auxi: Option<(i64, i64)>,
        format: WavSampleFormat,
    ) -> io::Result<Self> {
        let mut f = File::create(path)?;
        f.write_all(b"RIFF")?;
        f.write_all(&0u32.to_le_bytes())?;
        f.write_all(b"WAVE")?;
        let sample_bytes = format.sample_bytes();
        let block_align = channels * sample_bytes;
        let byte_rate = sample_rate * block_align as u32;
        let mut fact_offset = None;
        if format.is_extended() {
            f.write_all(b"fmt ")?;
            f.write_all(&40u32.to_le_bytes())?;
            f.write_all(&format.audio_format().to_le_bytes())?;
            f.write_all(&channels.to_le_bytes())?;
            f.write_all(&sample_rate.to_le_bytes())?;
            f.write_all(&byte_rate.to_le_bytes())?;
            f.write_all(&block_align.to_le_bytes())?;
            f.write_all(&format.bits().to_le_bytes())?;
            f.write_all(&22u16.to_le_bytes())?; // cbSize
            f.write_all(&0u16.to_le_bytes())?; // valid bits (zeroed in C)
            f.write_all(&0u32.to_le_bytes())?; // channel mask
                                               // pcmrecord.c leaves the sub-format GUID zeroed (even for f32).
            f.write_all(&[0u8; 16])?;
            f.write_all(b"fact")?;
            f.write_all(&4u32.to_le_bytes())?;
            fact_offset = Some(f.stream_position()?);
            f.write_all(&0u32.to_le_bytes())?;
        } else {
            f.write_all(b"fmt ")?;
            f.write_all(&16u32.to_le_bytes())?;
            f.write_all(&format.audio_format().to_le_bytes())?;
            f.write_all(&channels.to_le_bytes())?;
            f.write_all(&sample_rate.to_le_bytes())?;
            f.write_all(&byte_rate.to_le_bytes())?;
            f.write_all(&block_align.to_le_bytes())?;
            f.write_all(&format.bits().to_le_bytes())?;
        }
        let auxi = if let Some((center_hz, start_unix_ns)) = auxi {
            let offset = f.stream_position()?;
            f.write_all(b"auxi")?;
            f.write_all(&(AUXI_SIZE as u32).to_le_bytes())?;
            let payload = auxi_payload(center_hz as i32, start_unix_ns, None);
            f.write_all(&payload)?;
            Some(AuxiInfo {
                offset,
                start_unix_ns,
                center_hz: center_hz as i32,
            })
        } else {
            None
        };
        let data_size_offset = f.stream_position()? + 4;
        f.write_all(b"data")?;
        f.write_all(&0u32.to_le_bytes())?;
        Ok(Self {
            file: f,
            format,
            channels,
            data_bytes: 0,
            data_size_offset,
            fact_offset,
            auxi,
        })
    }

    pub fn write_i16(&mut self, samples: &[i16]) -> io::Result<()> {
        for s in samples {
            self.file.write_all(&s.to_le_bytes())?;
        }
        self.data_bytes += (samples.len() * 2) as u64;
        Ok(())
    }

    /// Write interleaved f32 samples using this file's sample format.  The
    /// old 16-bit behaviour is preserved for [`WavSampleFormat::S16`];
    /// floating-point and companded formats are encoded losslessly.
    pub fn write_f32(&mut self, samples: &[f32]) -> io::Result<()> {
        let mut tmp = Vec::with_capacity(samples.len() * self.format.sample_bytes() as usize);
        encode_pcm(samples, self.format.encoding(), &mut tmp);
        self.file.write_all(&tmp)?;
        self.data_bytes += tmp.len() as u64;
        Ok(())
    }

    /// Write exact little-endian payload bytes (already in this file's
    /// sample format).
    pub fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.write_all(data)?;
        self.data_bytes += data.len() as u64;
        Ok(())
    }

    /// Write zero padding in this file's sample format.
    pub fn write_zero_bytes(&mut self, bytes: u64) -> io::Result<()> {
        const CHUNK: [u8; 4096] = [0u8; 4096];
        let mut left = bytes;
        while left > 0 {
            let n = left.min(CHUNK.len() as u64) as usize;
            self.file.write_all(&CHUNK[..n])?;
            self.data_bytes += n as u64;
            left -= n as u64;
        }
        Ok(())
    }

    /// Update the `auxi` center frequency in place (for example once the
    /// channel status beacon known after the first audio packet arrives).
    pub fn set_center_frequency(&mut self, center_hz: i64) -> io::Result<()> {
        let Some(auxi) = self.auxi.as_mut() else {
            return Ok(());
        };
        auxi.center_hz = center_hz as i32;
        let offset = auxi.offset;
        let center = auxi.center_hz;
        let pos = self.file.stream_position()?;
        self.file.seek(SeekFrom::Start(offset + 8 + 32))?;
        self.file.write_all(&center.to_le_bytes())?;
        self.file.seek(SeekFrom::Start(pos))?;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let file_len = self.file.metadata()?.len();
        let riff_size = (file_len.saturating_sub(8)) as u32;
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&riff_size.to_le_bytes())?;
        self.file.seek(SeekFrom::Start(self.data_size_offset))?;
        self.file
            .write_all(&(self.data_bytes as u32).to_le_bytes())?;
        if let Some(offset) = self.fact_offset {
            let frame_bytes = self.format.sample_bytes() as u64 * self.channels as u64;
            let frames = if frame_bytes > 0 {
                self.data_bytes / frame_bytes
            } else {
                0
            };
            self.file.seek(SeekFrom::Start(offset))?;
            self.file.write_all(&(frames as u32).to_le_bytes())?;
        }
        if let Some(auxi) = self.auxi {
            let payload = auxi_payload(
                auxi.center_hz,
                auxi.start_unix_ns,
                Some(unix_time_ns() as i64),
            );
            self.file.seek(SeekFrom::Start(auxi.offset + 8))?;
            self.file.write_all(&payload)?;
        }
        self.file.flush()
    }
}

/// Build the 164-byte SDR Console auxi payload: start time, stop time,
/// center frequency and 128 reserved bytes.
fn auxi_payload(center_hz: i32, start_unix_ns: i64, stop_unix_ns: Option<i64>) -> [u8; AUXI_SIZE] {
    let mut payload = [0u8; AUXI_SIZE];
    write_tm(&mut payload[0..16], start_unix_ns);
    if let Some(stop) = stop_unix_ns {
        write_tm(&mut payload[16..32], stop);
    }
    payload[32..36].copy_from_slice(&center_hz.to_le_bytes());
    payload
}

/// Write eight little-endian int16 fields: year, month, weekday, day, hour,
/// minute, second, millisecond.
fn write_tm(dst: &mut [u8], unix_ns: i64) {
    let secs = unix_ns.div_euclid(1_000_000_000);
    let millis = (unix_ns.rem_euclid(1_000_000_000) / 1_000_000) as i32;
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::gmtime_r(&t as *const libc::time_t, &mut tm) }.is_null() {
        return;
    }
    let fields = [
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_wday,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        millis,
    ];
    for (i, v) in fields.iter().enumerate() {
        dst[i * 2..i * 2 + 2].copy_from_slice(&(*v as i16).to_le_bytes());
    }
}

/// Streaming linear resampler with channel conversion (mono↔stereo).
#[derive(Debug, Clone)]
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    in_ch: usize,
    out_ch: usize,
    pos: f64,
    last: Vec<f32>,
}

impl LinearResampler {
    pub fn new(in_rate: u32, out_rate: u32, in_ch: usize, out_ch: usize) -> Self {
        Self {
            in_rate,
            out_rate,
            in_ch: in_ch.max(1),
            out_ch: out_ch.max(1),
            pos: 0.0,
            last: vec![0.0; in_ch.max(1)],
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let in_frames = input.len() / self.in_ch;
        if in_frames == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(
            ((in_frames as f64 * self.out_rate as f64 / self.in_rate as f64) as usize + 2)
                * self.out_ch,
        );
        while self.pos < in_frames as f64 {
            let i0 = self.pos.floor() as i64;
            let frac = (self.pos - i0 as f64) as f32;
            let sample = |ch: usize| -> f32 {
                let ch = ch.min(self.in_ch - 1);
                let frame = |idx: i64| -> f32 {
                    if idx < 0 {
                        self.last[ch]
                    } else {
                        let idx = (idx as usize).min(in_frames - 1);
                        input[idx * self.in_ch + ch]
                    }
                };
                let a = frame(i0);
                let b = frame(i0 + 1);
                a + (b - a) * frac
            };
            if self.out_ch == 1 {
                let mut v = 0.0;
                for c in 0..self.in_ch {
                    v += sample(c);
                }
                out.push(v / self.in_ch as f32);
            } else if self.in_ch == 1 {
                let v = sample(0);
                for _ in 0..self.out_ch {
                    out.push(v);
                }
            } else {
                for c in 0..self.out_ch {
                    out.push(sample(c));
                }
            }
            self.pos += self.in_rate as f64 / self.out_rate as f64;
        }
        self.pos -= in_frames as f64;
        for c in 0..self.in_ch {
            self.last[c] = input[(in_frames - 1) * self.in_ch + c];
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Opus
// ---------------------------------------------------------------------------

/// Thin wrapper around libopus with the ka9q-radio defaults.
#[cfg(feature = "opus")]
pub struct OpusEncoder {
    inner: opus::Encoder,
    pub channels: u8,
    pub sample_rate: u32,
}

#[cfg(feature = "opus")]
impl OpusEncoder {
    pub fn new(
        sample_rate: u32,
        channels: u8,
        application: opus::Application,
        bitrate: i32,
        bandwidth: opus::Bandwidth,
        signal: opus::Signal,
        fec: bool,
        dtx: bool,
    ) -> Result<Self> {
        let ch = if channels >= 2 {
            opus::Channels::Stereo
        } else {
            opus::Channels::Mono
        };
        let mut inner = opus::Encoder::new(sample_rate, ch, application)
            .map_err(|e| Error::other(format!("opus encoder: {e}")))?;
        if bitrate > 0 {
            inner
                .set_bitrate(opus::Bitrate::Bits(bitrate))
                .map_err(|e| Error::other(format!("opus bitrate: {e}")))?;
        }
        inner
            .set_bandwidth(bandwidth)
            .map_err(|e| Error::other(format!("opus bandwidth: {e}")))?;
        inner
            .set_signal(signal)
            .map_err(|e| Error::other(format!("opus signal: {e}")))?;
        inner
            .set_inband_fec(fec)
            .map_err(|e| Error::other(format!("opus fec: {e}")))?;
        inner
            .set_dtx(dtx)
            .map_err(|e| Error::other(format!("opus dtx: {e}")))?;
        Ok(Self {
            inner,
            channels: if channels >= 2 { 2 } else { 1 },
            sample_rate,
        })
    }

    pub fn default_for(sample_rate: u32, channels: u8) -> Result<Self> {
        Self::new(
            sample_rate,
            channels,
            opus::Application::Audio,
            0,
            opus::Bandwidth::Fullband,
            opus::Signal::Auto,
            false,
            false,
        )
    }

    pub fn reset(&mut self) -> Result<()> {
        self.inner
            .reset_state()
            .map_err(|e| Error::other(format!("opus reset: {e}")))
    }

    pub fn encode(&mut self, samples: &[f32], out: &mut Vec<u8>) -> Result<()> {
        out.resize(4000, 0);
        let n = self
            .inner
            .encode_float(samples, out)
            .map_err(|e| Error::other(format!("opus encode: {e}")))?;
        out.truncate(n);
        Ok(())
    }
}

#[cfg(feature = "opus")]
pub struct OpusDecoder {
    inner: opus::Decoder,
    pub channels: u8,
    pub sample_rate: u32,
}

#[cfg(feature = "opus")]
impl OpusDecoder {
    pub fn new(sample_rate: u32, channels: u8) -> Result<Self> {
        let ch = if channels >= 2 {
            opus::Channels::Stereo
        } else {
            opus::Channels::Mono
        };
        let inner = opus::Decoder::new(sample_rate, ch)
            .map_err(|e| Error::other(format!("opus decoder: {e}")))?;
        Ok(Self {
            inner,
            channels: if channels >= 2 { 2 } else { 1 },
            sample_rate,
        })
    }

    /// Decode into `out`, returning the number of interleaved samples.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>, fec: bool) -> Result<usize> {
        let max = 5760 * self.channels as usize;
        out.resize(max, 0.0);
        let frames = self
            .inner
            .decode_float(packet, out, fec)
            .map_err(|e| Error::other(format!("opus decode: {e}")))?;
        // libopus reports samples per channel; the output buffer is
        // interleaved, so keep `frames * channels` floats.
        let interleaved = frames * self.channels as usize;
        out.truncate(interleaved.min(max));
        Ok(interleaved)
    }
}

/// Translate `encoding` to the Opus application used by the C code.
#[cfg(feature = "opus")]
pub fn opus_application_from_config(name: &str) -> Option<opus::Application> {
    match name.to_ascii_lowercase().as_str() {
        "voip" | "voice" => Some(opus::Application::Voip),
        "audio" => Some(opus::Application::Audio),
        "lowdelay" | "low-delay" => Some(opus::Application::LowDelay),
        _ => None,
    }
}

#[cfg(not(feature = "opus"))]
/// Placeholder so callers compile without libopus.
pub struct OpusEncoder;
#[cfg(not(feature = "opus"))]
impl OpusEncoder {
    pub fn default_for(_sample_rate: u32, _channels: u8) -> Result<Self> {
        Err(Error::Unavailable("Opus support not built".into()))
    }
    pub fn reset(&mut self) -> Result<()> {
        Err(Error::Unavailable("Opus support not built".into()))
    }
    pub fn encode(&mut self, _samples: &[f32], _out: &mut Vec<u8>) -> Result<()> {
        Err(Error::Unavailable("Opus support not built".into()))
    }
}
#[cfg(not(feature = "opus"))]
pub struct OpusDecoder {
    pub channels: u8,
    pub sample_rate: u32,
}
#[cfg(not(feature = "opus"))]
impl OpusDecoder {
    pub fn new(_sample_rate: u32, _channels: u8) -> Result<Self> {
        Err(Error::Unavailable("Opus support not built".into()))
    }
    pub fn decode(&mut self, _packet: &[u8], _out: &mut Vec<f32>, _fec: bool) -> Result<usize> {
        Err(Error::Unavailable("Opus support not built".into()))
    }
}

// Opus constants are exposed even without the feature so configuration parsing
// can validate them.
pub mod opus_consts {
    pub const BANDWIDTH_NARROWBAND: i32 = 1101;
    pub const BANDWIDTH_MEDIUMBAND: i32 = 1102;
    pub const BANDWIDTH_WIDEBAND: i32 = 1103;
    pub const BANDWIDTH_SUPERWIDEBAND: i32 = 1104;
    pub const BANDWIDTH_FULLBAND: i32 = 1105;
    pub const APPLICATION_VOIP: i32 = 2048;
    pub const APPLICATION_AUDIO: i32 = 2049;
    pub const APPLICATION_RESTRICTED_LOWDELAY: i32 = 2051;
    pub const SIGNAL_AUTO: i32 = -1000;
    pub const SIGNAL_VOICE: i32 = 3001;
    pub const SIGNAL_MUSIC: i32 = 3002;
}

/// Peak normalize a stereo/mono block to `target` peak amplitude.
pub fn normalize_peak<'a>(block: &'a mut [f32], target: f32) -> f32 {
    let peak = block.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak > 0.0 {
        let gain = target / peak;
        for x in block.iter_mut() {
            *x *= gain;
        }
        gain
    } else {
        1.0
    }
}

/// Mix stereo interleaved to mono.
pub fn stereo_to_mono(input: &[f32]) -> Vec<f32> {
    input.chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])).collect()
}

/// Convert mono samples to interleaved stereo.
pub fn mono_to_stereo(input: &[f32]) -> Vec<f32> {
    input.iter().flat_map(|&x| [x, x]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_roundtrip() {
        let samples = [0.0f32, 0.25, -0.5, 0.99];
        for enc in [
            Encoding::S16Le,
            Encoding::S16Be,
            Encoding::F32Le,
            Encoding::F32Be,
        ] {
            let mut bytes = Vec::new();
            encode_pcm(&samples, enc, &mut bytes);
            let mut out = Vec::new();
            decode_pcm(&bytes, enc, &mut out);
            for (a, b) in samples.iter().zip(&out) {
                assert!((a - b).abs() < 1e-3, "{enc:?}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn f16_roundtrip() {
        for x in [0.0f32, 1.0, -2.0, 0.333] {
            let h = f32_to_f16(x);
            let y = f16_to_f32(h.to_bits());
            assert!((x - y).abs() < 1e-2, "{x} -> {y}");
        }
    }

    #[cfg(feature = "opus")]
    #[test]
    fn opus_stereo_decode_keeps_interleaved_length() {
        let frames = 960; // 20 ms at 48 kHz
        let input: Vec<f32> = (0..frames * 2)
            .map(|i| if i % 2 == 0 { 0.1 } else { -0.1 })
            .collect();
        let mut enc = OpusEncoder::default_for(48_000, 2).unwrap();
        let mut packet = Vec::new();
        enc.encode(&input, &mut packet).unwrap();
        let mut dec = OpusDecoder::new(48_000, 2).unwrap();
        let mut out = Vec::new();
        dec.decode(&packet, &mut out, false).unwrap();
        assert_eq!(out.len(), frames * 2, "stereo output must be interleaved");
    }

    #[test]
    fn plain_wav_header_sizes_are_updated() {
        let path = std::env::temp_dir().join(format!(
            "ka9q-plain-{}-{}.wav",
            std::process::id(),
            unix_time_ns()
        ));
        {
            let mut w = WavWriter::create(&path, 1, 24_000).unwrap();
            w.write_i16(&[0i16; 100]).unwrap();
            w.finish().unwrap();
        }
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize,
            data.len() - 8
        );
        assert_eq!(u32::from_le_bytes(data[40..44].try_into().unwrap()), 200);
        assert_eq!(data.len(), 44 + 200);
    }

    #[test]
    fn auxi_center_can_be_patched() {
        let path = std::env::temp_dir().join(format!(
            "ka9q-auxi-patch-{}-{}.wav",
            std::process::id(),
            unix_time_ns()
        ));
        {
            let mut w = WavWriter::create_with_auxi(&path, 1, 24_000, 14_074_000).unwrap();
            w.set_center_frequency(7_100_000).unwrap();
            w.write_i16(&[0i16; 16]).unwrap();
            w.finish().unwrap();
        }
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let pos = data.windows(4).position(|w| w == b"auxi").expect("auxi");
        let center = i32::from_le_bytes(data[pos + 8 + 32..pos + 8 + 36].try_into().unwrap());
        assert_eq!(center, 7_100_000);
    }

    #[test]
    fn auxi_chunk_has_frequency_and_times() {
        let path = std::env::temp_dir().join(format!(
            "ka9q-auxi-{}-{}.wav",
            std::process::id(),
            unix_time_ns()
        ));
        {
            let mut w = WavWriter::create_with_auxi(&path, 1, 24_000, 14_074_000).unwrap();
            w.write_i16(&[0i16; 480]).unwrap();
            w.finish().unwrap();
        }
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize,
            data.len() - 8
        );
        let pos = data.windows(4).position(|w| w == b"auxi").expect("auxi");
        assert_eq!(
            u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()),
            AUXI_SIZE as u32
        );
        let payload = pos + 8;
        let center = i32::from_le_bytes(data[payload + 32..payload + 36].try_into().unwrap());
        assert_eq!(center, 14_074_000);
        let start_year = i16::from_le_bytes(data[payload..payload + 2].try_into().unwrap());
        let stop_year = i16::from_le_bytes(data[payload + 16..payload + 18].try_into().unwrap());
        assert!(
            (2020..3000).contains(&start_year),
            "start year {start_year}"
        );
        assert!((2020..3000).contains(&stop_year), "stop year {stop_year}");
        let dpos = data[payload + AUXI_SIZE..]
            .windows(4)
            .position(|w| w == b"data")
            .expect("data")
            + payload
            + AUXI_SIZE;
        assert_eq!(
            u32::from_le_bytes(data[dpos + 4..dpos + 8].try_into().unwrap()),
            960
        );
    }

    #[test]
    fn spread_encodings_select_native_wav_formats() {
        assert_eq!(
            WavSampleFormat::for_encoding(Encoding::F32Le),
            Some(WavSampleFormat::F32)
        );
        assert_eq!(
            WavSampleFormat::for_encoding(Encoding::F32Be),
            Some(WavSampleFormat::F32)
        );
        assert_eq!(
            WavSampleFormat::for_encoding(Encoding::F16Le),
            Some(WavSampleFormat::F16)
        );
        assert_eq!(
            WavSampleFormat::for_encoding(Encoding::F16Be),
            Some(WavSampleFormat::F16)
        );
        assert_eq!(
            WavSampleFormat::for_encoding(Encoding::S16Be),
            Some(WavSampleFormat::S16)
        );
        assert_eq!(WavSampleFormat::for_encoding(Encoding::MuLaw), None);
        assert_eq!(WavSampleFormat::for_encoding(Encoding::Opus), None);
    }

    #[test]
    fn f32_wav_uses_ieee_float_header_and_fact_chunk() {
        let path = std::env::temp_dir().join(format!(
            "ka9q-f32-{}-{}.wav",
            std::process::id(),
            unix_time_ns()
        ));
        {
            let mut w =
                WavWriter::create_with_format(&path, 1, 48_000, WavSampleFormat::F32).unwrap();
            w.write_f32(&[0.5, -0.25]).unwrap();
            w.finish().unwrap();
        }
        let data = std::fs::read(&path).unwrap();
        let mut file = std::io::Cursor::new(&data);
        let info = WavInfo::read(&mut file).unwrap();
        let samples = info.read_samples(&mut file).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(info.bits, 32);
        assert!(info.is_float);
        assert_eq!(info.data_len, 8);
        assert_eq!(info.channels, 1);
        assert_eq!(samples, vec![0.5, -0.25]);
        // fmt tag = 3 (IEEE float).
        assert_eq!(u16::from_le_bytes([data[20], data[21]]), 3);
        let fact = data.windows(4).position(|w| w == b"fact").expect("fact");
        assert_eq!(
            u32::from_le_bytes(data[fact + 8..fact + 12].try_into().unwrap()),
            2
        );
    }

    #[test]
    fn f16_wav_round_trips_binary16_samples() {
        let path = std::env::temp_dir().join(format!(
            "ka9q-f16-{}-{}.wav",
            std::process::id(),
            unix_time_ns()
        ));
        {
            let mut w =
                WavWriter::create_with_format(&path, 1, 24_000, WavSampleFormat::F16).unwrap();
            w.write_f32(&[0.5, -0.25]).unwrap();
            w.finish().unwrap();
        }
        let data = std::fs::read(&path).unwrap();
        let mut file = std::io::Cursor::new(&data);
        let info = WavInfo::read(&mut file).unwrap();
        let samples = info.read_samples(&mut file).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(info.bits, 16);
        assert!(info.is_float16);
        assert_eq!(info.data_len, 4);
        assert_eq!(samples.len(), 2);
        assert!((samples[0] - 0.5).abs() < 1e-3);
        assert!((samples[1] + 0.25).abs() < 1e-3);
        // The C tool uses AudioFormat 0 for f16.
        assert_eq!(u16::from_le_bytes([data[20], data[21]]), 0);
    }
}
