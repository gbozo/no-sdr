//! The ka9q-radio TLV status/command protocol.
//!
//! Wire format (byte-compatible with the C package):
//!
//! ```text
//! packet := u8 kind, tlv*
//! tlv    := u8 type, length, value
//! ```
//!
//! * `kind`: 0 = status, 1 = command.
//! * Integers are big-endian with suppressed leading zero bytes and a
//!   zero-length encoding for the value 0.
//! * Strings and vectors use a length field where the high bit of the first
//!   byte indicates that the next N (low 7 bits) bytes carry the length.
//! * Sockets are 6 bytes (IPv4 address + port) or 18 bytes (IPv6 + port).
//!
//! See `status.h` in the C sources for the authoritative type list.
#![allow(non_camel_case_types)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::dsp::window::WindowType;
use crate::rtp::Encoding;
use crate::util::{dB2power, dB2voltage, gps_time_ns, power2dB, voltage2dB};

/// First byte of a status or command packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketType {
    Status = 0,
    Command = 1,
}

impl PacketType {
    pub fn from_u8(x: u8) -> Option<Self> {
        match x {
            0 => Some(Self::Status),
            1 => Some(Self::Command),
            _ => None,
        }
    }
}

macro_rules! status_types {
    ($($name:ident = $val:expr),+ $(,)?) => {
        /// TLV type codes.  Never renumber these: they are the network API.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum StatusType {
            $($name = $val),+
        }

        impl StatusType {
            pub fn from_u8(x: u8) -> Option<Self> {
                match x {
                    $($val => Some(Self::$name),)+
                    _ => None,
                }
            }
            pub fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($name),)+
                }
            }
        }
    };
}

status_types! {
    EOL = 0,
    COMMAND_TAG = 1,
    CMD_CNT = 2,
    GPS_TIME = 3,
    DESCRIPTION = 4,
    STATUS_DEST_SOCKET = 5,
    SETOPTS = 6,
    CLEAROPTS = 7,
    RTP_TIMESNAP = 8,
    BIN_BYTE_DATA = 9,
    INPUT_SAMPRATE = 10,
    SPECTRUM_BASE = 11,
    SPECTRUM_AVG = 12,
    INPUT_SAMPLES = 13,
    WINDOW_TYPE = 14,
    NOISE_BW = 15,
    OUTPUT_DATA_SOURCE_SOCKET = 16,
    OUTPUT_DATA_DEST_SOCKET = 17,
    OUTPUT_SSRC = 18,
    OUTPUT_TTL = 19,
    OUTPUT_SAMPRATE = 20,
    OUTPUT_METADATA_PACKETS = 21,
    OUTPUT_DATA_PACKETS = 22,
    OUTPUT_ERRORS = 23,
    CALIBRATE = 24,
    LNA_GAIN = 25,
    MIXER_GAIN = 26,
    IF_GAIN = 27,
    DC_I_OFFSET = 28,
    DC_Q_OFFSET = 29,
    IQ_IMBALANCE = 30,
    IQ_PHASE = 31,
    DIRECT_CONVERSION = 32,
    RADIO_FREQUENCY = 33,
    FIRST_LO_FREQUENCY = 34,
    SECOND_LO_FREQUENCY = 35,
    SHIFT_FREQUENCY = 36,
    UNUSED6 = 37,
    UNUSED7 = 38,
    LOW_EDGE = 39,
    HIGH_EDGE = 40,
    KAISER_BETA = 41,
    FILTER_BLOCKSIZE = 42,
    FILTER_FIR_LENGTH = 43,
    FILTER2 = 44,
    IF_POWER = 45,
    BASEBAND_POWER = 46,
    NOISE_DENSITY = 47,
    DEMOD_TYPE = 48,
    OUTPUT_CHANNELS = 49,
    INDEPENDENT_SIDEBAND = 50,
    PLL_ENABLE = 51,
    PLL_LOCK = 52,
    PLL_SQUARE = 53,
    PLL_PHASE = 54,
    PLL_BW = 55,
    ENVELOPE = 56,
    SNR_SQUELCH = 57,
    PLL_SNR = 58,
    FREQ_OFFSET = 59,
    PEAK_DEVIATION = 60,
    PL_TONE = 61,
    AGC_ENABLE = 62,
    HEADROOM = 63,
    AGC_HANGTIME = 64,
    AGC_RECOVERY_RATE = 65,
    FM_SNR = 66,
    AGC_THRESHOLD = 67,
    GAIN = 68,
    OUTPUT_LEVEL = 69,
    OUTPUT_SAMPLES = 70,
    OPUS_BIT_RATE = 71,
    MAXDELAY = 72,
    FILTER2_BLOCKSIZE = 73,
    FILTER2_FIR_LENGTH = 74,
    FILTER2_KAISER_BETA = 75,
    SPECTRUM_FFT_N = 76,
    FILTER_DROPS = 77,
    LOCK = 78,
    TP1 = 79,
    TP2 = 80,
    UNUSED4 = 81,
    AD_BITS_PER_SAMPLE = 82,
    SQUELCH_OPEN = 83,
    SQUELCH_CLOSE = 84,
    PRESET = 85,
    DEEMPH_TC = 86,
    DEEMPH_GAIN = 87,
    UNUSED3 = 88,
    PL_DEVIATION = 89,
    THRESH_EXTEND = 90,
    SPECTRUM_SHAPE = 91,
    UNUSED2 = 92,
    RESOLUTION_BW = 93,
    BIN_COUNT = 94,
    CROSSOVER = 95,
    BIN_DATA = 96,
    RF_ATTEN = 97,
    RF_GAIN = 98,
    RF_AGC = 99,
    FE_LOW_EDGE = 100,
    FE_HIGH_EDGE = 101,
    FE_ISREAL = 102,
    UNUSED = 103,
    AD_OVER = 104,
    RTP_PT = 105,
    STATUS_INTERVAL = 106,
    OUTPUT_ENCODING = 107,
    SAMPLES_SINCE_OVER = 108,
    PLL_WRAPS = 109,
    RF_LEVEL_CAL = 110,
    OPUS_DTX = 111,
    OPUS_APPLICATION = 112,
    OPUS_BANDWIDTH = 113,
    OPUS_FEC = 114,
    SPECTRUM_STEP = 115,
    SPECTRUM_OVERLAP = 116,
    LIFETIME = 117,
    SWEEP_RATE = 118,
    SWEEP_DURATION = 119,
    SWEEP_PERIOD = 120,
    SWEEP_START = 121,
}

/// Demodulator kinds (`enum demod_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum DemodType {
    Invalid = -1,
    #[default]
    Linear = 0,
    Fm = 1,
    Wfm = 2,
    Spectrum = 3,
    Spectrum2 = 4,
    Idle = 5,
}

impl DemodType {
    pub fn from_name(name: &str) -> Option<Self> {
        let n = name.to_ascii_lowercase();
        match n.as_str() {
            "linear" => Some(Self::Linear),
            "fm" => Some(Self::Fm),
            "wfm" => Some(Self::Wfm),
            "spectrum" => Some(Self::Spectrum),
            "spectrum2" => Some(Self::Spectrum2),
            "idle" => Some(Self::Idle),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Linear => "linear",
            Self::Fm => "fm",
            Self::Wfm => "wfm",
            Self::Spectrum => "spectrum",
            Self::Spectrum2 => "spectrum2",
            Self::Idle => "idle",
        }
    }

    pub fn from_i32(x: i32) -> Self {
        match x {
            0 => Self::Linear,
            1 => Self::Fm,
            2 => Self::Wfm,
            3 => Self::Spectrum,
            4 => Self::Spectrum2,
            5 => Self::Idle,
            _ => Self::Invalid,
        }
    }
}

/// Growable TLV encoder.
#[derive(Debug, Default, Clone)]
pub struct Encoder {
    pub buf: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(n: usize) -> Self {
        Self {
            buf: Vec::with_capacity(n),
        }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn eol(&mut self) -> &mut Self {
        self.buf.push(StatusType::EOL as u8);
        self
    }

    pub fn int64(&mut self, ty: StatusType, x: u64) -> &mut Self {
        self.buf.push(ty as u8);
        if x == 0 {
            self.buf.push(0);
            return self;
        }
        let mut v = x;
        let mut len = 8;
        while len > 0 && (v >> 56) == 0 {
            v <<= 8;
            len -= 1;
        }
        self.buf.push(len as u8);
        for _ in 0..len {
            self.buf.push((v >> 56) as u8);
            v <<= 8;
        }
        self
    }

    pub fn int(&mut self, ty: StatusType, x: i64) -> &mut Self {
        self.int64(ty, x as u64)
    }

    pub fn int32(&mut self, ty: StatusType, x: u32) -> &mut Self {
        self.int64(ty, x as u64)
    }

    pub fn int16(&mut self, ty: StatusType, x: u16) -> &mut Self {
        self.int64(ty, x as u64)
    }

    pub fn byte(&mut self, ty: StatusType, x: u8) -> &mut Self {
        self.int64(ty, x as u64)
    }

    pub fn boolean(&mut self, ty: StatusType, x: bool) -> &mut Self {
        self.byte(ty, x as u8)
    }

    pub fn float(&mut self, ty: StatusType, x: f32) -> &mut Self {
        if x.is_nan() {
            return self;
        }
        self.int32(ty, x.to_bits())
    }

    /// Encode a double.  Like the C encoder, leading zero bytes are
    /// suppressed, so a zero double becomes a zero-length value.
    pub fn double(&mut self, ty: StatusType, x: f64) -> &mut Self {
        if x.is_nan() {
            return self;
        }
        self.int64(ty, x.to_bits())
    }

    pub fn raw(&mut self, ty: StatusType, data: &[u8]) -> &mut Self {
        self.buf.push(ty as u8);
        write_length(&mut self.buf, data.len());
        self.buf.extend_from_slice(data);
        self
    }

    pub fn string(&mut self, ty: StatusType, s: &str) -> &mut Self {
        self.raw(ty, s.as_bytes())
    }

    pub fn vector(&mut self, ty: StatusType, values: &[f32]) -> &mut Self {
        self.buf.push(ty as u8);
        write_length(&mut self.buf, values.len() * 4);
        for v in values {
            self.buf.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        self
    }

    pub fn socket(&mut self, ty: StatusType, addr: &SocketAddr) -> &mut Self {
        self.buf.push(ty as u8);
        match addr {
            SocketAddr::V4(a) => {
                self.buf.push(6);
                self.buf.extend_from_slice(&a.ip().octets());
                self.buf.extend_from_slice(&a.port().to_be_bytes());
            }
            SocketAddr::V6(a) => {
                self.buf.push(18);
                self.buf.extend_from_slice(&a.ip().octets());
                self.buf.extend_from_slice(&a.port().to_be_bytes());
            }
        }
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

fn write_length(buf: &mut Vec<u8>, len: usize) {
    if len < 128 {
        buf.push(len as u8);
    } else if len < 65536 {
        buf.push(0x80 | 2);
        buf.push((len >> 8) as u8);
        buf.push(len as u8);
    } else if len < 16_777_216 {
        buf.push(0x80 | 3);
        buf.push((len >> 16) as u8);
        buf.push((len >> 8) as u8);
        buf.push(len as u8);
    } else {
        buf.push(0x80 | 4);
        buf.push((len >> 24) as u8);
        buf.push((len >> 16) as u8);
        buf.push((len >> 8) as u8);
        buf.push(len as u8);
    }
}

/// One decoded TLV.
#[derive(Debug, Clone, Copy)]
pub struct Tlv<'a> {
    pub ty: u8,
    pub value: &'a [u8],
}

impl Tlv<'_> {
    pub fn as_u64(&self) -> u64 {
        self.value
            .iter()
            .fold(0u64, |acc, &b| (acc << 8) | b as u64)
    }
    pub fn as_u32(&self) -> u32 {
        self.as_u64() as u32
    }
    pub fn as_i64(&self) -> i64 {
        self.as_u64() as i64
    }
    pub fn as_i32(&self) -> i32 {
        self.as_u64() as i32
    }
    pub fn as_u8(&self) -> u8 {
        self.as_u64() as u8
    }
    pub fn as_bool(&self) -> bool {
        self.as_u64() != 0
    }
    pub fn as_f32(&self) -> f32 {
        // C's decode_float() treats a value wider than four bytes as a
        // (possibly compressed) double and casts it.
        if self.value.len() > 4 {
            self.as_f64() as f32
        } else {
            f32::from_bits(self.as_u32())
        }
    }
    pub fn as_f64(&self) -> f64 {
        f64::from_bits(self.as_u64())
    }
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(self.value).ok()
    }
    pub fn as_socket(&self) -> Option<SocketAddr> {
        match self.value.len() {
            6 => {
                let ip = Ipv4Addr::new(self.value[0], self.value[1], self.value[2], self.value[3]);
                let port = u16::from_be_bytes([self.value[4], self.value[5]]);
                Some(SocketAddr::new(IpAddr::V4(ip), port))
            }
            18 => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&self.value[..16]);
                let ip = Ipv6Addr::from(octets);
                let port = u16::from_be_bytes([self.value[16], self.value[17]]);
                Some(SocketAddr::new(IpAddr::V6(ip), port))
            }
            _ => None,
        }
    }
}

/// Iterator over the TLVs of a status/command packet.
pub struct TlvIter<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> TlvIter<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl<'a> Iterator for TlvIter<'a> {
    type Item = Tlv<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.data.len() {
            return None;
        }
        let ty = self.data[self.pos];
        self.pos += 1;
        if ty == StatusType::EOL as u8 {
            return None;
        }
        if self.pos >= self.data.len() {
            return None;
        }
        let mut len = self.data[self.pos] as usize;
        self.pos += 1;
        if len & 0x80 != 0 {
            let n = len & 0x7f;
            if n > 4 || self.pos + n > self.data.len() {
                return None;
            }
            len = 0;
            for _ in 0..n {
                len = (len << 8) | self.data[self.pos] as usize;
                self.pos += 1;
            }
        }
        if self.pos + len > self.data.len() {
            return None;
        }
        let value = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Some(Tlv { ty, value })
    }
}

/// Extract the SSRC (`OUTPUT_SSRC`) from a command packet, skipping the
/// leading packet-type byte if present.
pub fn get_ssrc(data: &[u8]) -> Option<u32> {
    let data = if PacketType::from_u8(*data.first()?).is_some() {
        &data[1..]
    } else {
        data
    };
    TlvIter::new(data)
        .find(|t| t.ty == StatusType::OUTPUT_SSRC as u8)
        .map(|t| t.as_u32())
}

/// Extract the command tag.
pub fn get_tag(data: &[u8]) -> Option<u64> {
    let data = if PacketType::from_u8(*data.first()?).is_some() {
        &data[1..]
    } else {
        data
    };
    TlvIter::new(data)
        .find(|t| t.ty == StatusType::COMMAND_TAG as u8)
        .map(|t| t.as_u64())
}

/// True when a command contains nothing but an SSRC poll and/or tag.
pub fn is_poll(data: &[u8]) -> bool {
    let data = if PacketType::from_u8(data.first().copied().unwrap_or(255)).is_some() {
        &data[1..]
    } else {
        data
    };
    for t in TlvIter::new(data) {
        match StatusType::from_u8(t.ty) {
            Some(StatusType::OUTPUT_SSRC) | Some(StatusType::COMMAND_TAG) => {}
            _ => return false,
        }
    }
    true
}

/// Front end state, as carried in status beacons.
#[derive(Debug, Clone)]
pub struct FrontendStatus {
    pub description: String,
    pub metadata_dest: Option<SocketAddr>,
    /// Hardware LO is locked by a configured `[hardware] frequency`.
    pub lock: bool,
    pub samprate: f64,
    pub frequency: f64,
    pub calibrate: f64,
    pub lna_gain: i32,
    pub mixer_gain: i32,
    pub if_gain: i32,
    pub rf_gain: f32,
    pub rf_atten: f32,
    pub rf_agc: bool,
    pub rf_level_cal: f32,
    pub direct_conversion: bool,
    pub isreal: bool,
    pub bitspersample: i32,
    pub min_if: f32,
    pub max_if: f32,
    pub if_power: f32, // power ratio, A/D units
    /// Running peak of `if_power`.  Internal only: C keeps it for the RX-888
    /// AGC and never encodes it, so there is no status TLV for it.
    pub if_power_max: f32,
    pub phase_error: f32,
    pub gain_error: f32,
    pub samples: u64,
    pub overranges: u64,
    pub samp_since_over: u64,
    pub filter_blocksize: i32,
    pub filter_fir_length: i32,
}

impl Default for FrontendStatus {
    fn default() -> Self {
        Self {
            description: String::new(),
            metadata_dest: None,
            lock: false,
            samprate: 0.0,
            frequency: 0.0,
            calibrate: 0.0,
            lna_gain: 0,
            mixer_gain: 0,
            if_gain: 0,
            rf_gain: f32::NAN,
            rf_atten: f32::NAN,
            rf_agc: false,
            rf_level_cal: f32::NAN,
            direct_conversion: false,
            isreal: false,
            bitspersample: 16,
            min_if: 0.0,
            max_if: 0.0,
            if_power: f32::NAN,
            if_power_max: f32::NAN,
            phase_error: f32::NAN,
            gain_error: f32::NAN,
            samples: 0,
            overranges: 0,
            samp_since_over: 0,
            filter_blocksize: 0,
            filter_fir_length: 0,
        }
    }
}

/// Channel state decoded from a status beacon.
#[derive(Debug, Clone)]
pub struct ChannelStatus {
    pub ssrc: u32,
    pub tag: u64,
    pub packets_in: u64,
    pub lifetime: i64,
    pub clocktime: i64,
    pub input_samples: u64,
    pub tune_freq: f64,
    pub second_lo: f64,
    pub shift: f64,
    pub sweep_rate: f64,
    pub sweep_duration: f64,
    pub sweep_period: f64,
    pub sweep_start: f64,
    pub demod_type: DemodType,
    pub preset: String,
    pub filter_low: f32,
    pub filter_high: f32,
    pub kaiser_beta: f32,
    pub output_samprate: i32,
    pub output_channels: i32,
    pub output_encoding: Encoding,
    pub rtp_pt: u8,
    pub output_ttl: i32,
    pub output_dest: Option<SocketAddr>,
    pub output_source: Option<SocketAddr>,
    pub bb_power: f32, // power ratio
    pub n0: f32,       // power ratio
    pub foffset: f32,
    pub pll_enable: bool,
    pub pll_lock: bool,
    pub pll_square: bool,
    pub pll_phase: f32,
    pub pll_bw: f32,
    pub pll_wraps: i64,
    pub pll_snr: f32,
    pub envelope: bool,
    pub agc: bool,
    pub hangtime: f32,
    pub threshold: f32,
    pub recovery_rate: f32,
    pub gain: f32,
    pub headroom: f32,
    pub independent_sideband: bool,
    pub filter2: i32,
    pub filter2_blocksize: i32,
    pub filter2_fir_length: i32,
    pub filter2_kaiser_beta: f32,
    pub squelch_enable: bool,
    pub squelch_open: f32,
    pub squelch_close: f32,
    pub fm_snr: f32,
    pub peak_deviation: f32,
    pub pl_tone: f32,
    pub pl_deviation: f32,
    pub deemphasis_tc: f32,
    pub deemphasis_gain: f32,
    pub threshold_extend: bool,
    pub output_level: f32,
    pub output_samples: u64,
    pub rtp_timesnap: u32,
    pub data_packets: u64,
    pub metadata_packets: u64,
    pub filter_drops: i32,
    pub status_interval: i32,
    pub maxdelay: i32,
    pub lock: bool,
    pub opus_bitrate: i32,
    pub opus_bandwidth: i32,
    pub opus_application: i32,
    pub opus_fec: i32,
    pub opus_dtx: bool,
    /// Miscellaneous option bits (`SETOPTS`/`CLEAROPTS`).
    pub options: u64,
    pub output_errors: u64,
    pub tp1: f32,
    pub tp2: f32,
    pub spectrum: SpectrumStatus,
    pub bin_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct SpectrumStatus {
    pub window: WindowType,
    pub rbw: f32,
    pub bin_count: i32,
    pub crossover: f32,
    pub shape: f32,
    pub fft_n: i32,
    pub noise_bw: f32,
    pub fft_avg: i32,
    pub overlap: f32,
    pub base: f32,
    pub step: f32,
    pub bins: Vec<f32>,
}

impl Default for ChannelStatus {
    fn default() -> Self {
        Self {
            ssrc: 0,
            tag: 0,
            packets_in: 0,
            lifetime: 0,
            clocktime: 0,
            input_samples: 0,
            tune_freq: 0.0,
            second_lo: 0.0,
            shift: 0.0,
            sweep_rate: 0.0,
            sweep_duration: 0.0,
            sweep_period: 0.0,
            sweep_start: 0.0,
            demod_type: DemodType::Idle,
            preset: String::new(),
            filter_low: 0.0,
            filter_high: 0.0,
            kaiser_beta: 0.0,
            output_samprate: 0,
            output_channels: 1,
            output_encoding: Encoding::NoEncoding,
            rtp_pt: 0,
            output_ttl: 0,
            output_dest: None,
            output_source: None,
            bb_power: f32::NAN,
            n0: f32::NAN,
            foffset: 0.0,
            pll_enable: false,
            pll_lock: false,
            pll_square: false,
            pll_phase: 0.0,
            pll_bw: 0.0,
            pll_wraps: 0,
            pll_snr: f32::NAN,
            envelope: false,
            agc: false,
            hangtime: 0.0,
            threshold: 0.0,
            recovery_rate: 0.0,
            gain: 1.0,
            headroom: 1.0,
            independent_sideband: false,
            filter2: 0,
            filter2_blocksize: 0,
            filter2_fir_length: 0,
            filter2_kaiser_beta: 0.0,
            squelch_enable: false,
            squelch_open: f32::NAN,
            squelch_close: f32::NAN,
            fm_snr: f32::NAN,
            peak_deviation: 0.0,
            pl_tone: 0.0,
            pl_deviation: 0.0,
            deemphasis_tc: 0.0,
            deemphasis_gain: 1.0,
            threshold_extend: false,
            output_level: f32::NAN,
            output_samples: 0,
            rtp_timesnap: 0,
            data_packets: 0,
            metadata_packets: 0,
            filter_drops: 0,
            status_interval: 0,
            maxdelay: 0,
            lock: false,
            opus_bitrate: 0,
            opus_bandwidth: 0,
            opus_application: 0,
            opus_fec: 0,
            opus_dtx: false,
            options: 0,
            output_errors: 0,
            tp1: f32::NAN,
            tp2: f32::NAN,
            spectrum: SpectrumStatus::default(),
            bin_bytes: Vec::new(),
        }
    }
}

impl ChannelStatus {
    /// Apply every TLV in a status payload.
    pub fn apply<'a>(
        &mut self,
        frontend: &mut FrontendStatus,
        tlvs: impl Iterator<Item = Tlv<'a>>,
    ) {
        for t in tlvs {
            let Some(ty) = StatusType::from_u8(t.ty) else {
                continue;
            };
            match ty {
                StatusType::DESCRIPTION => {
                    if let Some(s) = t.as_str() {
                        frontend.description = s.to_string();
                    }
                }
                StatusType::GPS_TIME => self.clocktime = t.as_i64(),
                StatusType::INPUT_SAMPRATE => frontend.samprate = t.as_u32() as f64,
                StatusType::FE_ISREAL => frontend.isreal = t.as_bool(),
                StatusType::CALIBRATE => frontend.calibrate = t.as_f64(),
                StatusType::DIRECT_CONVERSION => frontend.direct_conversion = t.as_bool(),
                StatusType::RF_GAIN => frontend.rf_gain = t.as_f32(),
                StatusType::RF_ATTEN => frontend.rf_atten = t.as_f32(),
                StatusType::RF_LEVEL_CAL => frontend.rf_level_cal = t.as_f32(),
                StatusType::RF_AGC => frontend.rf_agc = t.as_bool(),
                StatusType::LNA_GAIN => frontend.lna_gain = t.as_i32(),
                StatusType::MIXER_GAIN => frontend.mixer_gain = t.as_i32(),
                StatusType::IF_GAIN => frontend.if_gain = t.as_i32(),
                StatusType::IQ_IMBALANCE => frontend.gain_error = dB2power(t.as_f32()),
                StatusType::IQ_PHASE => frontend.phase_error = t.as_f32(),
                StatusType::FIRST_LO_FREQUENCY => frontend.frequency = t.as_f64(),
                StatusType::FE_LOW_EDGE => frontend.min_if = t.as_f32(),
                StatusType::FE_HIGH_EDGE => frontend.max_if = t.as_f32(),
                StatusType::AD_BITS_PER_SAMPLE => frontend.bitspersample = t.as_i32(),
                StatusType::FILTER_BLOCKSIZE => frontend.filter_blocksize = t.as_i32(),
                StatusType::FILTER_FIR_LENGTH => frontend.filter_fir_length = t.as_i32(),
                StatusType::IF_POWER => frontend.if_power = dB2power(t.as_f32()),
                StatusType::AD_OVER => frontend.overranges = t.as_u64(),
                StatusType::SAMPLES_SINCE_OVER => frontend.samp_since_over = t.as_u64(),
                StatusType::STATUS_DEST_SOCKET => frontend.metadata_dest = t.as_socket(),
                StatusType::INPUT_SAMPLES => self.input_samples = t.as_u64(),
                StatusType::OUTPUT_SSRC => self.ssrc = t.as_u32(),
                StatusType::COMMAND_TAG => self.tag = t.as_u64(),
                StatusType::CMD_CNT => self.packets_in = t.as_u64(),
                StatusType::LIFETIME => self.lifetime = t.as_i64(),
                StatusType::RADIO_FREQUENCY => self.tune_freq = t.as_f64(),
                StatusType::SECOND_LO_FREQUENCY => self.second_lo = t.as_f64(),
                StatusType::SHIFT_FREQUENCY => self.shift = t.as_f64(),
                StatusType::SWEEP_RATE => self.sweep_rate = t.as_f64(),
                StatusType::SWEEP_DURATION => self.sweep_duration = t.as_f64(),
                StatusType::SWEEP_PERIOD => self.sweep_period = t.as_f64(),
                StatusType::SWEEP_START => self.sweep_start = t.as_f64(),
                StatusType::FILTER_DROPS => self.filter_drops = t.as_i32(),
                StatusType::TP1 => self.tp1 = t.as_f32(),
                StatusType::TP2 => self.tp2 = t.as_f32(),
                StatusType::LOCK => self.lock = t.as_bool(),
                StatusType::SETOPTS => self.options |= t.as_u64(),
                StatusType::CLEAROPTS => self.options &= !t.as_u64(),
                StatusType::OUTPUT_ERRORS => self.output_errors = t.as_u64(),
                StatusType::MAXDELAY => self.maxdelay = t.as_i32(),
                StatusType::NOISE_DENSITY => self.n0 = dB2power(t.as_f32()),
                StatusType::DEMOD_TYPE => self.demod_type = DemodType::from_i32(t.as_i32()),
                StatusType::PRESET => {
                    if let Some(s) = t.as_str() {
                        self.preset = s.to_string();
                    }
                }
                StatusType::KAISER_BETA => self.kaiser_beta = t.as_f32(),
                StatusType::LOW_EDGE => self.filter_low = t.as_f32(),
                StatusType::HIGH_EDGE => self.filter_high = t.as_f32(),
                StatusType::OUTPUT_SAMPRATE => self.output_samprate = t.as_i32(),
                StatusType::BASEBAND_POWER => self.bb_power = dB2power(t.as_f32()),
                StatusType::OUTPUT_CHANNELS => self.output_channels = t.as_i32(),
                StatusType::PLL_ENABLE => self.pll_enable = t.as_bool(),
                StatusType::PLL_LOCK => self.pll_lock = t.as_bool(),
                StatusType::PLL_SQUARE => self.pll_square = t.as_bool(),
                StatusType::PLL_PHASE => self.pll_phase = t.as_f32(),
                StatusType::PLL_BW => self.pll_bw = t.as_f32().abs(),
                StatusType::PLL_WRAPS => self.pll_wraps = t.as_i64(),
                StatusType::PLL_SNR => self.pll_snr = dB2power(t.as_f32()),
                StatusType::FREQ_OFFSET => self.foffset = t.as_f32(),
                StatusType::ENVELOPE => self.envelope = t.as_bool(),
                StatusType::AGC_ENABLE => self.agc = t.as_bool(),
                StatusType::AGC_HANGTIME => self.hangtime = t.as_f32(),
                StatusType::AGC_THRESHOLD => self.threshold = dB2voltage(-t.as_f32().abs()),
                StatusType::AGC_RECOVERY_RATE => self.recovery_rate = dB2voltage(t.as_f32().abs()),
                StatusType::GAIN => self.gain = dB2voltage(t.as_f32()),
                StatusType::HEADROOM => self.headroom = dB2voltage(-t.as_f32().abs()),
                StatusType::INDEPENDENT_SIDEBAND => self.independent_sideband = t.as_bool(),
                StatusType::FILTER2 => self.filter2 = t.as_i32(),
                StatusType::FILTER2_BLOCKSIZE => self.filter2_blocksize = t.as_i32(),
                StatusType::FILTER2_FIR_LENGTH => self.filter2_fir_length = t.as_i32(),
                StatusType::FILTER2_KAISER_BETA => self.filter2_kaiser_beta = t.as_f32(),
                StatusType::SNR_SQUELCH => self.squelch_enable = t.as_bool(),
                StatusType::SQUELCH_OPEN => self.squelch_open = dB2power(t.as_f32()),
                StatusType::SQUELCH_CLOSE => self.squelch_close = dB2power(t.as_f32()),
                StatusType::FM_SNR => self.fm_snr = dB2power(t.as_f32()),
                StatusType::PEAK_DEVIATION => self.peak_deviation = t.as_f32(),
                StatusType::PL_TONE => self.pl_tone = t.as_f32(),
                StatusType::PL_DEVIATION => self.pl_deviation = t.as_f32(),
                StatusType::DEEMPH_TC => self.deemphasis_tc = t.as_f32(),
                StatusType::DEEMPH_GAIN => self.deemphasis_gain = dB2voltage(t.as_f32()),
                StatusType::THRESH_EXTEND => self.threshold_extend = t.as_bool(),
                StatusType::OUTPUT_LEVEL => self.output_level = dB2power(t.as_f32()),
                StatusType::OUTPUT_SAMPLES => self.output_samples = t.as_u64(),
                StatusType::RTP_TIMESNAP => self.rtp_timesnap = t.as_u32(),
                StatusType::OUTPUT_DATA_PACKETS => self.data_packets = t.as_u64(),
                StatusType::OUTPUT_METADATA_PACKETS => self.metadata_packets = t.as_u64(),
                StatusType::STATUS_INTERVAL => self.status_interval = t.as_i32(),
                StatusType::OPUS_BIT_RATE => self.opus_bitrate = t.as_i32(),
                StatusType::OPUS_BANDWIDTH => self.opus_bandwidth = t.as_i32(),
                StatusType::OPUS_APPLICATION => self.opus_application = t.as_i32(),
                StatusType::OPUS_FEC => self.opus_fec = t.as_i32(),
                StatusType::OPUS_DTX => self.opus_dtx = t.as_bool(),
                StatusType::OUTPUT_TTL => self.output_ttl = t.as_i32(),
                StatusType::OUTPUT_DATA_DEST_SOCKET => self.output_dest = t.as_socket(),
                StatusType::OUTPUT_DATA_SOURCE_SOCKET => self.output_source = t.as_socket(),
                StatusType::OUTPUT_ENCODING => {
                    self.output_encoding =
                        Encoding::from_wire(t.as_i32()).unwrap_or(Encoding::NoEncoding)
                }
                StatusType::RTP_PT => self.rtp_pt = t.as_u8(),
                StatusType::WINDOW_TYPE => self.spectrum.window = WindowType::from_i32(t.as_i32()),
                StatusType::RESOLUTION_BW => self.spectrum.rbw = t.as_f32(),
                StatusType::BIN_COUNT => self.spectrum.bin_count = t.as_i32(),
                StatusType::CROSSOVER => self.spectrum.crossover = t.as_f32(),
                StatusType::SPECTRUM_SHAPE => self.spectrum.shape = t.as_f32(),
                StatusType::SPECTRUM_FFT_N => self.spectrum.fft_n = t.as_i32(),
                StatusType::NOISE_BW => self.spectrum.noise_bw = t.as_f32(),
                StatusType::SPECTRUM_AVG => self.spectrum.fft_avg = t.as_i32(),
                StatusType::SPECTRUM_OVERLAP => self.spectrum.overlap = t.as_f32(),
                StatusType::SPECTRUM_BASE => self.spectrum.base = t.as_f32(),
                StatusType::SPECTRUM_STEP => self.spectrum.step = t.as_f32(),
                StatusType::BIN_DATA => {
                    self.spectrum.bins.clear();
                    for c in t.value.chunks_exact(4) {
                        let bits = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
                        self.spectrum.bins.push(f32::from_bits(bits));
                    }
                }
                StatusType::BIN_BYTE_DATA => self.bin_bytes = t.value.to_vec(),
                _ => {}
            }
        }
    }
}

/// Decode a full status packet (including leading packet-type byte).
pub fn decode_status(
    packet: &[u8],
    frontend: &mut FrontendStatus,
    channel: &mut ChannelStatus,
) -> crate::Result<()> {
    let Some(first) = packet.first() else {
        return Ok(());
    };
    let tlvs = if PacketType::from_u8(*first).is_some() {
        TlvIter::new(&packet[1..])
    } else {
        TlvIter::new(packet)
    };
    channel.apply(frontend, tlvs);
    Ok(())
}

/// Encode a front end status beacon (channel = None).
pub fn encode_frontend_status(frontend: &FrontendStatus) -> Vec<u8> {
    let mut e = Encoder::with_capacity(512);
    e.buf.push(PacketType::Status as u8);
    e.int32(StatusType::OUTPUT_SSRC, 0);
    if !frontend.description.is_empty() {
        e.string(StatusType::DESCRIPTION, &frontend.description);
    }
    e.int64(StatusType::GPS_TIME, gps_time_ns());
    e.int32(StatusType::INPUT_SAMPRATE, frontend.samprate.round() as u32);
    e.boolean(StatusType::FE_ISREAL, frontend.isreal);
    e.double(StatusType::CALIBRATE, frontend.calibrate);
    if frontend.rf_gain.is_finite() {
        e.float(StatusType::RF_GAIN, frontend.rf_gain);
    }
    e.double(StatusType::FIRST_LO_FREQUENCY, frontend.frequency);
    if frontend.rf_atten.is_finite() {
        e.float(StatusType::RF_ATTEN, frontend.rf_atten);
    }
    if frontend.rf_level_cal.is_finite() {
        e.float(StatusType::RF_LEVEL_CAL, frontend.rf_level_cal);
    }
    e.boolean(StatusType::RF_AGC, frontend.rf_agc);
    if frontend.gain_error.is_finite() {
        e.float(StatusType::IQ_IMBALANCE, power2dB(frontend.gain_error));
    }
    if frontend.phase_error.is_finite() {
        e.float(StatusType::IQ_PHASE, frontend.phase_error);
    }
    if frontend.lna_gain != 0 || frontend.mixer_gain != 0 || frontend.if_gain != 0 {
        e.int32(StatusType::LNA_GAIN, frontend.lna_gain as u32);
        e.int32(StatusType::MIXER_GAIN, frontend.mixer_gain as u32);
        e.int32(StatusType::IF_GAIN, frontend.if_gain as u32);
    }
    e.float(StatusType::FE_LOW_EDGE, frontend.min_if);
    e.float(StatusType::FE_HIGH_EDGE, frontend.max_if);
    e.int32(
        StatusType::AD_BITS_PER_SAMPLE,
        frontend.bitspersample as u32,
    );
    e.int32(
        StatusType::FILTER_BLOCKSIZE,
        frontend.filter_blocksize as u32,
    );
    e.int32(
        StatusType::FILTER_FIR_LENGTH,
        frontend.filter_fir_length as u32,
    );
    if frontend.if_power.is_finite() {
        e.float(StatusType::IF_POWER, power2dB(frontend.if_power));
    }
    e.int64(StatusType::AD_OVER, frontend.overranges);
    if frontend.overranges != 0 {
        e.int64(StatusType::SAMPLES_SINCE_OVER, frontend.samp_since_over);
    }
    if let Some(sa) = frontend.metadata_dest {
        e.socket(StatusType::STATUS_DEST_SOCKET, &sa);
    }
    e.eol();
    e.finish()
}

/// Encode a channel status beacon.
pub fn encode_channel_status(frontend: &FrontendStatus, ch: &ChannelStatus) -> Vec<u8> {
    let mut e = Encoder::with_capacity(2048);
    e.buf.push(PacketType::Status as u8);
    e.int32(StatusType::OUTPUT_SSRC, ch.ssrc);
    if !frontend.description.is_empty() {
        e.string(StatusType::DESCRIPTION, &frontend.description);
    }
    e.int64(StatusType::GPS_TIME, gps_time_ns());
    e.int32(StatusType::INPUT_SAMPRATE, frontend.samprate.round() as u32);
    e.boolean(StatusType::FE_ISREAL, frontend.isreal);
    e.double(StatusType::CALIBRATE, frontend.calibrate);
    if frontend.rf_gain.is_finite() {
        e.float(StatusType::RF_GAIN, frontend.rf_gain);
    }
    e.double(StatusType::FIRST_LO_FREQUENCY, frontend.frequency);
    if frontend.rf_atten.is_finite() {
        e.float(StatusType::RF_ATTEN, frontend.rf_atten);
    }
    if frontend.rf_level_cal.is_finite() {
        e.float(StatusType::RF_LEVEL_CAL, frontend.rf_level_cal);
    }
    e.boolean(StatusType::RF_AGC, frontend.rf_agc);
    if frontend.gain_error.is_finite() {
        e.float(StatusType::IQ_IMBALANCE, power2dB(frontend.gain_error));
    }
    if frontend.phase_error.is_finite() {
        e.float(StatusType::IQ_PHASE, frontend.phase_error);
    }
    if frontend.lna_gain != 0 || frontend.mixer_gain != 0 || frontend.if_gain != 0 {
        e.int32(StatusType::LNA_GAIN, frontend.lna_gain as u32);
        e.int32(StatusType::MIXER_GAIN, frontend.mixer_gain as u32);
        e.int32(StatusType::IF_GAIN, frontend.if_gain as u32);
    }
    e.float(StatusType::FE_LOW_EDGE, frontend.min_if);
    e.float(StatusType::FE_HIGH_EDGE, frontend.max_if);
    e.int32(
        StatusType::AD_BITS_PER_SAMPLE,
        frontend.bitspersample as u32,
    );
    e.int32(
        StatusType::FILTER_BLOCKSIZE,
        frontend.filter_blocksize as u32,
    );
    e.int32(
        StatusType::FILTER_FIR_LENGTH,
        frontend.filter_fir_length as u32,
    );
    if frontend.if_power.is_finite() {
        e.float(StatusType::IF_POWER, power2dB(frontend.if_power));
    }
    e.int64(StatusType::AD_OVER, frontend.overranges);
    if frontend.overranges != 0 {
        e.int64(StatusType::SAMPLES_SINCE_OVER, frontend.samp_since_over);
    }
    if let Some(sa) = frontend.metadata_dest {
        e.socket(StatusType::STATUS_DEST_SOCKET, &sa);
    }

    e.int64(StatusType::COMMAND_TAG, ch.tag);
    e.int64(StatusType::CMD_CNT, ch.packets_in);
    e.int32(StatusType::LIFETIME, ch.lifetime as u32);
    e.int64(StatusType::INPUT_SAMPLES, ch.input_samples);
    e.double(StatusType::RADIO_FREQUENCY, ch.tune_freq);
    e.double(StatusType::SECOND_LO_FREQUENCY, ch.second_lo);
    e.int32(StatusType::FILTER_DROPS, ch.filter_drops as u32);
    if ch.n0.is_finite() && ch.n0 > 0.0 {
        e.float(StatusType::NOISE_DENSITY, power2dB(ch.n0));
    }
    e.byte(StatusType::DEMOD_TYPE, ch.demod_type as i32 as u8);
    if !ch.preset.is_empty() {
        e.string(StatusType::PRESET, &ch.preset);
    }
    e.float(StatusType::KAISER_BETA, ch.kaiser_beta);
    e.float(StatusType::LOW_EDGE, ch.filter_low);
    e.float(StatusType::HIGH_EDGE, ch.filter_high);
    e.int32(StatusType::OUTPUT_SAMPRATE, ch.output_samprate as u32);
    e.float(StatusType::BASEBAND_POWER, power2dB(ch.bb_power));
    e.int32(StatusType::OUTPUT_CHANNELS, ch.output_channels as u32);

    match ch.demod_type {
        DemodType::Linear => {
            e.boolean(StatusType::PLL_ENABLE, ch.pll_enable);
            if ch.pll_enable {
                e.float(StatusType::FREQ_OFFSET, ch.foffset);
                e.boolean(StatusType::PLL_LOCK, ch.pll_lock);
                e.boolean(StatusType::PLL_SQUARE, ch.pll_square);
                e.float(StatusType::PLL_PHASE, ch.pll_phase);
                e.float(StatusType::PLL_BW, ch.pll_bw);
                e.int64(StatusType::PLL_WRAPS, ch.pll_wraps as u64);
                e.float(StatusType::PLL_SNR, power2dB(ch.pll_snr));
            }
            e.boolean(StatusType::ENVELOPE, ch.envelope);
            e.double(StatusType::SHIFT_FREQUENCY, ch.shift);
            e.boolean(StatusType::AGC_ENABLE, ch.agc);
            if ch.agc {
                e.float(StatusType::AGC_HANGTIME, ch.hangtime);
                e.float(StatusType::AGC_THRESHOLD, voltage2dB(ch.threshold));
                e.float(StatusType::AGC_RECOVERY_RATE, voltage2dB(ch.recovery_rate));
            }
            e.boolean(StatusType::INDEPENDENT_SIDEBAND, ch.independent_sideband);
            e.float(StatusType::GAIN, voltage2dB(ch.gain));
        }
        DemodType::Fm => {
            if ch.pl_tone != 0.0 {
                e.float(StatusType::PL_TONE, ch.pl_tone);
                e.float(StatusType::PL_DEVIATION, ch.pl_deviation);
            }
            e.float(StatusType::FREQ_OFFSET, ch.foffset);
            e.boolean(StatusType::THRESH_EXTEND, ch.threshold_extend);
            e.float(StatusType::PEAK_DEVIATION, ch.peak_deviation);
            e.float(StatusType::DEEMPH_TC, ch.deemphasis_tc);
            e.float(StatusType::DEEMPH_GAIN, voltage2dB(ch.deemphasis_gain));
            e.float(StatusType::FM_SNR, power2dB(ch.fm_snr));
            e.boolean(StatusType::PLL_ENABLE, ch.pll_enable);
        }
        DemodType::Wfm => {
            e.float(StatusType::FREQ_OFFSET, ch.foffset);
            e.boolean(StatusType::THRESH_EXTEND, ch.threshold_extend);
            e.float(StatusType::PEAK_DEVIATION, ch.peak_deviation);
            e.float(StatusType::DEEMPH_TC, ch.deemphasis_tc);
            e.float(StatusType::DEEMPH_GAIN, voltage2dB(ch.deemphasis_gain));
            e.float(StatusType::FM_SNR, power2dB(ch.fm_snr));
        }
        DemodType::Spectrum | DemodType::Spectrum2 => {
            e.int(StatusType::WINDOW_TYPE, ch.spectrum.window as i32 as i64);
            e.float(StatusType::RESOLUTION_BW, ch.spectrum.rbw);
            e.int32(StatusType::BIN_COUNT, ch.spectrum.bin_count as u32);
            e.float(StatusType::CROSSOVER, ch.spectrum.crossover);
            if matches!(
                ch.spectrum.window,
                WindowType::Gaussian | WindowType::Kaiser
            ) {
                e.float(StatusType::SPECTRUM_SHAPE, ch.spectrum.shape);
            }
            e.int32(StatusType::SPECTRUM_FFT_N, ch.spectrum.fft_n as u32);
            e.float(StatusType::NOISE_BW, ch.spectrum.noise_bw);
            e.int32(StatusType::SPECTRUM_AVG, ch.spectrum.fft_avg as u32);
            e.float(StatusType::SPECTRUM_OVERLAP, ch.spectrum.overlap);
            if ch.demod_type == DemodType::Spectrum {
                e.vector(StatusType::BIN_DATA, &ch.spectrum.bins);
            } else if !ch.bin_bytes.is_empty() {
                e.float(StatusType::SPECTRUM_BASE, ch.spectrum.base);
                e.float(StatusType::SPECTRUM_STEP, ch.spectrum.step);
                e.raw(StatusType::BIN_BYTE_DATA, &ch.bin_bytes);
            }
        }
        _ => {}
    }

    if ch.demod_type != DemodType::Spectrum && ch.demod_type != DemodType::Spectrum2 {
        e.boolean(StatusType::SNR_SQUELCH, ch.squelch_enable);
        e.float(StatusType::SQUELCH_OPEN, power2dB(ch.squelch_open));
        e.float(StatusType::SQUELCH_CLOSE, power2dB(ch.squelch_close));
        e.int32(StatusType::RTP_TIMESNAP, ch.rtp_timesnap);
        e.int64(StatusType::OUTPUT_DATA_PACKETS, ch.data_packets);
        e.int(StatusType::FILTER2, ch.filter2 as i64);
        if ch.filter2 != 0 {
            e.int(StatusType::FILTER2_BLOCKSIZE, ch.filter2_blocksize as i64);
            e.int(StatusType::FILTER2_FIR_LENGTH, ch.filter2_fir_length as i64);
            e.float(StatusType::FILTER2_KAISER_BETA, ch.filter2_kaiser_beta);
        }
        e.float(StatusType::OUTPUT_LEVEL, power2dB(ch.output_level));
        e.int64(StatusType::OUTPUT_SAMPLES, ch.output_samples);
        if matches!(ch.output_encoding, Encoding::Opus | Encoding::OpusVoip) {
            e.int(StatusType::OPUS_BIT_RATE, ch.opus_bitrate as i64);
            e.int(StatusType::OPUS_BANDWIDTH, ch.opus_bandwidth as i64);
            e.int(StatusType::OPUS_APPLICATION, ch.opus_application as i64);
            e.int(StatusType::OPUS_FEC, ch.opus_fec as i64);
            e.boolean(StatusType::OPUS_DTX, ch.opus_dtx);
        }
        e.float(StatusType::HEADROOM, voltage2dB(ch.headroom));
        if ch.sweep_rate != 0.0 {
            e.double(StatusType::SWEEP_RATE, ch.sweep_rate);
        }
        if ch.sweep_duration != 0.0 {
            e.double(StatusType::SWEEP_DURATION, ch.sweep_duration);
        }
        if ch.sweep_period != 0.0 {
            e.double(StatusType::SWEEP_PERIOD, ch.sweep_period);
        }
        if ch.sweep_start != 0.0 {
            e.double(StatusType::SWEEP_START, ch.sweep_start);
        }
        if let Some(sa) = ch.output_source {
            e.socket(StatusType::OUTPUT_DATA_SOURCE_SOCKET, &sa);
        }
        if let Some(sa) = ch.output_dest {
            e.socket(StatusType::OUTPUT_DATA_DEST_SOCKET, &sa);
        }
        // modes.c always writes these, even when zero.
        e.int32(StatusType::OUTPUT_TTL, ch.output_ttl as u32);
        e.int32(StatusType::RTP_PT, ch.rtp_pt as u32);
        e.int32(StatusType::STATUS_INTERVAL, ch.status_interval as u32);
        e.int32(
            StatusType::OUTPUT_ENCODING,
            ch.output_encoding as i32 as u32,
        );
        e.int32(StatusType::MAXDELAY, ch.maxdelay as u32);
    }
    // C sends these after the mode-specific section, even for spectrum.
    e.int64(StatusType::OUTPUT_METADATA_PACKETS, ch.metadata_packets);
    if ch.tp1.is_finite() {
        e.float(StatusType::TP1, ch.tp1);
    }
    if ch.tp2.is_finite() {
        e.float(StatusType::TP2, ch.tp2);
    }
    e.int64(StatusType::SETOPTS, ch.options);
    e.int64(StatusType::OUTPUT_ERRORS, ch.output_errors);
    e.eol();
    e.finish()
}

/// Human-readable one-line summary used by `metadump` and logs.
pub fn summarize(frontend: &FrontendStatus, ch: &ChannelStatus) -> String {
    format!(
        "{} ssrc={:08x} {:.6} MHz {} bw={:.1}..{:.1} Hz out={} Hz {}",
        frontend.description,
        ch.ssrc,
        ch.tune_freq / 1e6,
        ch.demod_type.name(),
        ch.filter_low,
        ch.filter_high,
        ch.output_samprate,
        ch.output_encoding.name(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_compression() {
        let mut e = Encoder::new();
        e.int64(StatusType::RADIO_FREQUENCY, 0);
        e.int64(StatusType::LIFETIME, 1);
        e.int64(StatusType::INPUT_SAMPLES, 0x0102_0304);
        assert_eq!(e.buf[0], StatusType::RADIO_FREQUENCY as u8);
        assert_eq!(e.buf[1], 0);
        let v: Vec<_> = TlvIter::new(&e.buf).collect();
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].as_u64(), 1);
        assert_eq!(v[2].as_u64(), 0x0102_0304);
    }

    #[test]
    fn string_and_vector() {
        let mut e = Encoder::new();
        let long = "x".repeat(300);
        e.string(StatusType::DESCRIPTION, &long);
        e.vector(StatusType::BIN_DATA, &[1.0, -2.5]);
        let v: Vec<_> = TlvIter::new(&e.buf).collect();
        assert_eq!(v[0].as_str().unwrap(), long);
        assert_eq!(v[1].value.len(), 8);
    }

    #[test]
    fn socket_roundtrip() {
        let sa: SocketAddr = "239.1.2.3:5004".parse().unwrap();
        let mut e = Encoder::new();
        e.socket(StatusType::OUTPUT_DATA_DEST_SOCKET, &sa);
        let t = TlvIter::new(&e.buf).next().unwrap();
        assert_eq!(t.as_socket(), Some(sa));
    }

    #[test]
    fn status_roundtrip() {
        let mut f = FrontendStatus::default();
        f.description = "test".into();
        f.samprate = 2_400_000.0;
        f.frequency = 100_000_000.0;
        f.min_if = -1_200_000.0;
        f.max_if = 1_200_000.0;
        f.filter_blocksize = 48000;
        f.filter_fir_length = 12000;
        f.bitspersample = 16;
        let mut c = ChannelStatus {
            ssrc: 0x1234_5678,
            tune_freq: 100_100_000.0,
            demod_type: DemodType::Fm,
            filter_low: -5000.0,
            filter_high: 5000.0,
            output_samprate: 24000,
            kaiser_beta: 11.0,
            peak_deviation: 5000.0,
            ..Default::default()
        };
        c.fm_snr = 10.0;
        let bytes = encode_channel_status(&f, &c);
        let mut f2 = FrontendStatus::default();
        let mut c2 = ChannelStatus::default();
        decode_status(&bytes, &mut f2, &mut c2).unwrap();
        assert_eq!(c2.ssrc, 0x1234_5678);
        assert_eq!(c2.demod_type, DemodType::Fm);
        assert!((c2.tune_freq - 100_100_000.0).abs() < 0.01);
        assert!((f2.frequency - 100_000_000.0).abs() < 0.01);
    }

    #[test]
    fn status_covers_tail_fields() {
        let f = FrontendStatus::default();
        let c = ChannelStatus {
            ssrc: 1,
            maxdelay: 3,
            output_ttl: 0,
            output_errors: 17,
            options: 0x42,
            tp1: 1.5,
            tp2: -2.25,
            ..Default::default()
        };
        let bytes = encode_channel_status(&f, &c);
        let types: Vec<u8> = TlvIter::new(&bytes[1..]).map(|t| t.ty).collect();
        // C always emits MAXDELAY and OUTPUT_TTL, even for a zero TTL.
        assert!(types.contains(&(StatusType::MAXDELAY as u8)));
        assert!(types.contains(&(StatusType::OUTPUT_TTL as u8)));
        assert!(types.contains(&(StatusType::SETOPTS as u8)));
        assert!(types.contains(&(StatusType::OUTPUT_ERRORS as u8)));
        assert!(types.contains(&(StatusType::TP1 as u8)));
        assert!(types.contains(&(StatusType::TP2 as u8)));

        let mut c2 = ChannelStatus::default();
        decode_status(&bytes, &mut FrontendStatus::default(), &mut c2).unwrap();
        assert_eq!(c2.maxdelay, 3);
        assert_eq!(c2.output_errors, 17);
        assert_eq!(c2.options, 0x42);
        assert_eq!(c2.tp1, 1.5);
        assert_eq!(c2.tp2, -2.25);
    }

    #[test]
    fn test_points_omitted_when_unset() {
        let f = FrontendStatus::default();
        let bytes = encode_channel_status(&f, &ChannelStatus::default());
        let types: Vec<u8> = TlvIter::new(&bytes[1..]).map(|t| t.ty).collect();
        assert!(!types.contains(&(StatusType::TP1 as u8)));
        assert!(!types.contains(&(StatusType::TP2 as u8)));
    }

    #[test]
    fn setopts_and_clearopts_decode() {
        let mut e = Encoder::new();
        e.buf.push(PacketType::Status as u8);
        e.int64(StatusType::SETOPTS, 0b0101);
        e.int64(StatusType::CLEAROPTS, 0b0001);
        e.eol();
        let mut c = ChannelStatus {
            options: 0b1000,
            ..Default::default()
        };
        decode_status(&e.finish(), &mut FrontendStatus::default(), &mut c).unwrap();
        assert_eq!(c.options, 0b1100);
    }

    #[test]
    fn float_decoder_accepts_wider_double_values() {
        // radio_status.c's decode_float() casts a value longer than four
        // bytes as a double rather than truncating its mantissa.
        let value = 1234.5f64.to_bits().to_be_bytes();
        let tlv = Tlv {
            ty: StatusType::RESOLUTION_BW as u8,
            value: &value,
        };
        assert!((tlv.as_f32() - 1234.5).abs() < 1e-3);
    }

    #[test]
    fn overrange_counters_round_trip() {
        let mut f = FrontendStatus::default();
        f.if_power = 0.25;
        f.if_power_max = 0.5;
        f.overranges = 7;
        f.samp_since_over = 12_345;
        let bytes = encode_frontend_status(&f);
        let types: Vec<u8> = TlvIter::new(&bytes[1..]).map(|t| t.ty).collect();
        assert!(types.contains(&(StatusType::AD_OVER as u8)));
        assert!(types.contains(&(StatusType::SAMPLES_SINCE_OVER as u8)));
        // IF_POWER stays A/D-referenced; there is no wire field for the peak.
        let mut f2 = FrontendStatus::default();
        decode_status(&bytes, &mut f2, &mut ChannelStatus::default()).unwrap();
        assert_eq!(f2.overranges, 7);
        assert_eq!(f2.samp_since_over, 12_345);
        assert!((f2.if_power - 0.25).abs() < 1e-6);
        // if_power_max is internal state, so a decoded status leaves it unset.
        assert!(f2.if_power_max.is_nan());
        assert_eq!(
            TlvIter::new(&bytes[1..])
                .filter(|t| t.ty == StatusType::SAMPLES_SINCE_OVER as u8)
                .count(),
            1
        );
    }

    #[test]
    fn samples_since_over_is_omitted_without_overranges() {
        // radio_status.c only sends SAMPLES_SINCE_OVER once an overrange has
        // been counted.
        let f = FrontendStatus::default();
        let bytes = encode_frontend_status(&f);
        let types: Vec<u8> = TlvIter::new(&bytes[1..]).map(|t| t.ty).collect();
        assert!(!types.contains(&(StatusType::SAMPLES_SINCE_OVER as u8)));
    }
}
