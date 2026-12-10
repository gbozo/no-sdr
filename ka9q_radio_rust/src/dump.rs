//! `metadump`-style status/TLV formatting.
//!
//! The C tool's `dump.c` prints each TLV as ` [type] description` (or one per
//! line with `-n`), using `%'` conversions for locale-aware digit grouping.
//! Rust's formatting machinery has no equivalent, so this module provides a
//! small, testable approximation of the common glibc locales.

use std::env;

use crate::dsp::window::WindowType;
use crate::record::c_encoding_string;
use crate::rtp::{opus_bandwidth_name, Encoding};
use crate::status::{DemodType, StatusType, Tlv, TlvIter};
use crate::util::power2dB;
use crate::{GPS_EPOCH_UNIX, GPS_UTC_OFFSET};

/// Digit grouping and decimal separator for `%'`-style conversions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberFormat {
    /// Thousands separator, or an empty string to disable grouping.
    pub thousands: String,
    pub decimal: char,
}

impl Default for NumberFormat {
    fn default() -> Self {
        Self::for_locale("en_US.UTF-8")
    }
}

impl NumberFormat {
    /// Approximate the glibc `LC_NUMERIC` conventions for a locale name.
    ///
    /// glibc's full locale data is much richer than this table; the common
    /// cases (English/comma, German-style dot, French/Russian-style space)
    /// are covered.  Unknown locales fall back to the C/English convention.
    pub fn for_locale(name: &str) -> Self {
        let base = name.split(['.', '@']).next().unwrap_or(name);
        let lower = base.to_ascii_lowercase();
        if lower == "c" || lower == "posix" || lower.is_empty() {
            return Self {
                thousands: String::new(),
                decimal: '.',
            };
        }
        let (lang, country) = match lower.split_once('_') {
            Some((l, c)) => (l, c),
            None => (lower.as_str(), ""),
        };
        if country == "ch" {
            // Swiss locales group with an apostrophe.
            return Self {
                thousands: "\u{2019}".into(),
                decimal: '.',
            };
        }
        if matches!(
            lang,
            "de" | "es" | "it" | "pt" | "nl" | "da" | "nb" | "nn" | "el" | "tr" | "id" | "vi"
        ) {
            return Self {
                thousands: ".".into(),
                decimal: ',',
            };
        }
        if matches!(
            lang,
            "fr" | "ru"
                | "sv"
                | "fi"
                | "pl"
                | "cs"
                | "sk"
                | "hu"
                | "uk"
                | "bg"
                | "hr"
                | "sr"
                | "sl"
                | "lt"
                | "lv"
                | "et"
                | "ro"
                | "be"
                | "mk"
                | "kk"
        ) {
            // Modern glibc uses a narrow no-break space for these locales.
            return Self {
                thousands: "\u{202f}".into(),
                decimal: ',',
            };
        }
        Self {
            thousands: ",".into(),
            decimal: '.',
        }
    }

    /// Honour an explicit `--locale` argument first, then `LC_ALL`,
    /// `LC_NUMERIC` and `LANG`, matching the C tool's `setlocale()` choice
    /// (which defaults to `en_US.UTF-8`).
    pub fn from_env(arg: Option<&str>) -> Self {
        let name = arg
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| env::var("LC_ALL").ok().filter(|s| !s.is_empty()))
            .or_else(|| env::var("LC_NUMERIC").ok().filter(|s| !s.is_empty()))
            .or_else(|| env::var("LANG").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "en_US.UTF-8".into());
        Self::for_locale(&name)
    }

    fn group_digits(&self, digits: &str) -> String {
        if self.thousands.is_empty() || digits.len() <= 3 {
            return digits.to_string();
        }
        let mut out = String::with_capacity(digits.len() + digits.len() / 3 * 2);
        let n = digits.len();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (n - i) % 3 == 0 {
                out.push_str(&self.thousands);
            }
            out.push(ch);
        }
        out
    }

    /// Group the integer part of an already-formatted decimal string.
    fn localize(&self, raw: &str, plus: bool) -> String {
        self.localize_inner(raw, plus, true)
    }

    /// Localize only the decimal separator, leaving the integer part
    /// ungrouped.  C's plain `%lf` conversions behave this way.
    fn localize_plain(&self, raw: &str, plus: bool) -> String {
        self.localize_inner(raw, plus, false)
    }

    fn localize_inner(&self, raw: &str, plus: bool, group: bool) -> String {
        let (sign, rest) = match raw.strip_prefix('-') {
            Some(r) => ("-", r),
            None => ("", raw),
        };
        let (int_part, frac_part) = match rest.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (rest, None),
        };
        let mut out = String::new();
        if sign.is_empty() && plus {
            out.push('+');
        }
        out.push_str(sign);
        if group {
            out.push_str(&self.group_digits(int_part));
        } else {
            out.push_str(int_part);
        }
        if let Some(frac) = frac_part {
            out.push(self.decimal);
            out.push_str(frac);
        }
        out
    }

    /// `%[+]'.NF` style fixed-point formatting.
    pub fn fixed(&self, value: f64, decimals: usize, plus: bool) -> String {
        if value.is_nan() {
            return if plus { "+nan".into() } else { "nan".into() };
        }
        if value.is_infinite() {
            let word = if value.is_sign_negative() {
                "-inf"
            } else if plus {
                "+inf"
            } else {
                "inf"
            };
            return word.into();
        }
        let raw = format!("{:.*}", decimals, value);
        self.localize(&raw, plus && !raw.starts_with('-'))
    }

    /// `%[+] .NF` fixed-point formatting without thousands grouping but with
    /// the locale's decimal separator.
    pub fn decimal(&self, value: f64, decimals: usize, plus: bool) -> String {
        if value.is_nan() {
            return if plus { "+nan".into() } else { "nan".into() };
        }
        if value.is_infinite() {
            let word = if value.is_sign_negative() {
                "-inf"
            } else if plus {
                "+inf"
            } else {
                "inf"
            };
            return word.into();
        }
        let raw = format!("{:.*}", decimals, value);
        self.localize_plain(&raw, plus && !raw.starts_with('-'))
    }

    /// `%'.Nlg` style general formatting (C `%g`: precision significant
    /// digits, trailing zeros removed, scientific notation outside
    /// `1e-4 .. 10^precision`).
    pub fn general(&self, value: f64, precision: usize) -> String {
        self.general_inner(value, precision, true)
    }

    /// `%.Nlg` general formatting without thousands grouping.
    pub fn general_plain(&self, value: f64, precision: usize) -> String {
        self.general_inner(value, precision, false)
    }

    fn general_inner(&self, value: f64, precision: usize, group: bool) -> String {
        if value.is_nan() {
            return "nan".into();
        }
        if value.is_infinite() {
            return if value.is_sign_negative() {
                "-inf".into()
            } else {
                "inf".into()
            };
        }
        let p = precision.max(1);
        if value == 0.0 {
            return "0".into();
        }
        let exp = value.abs().log10().floor() as i32;
        if exp < -4 || exp >= p as i32 {
            let mantissa = format!("{:.*e}", p - 1, value);
            let (m, e) = mantissa.split_once('e').unwrap_or((&mantissa, "0"));
            let m = if m.contains('.') {
                m.trim_end_matches('0').trim_end_matches('.')
            } else {
                m
            };
            let e: i32 = e.parse().unwrap_or(0);
            let sign = if e < 0 { '-' } else { '+' };
            let mant = if group {
                self.localize(m, false)
            } else {
                self.localize_plain(m, false)
            };
            return format!("{mant}e{sign}{:02}", e.abs());
        }
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, value);
        let s = if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        };
        self.localize_inner(&s, false, group)
    }

    /// Group an unsigned integer (`%'u`, `%'llu`).
    pub fn uint(&self, value: u64) -> String {
        self.group_digits(&value.to_string())
    }

    /// Group a signed integer (`%'d`, `%'lld`).
    pub fn int(&self, value: i64) -> String {
        let sign = if value < 0 { "-" } else { "" };
        format!(
            "{sign}{}",
            self.group_digits(&value.unsigned_abs().to_string())
        )
    }
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

fn enable(b: bool) -> &'static str {
    if b {
        "enable"
    } else {
        "disable"
    }
}

fn enabled(b: bool) -> &'static str {
    if b {
        "enabled"
    } else {
        "disabled"
    }
}

fn window_name(x: i32) -> &'static str {
    match WindowType::from_i32(x) {
        WindowType::Kaiser => "Kaiser",
        WindowType::Rect => "rect",
        WindowType::Blackman => "Blackman",
        WindowType::ExactBlackman => "exact Blackman",
        WindowType::Gaussian => "Gaussian",
        WindowType::Hann => "Hann",
        WindowType::Hamming => "Hamming",
        _ => "unknown",
    }
}

fn demod_name(x: i32) -> &'static str {
    match DemodType::from_i32(x) {
        DemodType::Linear => "(linear)",
        DemodType::Fm => "(FM)",
        DemodType::Wfm => "(wide FM)",
        DemodType::Spectrum => "(spectrum)",
        DemodType::Spectrum2 => "(spectrum v2)",
        _ => "(unknown)",
    }
}

fn socket_or_default(t: &Tlv<'_>) -> String {
    t.as_socket()
        .map(|s| s.to_string())
        .unwrap_or_else(|| default_value(t))
}

fn default_value(t: &Tlv<'_>) -> String {
    if t.value.len() <= 8 {
        format!("{} ({} bytes)", t.as_u64(), t.value.len())
    } else {
        format!("{} bytes", t.value.len())
    }
}

/// Format one TLV's description (without the `[type]` prefix).
pub fn format_tlv(ty_code: u8, t: &Tlv<'_>, nf: &NumberFormat) -> String {
    let Some(ty) = StatusType::from_u8(ty_code) else {
        return format!("unknown type {ty_code} length {}", t.value.len());
    };
    use StatusType::*;
    match ty {
        EOL => String::new(),
        COMMAND_TAG => format!("cmd tag {:08x}", t.as_u32()),
        CMD_CNT => format!("commands {}", nf.uint(t.as_u64())),
        GPS_TIME => format_gps_time(t.as_i64()),
        DESCRIPTION => t.as_string_lossy().into_owned(),
        RTP_TIMESNAP => format!("RTP time snap {}", nf.uint(t.as_u32() as u64)),
        STATUS_DEST_SOCKET => format!("status dest {}", socket_or_default(t)),
        INPUT_SAMPRATE => format!("in samprate {} Hz", nf.uint(t.as_u64())),
        INPUT_SAMPLES => format!("in samples {}", nf.uint(t.as_u64())),
        OUTPUT_DATA_SOURCE_SOCKET => format!("data src {}", socket_or_default(t)),
        OUTPUT_DATA_DEST_SOCKET => format!("data dst {}", socket_or_default(t)),
        OUTPUT_SSRC => format!("SSRC {}", nf.uint(t.as_u32() as u64)),
        OUTPUT_TTL => format!("TTL {}", nf.uint(t.as_u8() as u64)),
        OUTPUT_SAMPRATE => format!("samprate {} Hz", nf.uint(t.as_u32() as u64)),
        OUTPUT_METADATA_PACKETS => format!("metadata pkts {}", nf.uint(t.as_u64())),
        OUTPUT_DATA_PACKETS => format!("data pkts {}", nf.uint(t.as_u64())),
        AD_OVER => format!("A/D overrange: {}", nf.uint(t.as_u64())),
        SAMPLES_SINCE_OVER => format!("Samples since A/D overrange: {}", nf.uint(t.as_u64())),
        LNA_GAIN => format!("lna gain {} dB", nf.int(t.as_i32() as i64)),
        MIXER_GAIN => format!("mixer gain {} dB", nf.int(t.as_i32() as i64)),
        IF_GAIN => format!("if gain {} dB", nf.int(t.as_i32() as i64)),
        DC_I_OFFSET => format!("DC I offset {}", nf.general_plain(t.as_f32() as f64, 6)),
        DC_Q_OFFSET => format!("DC Q offset {}", nf.general_plain(t.as_f32() as f64, 6)),
        IQ_IMBALANCE => format!("gain imbal {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        IQ_PHASE => format!(
            "phase imbal {} deg",
            nf.decimal(
                (180.0 / std::f64::consts::PI) * (t.as_f32() as f64).asin(),
                1,
                false
            )
        ),
        DIRECT_CONVERSION => format!("direct conv {}", yes_no(t.as_bool())),
        RADIO_FREQUENCY => format!("RF {} Hz", nf.fixed(t.as_f64(), 3, false)),
        FIRST_LO_FREQUENCY => format!("first LO {} Hz", nf.fixed(t.as_f64(), 3, false)),
        SECOND_LO_FREQUENCY => format!("second LO {} Hz", nf.fixed(t.as_f64(), 3, false)),
        SHIFT_FREQUENCY => format!("shift {} Hz", nf.fixed(t.as_f64(), 3, false)),
        LOW_EDGE => format!("filt low {} Hz", nf.general(t.as_f32() as f64, 6)),
        HIGH_EDGE => format!("filt high {} Hz", nf.general(t.as_f32() as f64, 6)),
        FE_LOW_EDGE => format!("fe filt low {} Hz", nf.general(t.as_f32() as f64, 6)),
        FE_HIGH_EDGE => format!("fe filt high {} Hz", nf.general(t.as_f32() as f64, 6)),
        FE_ISREAL => format!(
            "fe produces {} samples",
            if t.as_bool() { "real" } else { "complex" }
        ),
        WINDOW_TYPE => format!("fft window type {} {}", t.as_i32(), window_name(t.as_i32())),
        SPECTRUM_SHAPE => format!(
            "spectrum shape factor {}",
            nf.general_plain(t.as_f32() as f64, 6)
        ),
        KAISER_BETA => format!(
            "filter kaiser_beta {}",
            nf.general_plain(t.as_f32() as f64, 6)
        ),
        FILTER_BLOCKSIZE => format!("filter L {}", nf.uint(t.as_u32() as u64)),
        FILTER_FIR_LENGTH => format!("filter M {}", nf.uint(t.as_u32() as u64)),
        IF_POWER => format!("IF pwr {} dB", nf.fixed(t.as_f32() as f64, 1, false)),
        BASEBAND_POWER => format!(
            "baseband pwr {} dB",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        NOISE_DENSITY => format!("N0 {} dB/Hz", nf.fixed(t.as_f32() as f64, 1, false)),
        DEMOD_TYPE => format!("demod {} {}", t.as_i32(), demod_name(t.as_i32())),
        OUTPUT_CHANNELS => format!("out channels {}", nf.uint(t.as_u32() as u64)),
        INDEPENDENT_SIDEBAND => format!("ISB {}", on_off(t.as_bool())),
        THRESH_EXTEND => format!("Thr Extend {}", on_off(t.as_bool())),
        PLL_ENABLE => format!("PLL {}", enable(t.as_bool())),
        PLL_LOCK => format!("PLL {}", if t.as_bool() { "lock" } else { "unlock" }),
        PLL_SQUARE => format!("PLL square {}", on_off(t.as_bool())),
        PLL_PHASE => format!(
            "PLL phase {} deg",
            nf.general_plain((180.0 / std::f64::consts::PI) * (t.as_f32() as f64), 6)
        ),
        PLL_BW => format!("PLL loop BW {} Hz", nf.fixed(t.as_f32() as f64, 1, false)),
        PLL_WRAPS => format!("PLL phase wraps {}", nf.int(t.as_i64())),
        SNR_SQUELCH => format!("SNR squelch {}", on_off(t.as_bool())),
        ENVELOPE => format!("Env det {}", on_off(t.as_bool())),
        PLL_SNR => format!("PLL SNR {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        FM_SNR => format!("FM SNR {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        FREQ_OFFSET => format!("freq offset {} Hz", nf.general(t.as_f32() as f64, 6)),
        PEAK_DEVIATION => format!("peak FM dev {} Hz", nf.general(t.as_f32() as f64, 6)),
        PL_TONE => format!("PL tone freq {} Hz", nf.general(t.as_f32() as f64, 6)),
        PL_DEVIATION => format!("PL tone deviation {} Hz", nf.general(t.as_f32() as f64, 6)),
        AGC_ENABLE => format!("channel agc {}", enable(t.as_bool())),
        HEADROOM => format!("headroom {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        AGC_HANGTIME => format!("hangtime {} s", nf.general(t.as_f32() as f64, 6)),
        AGC_RECOVERY_RATE => format!(
            "recovery rate {} dB/s",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        AGC_THRESHOLD => format!("threshold {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        GAIN => format!("gain {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        OUTPUT_LEVEL => format!(
            "output level {} dBFS",
            nf.decimal(t.as_f32() as f64, 1, true)
        ),
        OUTPUT_SAMPLES => format!("output samp {}", nf.uint(t.as_u64())),
        FILTER_DROPS => format!("block drops {}", nf.uint(t.as_u32() as u64)),
        LOCK => format!("freq {}", if t.as_bool() { "locked" } else { "unlocked" }),
        TP1 => format!("TP1 {}", nf.fixed(t.as_f32() as f64, 1, false)),
        TP2 => format!("TP2 {}", nf.fixed(t.as_f32() as f64, 1, false)),
        AD_BITS_PER_SAMPLE => format!("A/D bits/sample {}", t.as_i32()),
        SQUELCH_OPEN => format!(
            "squelch open {} dB",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        SQUELCH_CLOSE => format!(
            "squelch close {} dB",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        PRESET => format!("preset {}", t.as_string_lossy()),
        DEEMPH_TC => format!(
            "demph tc {} us",
            nf.decimal(1.0e6 * t.as_f32() as f64, 1, false)
        ),
        DEEMPH_GAIN => format!("deemph gain {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        RESOLUTION_BW => format!(
            "resolution bw {} Hz",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        SPECTRUM_AVG => format!("fft avg {}", t.as_i32()),
        SPECTRUM_FFT_N => format!("fft N {}", t.as_i32()),
        BIN_COUNT => format!("bins {}", t.as_i32()),
        CROSSOVER => format!("crossover {}", nf.decimal(t.as_f32() as f64, 0, false)),
        SPECTRUM_OVERLAP => format!("fft overlap {}", nf.decimal(t.as_f32() as f64, 3, false)),
        RF_ATTEN => format!("rf atten {} dB", nf.decimal(t.as_f32() as f64, 1, false)),
        RF_GAIN => format!("rf gain {} dB", nf.decimal(t.as_f32() as f64, 1, true)),
        RF_LEVEL_CAL => format!(
            "rf level cal {} dBm",
            nf.decimal(t.as_f32() as f64, 1, true)
        ),
        RF_AGC => format!("rf agc {}", enabled(t.as_bool())),
        BIN_DATA => {
            let mut out = String::from("fft bins:");
            for c in t.value.chunks_exact(4) {
                let x = f32::from_be_bytes([c[0], c[1], c[2], c[3]]);
                out.push_str(&format!(" {:.0}", power2dB(x)));
            }
            out
        }
        RTP_PT => format!("RTP PT {}", t.as_i32()),
        STATUS_INTERVAL => format!("status interval {}", t.as_i32()),
        OUTPUT_ENCODING => {
            let code = t.as_i32();
            let name = Encoding::from_wire(code)
                .map(c_encoding_string)
                .unwrap_or("none");
            format!("encoding {code} ({name})")
        }
        SETOPTS => format!("setopts 0x{:x}", t.as_u64()),
        CLEAROPTS => format!("clearopts 0x{:x}", t.as_u64()),
        OPUS_BIT_RATE => format!("opus bitrate {} Hz", nf.uint(t.as_u32() as u64)),
        OPUS_DTX => format!("opus dtx {}", on_off(t.as_bool())),
        OPUS_APPLICATION => {
            let code = t.as_i32();
            let name = match code {
                2048 => "voip",
                2049 => "audio",
                2051 => "lowdelay",
                _ => "unknown",
            };
            format!("opus application ({code}) {name}")
        }
        OPUS_FEC => format!("opus fec {}%", t.as_u32()),
        OPUS_BANDWIDTH => {
            let code = t.as_i32();
            format!("opus bw {} ({code})", opus_bandwidth_name(code))
        }
        MAXDELAY => format!("maximum buffered pkts {}", t.as_i32()),
        FILTER2 => format!("filter2 blocks {}", t.as_i32()),
        FILTER2_BLOCKSIZE => format!("filter2 blocksize {}", t.as_i32()),
        FILTER2_FIR_LENGTH => format!("filter2 FIR length {}", t.as_i32()),
        FILTER2_KAISER_BETA => format!(
            "filter2 kaiser β {}",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        OUTPUT_ERRORS => format!("output errors {}", nf.uint(t.as_u64())),
        NOISE_BW => format!(
            "bin noise bw {} Hz",
            nf.decimal(t.as_f32() as f64, 1, false)
        ),
        LIFETIME => format!("lifetime {} frames", t.as_i32()),
        RDS_PI => format!("RDS PI {:04X}", t.as_u32()),
        RDS_PTY => format!(
            "RDS PTY {} ({})",
            t.as_u8(),
            crate::demod::rds::pty_name(t.as_u8())
        ),
        RDS_FLAGS => {
            let f = t.as_u8();
            format!(
                "RDS flags{}{}{}{}",
                if f & 0x01 != 0 { " TP" } else { "" },
                if f & 0x02 != 0 { " TA" } else { "" },
                if f & 0x04 != 0 { " MS" } else { "" },
                if f & 0x08 != 0 {
                    " synced"
                } else {
                    " unsynced"
                },
            )
        }
        RDS_PS => format!("RDS PS \"{}\"", t.as_string_lossy()),
        RDS_RT => format!("RDS RT \"{}\"", t.as_string_lossy()),
        RDS_DI => format!("RDS DI 0x{:x}", t.as_u8()),
        RDS_ECC => format!("RDS ECC 0x{:02X}", t.as_u8()),
        RDS_LANGUAGE => format!("RDS language {}", t.as_u8()),
        RDS_GROUPS => format!("RDS groups {}", nf.uint(t.as_u64())),
        RDS_AF => {
            let list: Vec<String> = t
                .value
                .chunks_exact(4)
                .map(|c| {
                    format!(
                        "{:.1}",
                        u32::from_be_bytes([c[0], c[1], c[2], c[3]]) as f64 / 1000.0
                    )
                })
                .collect();
            format!("RDS AF {}", list.join(","))
        }
        RDS_CLOCK => match crate::status::RdsClockStatus::from_bytes(t.value) {
            Some(c) => format!(
                "RDS clock {:04}-{:02}-{:02} {:02}:{:02} UTC{:+}",
                c.year, c.month, c.day, c.hour, c.minute, c.offset_half_hours
            ),
            None => format!("RDS clock ({} bytes)", t.value.len()),
        },
        _ => format!("unknown type {ty_code} length {}", t.value.len()),
    }
}

/// Render a sequence of TLVs exactly like `dump_metadata()`: a leading space
/// (or newline) before every `[type]`, and a final newline.
pub fn format_metadata(data: &[u8], newline: bool, nf: &NumberFormat) -> String {
    let mut out = String::new();
    for t in TlvIter::new(data) {
        out.push(if newline { '\n' } else { ' ' });
        out.push('[');
        out.push_str(&t.ty.to_string());
        out.push_str("] ");
        out.push_str(&format_tlv(t.ty, &t, nf));
    }
    out.push('\n');
    out
}

/// Convert a packet GPS time (nanoseconds since the GPS epoch) to Unix
/// nanoseconds, tolerating both the Rust convention (Unix + GPS epoch) and
/// C radiod's raw GPS epoch offset.
pub fn normalize_packet_time(gps_ns: i64) -> i64 {
    let epoch = GPS_EPOCH_UNIX.saturating_mul(1_000_000_000);
    let now = crate::util::unix_time_ns() as i64;
    let rust = gps_ns.saturating_sub(epoch);
    let c = gps_ns
        .saturating_add(epoch)
        .saturating_sub(GPS_UTC_OFFSET as i64 * 1_000_000_000);
    if (rust - now).abs() <= (c - now).abs() {
        rust
    } else {
        c
    }
}

/// `GPS_TIME` TLV value: nanoseconds since the GPS epoch.
pub fn format_gps_time(gps_ns: i64) -> String {
    format_unix_time(normalize_packet_time(gps_ns))
}

/// Format Unix nanoseconds as the C `format_gpstime()` string:
/// `Thu 10 Dec 2026 00:30:00.123456 UTC`.
pub fn format_unix_time(unix_ns: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = unix_ns.div_euclid(1_000_000_000);
    let usec = (unix_ns.rem_euclid(1_000_000_000) / 1000) as u32;
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::gmtime_r(&t as *const libc::time_t, &mut tm) }.is_null() {
        return format!("{unix_ns}");
    }
    let wday = (tm.tm_wday.clamp(0, 6)) as usize;
    let mon = (tm.tm_mon.clamp(0, 11)) as usize;
    format!(
        "{} {:02} {} {:4} {:02}:{:02}:{:02}.{:06} UTC",
        DAYS[wday],
        tm.tm_mday,
        MONTHS[mon],
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        usec
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Encoder;

    fn tlv(ty: StatusType, value: &[u8]) -> Vec<u8> {
        let mut out = vec![ty as u8];
        out.push(value.len() as u8);
        out.extend_from_slice(value);
        out
    }

    fn f32_tlv(ty: StatusType, v: f32) -> Vec<u8> {
        tlv(ty, &v.to_bits().to_be_bytes())
    }

    #[test]
    fn english_grouping_uses_commas() {
        let nf = NumberFormat::for_locale("en_US.UTF-8");
        assert_eq!(nf.uint(14_074_000), "14,074,000");
        assert_eq!(nf.uint(999), "999");
        assert_eq!(nf.uint(1_000), "1,000");
        assert_eq!(nf.int(-1_234_567), "-1,234,567");
        assert_eq!(nf.fixed(14_074_000.0, 3, false), "14,074,000.000");
        assert_eq!(nf.fixed(12.5, 1, true), "+12.5");
    }

    #[test]
    fn german_grouping_uses_dots_and_comma() {
        let nf = NumberFormat::for_locale("de_DE.UTF-8");
        assert_eq!(nf.uint(14_074_000), "14.074.000");
        assert_eq!(nf.fixed(14_074_000.5, 1, false), "14.074.000,5");
        // Plain %lf conversions localize the decimal but do not group.
        assert_eq!(nf.decimal(1234.5, 1, false), "1234,5");
        assert_eq!(nf.decimal(-2.0, 1, true), "-2,0");
        assert_eq!(nf.decimal(2.0, 1, true), "+2,0");
    }

    #[test]
    fn c_locale_disables_grouping() {
        let nf = NumberFormat::for_locale("C");
        assert_eq!(nf.uint(14_074_000), "14074000");
        assert_eq!(nf.thousands, "");
    }

    #[test]
    fn general_matches_c_percent_g_cases() {
        let nf = NumberFormat::for_locale("en_US.UTF-8");
        assert_eq!(nf.general(14074000.0, 6), "1.4074e+07");
        assert_eq!(nf.general(1234.5, 6), "1,234.5");
        assert_eq!(nf.general(0.0001, 6), "0.0001");
        assert_eq!(nf.general(0.00001, 6), "1e-05");
        assert_eq!(nf.general(0.0, 6), "0");
        assert_eq!(nf.general(-2.5, 6), "-2.5");
        assert_eq!(nf.general_plain(1234.5, 6), "1234.5");
        assert_eq!(
            NumberFormat::for_locale("de_DE.UTF-8").general_plain(1234.5, 6),
            "1234,5"
        );
    }

    #[test]
    fn dump_metadata_matches_c_layout() {
        let nf = NumberFormat::for_locale("en_US.UTF-8");
        let mut e = Encoder::new();
        e.int32(StatusType::OUTPUT_SAMPRATE, 24_000);
        e.float(StatusType::FREQ_OFFSET, 12.5);
        e.boolean(StatusType::PLL_LOCK, true);
        e.eol();
        let text = format_metadata(&e.buf, false, &nf);
        assert_eq!(
            text,
            " [20] samprate 24,000 Hz [59] freq offset 12.5 Hz [52] PLL lock\n"
        );
        let lines = format_metadata(&e.buf, true, &nf);
        assert_eq!(
            lines,
            "\n[20] samprate 24,000 Hz\n[59] freq offset 12.5 Hz\n[52] PLL lock\n"
        );
    }

    #[test]
    fn descriptions_and_units_match_dump_c() {
        let nf = NumberFormat::for_locale("en_US.UTF-8");
        let sf = tlv(StatusType::DESCRIPTION, b"20m dipole");
        assert_eq!(
            format_tlv(
                StatusType::DESCRIPTION as u8,
                &Tlv {
                    ty: StatusType::DESCRIPTION as u8,
                    value: &sf[2..]
                },
                &nf
            ),
            "20m dipole"
        );
        let rf = f32_tlv(StatusType::RADIO_FREQUENCY, 0.0);
        assert_eq!(rf[0], StatusType::RADIO_FREQUENCY as u8);
        let mut dbl = vec![StatusType::RADIO_FREQUENCY as u8, 8];
        dbl.extend_from_slice(&14_074_000.0f64.to_bits().to_be_bytes());
        let t = TlvIter::new(&dbl).next().unwrap();
        assert_eq!(format_tlv(t.ty, &t, &nf), "RF 14,074,000.000 Hz");
        let mut over = vec![StatusType::AD_OVER as u8, 4];
        over.extend_from_slice(&123_456u32.to_be_bytes());
        let t = TlvIter::new(&over).next().unwrap();
        assert_eq!(format_tlv(t.ty, &t, &nf), "A/D overrange: 123,456");
    }

    #[test]
    fn gps_time_format_matches_c() {
        let unix_ns = 1_796_862_600i64 * 1_000_000_000 + 123_456_000;
        assert_eq!(
            format_unix_time(unix_ns),
            "Thu 10 Dec 2026 00:30:00.123456 UTC"
        );
    }

    #[test]
    fn unknown_types_are_described_like_c() {
        let nf = NumberFormat::default();
        let raw = [222u8, 3, 1, 2, 3];
        let t = TlvIter::new(&raw).next().unwrap();
        assert_eq!(format_tlv(t.ty, &t, &nf), "unknown type 222 length 3");
    }
}
