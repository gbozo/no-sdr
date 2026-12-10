//! Front-end sources (`sig_gen.c`, `rtlsdr.c`, `rx888.c`, `soapy.c`, ...).
//!
//! All sources expose the same blocking [`Source`] trait.  Native hardware
//! drivers are opened at run time where possible (libRTL-SDR and SoapySDR via
//! `dlopen`), so building the port does not require any SDR SDK.

pub mod file;
pub mod gain;
pub mod librtlsdr;
pub mod native;
pub mod rtl_tcp;
pub mod sig_gen;
pub mod soapy;

use std::net::SocketAddr;
use std::path::PathBuf;

use num_complex::Complex32;

use crate::config::{parse_number, Dictionary};
use crate::multicast::parse_dest;
use crate::{Error, Result};

/// A source of complex (or real-as-I) baseband samples.
pub trait Source: Send {
    /// Nominal sample rate in Hz.
    fn sample_rate(&self) -> f64;
    /// Current centre frequency in Hz.
    fn frequency(&self) -> f64;
    /// True if the device delivers real samples (the Q component is zero).
    fn is_real(&self) -> bool;
    /// Number of bits per A/D sample (for level calibration).
    fn bits_per_sample(&self) -> u32 {
        16
    }
    /// Front-end description for status beacons.
    fn description(&self) -> String;
    /// Blocking read of up to `buf.len()` complex samples.  Returns the number
    /// of samples written; `Ok(0)` means end of stream.
    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize>;
    /// Tune to a new frequency.  Returns the actual frequency.
    fn tune(&mut self, hz: f64) -> Result<f64>;
    /// Set fractional frequency calibration (`calibrate`).
    fn set_calibration(&mut self, _cal: f64) -> Result<()> {
        Ok(())
    }
    /// Set the crystal correction in parts per million, where the driver or
    /// protocol exposes it separately from `calibrate`.
    fn set_ppm(&mut self, _ppm: i32) -> Result<()> {
        Err(Error::Unavailable(
            "frequency correction not supported by this front end".into(),
        ))
    }
    /// True when the source already applies the configured RF gain and
    /// attenuation to its own samples (the synthetic generator does), so the
    /// reader must not apply the analog-gain correction again.
    fn applies_configured_gain(&self) -> bool {
        false
    }
    /// Enable/disable hardware AGC.
    fn set_agc(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    /// Set RTL-SDR direct sampling mode (0/1/2).
    fn set_direct_sampling(&mut self, _mode: i32) -> Result<()> {
        Ok(())
    }
    /// Enable/disable offset tuning.
    fn set_offset_tuning(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    /// Whether hardware AGC is currently enabled, where the driver knows.
    fn agc_enabled(&self) -> bool {
        false
    }
    /// Set gain in dB.  Returns the actual gain.
    fn set_gain(&mut self, _db: f32) -> Result<f32> {
        Ok(0.0)
    }
    /// Current RF gain in dB, where the source tracks it.  Used to seed the
    /// front-end status (and therefore `scale_AD`) before the first command.
    fn gain_db(&self) -> Option<f32> {
        None
    }
    /// Set attenuation in dB (RX-888 style).
    fn set_attenuation(&mut self, _db: f32) -> Result<f32> {
        Ok(0.0)
    }
    /// Bias tee control, where supported.
    fn set_bias_tee(&mut self, _on: bool) -> Result<()> {
        Err(Error::Unavailable("bias tee not supported".into()))
    }
    /// Total sample count delivered since start.
    fn samples(&self) -> u64 {
        0
    }
    /// Count of A/D overranges, if reported.
    fn overranges(&self) -> u64 {
        0
    }
    fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Front-end configuration, parsed from `[global]` and the hardware section.
#[derive(Debug, Clone)]
pub struct FrontendConfig {
    pub hardware: String,
    pub device: String,
    pub description: String,
    /// True when `description` came from the config file rather than the
    /// default; sources that report a device name use this to decide whether
    /// the operator's text wins.
    pub description_explicit: bool,
    pub samprate: f64,
    pub frequency: f64,
    pub calibrate: f64,
    /// Crystal correction in ppm, passed to drivers that expose it.
    pub ppm: i32,
    pub iface: Option<String>,
    pub gain: Option<f32>,
    pub atten: Option<f32>,
    /// Front-end level calibration added to `gaincal`/`rf_level_cal`.
    pub gaincal: Option<f32>,
    pub agc: bool,
    pub bias: bool,
    pub is_real: bool,
    pub bits: u32,
    /// RTL-SDR direct sampling: 0 = tuner, 1 = I, 2 = Q.
    pub direct_sampling: i32,
    /// RTL-SDR offset tuning (the R82xx rejects it, but keep the request).
    pub offset_tuning: bool,
    pub if_fraction: f32,
    pub min_if: f32,
    pub max_if: f32,
    pub device_index: usize,
    pub serial: Option<String>,
    /// SoapySDR RX channel number.
    pub soapy_channel: usize,
    /// SoapySDR stream format: CF32, CS16 or CS8.
    pub soapy_format: Option<String>,
    /// SoapySDR antenna name (`antenna =`).
    pub antenna: Option<String>,
    pub file: Option<PathBuf>,
    pub loop_file: bool,
    pub rtl_tcp: Option<SocketAddr>,
    pub soapy_args: Vec<(String, String)>,
    pub siggen: sig_gen::SigGenConfig,
}

impl Default for FrontendConfig {
    fn default() -> Self {
        Self {
            hardware: "sig_gen".into(),
            device: String::new(),
            description: "synthetic".into(),
            description_explicit: false,
            samprate: 2_400_000.0,
            frequency: 100_000_000.0,
            calibrate: 0.0,
            ppm: 0,
            iface: None,
            gain: None,
            atten: None,
            gaincal: None,
            agc: false,
            bias: false,
            is_real: false,
            bits: 16,
            direct_sampling: 0,
            offset_tuning: false,
            if_fraction: 0.5,
            min_if: -0.5,
            max_if: 0.5,
            device_index: 0,
            serial: None,
            soapy_channel: 0,
            soapy_format: None,
            antenna: None,
            file: None,
            loop_file: true,
            rtl_tcp: None,
            soapy_args: Vec::new(),
            siggen: sig_gen::SigGenConfig::default(),
        }
    }
}

impl FrontendConfig {
    /// Parse `[global]` plus the hardware section named by `hardware =`.
    pub fn from_dictionary(dict: &Dictionary) -> Result<Self> {
        let hardware = dict
            .get_string("global", "hardware", "")
            .to_ascii_lowercase();
        let hardware = if hardware.is_empty() {
            "sig_gen".to_string()
        } else {
            hardware
        };
        let mut cfg = Self::default();
        cfg.hardware = hardware.clone();
        cfg.if_fraction = if matches!(
            hardware.as_str(),
            "rtlsdr" | "rtl-sdr" | "rtl" | "soapy" | "bladerf" | "funcube"
        ) {
            0.47
        } else {
            0.5
        };
        if let Some(v) = dict.get("global", "description") {
            cfg.description = v.to_string();
            cfg.description_explicit = true;
        } else {
            // Keep the historical default text for callers that read
            // `FrontendConfig::description` directly; status uses the source
            // description when the operator did not set one.
            cfg.description = "ka9q-radio".to_string();
        }
        cfg.samprate = dict
            .get("global", "samprate")
            .and_then(parse_number)
            .unwrap_or(cfg.samprate);
        cfg.frequency = dict
            .get("global", "frequency")
            .and_then(parse_number)
            .unwrap_or(cfg.frequency);
        cfg.iface = dict
            .get("global", "iface")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(dev) = dict.get(&hardware, "device") {
            cfg.device = dev.to_string();
        }
        if let Some(v) = dict.get(&hardware, "description") {
            cfg.description = v.to_string();
            cfg.description_explicit = true;
        }
        if let Some(v) = dict.get(&hardware, "samprate").and_then(parse_number) {
            cfg.samprate = v;
        } else if let Some(v) = dict.get("global", &format!("{hardware}-samprate")) {
            cfg.samprate = parse_number(v).unwrap_or(cfg.samprate);
        }
        if let Some(v) = dict.get(&hardware, "frequency").and_then(parse_number) {
            cfg.frequency = v;
        }
        if let Some(v) = dict.get(&hardware, "calibrate").and_then(parse_number) {
            cfg.calibrate = v;
        }
        if let Some(v) = dict
            .get(&hardware, "ppm")
            .or_else(|| dict.get(&hardware, "ppm-correction"))
            .or_else(|| dict.get(&hardware, "ppm_correction"))
            .and_then(parse_number)
        {
            cfg.ppm = v.round() as i32;
        }
        if let Some(v) = dict
            .get(&hardware, "if-fraction")
            .or_else(|| dict.get(&hardware, "if_fraction"))
            .and_then(parse_number)
        {
            if v > 0.0 && v <= 0.5 {
                cfg.if_fraction = v as f32;
            }
        }
        for key in ["gain", "rfgain", "rxgain", "fegain"] {
            if let Some(v) = dict.get(&hardware, key).and_then(parse_number) {
                cfg.gain = Some(v as f32);
                break;
            }
        }
        for key in ["atten", "att", "rfatten", "featten"] {
            if let Some(v) = dict.get(&hardware, key).and_then(parse_number) {
                cfg.atten = Some(v as f32);
                break;
            }
        }
        if let Some(v) = dict
            .get(&hardware, "gaincal")
            .or_else(|| dict.get(&hardware, "gain-cal"))
            .and_then(parse_number)
        {
            cfg.gaincal = Some(v as f32);
        }
        if let Some(v) = dict.get(&hardware, "agc") {
            cfg.agc = crate::config::parse_bool(v);
        }
        if let Some(v) = dict.get(&hardware, "bias") {
            cfg.bias = crate::config::parse_bool(v);
        }
        if let Some(v) = dict.get(&hardware, "isreal") {
            cfg.is_real = crate::config::parse_bool(v);
        }
        if let Some(v) = dict.get(&hardware, "bits") {
            cfg.bits = v.parse().unwrap_or(cfg.bits);
        }
        if let Some(v) = dict
            .get(&hardware, "direct_sampling")
            .or_else(|| dict.get(&hardware, "direct-sampling"))
        {
            cfg.direct_sampling =
                v.parse()
                    .unwrap_or_else(|_| if crate::config::parse_bool(v) { 1 } else { 0 });
        }
        if let Some(v) = dict
            .get(&hardware, "offset_tuning")
            .or_else(|| dict.get(&hardware, "offset-tuning"))
        {
            cfg.offset_tuning = crate::config::parse_bool(v);
        }
        if let Some(v) = dict.get(&hardware, "serial") {
            cfg.serial = Some(v.to_string());
        }
        if let Some(v) = dict.get(&hardware, "index") {
            cfg.device_index = v.parse().unwrap_or(0);
        }
        if let Some(v) = dict.get(&hardware, "channel") {
            cfg.soapy_channel = v.parse().unwrap_or(0);
        }
        if let Some(v) = dict.get(&hardware, "format") {
            cfg.soapy_format = Some(v.trim().to_ascii_uppercase());
        }
        if let Some(v) = dict.get(&hardware, "antenna") {
            if !v.is_empty() {
                cfg.antenna = Some(v.to_string());
            }
        }
        if let Some(v) = dict
            .get(&hardware, "file")
            .or_else(|| dict.get(&hardware, "path"))
        {
            cfg.file = Some(PathBuf::from(v));
        }
        if let Some(v) = dict.get(&hardware, "loop") {
            cfg.loop_file = crate::config::parse_bool(v);
        }
        if let Some(v) = dict
            .get(&hardware, "rtl_tcp")
            .or_else(|| dict.get(&hardware, "host"))
        {
            cfg.rtl_tcp = parse_dest(v, 1234).ok();
        }
        // Soapy arguments come from `device = driver=...,serial=...`, an
        // explicit `driver =` key, and `args = ...`.  Only harvest them for
        // backends that are actually opened through SoapySDR.
        if matches!(cfg.hardware.as_str(), "soapy" | "bladerf" | "funcube")
            || cfg.device.starts_with("driver=")
        {
            if let Some(driver) = dict.get(&hardware, "driver") {
                let driver = driver
                    .trim()
                    .strip_prefix("driver=")
                    .unwrap_or(driver.trim());
                if !driver.is_empty() {
                    cfg.soapy_args
                        .push(("driver".to_string(), driver.to_string()));
                }
            }
            for part in cfg
                .device
                .split(',')
                .chain(dict.get(&hardware, "args").unwrap_or("").split(','))
            {
                if let Some((k, v)) = part.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() && !v.is_empty() {
                        cfg.soapy_args.push((k.to_string(), v.to_string()));
                    }
                }
            }
        }
        cfg.siggen =
            sig_gen::SigGenConfig::from_dictionary(dict, &hardware, cfg.samprate, cfg.frequency);
        Ok(cfg)
    }

    /// Front-end passband edges reported in status.  C uses
    /// `±if_fraction * samprate`, not a fraction of Nyquist.
    pub fn fe_low_edge_hz(&self) -> f32 {
        -self.if_fraction * self.samprate as f32
    }
    pub fn fe_high_edge_hz(&self) -> f32 {
        self.if_fraction * self.samprate as f32
    }
    pub fn min_if_hz(&self) -> f32 {
        self.fe_low_edge_hz()
    }
    pub fn max_if_hz(&self) -> f32 {
        self.fe_high_edge_hz()
    }
}

/// Convert normalised mean sample power (full-scale ±1 per component) to the
/// A/D-full-scale ratio carried by `IF_POWER`.
///
/// Sources already divide integer samples by `2^(bits-1)`, so the bit width
/// cancels; C's `scale_ADpower2FS()` contributes the extra 3 dB for real
/// inputs (a real sine carries half the power of the equivalent I/Q pair).
pub fn if_power_full_scale(normalised_power: f32, is_real: bool) -> f32 {
    if is_real {
        normalised_power * 2.0
    } else {
        normalised_power
    }
}

/// Analog-gain correction applied to every input sample, i.e. C's `scale_AD()`.
///
/// Sources hand the reader samples normalised to ±1 per component, so the A/D
/// width factor of `scale_AD()` cancels out; what remains is the gain that
/// brings a `rf_gain` dB signal down to dBFS: `rf_gain - rf_atten - gaincal`,
/// with the extra 3 dB for real inputs that `scale_ADpower2FS()` also carries.
/// Non-finite fields are ignored, exactly like the C helper.
pub fn scale_ad(rf_gain: f32, rf_atten: f32, rf_level_cal: f32, is_real: bool) -> f32 {
    let mut analog_gain = 0.0f32;
    if rf_gain.is_finite() {
        analog_gain += rf_gain;
    }
    if rf_atten.is_finite() {
        analog_gain -= rf_atten;
    }
    if rf_level_cal.is_finite() {
        analog_gain -= rf_level_cal;
    }
    if is_real {
        analog_gain -= 3.0;
    }
    crate::util::dB2voltage(-analog_gain)
}

/// Instantiate the configured source.
pub fn create_source(cfg: &FrontendConfig) -> Result<Box<dyn Source>> {
    match cfg.hardware.as_str() {
        "sig_gen" | "siggen" | "sim" | "demo" | "test" => Ok(Box::new(sig_gen::SigGen::new(
            cfg.siggen.clone(),
            cfg.samprate,
            cfg.frequency,
        ))),
        "file" | "iq" | "wav" | "rtl_tcp_file" => Ok(Box::new(file::FileSource::open(
            cfg.file
                .clone()
                .ok_or_else(|| Error::config("file source requires file ="))?,
            cfg.samprate,
            cfg.frequency,
            cfg.loop_file,
        )?)),
        "rtl_tcp" | "rtltcp" => Ok(Box::new(rtl_tcp::RtlTcpSource::connect(
            cfg.rtl_tcp
                .ok_or_else(|| Error::config("rtl_tcp source requires host ="))?,
            cfg.samprate,
            cfg.frequency,
        )?)),
        "rtlsdr" | "rtl-sdr" | "rtl" | "airspy" | "airspyhf" | "hackrf" | "hydrasdr" | "elad"
        | "rx888" | "pluto" | "sdrplay" | "lime" | "fobos" => {
            Ok(Box::new(native::NativeSource::open(cfg)?))
        }
        "soapy" | "bladerf" | "funcube" => Ok(Box::new(soapy::SoapySource::open(cfg)?)),
        other => Err(Error::config(format!(
            "unknown hardware '{other}' (use sig_gen, file, rtl_tcp, rtlsdr or soapy)"
        ))),
    }
}

/// Resolve the hardware "driver" keyword to a Soapy driver name.
pub fn soapy_driver_name(hardware: &str) -> &str {
    match hardware {
        "rtlsdr" => "rtlsdr",
        "airspy" => "airspy",
        "airspyhf" => "airspyhf",
        "hackrf" => "hackrf",
        "lime" => "lime",
        "bladerf" => "bladerf",
        "pluto" => "plutosdr",
        "sdrplay" => "sdrplay",
        "hydrasdr" => "hydrasdr",
        "fobos" => "fobos",
        "rx888" => "rx888",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soapy_keys_are_parsed_from_the_hardware_section() {
        let d = Dictionary::parse(
            "[global]\n\
             hardware = soapy\n\
             samprate = 2400000\n\
             [soapy]\n\
             driver = rtlsdr\n\
             args = serial=00000001,remote=tcp://127.0.0.1\n\
             channel = 2\n\
             format = cs16\n\
             antenna = RX2\n\
             gaincal = -91.4\n\
             if-fraction = 0.45\n\
             ppm = -3\n\
             offset_tuning = yes\n\
             description = SDR playground\n",
        )
        .unwrap();
        let cfg = FrontendConfig::from_dictionary(&d).unwrap();
        assert_eq!(cfg.hardware, "soapy");
        assert!(cfg.description_explicit);
        assert_eq!(cfg.description, "SDR playground");
        assert_eq!(cfg.soapy_channel, 2);
        assert_eq!(cfg.soapy_format.as_deref(), Some("CS16"));
        assert_eq!(cfg.antenna.as_deref(), Some("RX2"));
        assert_eq!(cfg.gaincal, Some(-91.4));
        assert_eq!(cfg.ppm, -3);
        assert!(cfg.offset_tuning);
        assert!((cfg.if_fraction - 0.45).abs() < 1e-6);
        assert!(cfg
            .soapy_args
            .iter()
            .any(|(k, v)| k == "driver" && v == "rtlsdr"));
        assert!(cfg
            .soapy_args
            .iter()
            .any(|(k, v)| k == "serial" && v == "00000001"));
    }

    #[test]
    fn soapy_description_is_not_marked_explicit_without_a_config_value() {
        let d =
            Dictionary::parse("[global]\nhardware = soapy\n[soapy]\ndriver = airspy\n").unwrap();
        let cfg = FrontendConfig::from_dictionary(&d).unwrap();
        assert!(!cfg.description_explicit);
        assert_eq!(cfg.description, "ka9q-radio");
    }

    #[test]
    fn gain_and_attenuation_accept_the_c_synonyms() {
        let d = Dictionary::parse(
            "[global]\nhardware = rx888\n[rx888]\nrfgain = 12.5\nrfatten = -3.25\n",
        )
        .unwrap();
        let cfg = FrontendConfig::from_dictionary(&d).unwrap();
        assert_eq!(cfg.gain, Some(12.5));
        assert_eq!(cfg.atten, Some(-3.25));
    }

    #[test]
    fn front_end_edges_use_if_fraction_of_the_sample_rate() {
        let cfg = FrontendConfig {
            samprate: 2_400_000.0,
            if_fraction: 0.47,
            ..FrontendConfig::default()
        };
        assert!((cfg.fe_low_edge_hz() + 1_128_000.0).abs() < 1.0);
        assert!((cfg.fe_high_edge_hz() - 1_128_000.0).abs() < 1.0);
        assert!((cfg.min_if_hz() + 1_128_000.0).abs() < 1.0);
        assert!((cfg.max_if_hz() - 1_128_000.0).abs() < 1.0);
    }

    #[test]
    fn if_power_is_referenced_to_adc_full_scale() {
        assert!((if_power_full_scale(0.25, false) - 0.25).abs() < 1e-6);
        // Real inputs get the same 3 dB that C's scale_ADpower2FS() adds.
        assert!((if_power_full_scale(0.25, true) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn scale_ad_applies_gain_attenuation_and_gaincal() {
        // No calibration: unity, matching C's scale_AD() with all fields NaN.
        assert!((scale_ad(f32::NAN, f32::NAN, f32::NAN, false) - 1.0).abs() < 1e-6);
        // 20 dB of RF gain is scaled back down to dBFS.
        assert!((scale_ad(20.0, f32::NAN, f32::NAN, false) - 0.1).abs() < 1e-5);
        // Attenuation and gaincal are subtracted from that gain.
        assert!((scale_ad(20.0, 6.0, f32::NAN, false) - 10f32.powf(-14.0 / 20.0)).abs() < 1e-5);
        // A finite gaincal raises the analog gain, so it scales samples down:
        // 0 dBm at full scale is the convention.
        assert!((scale_ad(0.0, f32::NAN, -91.4, false) - 10f32.powf(-91.4 / 20.0)).abs() < 1e-8);
        // Real inputs carry an extra 3 dB, like scale_AD().
        assert!(
            (scale_ad(f32::NAN, f32::NAN, f32::NAN, true) - 10f32.powf(3.0 / 20.0)).abs() < 1e-6
        );
        // A zero gaincal is finite and therefore contributes nothing.
        assert!((scale_ad(0.0, 0.0, 0.0, false) - 1.0).abs() < 1e-6);
    }
}
