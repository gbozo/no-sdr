//! Native SDR drivers reused from the `no-sdr` server crate.
//!
//! The `serverrs` drivers are asynchronous and deliver raw `u8` interleaved
//! I/Q.  This adapter runs each driver in a dedicated Tokio runtime, bridges
//! its chunk channel to the blocking [`Source`] trait, and forwards tuning /
//! gain / bias commands through the driver's [`CommandHandle`].

use std::sync::mpsc::{sync_channel, Receiver, TrySendError};
use std::thread::{self, JoinHandle};

use num_complex::Complex32;
use serverrs::config::{DongleConfig, DongleProfile, SourceConfig};
use serverrs::dongle::source::{CommandHandle, Source as NativeTrait};
use tokio::sync::{mpsc, watch};

use super::{FrontendConfig, Source};
use crate::{Error, Result};

/// A native driver running on its own runtime thread.
pub struct NativeSource {
    rx: Receiver<Vec<u8>>,
    cmd: Option<CommandHandle>,
    cancel: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
    hardware: String,
    samprate: f64,
    frequency: f64,
    description: String,
    samples: u64,
    bits: u32,
    is_real: bool,
    agc: bool,
    pending: Vec<u8>,
    pending_pos: usize,
    calibrate: f64,
}

impl NativeSource {
    pub fn open(cfg: &FrontendConfig) -> Result<Self> {
        let rate = cfg.samprate.round() as u32;
        let dcfg = dongle_config(cfg, rate);
        let profile = DongleProfile {
            center_frequency: (cfg.frequency / (1.0 + cfg.calibrate)) as i64,
            sample_rate: rate as i32,
            ..DongleProfile::default()
        };
        let (source, cmd, description, bits): (Box<dyn NativeTrait>, CommandHandle, String, u32) =
            match cfg.hardware.as_str() {
                "rtlsdr" | "rtl" | "rtl-sdr" => {
                    let s = serverrs::dongle::rtlsdr::RtlSdrSource::open_with_settings(
                        cfg.device_index as i32,
                        cfg.serial.as_deref().unwrap_or(""),
                        rate as i32,
                        &dcfg.source.settings,
                    )
                    .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("rtlsdr command handle missing"))?;
                    (Box::new(s), cmd, desc, 8)
                }
                "airspy" => {
                    let c = serverrs::dongle::airspy::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::airspy::AirspySource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("airspy command handle missing"))?;
                    (Box::new(s), cmd, desc, 12)
                }
                "airspyhf" => {
                    let c = serverrs::dongle::airspyhf::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::airspyhf::AirspyHfSource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("airspyhf command handle missing"))?;
                    (Box::new(s), cmd, desc, 16)
                }
                "hackrf" => {
                    let c = serverrs::dongle::hackrf::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::hackrf::HackRfSource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("hackrf command handle missing"))?;
                    (Box::new(s), cmd, desc, 8)
                }
                "hydrasdr" => {
                    let c = serverrs::dongle::hydrasdr::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::hydrasdr::HydraSdrSource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("hydrasdr command handle missing"))?;
                    (Box::new(s), cmd, desc, 12)
                }
                "elad" => {
                    let c = serverrs::dongle::elad::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::elad::EladSource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("elad command handle missing"))?;
                    (Box::new(s), cmd, desc, 8)
                }
                "rx888" => {
                    let c = serverrs::dongle::rx888::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::rx888::Rx888Source::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("rx888 command handle missing"))?;
                    (Box::new(s), cmd, desc, 16)
                }
                "pluto" => {
                    let (address, c) =
                        serverrs::dongle::pluto::config_from_dongle(&dcfg, &profile, rate);
                    let address = if cfg.device.contains(':') {
                        cfg.device.clone()
                    } else {
                        address
                    };
                    let s = serverrs::dongle::pluto::PlutoSource::open(&address, c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("pluto command handle missing"))?;
                    (Box::new(s), cmd, desc, 12)
                }
                "sdrplay" => {
                    let c = serverrs::dongle::sdrplay::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::sdrplay::SdrPlaySource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("sdrplay command handle missing"))?;
                    (Box::new(s), cmd, desc, 14)
                }
                "lime" => {
                    let c = serverrs::dongle::lime::config_from_dongle(&dcfg, &profile, rate);
                    let s = serverrs::dongle::lime::LimeSource::open(c, cfg.frequency)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("lime command handle missing"))?;
                    (Box::new(s), cmd, desc, 12)
                }
                "fobos" => {
                    let p = serverrs::dongle::fobos::config_from_dongle(
                        &dcfg,
                        &profile,
                        rate,
                        cfg.frequency,
                    );
                    let s = serverrs::dongle::fobos::FobosSource::open(p)
                        .map_err(|e| Error::frontend(e.to_string()))?;
                    let desc = s.description();
                    let cmd = s
                        .command_handle()
                        .ok_or_else(|| Error::frontend("fobos command handle missing"))?;
                    (Box::new(s), cmd, desc, 16)
                }
                other => return Err(Error::frontend(format!("unknown native driver {other}"))),
            };

        // Static hardware settings that are not exposed through the generic
        // gain/attenuation commands.  They are queued before the reader
        // thread starts, so the driver applies them before arming USB.
        match cfg.hardware.as_str() {
            "rtlsdr" | "rtl" | "rtl-sdr" => {
                if cfg.frequency.is_finite() && cfg.frequency > 0.0 {
                    let device_hz = (cfg.frequency / (1.0 + cfg.calibrate)).round() as u32;
                    let _ = cmd.set_frequency(device_hz);
                }
                let _ = cmd.set_direct_sampling(cfg.direct_sampling.max(0) as u32);
                let _ = cmd.set_offset_tuning(cfg.offset_tuning as u32);
                if cfg.ppm != 0 {
                    let _ = cmd.set_frequency_correction(cfg.ppm as u32);
                }
            }
            "airspyhf" => {
                // The HF+ calibration command carries parts-per-billion.
                if cfg.ppm != 0 {
                    let _ = cmd.command(0x35, (cfg.ppm.saturating_mul(1000)) as u32);
                }
            }
            "hackrf" | "pluto" | "sdrplay" => {
                // These command handlers take the ppm value as an unsigned
                // number; skip negative corrections rather than programming a
                // huge positive one.
                if cfg.ppm > 0 {
                    let _ = cmd.set_frequency_correction(cfg.ppm as u32);
                }
            }
            _ => {}
        }

        let (out_tx, out_rx) = sync_channel(8);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let sample_rate = samprate_hint(&source, rate);
        let thread = thread::Builder::new()
            .name(format!("native-{}", cfg.hardware))
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(r) => r,
                    Err(_) => return,
                };
                rt.block_on(async move {
                    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(8);
                    tokio::spawn(async move {
                        source.run(tx, cancel_rx).await;
                    });
                    while let Some(chunk) = rx.recv().await {
                        match out_tx.try_send(chunk) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => continue,
                            Err(TrySendError::Disconnected(_)) => break,
                        }
                    }
                });
            })
            .map_err(|e| Error::frontend(e.to_string()))?;
        Ok(Self {
            rx: out_rx,
            cmd: Some(cmd),
            cancel: cancel_tx,
            thread: Some(thread),
            hardware: cfg.hardware.clone(),
            samprate: sample_rate as f64,
            frequency: cfg.frequency,
            description,
            samples: 0,
            bits,
            is_real: cfg.is_real,
            agc: false,
            pending: Vec::new(),
            pending_pos: 0,
            calibrate: cfg.calibrate,
        })
    }
}

fn dongle_config(cfg: &FrontendConfig, rate: u32) -> DongleConfig {
    DongleConfig {
        id: "ka9q".into(),
        name: cfg.description.clone(),
        enabled: true,
        auto_start: true,
        source: SourceConfig {
            kind: cfg.hardware.clone(),
            device_index: cfg.device_index as i32,
            serial: cfg.serial.clone().unwrap_or_default(),
            ..SourceConfig::default()
        },
        sample_rate: rate as i32,
        gain: cfg.gain.unwrap_or(0.0) as f64,
        ppm: cfg.ppm,
        device_index: cfg.device_index as i32,
        direct_sampling: cfg.direct_sampling,
        bias_t: cfg.bias,
        digital_agc: false,
        offset_tuning: cfg.offset_tuning,
        iq_correction: false,
        profiles: Vec::new(),
    }
}

fn samprate_hint(source: &Box<dyn NativeTrait>, requested: u32) -> u32 {
    source.sample_rate_hz().unwrap_or(requested)
}

fn cmd_ok<T, E: std::fmt::Display>(r: std::result::Result<T, E>) -> Result<T> {
    r.map_err(|e| Error::frontend(e.to_string()))
}

impl Source for NativeSource {
    fn sample_rate(&self) -> f64 {
        self.samprate
    }
    fn frequency(&self) -> f64 {
        self.frequency
    }
    fn is_real(&self) -> bool {
        self.is_real
    }
    fn bits_per_sample(&self) -> u32 {
        self.bits
    }
    fn description(&self) -> String {
        self.description.clone()
    }
    fn read(&mut self, out: &mut [Complex32]) -> Result<usize> {
        let need = out.len() * 2;
        while self.pending.len() - self.pending_pos < need {
            match self.rx.recv() {
                Ok(chunk) => {
                    if self.pending_pos > 0 {
                        self.pending.drain(..self.pending_pos);
                        self.pending_pos = 0;
                    }
                    self.pending.extend_from_slice(&chunk);
                }
                Err(_) => {
                    return Err(Error::frontend(format!(
                        "{} driver stopped",
                        self.description
                    )))
                }
            }
        }
        let n = out.len();
        for (i, s) in out.iter_mut().enumerate() {
            let i0 = self.pending[self.pending_pos + i * 2];
            let q0 = self.pending[self.pending_pos + i * 2 + 1];
            *s = Complex32::new((i0 as f32 - 127.5) / 128.0, (q0 as f32 - 127.5) / 128.0);
        }
        self.pending_pos += need;
        self.samples += n as u64;
        Ok(n)
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        if let Some(cmd) = &self.cmd {
            let device_hz = hz / (1.0 + self.calibrate);
            cmd.set_frequency(device_hz.round() as u32)
                .map_err(|e| Error::frontend(e.to_string()))?;
        }
        self.frequency = hz;
        Ok(hz)
    }
    fn set_calibration(&mut self, cal: f64) -> Result<()> {
        self.calibrate = cal;
        let hz = self.frequency;
        self.tune(hz)?;
        Ok(())
    }
    fn set_agc(&mut self, on: bool) -> Result<()> {
        let Some(cmd) = &self.cmd else {
            self.agc = false;
            return Ok(());
        };
        let applied = match self.hardware.as_str() {
            // 0 = automatic tuner gain, 1 = manual.  The RTL digital AGC is a
            // separate control and stays off, as in rtlsdr.c.
            "rtlsdr" | "rtl" | "rtl-sdr" => {
                cmd_ok(cmd.set_gain_mode(if on { 0 } else { 1 }))?;
                true
            }
            "airspy" | "hydrasdr" => {
                cmd_ok(cmd.command(0x32, on as u32))?; // LNA AGC
                cmd_ok(cmd.command(0x33, on as u32))?; // mixer AGC
                true
            }
            "airspyhf" => {
                cmd_ok(cmd.command(0x30, on as u32))?; // RF AGC
                true
            }
            "rx888" => {
                cmd_ok(cmd.command(0x35, on as u32))?; // tuner AGC
                true
            }
            "sdrplay" => {
                cmd_ok(cmd.command(0x30, on as u32))?;
                true
            }
            "pluto" => {
                cmd_ok(cmd.command(0x31, if on { 1 } else { 0 }))?; // slow_attack / manual
                true
            }
            _ => false,
        };
        self.agc = applied && on;
        Ok(())
    }
    fn agc_enabled(&self) -> bool {
        self.agc
    }
    fn set_direct_sampling(&mut self, mode: i32) -> Result<()> {
        if let Some(cmd) = &self.cmd {
            cmd_ok(cmd.set_direct_sampling(mode.max(0) as u32))?;
        }
        Ok(())
    }
    fn set_offset_tuning(&mut self, on: bool) -> Result<()> {
        if let Some(cmd) = &self.cmd {
            cmd_ok(cmd.set_offset_tuning(on as u32))?;
        }
        Ok(())
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        if !db.is_finite() {
            return Ok(db);
        }
        let Some(cmd) = &self.cmd else {
            return Ok(db);
        };
        let tenths = (db.max(0.0) * 10.0).round() as u32;
        match self.hardware.as_str() {
            "rtlsdr" | "rtl" | "rtl-sdr" => {
                cmd_ok(cmd.set_gain_mode(1))?;
                cmd_ok(cmd.set_gain(tenths))?;
            }
            // Drivers whose gain register is calibrated in dB.
            "rx888" => {
                cmd_ok(cmd.command(0x35, 0))?; // manual
                cmd_ok(cmd.command(0x30, tenths))?; // AD8340 VGA, as in rx888.c
            }
            "pluto" => {
                cmd_ok(cmd.command(0x31, 0))?; // manual
                cmd_ok(cmd.command(0x30, tenths))?;
            }
            "lime" => cmd_ok(cmd.command(0x30, tenths))?,
            // HackRF has separate LNA/VGA stages; map the single gain to VGA,
            // which has the wider 0-62 dB range.
            "hackrf" => cmd_ok(cmd.command(0x31, (db.clamp(0.0, 62.0) * 10.0) as u32))?,
            // Airspy, HydraSDR, SDRplay and Fobos use index-based gain tables,
            // not dB, so the generic dB gain cannot be applied safely.
            _ => {}
        }
        if matches!(
            self.hardware.as_str(),
            "rtlsdr" | "rtl" | "rtl-sdr" | "rx888" | "pluto" | "hackrf"
        ) {
            self.agc = false;
        }
        Ok(db)
    }
    fn set_attenuation(&mut self, db: f32) -> Result<f32> {
        if !db.is_finite() {
            return Ok(0.0);
        }
        let db = db.abs();
        let Some(cmd) = &self.cmd else {
            return Ok(0.0);
        };
        let tenths = (db * 10.0).round() as u32;
        match self.hardware.as_str() {
            // Airspy HF+ and RX-888 carry the step magnitude in tenths, with
            // the driver applying the sign.
            "airspyhf" => cmd_ok(cmd.command(0x32, tenths))?,
            "rx888" => cmd_ok(cmd.command(0x31, tenths))?,
            // ELAD's attenuator is a switch, not a dB value.
            "elad" => {
                let on = db > 0.0;
                cmd_ok(cmd.command(0x30, on as u32))?;
                return Ok(if on { db } else { 0.0 });
            }
            // The RTL-SDR has no front-end attenuator.
            _ => return Ok(0.0),
        }
        Ok(db)
    }
    fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        if let Some(cmd) = &self.cmd {
            cmd_ok(cmd.set_bias_t(on as u32))?;
        }
        Ok(())
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn shutdown(&mut self) -> Result<()> {
        let _ = self.cancel.send(true);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        Ok(())
    }
}

impl Drop for NativeSource {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
