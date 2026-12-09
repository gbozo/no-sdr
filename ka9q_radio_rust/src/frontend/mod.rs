//! Front-end sources (`sig_gen.c`, `rtlsdr.c`, `rx888.c`, `soapy.c`, ...).
//!
//! All sources expose the same blocking [`Source`] trait.  Native hardware
//! drivers are opened at run time where possible (libRTL-SDR and SoapySDR via
//! `dlopen`), so building the port does not require any SDR SDK.

pub mod file;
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
    /// Enable/disable hardware AGC.
    fn set_agc(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    /// Set gain in dB.  Returns the actual gain.
    fn set_gain(&mut self, _db: f32) -> Result<f32> {
        Ok(0.0)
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
    pub samprate: f64,
    pub frequency: f64,
    pub calibrate: f64,
    pub iface: Option<String>,
    pub gain: Option<f32>,
    pub atten: Option<f32>,
    pub agc: bool,
    pub bias: bool,
    pub is_real: bool,
    pub bits: u32,
    /// RTL-SDR direct sampling: 0 = tuner, 1 = I, 2 = Q.
    pub direct_sampling: i32,
    pub if_fraction: f32,
    pub min_if: f32,
    pub max_if: f32,
    pub device_index: usize,
    pub serial: Option<String>,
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
            samprate: 2_400_000.0,
            frequency: 100_000_000.0,
            calibrate: 0.0,
            iface: None,
            gain: None,
            atten: None,
            agc: false,
            bias: false,
            is_real: false,
            bits: 16,
            direct_sampling: 0,
            if_fraction: 0.5,
            min_if: -0.5,
            max_if: 0.5,
            device_index: 0,
            serial: None,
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
        cfg.if_fraction = if matches!(hardware.as_str(), "rtlsdr" | "rtl-sdr" | "rtl" | "soapy") {
            0.47
        } else {
            0.5
        };
        cfg.description = dict
            .get_string("global", "description", "ka9q-radio")
            .to_string();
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
            .get(&hardware, "if-fraction")
            .or_else(|| dict.get(&hardware, "if_fraction"))
            .and_then(parse_number)
        {
            if v > 0.0 && v <= 0.5 {
                cfg.if_fraction = v as f32;
            }
        }
        if let Some(v) = dict.get(&hardware, "gain").and_then(parse_number) {
            cfg.gain = Some(v as f32);
        }
        if let Some(v) = dict.get(&hardware, "atten").and_then(parse_number) {
            cfg.atten = Some(v as f32);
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
        if let Some(v) = dict.get(&hardware, "serial") {
            cfg.serial = Some(v.to_string());
        }
        if let Some(v) = dict.get(&hardware, "index") {
            cfg.device_index = v.parse().unwrap_or(0);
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
        // Soapy `device = driver=...,serial=...` style arguments.
        if cfg.hardware == "soapy" || cfg.device.starts_with("driver=") {
            for part in cfg
                .device
                .split(',')
                .chain(dict.get(&hardware, "args").unwrap_or("").split(','))
            {
                if let Some((k, v)) = part.split_once('=') {
                    cfg.soapy_args
                        .push((k.trim().to_string(), v.trim().to_string()));
                }
            }
        }
        cfg.siggen =
            sig_gen::SigGenConfig::from_dictionary(dict, &hardware, cfg.samprate, cfg.frequency);
        Ok(cfg)
    }

    pub fn min_if_hz(&self) -> f32 {
        self.min_if as f32 * self.samprate as f32 / 2.0
    }
    pub fn max_if_hz(&self) -> f32 {
        self.max_if as f32 * self.samprate as f32 / 2.0
    }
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
