//! Channel configuration, presets and mode defaults (`modes.c`,
//! `defaults.h`, `presets.conf`).

use std::net::SocketAddr;

use crate::config::{parse_bool_opt, parse_number, Dictionary};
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
pub const DEFAULT_PRIO: i32 = 1;
pub const DEFAULT_LINEAR_SAMPRATE: u32 = 12_000;
pub const DEFAULT_NBFM_SAMPRATE: u32 = 24_000;
/// C `DEFAULT_WFM_SAMPRATE`, the audio/output rate.  The WFM filter bank
/// itself runs at [`WFM_COMPOSITE_SAMPRATE`]; a preset may still set an
/// intermediate `samprate` (the shipped [wfm] preset uses 384 kHz).
pub const DEFAULT_WFM_SAMPRATE: u32 = 48_000;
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
/// Opus `OPUS_AUTO`, `OPUS_SIGNAL_VOICE`, `OPUS_SIGNAL_MUSIC`.  These are
/// libopus' native values, not the bandwidth codes 1101..1103.
pub const OPUS_SIGNAL_AUTO: i32 = -1000;
pub const OPUS_SIGNAL_VOICE: i32 = 3001;
pub const OPUS_SIGNAL_MUSIC: i32 = 3002;
pub const DEFAULT_OPUS_SIGNAL: i32 = OPUS_SIGNAL_AUTO;
pub const DEFAULT_OPUS_FEC: i32 = 0;
pub const DEFAULT_OPUS_DTX: bool = false;

/// Limits enforced by `loadpreset()` in modes.c.
pub const MAX_OPUS_BITRATE: i32 = 510_000;
pub const MAX_OPUS_FEC: i32 = 100;
pub const MAX_FILTER2_BLOCKING: i32 = 10;
pub const MAX_MAXDELAY: i32 = 4;
pub const MAX_TONE_FREQ: f32 = 3000.0;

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
    "extend",
    "filter2",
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
    "prio",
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
    "tone0",
    "tone1",
    "tone2",
    "tone3",
    "tone4",
    "tone5",
    "tone6",
    "tone7",
    "tone8",
    "tone9",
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
    /// Preset section applied to this channel (status `PRESET`).
    pub preset: String,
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
    /// `deemph-tc` was present in a config/preset, so `apply_demod_defaults`
    /// must not replace an explicit `0` (flat FM) with the mode default.
    pub deemph_tc_set: bool,
    /// Likewise for an explicit `deemph-gain = 0`.
    pub deemph_gain_set: bool,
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
    /// Announce the stream over Avahi/SAP (`advertise`, default true).
    pub advertise: bool,
    /// Resolve `data =` names with DNS before falling back to a hashed
    /// multicast address.
    pub use_dns: bool,
    /// Channel thread priority (`prio`), capped at [`DEFAULT_PRIO`].
    pub prio: i32,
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
            preset: String::new(),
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
            deemph_tc_set: false,
            deemph_gain_set: false,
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
            advertise: true,
            use_dns: false,
            prio: DEFAULT_PRIO,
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
                if !self.deemph_tc_set {
                    self.deemph_tc_us = DEFAULT_NBFM_TC * 1e6;
                    self.deemph_tc_set = true;
                }
                if !self.deemph_gain_set {
                    self.deemph_gain = dB2voltage(DEFAULT_NBFM_DEEMPH_GAIN_DB);
                    self.deemph_gain_set = true;
                }
            }
            DemodType::Wfm => {
                if !self.deemph_tc_set {
                    self.deemph_tc_us = DEFAULT_WFM_TC * 1e6;
                    self.deemph_tc_set = true;
                }
                if !self.deemph_gain_set {
                    self.deemph_gain = dB2voltage(DEFAULT_WFM_DEEMPH_GAIN_DB);
                    self.deemph_gain_set = true;
                }
                // set_defaults() does not touch the channel/output rate; the
                // WFM demodulator forces its own 48 kHz audio rate.  Only
                // default an unset channel count.
                if self.channels == 0 {
                    self.channels = 2;
                }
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
        // `process_section()` in radio.c only looks for a preset in *this*
        // section.  If there is none, the caller's template already carries
        // the global preset and any [global] overrides, so re-applying the
        // global preset here would undo overrides such as a global `low` or
        // `gain`.  `mode` wins over `preset`, as in modes.c.
        let preset = dict
            .get(section, "mode")
            .or_else(|| dict.get(section, "preset"));
        if let (Some(p), Some(table)) = (preset, preset_table) {
            if table.section(p).is_some() {
                cfg.preset = p.to_string();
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
                let x = x.abs();
                if x.is_finite() && x > 0.0 && x <= u32::MAX as f64 {
                    // modes.c uses lrint(), so round before the later
                    // round_samprate() quantisation.
                    self.samprate = x.round() as u32;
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
        if let Some(v) = sec
            .get("freq")
            .and_then(|s| crate::config::parse_frequency(s, true))
        {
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
            // modes.c ignores an out-of-range filter2 and keeps the old value.
            let x = v.abs();
            if x <= MAX_FILTER2_BLOCKING {
                self.filter2 = x;
            }
        }
        if let Some(v) = sec.get("pll").and_then(parse_bool_opt) {
            self.pll = v;
        }
        if let Some(v) = sec.get("square").and_then(parse_bool_opt) {
            self.square = v;
            if self.square {
                self.pll = true;
            }
        }
        if let Some(v) = sec.get("conj").and_then(parse_bool_opt) {
            self.independent_sideband = v;
        }
        if let Some(v) = sec.get("pll-bw").and_then(parse_number) {
            self.pll_bw = (v as f32).abs();
        }
        if let Some(v) = sec.get("agc").and_then(parse_bool_opt) {
            self.agc = v;
        }
        if let Some(v) = sec.get("envelope").and_then(parse_bool_opt) {
            self.envelope = v;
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
        if let Some(v) = sec.get("snr-squelch").and_then(parse_bool_opt) {
            self.snr_squelch = v;
        }
        if let Some(v) = sec.get("deemph-tc").and_then(parse_number) {
            self.deemph_tc_us = (v as f32).abs();
            self.deemph_tc_set = true;
        }
        if let Some(v) = sec.get("deemph-gain").and_then(parse_number) {
            self.deemph_gain = dB2voltage(v as f32);
            self.deemph_gain_set = true;
        }
        // "tone", "pl" and "ctcss" are synonyms; the later key wins, as in
        // loadpreset().  Out-of-range tones are ignored.
        for key in ["tone", "pl", "ctcss"] {
            if let Some(v) = sec.get(key).and_then(parse_number) {
                let tone = (v as f32).abs();
                if tone <= MAX_TONE_FREQ {
                    self.tone_freq = tone;
                }
            }
        }
        if let Some(v) = sec
            .get("threshold-extend")
            .or_else(|| sec.get("extend"))
            .and_then(parse_bool_opt)
        {
            self.threshold_extend = v;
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
            // modes.c rejects anything above 4 instead of clamping.
            let x = v.abs();
            if x <= MAX_MAXDELAY {
                self.buffer = x;
            }
        }
        if let Some(v) = sec.get("pacing").and_then(parse_bool_opt) {
            self.pacing = v;
        }
        if let Some(v) = sec.get("lifetime").and_then(parse_number) {
            if blocktime > 0.0 {
                self.lifetime_blocks = (v / blocktime) as i64;
            }
        }
        if let Some(v) = sec.get("prio").and_then(|s| s.parse::<i32>().ok()) {
            self.prio = v.abs().min(DEFAULT_PRIO);
        }
        if let Some(v) = sec.get("advertise").and_then(parse_bool_opt) {
            self.advertise = v;
        }
        if let Some(v) = sec.get("dns").and_then(parse_bool_opt) {
            self.use_dns = v;
        }
        // loadpreset() applies `bitrate`, then `opus-bitrate`, and ignores an
        // out-of-range value.  Both keys update the same field.
        let mut bitrate = self.opus_bitrate;
        if let Some(v) = sec.get("bitrate").and_then(|s| s.parse::<i32>().ok()) {
            bitrate = v.abs();
        }
        if let Some(v) = sec.get("opus-bitrate").and_then(|s| s.parse::<i32>().ok()) {
            bitrate = v.abs();
        }
        if bitrate <= MAX_OPUS_BITRATE {
            self.opus_bitrate = bitrate;
            self.bitrate = bitrate;
        }
        if let Some(v) = sec.get("opus-dtx").and_then(parse_bool_opt) {
            self.opus_dtx = v;
        }
        if let Some(v) = sec.get("opus-fec").and_then(|s| s.parse::<i32>().ok()) {
            let fec = v.abs();
            if fec <= MAX_OPUS_FEC {
                self.opus_fec = fec;
            }
        }
        if let Some(v) = sec.get("opus-application") {
            if let Some(app) = parse_opus_application(v) {
                self.opus_application = app;
            }
        }
        if let Some(v) = sec.get("opus-signal") {
            if let Some(sig) = parse_opus_signal(v) {
                self.opus_signal = sig;
            }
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
        if let Some(v) = sec.get("disable").and_then(parse_bool_opt) {
            self.disable = v;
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

/// Match an Opus application name like `loadpreset()`: the configured string
/// is a case-insensitive prefix of the table entry, and an empty value is
/// ignored.
fn parse_opus_application(s: &str) -> Option<i32> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    const TABLE: [(&str, i32); 3] = [("voip", 2048), ("audio", 2049), ("lowdelay", 2051)];
    TABLE
        .iter()
        .find(|(name, _)| name.starts_with(&s))
        .map(|(_, value)| *value)
        .or_else(|| (s == "low-delay").then_some(2051))
}

/// Match an Opus signal name.  Values are libopus' `OPUS_AUTO` (-1000),
/// `OPUS_SIGNAL_VOICE` (3001) and `OPUS_SIGNAL_MUSIC` (3002).
fn parse_opus_signal(s: &str) -> Option<i32> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    const TABLE: [(&str, i32); 3] = [
        ("auto", OPUS_SIGNAL_AUTO),
        ("music", OPUS_SIGNAL_MUSIC),
        ("voice", OPUS_SIGNAL_VOICE),
    ];
    TABLE
        .iter()
        .find(|(name, _)| name.starts_with(&s))
        .map(|(_, value)| *value)
}

/// Round an output sample rate to an even multiple of `2*blockrate*(overlap-1)`.
pub fn round_samprate(x: u32, blocktime: f64, overlap: usize) -> u32 {
    let baserate = (2.0 / blocktime) * (overlap.saturating_sub(1)) as f64;
    if !(baserate > 0.0) || !baserate.is_finite() {
        return 0;
    }
    // C uses lrint(), which rounds ties to even rather than away from zero.
    let n = (x as f64 / baserate).round_ties_even();
    (baserate * n).round_ties_even() as u32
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
    // radio.c: Global_keys[] plus the no-sdr extensions this port accepts.
    const GLOBAL_KEYS: &[&str] = &[
        "advertise",
        "affinity",
        "blocktime",
        "calibrate",
        "data",
        "dc-cut",
        "description",
        "device",
        "dns",
        "encoding",
        "fft-internal-threads",
        "fft-plan-level",
        "fft-threads",
        "frequency",
        "hardware",
        "iface",
        "lifetime",
        "mode-file",
        "mode",
        "overlap",
        "preset",
        "presets-file",
        "prio",
        "realtime",
        "ring",
        "rtcp",
        "samprate",
        "sap",
        "static",
        "status",
        "status-interval",
        "tos",
        "ttl",
        "update",
        "verbose",
        "wisdom-file",
    ];
    // radio.c validates [global] against Global_keys *and* Channel_keys.
    let mut keys: Vec<&str> = GLOBAL_KEYS.to_vec();
    keys.extend_from_slice(CHANNEL_KEYS);
    dict.validate_section("global", &keys)
}

/// Build a channel config from a preset section.
pub fn from_preset(name: &str, table: &Dictionary, blocktime: f64) -> Result<ChannelConfig> {
    from_preset_with_overlap(name, table, blocktime, 5)
}

/// Like [`from_preset`], but with the configured fast-convolution overlap.
pub fn from_preset_with_overlap(
    name: &str,
    table: &Dictionary,
    blocktime: f64,
    overlap: usize,
) -> Result<ChannelConfig> {
    if table.section(name).is_none() {
        return Err(Error::config(format!("unknown preset {name}")));
    }
    let mut cfg = ChannelConfig::default();
    cfg.name = name.to_string();
    cfg.apply_section(table, name, blocktime);
    cfg.samprate = round_samprate(cfg.samprate, blocktime, overlap);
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

    #[test]
    fn wfm_preset_keeps_configured_downconverter_rate() {
        let p = builtin_presets();
        let cfg = from_preset("wfm", &p, 0.02).unwrap();
        // The [wfm] preset explicitly requests 384 kHz for the channel
        // filter; the demodulator itself produces 48 kHz stereo audio.
        assert_eq!(cfg.samprate, 384_000);
        assert_eq!(WFM_OUTPUT_SAMPRATE, DEFAULT_WFM_SAMPRATE);
    }

    #[test]
    fn flat_fm_preset_keeps_explicit_zero_deemphasis() {
        let p = builtin_presets();
        let cfg = from_preset("fm", &p, 0.02).unwrap();
        // [fm] sets deemph-tc = 0 / deemph-gain = 0; apply_demod_defaults()
        // must not replace those explicit zeroes with the NBFM defaults.
        assert_eq!(cfg.deemph_tc_us, 0.0);
        assert!((cfg.deemph_gain - 1.0).abs() < 1e-6);
        assert!(cfg.deemph_tc_set && cfg.deemph_gain_set);
    }

    #[test]
    fn fm_without_explicit_deemphasis_gets_defaults() {
        let mut cfg = ChannelConfig::default();
        cfg.demod = DemodType::Fm;
        cfg.apply_demod_defaults();
        assert!((cfg.deemph_tc_us - DEFAULT_NBFM_TC * 1e6).abs() < 0.01);
        assert!((cfg.deemph_gain - dB2voltage(DEFAULT_NBFM_DEEMPH_GAIN_DB)).abs() < 1e-6);
    }

    #[test]
    fn global_overrides_are_not_undone_by_section_preset_lookup() {
        let p = builtin_presets();
        let dict =
            Dictionary::parse("[global]\npreset = usb\nlow = 123\n[band]\nfreq = 14m074000\n")
                .unwrap();
        let mut base = ChannelConfig::default();
        base.apply_section(&p, "usb", 0.02);
        base.apply_section(&dict, "global", 0.02);
        assert_eq!(base.low, 123.0);
        let cfg = ChannelConfig::from_section(&dict, "band", Some(&p), 0.02, 5, &base);
        // The section has no preset of its own, so the template's preset and
        // the global "low" override both survive.
        assert_eq!(cfg.demod, DemodType::Linear);
        assert_eq!(cfg.low, 123.0);
        assert_eq!(cfg.high, 3000.0);
    }

    #[test]
    fn section_preset_overrides_global_template() {
        let p = builtin_presets();
        let dict =
            Dictionary::parse("[global]\npreset = usb\n[band]\nmode = lsb\nlow = -2800\n").unwrap();
        let mut base = ChannelConfig::default();
        base.apply_section(&p, "usb", 0.02);
        base.apply_section(&dict, "global", 0.02);
        let cfg = ChannelConfig::from_section(&dict, "band", Some(&p), 0.02, 5, &base);
        assert_eq!(cfg.demod, DemodType::Linear);
        assert_eq!(cfg.low, -2800.0);
        assert_eq!(cfg.high, -50.0);
    }

    #[test]
    fn out_of_range_values_are_rejected_like_modes_c() {
        let dict = Dictionary::parse(
            "[x]\nbuffer = 9\nfilter2 = 99\nopus-fec = 150\nbitrate = 600000\ntone = 5000\nprio = 9\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&dict, "x", 0.02);
        assert_eq!(cfg.buffer, 0);
        assert_eq!(cfg.filter2, 0);
        assert_eq!(cfg.opus_fec, 0);
        assert_eq!(cfg.opus_bitrate, 0);
        assert_eq!(cfg.tone_freq, 0.0);
        assert_eq!(cfg.prio, DEFAULT_PRIO);
    }

    #[test]
    fn opus_signal_uses_libopus_values_and_prefixes() {
        let dict = Dictionary::parse(
            "[x]\nopus-application = au\nopus-signal = voi\n[other]\nopus-signal = music\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&dict, "x", 0.02);
        assert_eq!(cfg.opus_application, 2049);
        assert_eq!(cfg.opus_signal, OPUS_SIGNAL_VOICE);
        cfg.apply_section(&dict, "other", 0.02);
        assert_eq!(cfg.opus_signal, OPUS_SIGNAL_MUSIC);
        assert_eq!(ChannelConfig::default().opus_signal, OPUS_SIGNAL_AUTO);
    }

    #[test]
    fn round_samprate_matches_lrint_ties_to_even() {
        // base rate = (2/0.02)*(5-1) = 400 Hz.
        assert_eq!(round_samprate(1000, 0.02, 5), 800);
        assert_eq!(round_samprate(200, 0.02, 5), 0);
        assert_eq!(round_samprate(24_000, 0.02, 5), 24_000);
    }

    #[test]
    fn validation_accepts_every_c_key() {
        let global = Dictionary::parse(
            "[global]\n\
             advertise = yes\naffinity = no\nblocktime = .02\ndata = x.local\n\
             dc-cut = 20\ndescription = d\ndns = no\nfft-internal-threads = 1\n\
             fft-plan-level = patient\nfft-threads = 1\nhardware = sig_gen\n\
             iface = lo\nlifetime = 0\nmode-file = presets.conf\nmode = am\n\
             overlap = 5\npreset = am\npresets-file = presets.conf\nprio = 1\n\
             ring = 4\nrtcp = no\nsap = no\nstatic = no\nstatus = x.local\n\
             tos = 184\nttl = 0\nupdate = 25\nverbose = 0\nwisdom-file = w\n\
             low = -100\n",
        )
        .unwrap();
        assert_eq!(
            validate_global(&global),
            0,
            "valid global keys were flagged"
        );

        let channel = Dictionary::parse(
            "[ch]\nextend = yes\nfilter2 = 1\ntone0 = 88.5\ntone9 = 100\nprio = 1\n",
        )
        .unwrap();
        assert_eq!(
            validate_channel_section(&channel, "ch"),
            0,
            "valid channel keys were flagged"
        );
    }
}
