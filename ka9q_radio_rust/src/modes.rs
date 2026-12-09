//! Channel configuration, presets and mode defaults (`modes.c`,
//! `defaults.h`, `presets.conf`).

use std::net::SocketAddr;

use crate::config::{parse_bool, parse_number, Dictionary};
use crate::rtp::Encoding;
use crate::status::DemodType;
use crate::util::{dB2power, dB2voltage};
use crate::{Error, Result};

pub const DEFAULT_KAISER_BETA: f32 = 11.0;
pub const DEFAULT_LOW: f32 = -5000.0;
pub const DEFAULT_HIGH: f32 = 5000.0;
pub const DEFAULT_HEADROOM_DB: f32 = -15.0;
pub const DEFAULT_RECOVERY_RATE_DB: f32 = 20.0;
pub const DEFAULT_THRESHOLD_DB: f32 = -15.0;
pub const DEFAULT_GAIN_DB: f32 = 50.0;
pub const DEFAULT_HANGTIME: f32 = 1.1;
pub const DEFAULT_PLL_BW: f32 = 10.0;
pub const DEFAULT_SQUELCH_OPEN_DB: f32 = 8.0;
pub const DEFAULT_SQUELCH_CLOSE_DB: f32 = 7.0;
pub const DEFAULT_SQUELCH_TAIL: i32 = 1;
pub const DEFAULT_UPDATE: i32 = 25;
pub const DEFAULT_TTL: i32 = 0;
pub const DEFAULT_LINEAR_SAMPRATE: u32 = 12_000;
pub const DEFAULT_NBFM_SAMPRATE: u32 = 24_000;
pub const DEFAULT_WFM_SAMPRATE: u32 = 384_000;
/// Composite (discriminator output) sample rate used by the WFM filter bank.
/// Matches `Composite_samprate` in wfm.c.
pub const WFM_COMPOSITE_SAMPRATE: u32 = 256_000;
pub const WFM_OUTPUT_SAMPRATE: u32 = 48_000;
pub const DEFAULT_NBFM_TC: f32 = 530.5e-6;
pub const DEFAULT_NBFM_DEEMPH_GAIN_DB: f32 = 12.0;
pub const DEFAULT_WFM_TC: f32 = 75.0e-6;
pub const DEFAULT_WFM_DEEMPH_GAIN_DB: f32 = 0.0;
pub const DEFAULT_FFT_AVG: i32 = 10;
pub const DEFAULT_CROSSOVER: f32 = 200.0;
pub const DEFAULT_SPECTRUM_SHAPE: f32 = 7.0;
pub const DEFAULT_BITRATE: i32 = 0;
pub const DEFAULT_OPUS_APPLICATION: i32 = 2049; // OPUS_APPLICATION_AUDIO
pub const DEFAULT_OPUS_BANDWIDTH: i32 = 1105; // fullband
pub const DEFAULT_OPUS_SIGNAL: i32 = 1101; // auto
pub const DEFAULT_OPUS_FEC: i32 = 0;
pub const DEFAULT_OPUS_DTX: bool = false;

/// Valid keys in presets, `[global]` and channel sections (`Channel_keys`).
pub const CHANNEL_KEYS: &[&str] = &[
    "a-amp",
    "a-phase",
    "advertise",
    "agc",
    "b-amp",
    "b-phase",
    "beam",
    "bitrate",
    "buffer",
    "channels",
    "conj",
    "ctcss",
    "data",
    "dc-cut",
    "deemph-gain",
    "deemph-tc",
    "demod",
    "disable",
    "dns",
    "encoding",
    "envelope",
    "gain",
    "hang-time",
    "headroom",
    "high",
    "kaiser-beta",
    "low",
    "mode",
    "mono",
    "opus-application",
    "opus-bitrate",
    "opus-dtx",
    "opus-fec",
    "opus-signal",
    "pacing",
    "pl",
    "pll-bw",
    "pll",
    "preset",
    "recovery-rate",
    "samprate",
    "shift",
    "snr-squelch",
    "square",
    "squelch-close",
    "squelch-open",
    "squelch-tail",
    "squelchtail",
    "stereo",
    "threshold-extend",
    "threshold",
    "tone",
    "ttl",
    "update",
    "lifetime",
    "freq",
    "freq0",
    "freq1",
    "freq2",
    "freq3",
    "freq4",
    "freq5",
    "freq6",
    "freq7",
    "freq8",
    "freq9",
    "raster",
    "raster0",
    "raster1",
    "raster2",
    "raster3",
    "raster4",
    "raster5",
    "raster6",
    "raster7",
    "raster8",
    "raster9",
    "except",
    "except0",
    "except1",
    "except2",
    "except3",
    "except4",
    "except5",
    "except6",
    "except7",
    "except8",
    "except9",
    "lifetime",
    "status-interval",
    "spectrum-avg",
    "spectrum-shape",
    "crossover",
    "window",
    "spectrum-overlap",
    "resolution-bw",
    "rbw",
    "bin-count",
    "sweep-rate",
    "sweep-duration",
    "sweep-period",
    "sweep-start",
    "decoder",
    "decode",
];

/// Runtime channel configuration.
#[derive(Debug, Clone)]
pub struct ChannelConfig {
    pub name: String,
    pub demod: DemodType,
    pub samprate: u32,
    pub channels: u8,
    pub encoding: Encoding,
    pub freq: f64,
    pub shift: f64,
    pub second_lo: f64,
    pub low: f32,
    pub high: f32,
    pub kaiser_beta: f32,
    pub filter2: i32,
    pub pll: bool,
    pub square: bool,
    pub pll_bw: f32,
    pub agc: bool,
    pub envelope: bool,
    pub hangtime: f32,
    pub recovery_rate: f32, // amplitude ratio/sample
    pub threshold: f32,     // amplitude ratio
    pub gain: f32,          // amplitude ratio
    pub headroom: f32,      // amplitude ratio
    pub squelch_open: f32,  // power ratio
    pub squelch_close: f32, // power ratio
    pub squelch_tail: i32,
    pub snr_squelch: bool,
    pub deemph_tc_us: f32,
    pub deemph_gain: f32,
    pub tone_freq: f32,
    pub threshold_extend: bool,
    pub dc_cut: f32,
    pub independent_sideband: bool,
    pub ttl: u8,
    pub update: i32,
    pub buffer: i32,
    pub pacing: bool,
    pub lifetime_blocks: i64,
    pub bitrate: i32,
    pub opus_application: i32,
    pub opus_bitrate: i32,
    pub opus_bandwidth: i32,
    pub opus_signal: i32,
    pub opus_fec: i32,
    pub opus_dtx: bool,
    pub data: Option<String>,
    pub dest: Option<SocketAddr>,
    pub disable: bool,
    pub decoder: Option<String>,
    // Spectrum analyzer
    pub spectrum_avg: i32,
    pub spectrum_shape: f32,
    pub spectrum_crossover: f32,
    pub spectrum_window: crate::dsp::WindowType,
    pub spectrum_overlap: f32,
    /// Requested resolution bandwidth and bin count (set by control TLVs).
    pub spectrum_rbw: f32,
    pub spectrum_bin_count: i32,
    pub sweep_rate: f64,
    pub sweep_duration: f64,
    pub sweep_period: f64,
    pub sweep_start: f64,
    /// Miscellaneous option bits exchanged with `SETOPTS`/`CLEAROPTS`.
    pub options: u64,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            name: "new chan".into(),
            demod: DemodType::Idle,
            samprate: DEFAULT_LINEAR_SAMPRATE,
            channels: 1,
            encoding: Encoding::S16Be,
            freq: 0.0,
            shift: 0.0,
            second_lo: 0.0,
            low: DEFAULT_LOW,
            high: DEFAULT_HIGH,
            kaiser_beta: DEFAULT_KAISER_BETA,
            filter2: 0,
            pll: false,
            square: false,
            pll_bw: DEFAULT_PLL_BW,
            agc: true,
            envelope: false,
            hangtime: DEFAULT_HANGTIME,
            recovery_rate: dB2voltage(DEFAULT_RECOVERY_RATE_DB),
            threshold: dB2voltage(-DEFAULT_THRESHOLD_DB).recip(),
            gain: dB2voltage(DEFAULT_GAIN_DB),
            headroom: dB2voltage(DEFAULT_HEADROOM_DB),
            squelch_open: dB2power(DEFAULT_SQUELCH_OPEN_DB),
            squelch_close: dB2power(DEFAULT_SQUELCH_CLOSE_DB),
            squelch_tail: DEFAULT_SQUELCH_TAIL,
            snr_squelch: false,
            deemph_tc_us: 0.0,
            deemph_gain: 1.0,
            tone_freq: 0.0,
            threshold_extend: false,
            dc_cut: 0.0,
            independent_sideband: false,
            ttl: DEFAULT_TTL as u8,
            update: DEFAULT_UPDATE,
            buffer: 0,
            pacing: false,
            lifetime_blocks: 0,
            bitrate: DEFAULT_BITRATE,
            opus_application: DEFAULT_OPUS_APPLICATION,
            opus_bitrate: 0,
            opus_bandwidth: DEFAULT_OPUS_BANDWIDTH,
            opus_signal: DEFAULT_OPUS_SIGNAL,
            opus_fec: DEFAULT_OPUS_FEC,
            opus_dtx: DEFAULT_OPUS_DTX,
            data: None,
            dest: None,
            disable: false,
            decoder: None,
            spectrum_avg: DEFAULT_FFT_AVG,
            spectrum_shape: DEFAULT_SPECTRUM_SHAPE,
            spectrum_crossover: DEFAULT_CROSSOVER,
            spectrum_window: crate::dsp::WindowType::Hann,
            spectrum_overlap: 0.0,
            spectrum_rbw: 0.0,
            spectrum_bin_count: 0,
            sweep_rate: 0.0,
            sweep_duration: 0.0,
            sweep_period: 0.0,
            sweep_start: 0.0,
            options: 0,
        }
    }
}

impl ChannelConfig {
    /// Apply the built-in defaults for the selected demodulator (the runtime
    /// part of `set_defaults()`).
    pub fn apply_demod_defaults(&mut self) {
        match self.demod {
            DemodType::Fm => {
                if self.deemph_tc_us == 0.0 {
                    self.deemph_tc_us = DEFAULT_NBFM_TC * 1e6;
                }
                if self.deemph_gain == 1.0 {
                    self.deemph_gain = dB2voltage(DEFAULT_NBFM_DEEMPH_GAIN_DB);
                }
            }
            DemodType::Wfm => {
                if self.deemph_tc_us == 0.0 {
                    self.deemph_tc_us = DEFAULT_WFM_TC * 1e6;
                }
                if self.deemph_gain == 1.0 {
                    self.deemph_gain = dB2voltage(DEFAULT_WFM_DEEMPH_GAIN_DB);
                }
                self.samprate = DEFAULT_WFM_SAMPRATE;
                self.channels = 2;
            }
            _ => {}
        }
    }

    /// De-emphasis one-pole coefficient for the actual processing rate.
    pub fn deemph_rate(&self, sample_rate: u32) -> f32 {
        if self.deemph_tc_us <= 0.0 {
            1.0
        } else {
            let tc = self.deemph_tc_us * 1e-6;
            -((-1.0f32) / (tc * sample_rate as f32)).exp_m1()
        }
    }

    /// Parse and apply a configuration section.  `preset` is applied first.
    pub fn from_section(
        dict: &Dictionary,
        section: &str,
        preset_table: Option<&Dictionary>,
        blocktime: f64,
        overlap: usize,
        base: &ChannelConfig,
    ) -> Self {
        let mut cfg = base.clone();
        cfg.name = section.to_string();
        // preset (`mode` wins over `preset` as in modes.c)
        let preset = dict
            .get(section, "mode")
            .or_else(|| dict.get(section, "preset"))
            .or_else(|| dict.get("global", "mode"))
            .or_else(|| dict.get("global", "preset"));
        if let (Some(p), Some(table)) = (preset, preset_table) {
            if table.section(p).is_some() {
                cfg.apply_section(table, p, blocktime);
            }
        }
        cfg.apply_section(dict, section, blocktime);
        if cfg.samprate > 0 {
            cfg.samprate = round_samprate(cfg.samprate, blocktime, overlap);
        }
        if cfg.low > cfg.high {
            std::mem::swap(&mut cfg.low, &mut cfg.high);
        }
        cfg.apply_demod_defaults();
        cfg
    }

    /// Apply the keys present in one section.
    pub fn apply_section(&mut self, dict: &Dictionary, section: &str, blocktime: f64) {
        let Some(sec) = dict.section(section) else {
            return;
        };
        if let Some(v) = sec.get("demod").and_then(DemodType::from_name) {
            self.demod = v;
            if self.name.is_empty() || self.name == "new chan" {
                self.name = format!("{} {}", v.name(), section);
            }
        }
        if let Some(v) = sec.get("samprate") {
            if let Some(x) = parse_number(v) {
                let x = x.abs() as u32;
                if x > 0 {
                    self.samprate = x;
                }
            }
        }
        if let Some(v) = sec.get("channels").and_then(|s| s.parse::<u8>().ok()) {
            self.channels = v;
        }
        if sec.get_bool("mono", false) {
            self.channels = 1;
        }
        if sec.get_bool("stereo", false) {
            self.channels = 2;
        }
        if let Some(v) = sec.get("encoding").and_then(Encoding::parse) {
            self.encoding = v;
        }
        if let Some(v) = sec.get("freq").and_then(parse_number) {
            self.freq = v;
        }
        if let Some(v) = sec.get("shift").and_then(parse_number) {
            self.shift = v;
        }
        if let Some(v) = sec.get("low").and_then(parse_number) {
            self.low = v as f32;
        }
        if let Some(v) = sec.get("high").and_then(parse_number) {
            self.high = v as f32;
        }
        if let Some(v) = sec.get("kaiser-beta").and_then(parse_number) {
            self.kaiser_beta = (v as f32).abs();
        }
        if let Some(v) = sec.get("filter2").and_then(|s| s.parse::<i32>().ok()) {
            self.filter2 = v.abs();
        }
        if let Some(v) = sec.get("pll") {
            self.pll = parse_bool(v);
        }
        if let Some(v) = sec.get("square") {
            self.square = parse_bool(v);
            if self.square {
                self.pll = true;
            }
        }
        if let Some(v) = sec.get("conj") {
            self.independent_sideband = parse_bool(v);
        }
        if let Some(v) = sec.get("pll-bw").and_then(parse_number) {
            self.pll_bw = (v as f32).abs();
        }
        if let Some(v) = sec.get("agc") {
            self.agc = parse_bool(v);
        }
        if let Some(v) = sec.get("envelope") {
            self.envelope = parse_bool(v);
        }
        if let Some(v) = sec.get("hang-time").and_then(parse_number) {
            self.hangtime = v.abs() as f32;
        }
        if let Some(v) = sec.get("recovery-rate").and_then(parse_number) {
            self.recovery_rate = dB2voltage(v.abs() as f32);
        }
        if let Some(v) = sec.get("threshold").and_then(parse_number) {
            self.threshold = dB2voltage(-(v.abs() as f32));
        }
        if let Some(v) = sec.get("headroom").and_then(parse_number) {
            self.headroom = dB2voltage(-(v.abs() as f32));
        }
        if let Some(v) = sec.get("gain").and_then(parse_number) {
            self.gain = dB2voltage(v as f32);
        }
        if let Some(v) = sec.get("squelch-open").and_then(parse_number) {
            self.squelch_open = dB2power(v as f32);
        }
        if let Some(v) = sec.get("squelch-close").and_then(parse_number) {
            self.squelch_close = dB2power(v as f32);
        }
        if self.squelch_close > self.squelch_open {
            self.squelch_close = 0.8 * self.squelch_open;
        }
        if let Some(v) = sec.get("squelch-tail").or_else(|| sec.get("squelchtail")) {
            if let Ok(x) = v.parse::<i32>() {
                self.squelch_tail = x;
            }
        }
        if let Some(v) = sec.get("snr-squelch") {
            self.snr_squelch = parse_bool(v);
        }
        if let Some(v) = sec.get("deemph-tc").and_then(parse_number) {
            self.deemph_tc_us = (v as f32).abs();
        }
        if let Some(v) = sec.get("deemph-gain").and_then(parse_number) {
            self.deemph_gain = dB2voltage(v as f32);
        }
        if let Some(v) = sec.get("tone").and_then(parse_number) {
            self.tone_freq = (v as f32).abs();
        }
        if let Some(v) = sec.get("pl").and_then(parse_number) {
            self.tone_freq = (v as f32).abs();
        }
        if let Some(v) = sec.get("ctcss").and_then(parse_number) {
            self.tone_freq = (v as f32).abs();
        }
        if let Some(v) = sec.get("threshold-extend").or_else(|| sec.get("extend")) {
            self.threshold_extend = parse_bool(v);
        }
        if let Some(v) = sec.get("dc-cut").and_then(parse_number) {
            self.dc_cut = v as f32;
        }
        if let Some(v) = sec.get("ttl").and_then(|s| s.parse::<i32>().ok()) {
            self.ttl = v.abs().min(255) as u8;
        }
        if let Some(v) = sec.get("update").and_then(|s| s.parse::<i32>().ok()) {
            self.update = v.abs();
        }
        if let Some(v) = sec.get("buffer").and_then(|s| s.parse::<i32>().ok()) {
            self.buffer = v.clamp(0, 4);
        }
        if let Some(v) = sec.get("pacing") {
            self.pacing = parse_bool(v);
        }
        if let Some(v) = sec.get("lifetime").and_then(parse_number) {
            self.lifetime_blocks = (v / blocktime) as i64;
        }
        if let Some(v) = sec.get("bitrate").and_then(|s| s.parse::<i32>().ok()) {
            self.bitrate = v.abs();
            self.opus_bitrate = v.abs();
        }
        if let Some(v) = sec.get("opus-bitrate").and_then(|s| s.parse::<i32>().ok()) {
            self.opus_bitrate = v.abs();
        }
        if let Some(v) = sec.get("opus-dtx") {
            self.opus_dtx = parse_bool(v);
        }
        if let Some(v) = sec.get("opus-fec").and_then(|s| s.parse::<i32>().ok()) {
            self.opus_fec = v.clamp(0, 100);
        }
        if let Some(v) = sec.get("opus-application") {
            self.opus_application = match v.to_ascii_lowercase().as_str() {
                "voip" => 2048,
                "audio" => 2049,
                "lowdelay" | "low-delay" => 2051,
                _ => self.opus_application,
            };
        }
        if let Some(v) = sec.get("opus-signal") {
            self.opus_signal = match v.to_ascii_lowercase().as_str() {
                "voice" => 1102,
                "music" => 1103,
                _ => 1101,
            };
        }
        if let Some(v) = sec
            .get("status-interval")
            .and_then(|s| s.parse::<i32>().ok())
        {
            self.update = v.abs();
        }
        if let Some(v) = sec.get("data") {
            if !v.is_empty() {
                self.data = Some(v.to_string());
            }
        }
        if let Some(v) = sec.get("disable") {
            self.disable = parse_bool(v);
        }
        if let Some(v) = sec.get("decoder").or_else(|| sec.get("decode")) {
            if !v.is_empty() {
                self.decoder = Some(v.to_string());
            }
        }
        if let Some(v) = sec
            .get("spectrum-avg")
            .or_else(|| sec.get("update-avg"))
            .and_then(|s| s.parse::<i32>().ok())
        {
            self.spectrum_avg = v.max(1);
        }
        if let Some(v) = sec.get("spectrum-shape").and_then(parse_number) {
            self.spectrum_shape = v as f32;
        }
        if let Some(v) = sec.get("crossover").and_then(parse_number) {
            self.spectrum_crossover = v as f32;
        }
        if let Some(v) = sec.get("window").and_then(crate::dsp::WindowType::parse) {
            self.spectrum_window = v;
        }
        if let Some(v) = sec.get("spectrum-overlap").and_then(parse_number) {
            self.spectrum_overlap = (v as f32).clamp(0.0, 0.95);
        }
        if let Some(v) = sec
            .get("resolution-bw")
            .or_else(|| sec.get("rbw"))
            .and_then(parse_number)
        {
            self.spectrum_rbw = (v as f32).abs();
        }
        if let Some(v) = sec.get("bin-count").and_then(|s| s.parse::<i32>().ok()) {
            self.spectrum_bin_count = v.max(0);
        }
        if let Some(v) = sec.get("sweep-rate").and_then(parse_number) {
            self.sweep_rate = v;
        }
        if let Some(v) = sec.get("sweep-duration").and_then(parse_number) {
            self.sweep_duration = v;
        }
        if let Some(v) = sec.get("sweep-period").and_then(parse_number) {
            self.sweep_period = v;
        }
        if let Some(v) = sec.get("sweep-start").and_then(parse_number) {
            self.sweep_start = v;
        }
    }

    pub fn options_bits(&mut self, bits: u64) {
        self.options |= bits;
    }

    pub fn options_bits_clear(&mut self, bits: u64) {
        self.options &= !bits;
    }

    /// Derive the multicast destination from `data =` when it is not a literal
    /// address, using the same stable hash as ka9q-radio.
    pub fn resolve_dest(&mut self, default_port: u16) {
        let Some(data) = &self.data else { return };
        if let Ok(sa) = crate::multicast::parse_dest(data, default_port) {
            self.dest = Some(sa);
            return;
        }
        let addr = make_maddr(data);
        let ip = std::net::Ipv4Addr::from(addr);
        self.dest = Some(SocketAddr::new(ip.into(), default_port));
    }
}

/// Round an output sample rate to an even multiple of `2*blockrate*(overlap-1)`.
pub fn round_samprate(x: u32, blocktime: f64, overlap: usize) -> u32 {
    let baserate = (2.0 / blocktime) * (overlap.saturating_sub(1)) as f64;
    let n = (x as f64 / baserate).round();
    (baserate * n).round() as u32
}

/// Stable multicast address from a name, matching `make_maddr()` in misc.c.
pub fn make_maddr(name: &str) -> u32 {
    // Exact `fnv1hash()` from multicast.c: FNV-1 (multiply, then xor), not
    // FNV-1a.  This keeps name-derived multicast groups identical to the C
    // programs.
    let mut h: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        h = h.wrapping_mul(0x0100_0193);
        h ^= b as u32;
    }
    let mut addr = 0xef00_0000 | (h & 0x00ff_ffff);
    // Avoid 239.0.0.0/24 and 239.128.0.0/24, which alias 224.0.0.0/24.
    if (addr & 0x007f_ff00) == 0 {
        addr |= (addr & 0xff) << 8;
    }
    if (addr & 0x007f_ff00) == 0 {
        addr |= 0x0010_0000;
    }
    addr
}

/// Built-in presets embedded from `data/presets.conf`.
pub fn builtin_presets() -> Dictionary {
    Dictionary::parse(include_str!("../data/presets.conf")).unwrap_or_default()
}

/// Load a preset table from a file, falling back to the built-ins.
pub fn load_presets(path: Option<&std::path::Path>) -> Dictionary {
    if let Some(p) = path {
        if let Ok(d) = Dictionary::load(p) {
            return d;
        }
    }
    builtin_presets()
}

/// Metadata for the `--list` output of `control`.
pub fn preset_names(table: &Dictionary) -> Vec<String> {
    table
        .section_names()
        .filter(|s| !s.eq_ignore_ascii_case("global"))
        .map(str::to_string)
        .collect()
}

/// Validate a channel section against the known keys.
pub fn validate_channel_section(dict: &Dictionary, section: &str) -> usize {
    dict.validate_section(section, CHANNEL_KEYS)
}

/// The `[global]` accepted keys (a superset of hardware keys).
pub fn validate_global(dict: &Dictionary) -> usize {
    const GLOBAL_KEYS: &[&str] = &[
        "hardware",
        "device",
        "status",
        "data",
        "mode",
        "iface",
        "ttl",
        "tos",
        "blocktime",
        "overlap",
        "fft-threads",
        "rtcp",
        "sap",
        "mode-file",
        "wisdom-file",
        "samprate",
        "frequency",
        "description",
        "calibrate",
        "encoding",
        "update",
        "verbose",
        "status-interval",
        "dns",
        "realtime",
    ];
    dict.validate_section("global", GLOBAL_KEYS)
}

/// Build a channel config from a preset section.
pub fn from_preset(name: &str, table: &Dictionary, blocktime: f64) -> Result<ChannelConfig> {
    if table.section(name).is_none() {
        return Err(Error::config(format!("unknown preset {name}")));
    }
    let mut cfg = ChannelConfig::default();
    cfg.name = name.to_string();
    cfg.apply_section(table, name, blocktime);
    cfg.samprate = round_samprate(cfg.samprate, blocktime, 5);
    cfg.apply_demod_defaults();
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_load() {
        let p = builtin_presets();
        assert!(p.section("fm").is_some());
        assert!(p.section("usb").is_some());
        let cfg = from_preset("fm", &p, 0.02).unwrap();
        assert_eq!(cfg.demod, DemodType::Fm);
        assert_eq!(cfg.samprate, 24_000);
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(make_maddr("test.local"), make_maddr("test.local"));
        // Matches multicast.c fnv1hash() + 239/24 avoidance.
        assert_eq!(make_maddr("test.local"), 0xefdd_27ea);
        assert_ne!(make_maddr("a"), make_maddr("b"));
    }
}
