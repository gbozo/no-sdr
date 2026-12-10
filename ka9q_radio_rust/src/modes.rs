//! Channel configuration, presets and mode defaults (`modes.c`,
//! `defaults.h`, `presets.conf`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use num_complex::Complex32;

use crate::config::{parse_bool_opt, parse_number, Dictionary};
use crate::rtp::Encoding;
use crate::status::DemodType;
use crate::util::{dB2power, dB2voltage};
use crate::{Error, Result};

/// Preset applied when neither `mode` nor `preset` is configured in
/// `[global]` (radio.c `DEFAULT_PRESET`).
pub const DEFAULT_PRESET: &str = "am";

/// Maximum number of ring buffers supported by the fast convolver
/// (defaults.h `MAX_ND`).
pub const MAX_ND: usize = 16;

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
    "filter2-kaiser-beta",
    "filter2-kaiser",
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
    /// Secondary filter Kaiser beta (`chan->filter2.kaiser_beta`).
    pub filter2_kaiser_beta: f32,
    /// Enable two-input beamforming (`beam`).  The single-input fast
    /// convolution filter in this port does not consume the weights yet, but
    /// they are parsed and retained so presets behave like ka9q-radio.
    pub beam: bool,
    /// Beamformer A-input amplitude (`a-amp`, default 1).
    pub a_amp: f32,
    /// Beamformer A-input phase in degrees (`a-phase`, default 0).
    pub a_phase: f32,
    /// Beamformer B-input amplitude (`b-amp`, default 0).
    pub b_amp: f32,
    /// Beamformer B-input phase in degrees (`b-phase`, default 0).
    pub b_phase: f32,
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
    /// Interface parsed from a trailing `,iface` on `data =`, used for this
    /// channel's output sockets instead of the global interface.
    pub dest_iface: Option<String>,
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
            filter2_kaiser_beta: DEFAULT_KAISER_BETA,
            beam: false,
            a_amp: 1.0,
            a_phase: 0.0,
            b_amp: 0.0,
            b_phase: 0.0,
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
            dest_iface: None,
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

    /// Complex beamforming weights derived from `a-amp`/`a-phase` and
    /// `b-amp`/`b-phase`, matching `amp * csincospif(phase/180)` in modes.c.
    ///
    /// The weights are only meaningful when [`Self::beam`] is set.
    pub fn beam_weights(&self) -> (Complex32, Complex32) {
        (self.a_weight(), self.b_weight())
    }

    /// A-input beamforming weight (`a-amp * csincospif(a-phase/180)`).
    pub fn a_weight(&self) -> Complex32 {
        beam_weight(self.a_amp, self.a_phase)
    }

    /// B-input beamforming weight (`b-amp * csincospif(b-phase/180)`).
    pub fn b_weight(&self) -> Complex32 {
        beam_weight(self.b_amp, self.b_phase)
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
        let preset = section_preset(dict, section);
        if let (Some(p), Some(table)) = (preset, preset_table) {
            if table.section(p).is_some() {
                cfg.preset = p.to_string();
                cfg.apply_section(table, p, blocktime);
            }
        }
        cfg.apply_section(dict, section, blocktime);
        // Re-quantise the final rate.  modes.c rounds inside loadpreset() only
        // when the table has a `samprate` key, but this port builds the global
        // template with apply_section() (no overlap available), so a template
        // rate may still be unrounded; rounding here is idempotent for rates
        // that were already on the grid.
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
        if let Some(v) = sec.get("encoding").and_then(parse_encoding_value) {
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
        if let Some(v) = sec
            .get("filter2-kaiser-beta")
            .or_else(|| sec.get("filter2-kaiser"))
            .and_then(parse_number)
        {
            self.filter2_kaiser_beta = (v as f32).abs();
        }
        if let Some(v) = sec.get("filter2").and_then(|s| s.parse::<i32>().ok()) {
            // modes.c ignores an out-of-range filter2 and keeps the old value.
            let x = v.abs();
            if x <= MAX_FILTER2_BLOCKING {
                self.filter2 = x;
            }
        }
        // loadpreset() defaults `beam` to false on every call, so a section
        // that does not mention it explicitly disables inherited beamforming.
        self.beam = sec.get_bool("beam", false);
        if self.beam {
            // The per-input defaults are literals in modes.c, not the values
            // left over from a previous preset.
            self.a_amp = sec.get_float("a-amp", 1.0);
            self.a_phase = sec.get_float("a-phase", 0.0);
            self.b_amp = sec.get_float("b-amp", 0.0);
            self.b_phase = sec.get_float("b-phase", 0.0);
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
        self.resolve_dest_with_dns(default_port, true);
    }

    /// Resolve `data =`; when DNS is disabled, hash non-literal names like C.
    ///
    /// A C-style trailing `,iface` suffix is stripped before resolution and
    /// retained in [`Self::dest_iface`] so the channel's output sockets use
    /// that interface.
    pub fn resolve_dest_with_dns(&mut self, default_port: u16, dns: bool) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let (spec, iface) = crate::multicast::split_iface_suffix(&data);
        self.dest_iface = iface.map(str::to_string);
        if let Ok(mut sa) = spec.parse::<SocketAddr>() {
            if sa.port() == 0 {
                sa.set_port(default_port);
            }
            self.dest = Some(sa);
            return;
        }
        if let Ok(ip) = spec.parse::<std::net::IpAddr>() {
            self.dest = Some(SocketAddr::new(ip, default_port));
            return;
        }
        if dns {
            if let Ok(sa) = crate::multicast::parse_dest(spec, default_port) {
                self.dest = Some(sa);
                return;
            }
        }
        let addr = make_maddr(spec);
        let ip = std::net::Ipv4Addr::from(addr);
        self.dest = Some(SocketAddr::new(ip.into(), default_port));
    }
}

/// Parse an `encoding =` value with the aliases accepted by rtp.c's
/// `parse_encoding()`.
///
/// C returns `NO_ENCODING` for anything unrecognised (including "none"), and
/// `loadpreset()` then keeps the previous encoding; that is mirrored here by
/// returning `None`.
fn parse_encoding_value(s: &str) -> Option<Encoding> {
    let lower = s.trim().to_ascii_lowercase();
    let enc = match lower.as_str() {
        "s16" | "int" => Encoding::S16Be,
        "f32" | "float" => Encoding::F32Le,
        "f16" => Encoding::F16Le,
        "ax.25" => Encoding::Ax25,
        "μlaw" | "pcmu" => Encoding::MuLaw,
        "pcma" => Encoding::ALaw,
        other => Encoding::parse(other)?,
    };
    (!matches!(enc, Encoding::NoEncoding)).then_some(enc)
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

/// Complex beamforming weight: `amp * csincospif(phase/180)`.
fn beam_weight(amp: f32, phase_deg: f32) -> Complex32 {
    Complex32::from_polar(amp, std::f32::consts::PI * phase_deg / 180.0)
}

/// Round an output sample rate to an even multiple of `2*blockrate*(overlap-1)`.
pub fn round_samprate(x: u32, blocktime: f64, overlap: usize) -> u32 {
    let baserate = (2.0 / blocktime) * (overlap.saturating_sub(1)) as f64;
    if !(baserate > 0.0) || !baserate.is_finite() {
        return 0;
    }
    // C: lrint(baserate * round((double)x / baserate)).  round() is "ties
    // away from zero"; lrint() rounds ties to even, so use each deliberately.
    let n = (x as f64 / baserate).round();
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

/// Preset selected by a section: `mode` wins over `preset` (radio.c).
pub fn section_preset<'a>(dict: &'a Dictionary, section: &str) -> Option<&'a str> {
    dict.get(section, "mode")
        .or_else(|| dict.get(section, "preset"))
}

/// Preset selected for a new channel by `[global]`, defaulting to `am`.
///
/// radio.c reads `preset` first (default `am`) and then lets `mode` override
/// it, so `mode` takes precedence when both are present.
pub fn global_preset(dict: &Dictionary) -> &str {
    section_preset(dict, "global").unwrap_or(DEFAULT_PRESET)
}

/// Preset file named by `[global]`, if any.
///
/// `presets-file` overrides the older `mode-file`, matching radio.c:
/// `p = config_getstring("mode-file","presets.conf"); p =
/// config_getstring("presets-file",p);`.
pub fn preset_file(dict: &Dictionary) -> Option<PathBuf> {
    dict.get("global", "presets-file")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            dict.get("global", "mode-file")
                .filter(|s| !s.trim().is_empty())
        })
        .map(PathBuf::from)
}

/// Load the preset table named by a configuration dictionary.
pub fn load_presets_from_dict(dict: &Dictionary) -> Dictionary {
    let path = preset_file(dict);
    load_presets(path.as_deref())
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

/// Load a preset table, reporting a missing explicit file as an error.
///
/// radio.c treats an unreadable `presets-file`/`mode-file` as fatal
/// (`exit(EX_CONFIG)`); [`load_presets`] keeps the historical fallback to the
/// compiled-in table, while this variant lets a caller mirror the C exit.
pub fn load_presets_checked(path: Option<&Path>) -> Result<Dictionary> {
    match path {
        Some(p) => Dictionary::load(p),
        None => Ok(builtin_presets()),
    }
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

/// Validate every section of a preset table (radio.c `config_validate`).
///
/// Unknown preset keys are warnings only; the preset is still usable.
pub fn validate_presets(table: &Dictionary) -> usize {
    let mut bad = 0;
    for section in table.section_names() {
        bad += table.validate_section(section, CHANNEL_KEYS);
    }
    bad
}

/// `[global]` keys from radio.c's `Global_keys[]`, plus every channel key.
///
/// radio.c validates `[global]` with `config_validate_section(...,
/// Global_keys, Channel_keys)`, so both lists are accepted.  The port adds a
/// handful of hardware/dongle keys documented in [`GLOBAL_EXTENSIONS`].
pub const C_GLOBAL_KEYS: &[&str] = &[
    "advertise",
    "affinity",
    "blocktime",
    "data",
    "dc-cut",
    "description",
    "dns",
    "fft-plan-level",
    "fft-internal-threads",
    "fft-threads",
    "hardware",
    "iface",
    "lifetime",
    "mode-file",
    "mode",
    "overlap",
    "preset",
    "presets-file",
    "prio",
    "ring",
    "rtcp",
    "sap",
    "static",
    "status",
    "tos",
    "ttl",
    "update",
    "verbose",
    "wisdom-file",
];

/// Extra `[global]` keys accepted for front ends and this port's extensions.
pub const GLOBAL_EXTENSIONS: &[&str] = &["calibrate", "device", "frequency"];

/// The complete accepted `[global]` key set.
pub fn global_keys() -> Vec<&'static str> {
    let mut keys = C_GLOBAL_KEYS.to_vec();
    keys.extend_from_slice(GLOBAL_EXTENSIONS);
    keys.extend_from_slice(CHANNEL_KEYS);
    keys
}

/// Validate `[global]` against radio.c's global and channel key lists.
///
/// As in C this only warns and returns the number of unknown keys.
pub fn validate_global(dict: &Dictionary) -> usize {
    dict.validate_section("global", &global_keys())
}

/// Validate a whole radiod configuration dictionary.
///
/// `[global]` is checked against global+channel keys and every other section
/// except the hardware section is checked against the channel keys, mirroring
/// `loadconfig()`/`process_section()` in radio.c.  All findings are warnings.
pub fn validate_dictionary(dict: &Dictionary, hardware: &str) -> usize {
    let mut bad = validate_global(dict);
    for section in dict.section_names() {
        if section.eq_ignore_ascii_case("global") || section.eq_ignore_ascii_case(hardware) {
            continue;
        }
        bad += validate_channel_section(dict, section);
    }
    bad
}

/// FFTW plan quality (`fft-plan-level`), with the C names and default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FftPlanLevel {
    Estimate,
    Measure,
    #[default]
    Patient,
    Exhaustive,
    WisdomOnly,
}

impl FftPlanLevel {
    /// Parse the case-insensitive names accepted by radio.c.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "estimate" => Some(Self::Estimate),
            "measure" => Some(Self::Measure),
            "patient" => Some(Self::Patient),
            "exhaustive" => Some(Self::Exhaustive),
            "wisdom-only" => Some(Self::WisdomOnly),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Estimate => "estimate",
            Self::Measure => "measure",
            Self::Patient => "patient",
            Self::Exhaustive => "exhaustive",
            Self::WisdomOnly => "wisdom-only",
        }
    }
}

/// Process-wide `[global]` settings that are not part of a channel.
///
/// Field defaults follow `defaults.h`.  Channel-related global keys
/// (`lifetime`, `dc-cut`, `prio`, `advertise`, `dns`, ...) are also exposed
/// here for callers that need them before any [`ChannelConfig`] exists; they
/// are normally applied to channels through
/// [`ChannelConfig::apply_section`] on the `[global]` section.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalConfig {
    /// Requested FFT block time in seconds (`blocktime`).
    pub blocktime: f64,
    /// Fast-convolution overlap factor (`overlap`), at least 2.
    pub overlap: usize,
    /// Independent FFT worker threads (`fft-threads`), before clamping.
    pub fft_threads: i32,
    /// Threads internal to one FFT (`fft-internal-threads`).
    pub fft_internal_threads: i32,
    /// FFTW plan quality (`fft-plan-level`).
    pub fft_plan_level: FftPlanLevel,
    /// Requested ring buffer count (`ring`), before the C adjustments.
    pub ring: usize,
    /// Status update interval (`update`), frames.
    pub update: i32,
    /// Default multicast TTL (`ttl`).
    pub ttl: i32,
    /// IP type-of-service (`tos`).
    pub tos: i32,
    /// Experimental SAP announcements (`sap`).
    pub sap: bool,
    /// RTCP reports (`rtcp`).
    pub rtcp: bool,
    /// Use static (non-link-local) Avahi records (`static`).
    pub static_avahi: bool,
    /// Pin threads to CPUs (`affinity`).
    pub affinity: bool,
    /// Resolve `data =` names with DNS (`dns`).
    pub dns: bool,
    /// Advertise services with Avahi (`advertise`), default true.
    pub advertise: bool,
    /// Channel thread priority (`prio`).
    pub prio: i32,
    /// Default dynamic channel lifetime in seconds (`lifetime`).
    pub lifetime: f64,
    /// Default AM carrier-removal cutoff in Hz (`dc-cut`).
    pub dc_cut: f32,
    /// Verbosity added to the command line (`verbose`).
    pub verbose: i32,
    /// Effective preset name (`mode` over `preset`, default `am`).
    pub mode: String,
    /// Explicit preset table (`presets-file` over `mode-file`).
    pub preset_file: Option<PathBuf>,
    /// FFTW wisdom file (`wisdom-file`).
    pub wisdom_file: Option<PathBuf>,
    /// Multicast interface (`iface`).
    pub iface: Option<String>,
    /// Status/command group (`status`).
    pub status: Option<String>,
    /// Default channel data group (`data`).
    pub data: Option<String>,
    /// Front-end hardware section (`hardware`).
    pub hardware: Option<String>,
    /// Human-readable description (`description`).
    pub description: Option<String>,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            blocktime: crate::DEFAULT_BLOCKTIME,
            overlap: 5,
            fft_threads: 1,
            fft_internal_threads: 1,
            fft_plan_level: FftPlanLevel::Patient,
            ring: 4,
            update: DEFAULT_UPDATE,
            ttl: 0,
            tos: crate::multicast::DEFAULT_IP_TOS,
            sap: false,
            rtcp: false,
            static_avahi: false,
            affinity: false,
            dns: false,
            advertise: true,
            prio: DEFAULT_PRIO,
            lifetime: 0.0,
            dc_cut: 0.0,
            verbose: 0,
            mode: DEFAULT_PRESET.to_string(),
            preset_file: None,
            wisdom_file: None,
            iface: None,
            status: None,
            data: None,
            hardware: None,
            description: None,
        }
    }
}

impl GlobalConfig {
    /// Parse `[global]` over the built-in defaults.
    pub fn from_dictionary(dict: &Dictionary) -> Self {
        Self::from_dictionary_with(dict, Self::default()).0
    }

    /// Parse `[global]` over caller defaults (command-line overrides etc.).
    ///
    /// Returns the parsed settings and human-readable warnings.  Like
    /// radio.c, invalid values fall back to the previous/default setting and
    /// never abort startup.
    pub fn from_dictionary_with(dict: &Dictionary, mut base: Self) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();

        if let Some(value) = dict.get("global", "blocktime") {
            match parse_number(value) {
                Some(bt) if bt.abs().is_finite() && bt.abs() != 0.0 => base.blocktime = bt.abs(),
                _ => warnings.push(format!(
                    "Block time {value} invalid, default {} used",
                    base.blocktime
                )),
            }
        }

        if let Some(value) = dict.get("global", "overlap") {
            match parse_number(value) {
                Some(ol) => {
                    let ol = ol as i64;
                    if ol < 2 {
                        warnings.push(format!(
                            "Overlap {ol} invalid, default {} used",
                            base.overlap
                        ));
                    } else {
                        base.overlap = ol as usize;
                    }
                }
                None => warnings.push(format!(
                    "Overlap {value} invalid, default {} used",
                    base.overlap
                )),
            }
        }

        if let Some(v) = dict.get("global", "fft-threads").and_then(parse_number) {
            base.fft_threads = v as i32;
        }
        if let Some(v) = dict
            .get("global", "fft-internal-threads")
            .and_then(parse_number)
        {
            base.fft_internal_threads = v as i32;
        }
        if let Some(v) = dict.get("global", "fft-plan-level") {
            match FftPlanLevel::parse(v) {
                Some(level) => base.fft_plan_level = level,
                None => warnings.push(format!(
                    "fft-plan-level '{v}' unknown, keeping {}",
                    base.fft_plan_level.name()
                )),
            }
        }
        if let Some(v) = dict.get("global", "ring").and_then(parse_number) {
            base.ring = v.max(0.0) as usize;
        }
        if let Some(v) = dict.get("global", "update").and_then(parse_number) {
            base.update = v as i32;
        }
        if let Some(v) = dict.get("global", "ttl").and_then(parse_number) {
            base.ttl = v as i32;
        }
        if let Some(v) = dict.get("global", "tos").and_then(parse_number) {
            base.tos = v as i32;
        }
        base.sap = dict.get_bool("global", "sap", base.sap);
        base.rtcp = dict.get_bool("global", "rtcp", base.rtcp);
        base.static_avahi = dict.get_bool("global", "static", base.static_avahi);
        base.affinity = dict.get_bool("global", "affinity", base.affinity);
        base.dns = dict.get_bool("global", "dns", base.dns);
        base.advertise = dict.get_bool("global", "advertise", base.advertise);
        if let Some(v) = dict.get("global", "prio").and_then(parse_number) {
            base.prio = v as i32;
        }
        if let Some(v) = dict.get("global", "lifetime").and_then(parse_number) {
            base.lifetime = v;
        }
        if let Some(v) = dict.get("global", "dc-cut").and_then(parse_number) {
            base.dc_cut = v as f32;
        }
        if let Some(v) = dict.get("global", "verbose").and_then(parse_number) {
            base.verbose = v as i32;
        }

        base.mode = global_preset(dict).to_string();
        base.preset_file = preset_file(dict);
        base.wisdom_file = dict
            .get("global", "wisdom-file")
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        base.iface = dict
            .get("global", "iface")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        base.status = dict
            .get("global", "status")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        base.data = dict
            .get("global", "data")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        base.hardware = dict
            .get("global", "hardware")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        base.description = dict
            .get("global", "description")
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        (base, warnings)
    }

    /// FFT worker thread count clamped the way `setup_hardware()` does.
    pub fn worker_threads(&self) -> usize {
        self.fft_threads.clamp(0, (MAX_ND - 1) as i32) as usize
    }

    /// Ring buffer count after the C adjustments: at most `MAX_ND`, and
    /// always at least one more than the worker thread count.
    pub fn ring_buffers(&self) -> usize {
        let mut nd = self.ring.min(MAX_ND);
        if nd < self.worker_threads() + 1 {
            nd = self.worker_threads() + 1;
        }
        nd
    }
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
    let has_rate = table.section(name).is_some_and(|s| s.contains("samprate"));
    cfg.apply_section(table, name, blocktime);
    if has_rate {
        cfg.samprate = round_samprate(cfg.samprate, blocktime, overlap);
    }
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

    /// `data = target[:port][,iface]` keeps the interface and resolves the
    /// same group the suffix-free name would.
    #[test]
    fn data_destination_accepts_an_interface_suffix() {
        let mut cfg = ChannelConfig::default();
        cfg.data = Some("239.1.2.3:5004,eth0".into());
        cfg.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        assert_eq!(
            cfg.dest,
            Some("239.1.2.3:5004".parse::<SocketAddr>().unwrap())
        );
        assert_eq!(cfg.dest_iface.as_deref(), Some("eth0"));

        // Named group: the suffix is stripped before hashing, so the group is
        // identical to the one without an interface.
        cfg.data = Some("site.example,lo".into());
        cfg.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        let want = SocketAddr::new(
            std::net::Ipv4Addr::from(make_maddr("site.example")).into(),
            crate::DEFAULT_RTP_PORT,
        );
        assert_eq!(cfg.dest, Some(want));
        assert_eq!(cfg.dest_iface.as_deref(), Some("lo"));

        // Resolving a suffix-free value clears a stale interface.
        cfg.data = Some("site.example".into());
        cfg.resolve_dest_with_dns(crate::DEFAULT_RTP_PORT, false);
        assert!(cfg.dest_iface.is_none());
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
    fn round_samprate_matches_c_round_and_lrint() {
        // base rate = (2/0.02)*(5-1) = 400 Hz.
        // C round() puts 2.5 and 0.5 away from zero (3 and 1), so the result
        // is 1200 and 400 -- not the ties-to-even 800 and 0.
        assert_eq!(round_samprate(1000, 0.02, 5), 1200);
        assert_eq!(round_samprate(200, 0.02, 5), 400);
        assert_eq!(round_samprate(24_000, 0.02, 5), 24_000);
        // Exact multiples are unchanged.
        assert_eq!(round_samprate(800, 0.02, 5), 800);
        // The final lrint() still rounds ties to even: base 2.5, n = 1.
        assert_eq!(round_samprate(2, 0.8, 2), 2);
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

    #[test]
    fn every_c_global_and_channel_key_is_accepted() {
        // Literal copies of radio.c Global_keys[] and modes.c Channel_keys[].
        const C_GLOBAL: &[&str] = &[
            "advertise",
            "affinity",
            "blocktime",
            "data",
            "dc-cut",
            "description",
            "dns",
            "fft-plan-level",
            "fft-internal-threads",
            "fft-threads",
            "hardware",
            "iface",
            "lifetime",
            "mode-file",
            "mode",
            "overlap",
            "preset",
            "presets-file",
            "prio",
            "ring",
            "rtcp",
            "sap",
            "static",
            "status",
            "tos",
            "ttl",
            "update",
            "verbose",
            "wisdom-file",
        ];
        #[rustfmt::skip]
        const C_CHANNEL: &[&str] = &[
            "a-amp", "a-phase", "advertise", "agc", "b-amp", "b-phase", "beam", "bitrate",
            "buffer", "channels", "conj", "ctcss", "data", "dc-cut", "deemph-gain", "deemph-tc",
            "demod", "disable", "dns", "encoding", "envelope", "except", "except0", "except1",
            "except2", "except3", "except4", "except5", "except6", "except7", "except8", "except9",
            "extend", "filter2", "freq", "freq0", "freq1", "freq2", "freq3", "freq4", "freq5",
            "freq6", "freq7", "freq8", "freq9", "gain", "hang-time", "headroom", "high",
            "kaiser-beta", "low", "mode", "mono", "opus-application", "opus-bitrate", "opus-dtx",
            "opus-fec", "opus-signal", "pacing", "pl", "pll-bw", "pll", "preset", "raster",
            "raster0", "raster1", "raster2", "raster3", "raster4", "raster5", "raster6", "raster7",
            "raster8", "raster9", "recovery-rate", "samprate", "shift", "snr-squelch", "square",
            "squelch-close", "squelch-open", "squelch-tail", "squelchtail", "stereo",
            "threshold-extend", "threshold", "tone", "tone0", "tone1", "tone2", "tone3", "tone4",
            "tone5", "tone6", "tone7", "tone8", "tone9", "ttl", "update",
        ];
        for key in C_GLOBAL {
            let d = Dictionary::parse(&format!("[global]\n{key} = 1\n")).unwrap();
            assert_eq!(validate_global(&d), 0, "[global] {key} rejected");
        }
        for key in C_CHANNEL {
            let d = Dictionary::parse(&format!("[ch]\n{key} = 1\n")).unwrap();
            assert_eq!(
                validate_channel_section(&d, "ch"),
                0,
                "channel key {key} rejected"
            );
            // The same channel keys are legal in [global] in radio.c.
            let d = Dictionary::parse(&format!("[global]\n{key} = 1\n")).unwrap();
            assert_eq!(validate_global(&d), 0, "[global] {key} rejected");
        }
    }

    #[test]
    fn beam_weights_match_c_sincos_pi() {
        let dict = Dictionary::parse(
            "[x]\nbeam = yes\na-amp = 2\na-phase = 180\nb-amp = 0.5\nb-phase = 90\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&dict, "x", 0.02);
        assert!(cfg.beam);
        assert_eq!(cfg.a_amp, 2.0);
        assert_eq!(cfg.a_phase, 180.0);
        let (a, b) = cfg.beam_weights();
        // csincospif(1) = cos(pi) + i sin(pi) = -1 (+epsilon i).
        assert!((a.re - -2.0).abs() < 1e-5);
        assert!(a.im.abs() < 1e-5);
        // csincospif(0.5) = i.
        assert!(b.re.abs() < 1e-6);
        assert!((b.im - 0.5).abs() < 1e-6);
    }

    #[test]
    fn beam_defaults_and_per_section_reset() {
        let dict = Dictionary::parse(
            "[g]\nbeam = yes\na-amp = 3\na-phase = 45\nb-amp = 2\nb-phase = 10\n\
             [partial]\nbeam = yes\n[off]\nbeam = no\na-amp = 9\n[plain]\ngain = 1\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&dict, "g", 0.02);
        assert!(cfg.beam);
        assert_eq!(
            (cfg.a_amp, cfg.a_phase, cfg.b_amp, cfg.b_phase),
            (3.0, 45.0, 2.0, 10.0)
        );

        // modes.c gives the per-input parameters literal defaults on every
        // load, so a bare `beam = yes` restores 1/0/0/0.
        cfg.apply_section(&dict, "partial", 0.02);
        assert_eq!(
            (cfg.a_amp, cfg.a_phase, cfg.b_amp, cfg.b_phase),
            (1.0, 0.0, 0.0, 0.0)
        );

        // `beam` defaults to false, so a later section disables inheritance
        // and leaves the old weights unused, exactly like loadpreset().
        cfg.apply_section(&dict, "plain", 0.02);
        assert!(!cfg.beam);
        assert_eq!(cfg.a_amp, 1.0);

        // Parameters are ignored entirely unless beamforming is enabled.
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&dict, "off", 0.02);
        assert!(!cfg.beam);
        assert_eq!(cfg.a_amp, 1.0);
    }

    #[test]
    fn global_config_defaults_match_defaults_h() {
        let g = GlobalConfig::default();
        assert_eq!(g.blocktime, crate::DEFAULT_BLOCKTIME);
        assert_eq!(g.overlap, 5);
        assert_eq!(g.fft_threads, 1);
        assert_eq!(g.fft_internal_threads, 1);
        assert_eq!(g.fft_plan_level, FftPlanLevel::Patient);
        assert_eq!(g.ring, 4);
        assert_eq!(g.update, DEFAULT_UPDATE);
        assert_eq!(g.ttl, DEFAULT_TTL);
        assert_eq!(g.tos, 46 << 2);
        assert!(!g.sap);
        assert!(!g.rtcp);
        assert!(!g.static_avahi);
        assert!(!g.affinity);
        assert!(!g.dns);
        assert!(g.advertise);
        assert_eq!(g.prio, DEFAULT_PRIO);
        assert_eq!(g.lifetime, 0.0);
        assert_eq!(g.dc_cut, 0.0);
        assert_eq!(g.mode, "am");
        assert_eq!(g.preset_file, None);
        assert_eq!(g.worker_threads(), 1);
        assert_eq!(g.ring_buffers(), 4);
    }

    #[test]
    fn global_config_parses_process_wide_keys() {
        let d = Dictionary::parse(
            "[global]\n\
             blocktime = .01\noverlap = 3\nfft-threads = 20\nfft-internal-threads = 3\n\
             fft-plan-level = exhaustive\nring = 2\nupdate = 50\nttl = 3\ntos = 184\n\
             sap = yes\nrtcp = yes\nstatic = yes\naffinity = yes\ndns = yes\n\
             advertise = no\nprio = 1\nlifetime = 30\ndc-cut = 100\nverbose = 2\n\
             mode-file = old.conf\npresets-file = new.conf\nwisdom-file = /tmp/wisdom\n\
             iface = eth0\nstatus = status.local\ndata = data.local\n\
             hardware = sig_gen\ndescription = test rig\n",
        )
        .unwrap();
        let (g, warnings) = GlobalConfig::from_dictionary_with(&d, GlobalConfig::default());
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(g.blocktime, 0.01);
        assert_eq!(g.overlap, 3);
        assert_eq!(g.fft_threads, 20);
        // setup_hardware() clamps worker threads to MAX_ND-1.
        assert_eq!(g.worker_threads(), MAX_ND - 1);
        // A zero/small ring is raised to worker threads + 1.
        assert_eq!(g.ring_buffers(), MAX_ND);
        assert_eq!(g.fft_internal_threads, 3);
        assert_eq!(g.fft_plan_level, FftPlanLevel::Exhaustive);
        assert_eq!(g.update, 50);
        assert_eq!(g.ttl, 3);
        assert_eq!(g.tos, 184);
        assert!(g.sap && g.rtcp && g.static_avahi && g.affinity && g.dns);
        assert!(!g.advertise);
        assert_eq!(g.lifetime, 30.0);
        assert_eq!(g.dc_cut, 100.0);
        assert_eq!(g.verbose, 2);
        // presets-file wins over mode-file.
        assert_eq!(g.preset_file.as_deref(), Some(Path::new("new.conf")));
        assert_eq!(g.wisdom_file.as_deref(), Some(Path::new("/tmp/wisdom")));
        assert_eq!(g.iface.as_deref(), Some("eth0"));
        assert_eq!(g.status.as_deref(), Some("status.local"));
        assert_eq!(g.data.as_deref(), Some("data.local"));
        assert_eq!(g.hardware.as_deref(), Some("sig_gen"));
        assert_eq!(g.description.as_deref(), Some("test rig"));
    }

    #[test]
    fn global_config_invalid_values_warn_and_keep_defaults() {
        let d =
            Dictionary::parse("[global]\nblocktime = nope\noverlap = 1\nfft-plan-level = turbo\n")
                .unwrap();
        let (g, warnings) = GlobalConfig::from_dictionary_with(&d, GlobalConfig::default());
        assert_eq!(g.blocktime, crate::DEFAULT_BLOCKTIME);
        assert_eq!(g.overlap, 5);
        assert_eq!(g.fft_plan_level, FftPlanLevel::Patient);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        // These are warnings, not errors: parsing completed normally.

        let d = Dictionary::parse("[global]\nblocktime = 0\n").unwrap();
        let (g, warnings) = GlobalConfig::from_dictionary_with(&d, GlobalConfig::default());
        assert_eq!(g.blocktime, crate::DEFAULT_BLOCKTIME);
        assert_eq!(warnings.len(), 1);

        let d = Dictionary::parse("[global]\noverlap = many\n").unwrap();
        let (g, warnings) = GlobalConfig::from_dictionary_with(&d, GlobalConfig::default());
        assert_eq!(g.overlap, 5);
        assert_eq!(warnings.len(), 1);

        // A negative block time is treated as its magnitude, like fabs().
        let d = Dictionary::parse("[global]\nblocktime = -0.02\n").unwrap();
        let g = GlobalConfig::from_dictionary(&d);
        assert_eq!(g.blocktime, 0.02);
    }

    #[test]
    fn ff_plan_level_parses_c_names() {
        assert_eq!(FftPlanLevel::parse("PATIENT"), Some(FftPlanLevel::Patient));
        assert_eq!(
            FftPlanLevel::parse("wisdom-only"),
            Some(FftPlanLevel::WisdomOnly)
        );
        assert_eq!(FftPlanLevel::parse("turbo"), None);
        for level in [
            FftPlanLevel::Estimate,
            FftPlanLevel::Measure,
            FftPlanLevel::Patient,
            FftPlanLevel::Exhaustive,
            FftPlanLevel::WisdomOnly,
        ] {
            assert_eq!(FftPlanLevel::parse(level.name()), Some(level));
        }
    }

    #[test]
    fn preset_selection_key_precedence_and_default() {
        // radio.c: preset (default "am") then mode overrides it.
        assert_eq!(
            global_preset(&Dictionary::parse("[global]\n").unwrap()),
            "am"
        );
        assert_eq!(
            global_preset(&Dictionary::parse("[global]\npreset = usb\n").unwrap()),
            "usb"
        );
        assert_eq!(
            global_preset(&Dictionary::parse("[global]\npreset = usb\nmode = lsb\n").unwrap()),
            "lsb"
        );
        // Section selection follows the same mode-over-preset rule.
        let d = Dictionary::parse("[ch]\npreset = usb\nmode = lsb\n").unwrap();
        assert_eq!(section_preset(&d, "ch"), Some("lsb"));
        assert_eq!(section_preset(&d, "missing"), None);
    }

    #[test]
    fn preset_file_precedence_matches_radio_c() {
        let d = Dictionary::parse("[global]\nmode-file = old.conf\n").unwrap();
        assert_eq!(preset_file(&d).as_deref(), Some(Path::new("old.conf")));
        let d =
            Dictionary::parse("[global]\nmode-file = old.conf\npresets-file = new.conf\n").unwrap();
        assert_eq!(preset_file(&d).as_deref(), Some(Path::new("new.conf")));
        let d = Dictionary::parse("[global]\npresets-file = new.conf\n").unwrap();
        assert_eq!(preset_file(&d).as_deref(), Some(Path::new("new.conf")));
        // Empty values are ignored, and there is no file by default.
        let d = Dictionary::parse("[global]\nmode-file =\n").unwrap();
        assert_eq!(preset_file(&d), None);
        assert_eq!(preset_file(&Dictionary::parse("[global]\n").unwrap()), None);
    }

    #[test]
    fn missing_preset_file_falls_back_or_errors() {
        let missing = Path::new("/nonexistent/ka9q-radio-presets.conf");
        // load_presets() keeps the historical built-in fallback.
        let table = load_presets(Some(missing));
        assert!(table.section("am").is_some());
        // The checked variant mirrors radio.c's fatal EX_CONFIG.
        assert!(load_presets_checked(Some(missing)).is_err());
        assert!(load_presets_checked(None).unwrap().section("am").is_some());
    }

    #[test]
    fn load_presets_from_dict_uses_presets_file() {
        let dir = std::env::temp_dir().join(format!(
            "ka9q-radio-presets-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("presets.conf");
        std::fs::write(&path, "[custom]\ndemod = fm\nsamprate = 24k\n").unwrap();
        let d = Dictionary::parse(&format!(
            "[global]\nmode-file = ignored.conf\npresets-file = {}\n",
            path.display()
        ))
        .unwrap();
        let table = load_presets_from_dict(&d);
        assert!(table.section("custom").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_presets_warns_on_unknown_keys() {
        let table = Dictionary::parse(
            "[good]\ndemod = linear\n[a-amp] = 2\n[nope]\nbogus-key = 1\nalso-bad = 2\n",
        )
        .unwrap();
        // Both unknown keys in [nope] are counted but the section survives.
        assert_eq!(validate_presets(&table), 2);
        assert!(table.section("nope").is_some());
        assert_eq!(validate_presets(&builtin_presets()), 0);
    }

    #[test]
    fn validate_dictionary_checks_global_and_channels_but_skips_hardware() {
        let d = Dictionary::parse(
            "[global]\nhardware = rig\nsamprte = 24000\n\
             [rig]\ndevice = sig_gen\nnot-a-channel-key = 1\n\
             [ch]\nfreq = 14.074m\nbogus = 1\n",
        )
        .unwrap();
        assert_eq!(validate_dictionary(&d, "rig"), 2);
    }

    #[test]
    fn samprate_is_quantised_including_inherited_rates() {
        let p = builtin_presets();
        // This port's radiod builds the [global] template with apply_section()
        // instead of loadpreset(), so from_section() re-quantises whatever rate
        // it inherits.  On-grid rates (the normal case) are unchanged.
        let dict = Dictionary::parse("[band]\nfreq = 14m074000\n").unwrap();
        let mut base = ChannelConfig::default();
        base.samprate = 12_345;
        let cfg = ChannelConfig::from_section(&dict, "band", Some(&p), 0.02, 5, &base);
        assert_eq!(cfg.samprate, 12_400);

        // An explicit samprate is quantised to the 400 Hz grid.
        let dict = Dictionary::parse("[band]\nsamprate = 12.345k\n").unwrap();
        let cfg = ChannelConfig::from_section(&dict, "band", Some(&p), 0.02, 5, &base);
        assert_eq!(cfg.samprate, 12_400);

        // A rate from a preset is quantised the same way.
        let dict = Dictionary::parse("[band]\nmode = oddrate\n").unwrap();
        let table = Dictionary::parse("[oddrate]\nsamprate = 12.345k\n").unwrap();
        let cfg = ChannelConfig::from_section(&dict, "band", Some(&table), 0.02, 5, &base);
        assert_eq!(cfg.samprate, 12_400);

        // Already-quantised rates survive unchanged.
        let mut base = ChannelConfig::default();
        base.samprate = 24_000;
        let cfg = ChannelConfig::from_section(
            &Dictionary::parse("[band]\nfreq = 14m074000\n").unwrap(),
            "band",
            Some(&p),
            0.02,
            5,
            &base,
        );
        assert_eq!(cfg.samprate, 24_000);
    }

    #[test]
    fn duplicate_preset_keys_are_last_wins() {
        let table = Dictionary::parse(
            "[dup]\ndemod = fm\nsamprate = 24k\ndemod = linear\nlow = -1k\nlow = -2k\n",
        )
        .unwrap();
        let cfg = from_preset("dup", &table, 0.02).unwrap();
        assert_eq!(cfg.demod, DemodType::Linear);
        assert_eq!(cfg.low, -2_000.0);
    }

    #[test]
    fn global_lifetime_and_advertise_reach_the_channel_template() {
        let d = Dictionary::parse(
            "[global]\nlifetime = 1.5\ndc-cut = 200\nadvertise = no\ndns = yes\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&d, "global", 0.02);
        // 1.5 s / 20 ms frame = 75 frames.
        assert_eq!(cfg.lifetime_blocks, 75);
        assert_eq!(cfg.dc_cut, 200.0);
        assert!(!cfg.advertise);
        assert!(cfg.use_dns);
    }

    #[test]
    fn round_samprate_tracks_overlap_and_blocktime() {
        // baserate = (2/0.01) * (3-1) = 400 Hz; 2.5 rounds away from zero.
        assert_eq!(round_samprate(1000, 0.01, 3), 1200);
        // baserate = (2/0.02) * (2-1) = 100 Hz.
        assert_eq!(round_samprate(1150, 0.02, 2), 1200);
        // No valid base rate.
        assert_eq!(round_samprate(12_000, 0.02, 1), 0);
    }

    #[test]
    fn encoding_aliases_match_rtp_c() {
        let d = Dictionary::parse(
            "[s16]\nencoding = s16\n[float]\nencoding = float\n[ax25]\nencoding = ax.25\n\
             [ulaw]\nencoding = pcmu\n[alaw]\nencoding = pcma\n[none]\nencoding = none\n",
        )
        .unwrap();
        let mut cfg = ChannelConfig::default();
        cfg.apply_section(&d, "s16", 0.02);
        assert_eq!(cfg.encoding, Encoding::S16Be);
        cfg.apply_section(&d, "float", 0.02);
        assert_eq!(cfg.encoding, Encoding::F32Le);
        cfg.apply_section(&d, "ax25", 0.02);
        assert_eq!(cfg.encoding, Encoding::Ax25);
        cfg.apply_section(&d, "ulaw", 0.02);
        assert_eq!(cfg.encoding, Encoding::MuLaw);
        cfg.apply_section(&d, "alaw", 0.02);
        assert_eq!(cfg.encoding, Encoding::ALaw);
        // C's parse_encoding("none") yields NO_ENCODING, which loadpreset()
        // treats as invalid and leaves the previous value alone.
        cfg.apply_section(&d, "none", 0.02);
        assert_eq!(cfg.encoding, Encoding::ALaw);
    }

    #[test]
    fn default_preset_is_am() {
        let p = builtin_presets();
        assert!(p.section(DEFAULT_PRESET).is_some());
        let cfg = from_preset(DEFAULT_PRESET, &p, 0.02).unwrap();
        assert_eq!(cfg.demod, DemodType::Linear);
        assert_eq!(cfg.samprate, 12_000);
    }
}
