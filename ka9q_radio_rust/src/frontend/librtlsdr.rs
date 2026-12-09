//! Native RTL-SDR source loaded at run time with `dlopen`.
//!
//! No build-time dependency on libRTL-SDR or libusb is required; if the
//! library is absent the constructor returns a clear error.

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::Arc;

use libloading::Library;
use num_complex::Complex32;

use super::Source;
use crate::{Error, Result};

type OpenFn = unsafe extern "C" fn(*mut *mut c_void, u32) -> c_int;
type CloseFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type SetSampleRateFn = unsafe extern "C" fn(*mut c_void, u32) -> c_int;
type SetCenterFreqFn = unsafe extern "C" fn(*mut c_void, u32) -> c_int;
type SetGainModeFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetGainFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetFreqCorrectionFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetDirectSamplingFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetOffsetTuningFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetAgcModeFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SetTunerBandwidthFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type GetCenterFreqFn = unsafe extern "C" fn(*mut c_void) -> u32;
type GetTunerGainFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type ResetBufferFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type ReadSyncFn = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut c_int) -> c_int;
type SetBiasTeeFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type GetNameFn = unsafe extern "C" fn(u32) -> *const c_char;

struct Api {
    _lib: Arc<Library>,
    open: OpenFn,
    close: CloseFn,
    set_sample_rate: SetSampleRateFn,
    set_center_freq: SetCenterFreqFn,
    set_gain_mode: SetGainModeFn,
    set_gain: SetGainFn,
    set_freq_correction: SetFreqCorrectionFn,
    reset_buffer: ResetBufferFn,
    read_sync: ReadSyncFn,
    set_bias_tee: Option<SetBiasTeeFn>,
    set_direct_sampling: Option<SetDirectSamplingFn>,
    set_offset_tuning: Option<SetOffsetTuningFn>,
    set_agc_mode: Option<SetAgcModeFn>,
    set_tuner_bandwidth: Option<SetTunerBandwidthFn>,
    get_center_freq: Option<GetCenterFreqFn>,
    get_tuner_gain: Option<GetTunerGainFn>,
    get_name: Option<GetNameFn>,
}

impl Api {
    fn load() -> Result<Self> {
        let names = [
            "librtlsdr.so.0",
            "librtlsdr.so",
            "lib/librtlsdr.so.0",
            "/usr/lib/x86_64-linux-gnu/librtlsdr.so.0",
            "/usr/local/lib/librtlsdr.so",
        ];
        let mut lib = None;
        let mut last = None;
        for n in names {
            match unsafe { Library::new(n) } {
                Ok(l) => {
                    lib = Some(Arc::new(l));
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let lib = lib.ok_or_else(|| {
            Error::Unavailable(format!(
                "libRTL-SDR not found ({}); install librtlsdr0 or use sig_gen",
                last.map(|e| e.to_string()).unwrap_or_default()
            ))
        })?;
        unsafe {
            Ok(Self {
                open: *lib.get(b"rtlsdr_open")?,
                close: *lib.get(b"rtlsdr_close")?,
                set_sample_rate: *lib.get(b"rtlsdr_set_sample_rate")?,
                set_center_freq: *lib.get(b"rtlsdr_set_center_freq")?,
                set_gain_mode: *lib.get(b"rtlsdr_set_tuner_gain_mode")?,
                set_gain: *lib.get(b"rtlsdr_set_tuner_gain")?,
                set_freq_correction: *lib.get(b"rtlsdr_set_freq_correction")?,
                reset_buffer: *lib.get(b"rtlsdr_reset_buffer")?,
                read_sync: *lib.get(b"rtlsdr_read_sync")?,
                set_bias_tee: lib.get(b"rtlsdr_set_bias_tee").ok().map(|s| *s),
                set_direct_sampling: lib.get(b"rtlsdr_set_direct_sampling").ok().map(|s| *s),
                set_offset_tuning: lib.get(b"rtlsdr_set_offset_tuning").ok().map(|s| *s),
                set_agc_mode: lib.get(b"rtlsdr_set_agc_mode").ok().map(|s| *s),
                set_tuner_bandwidth: lib.get(b"rtlsdr_set_tuner_bandwidth").ok().map(|s| *s),
                get_center_freq: lib.get(b"rtlsdr_get_center_freq").ok().map(|s| *s),
                get_tuner_gain: lib.get(b"rtlsdr_get_tuner_gain").ok().map(|s| *s),
                get_name: lib.get(b"rtlsdr_get_device_name").ok().map(|s| *s),
                _lib: lib,
            })
        }
    }
}

pub struct RtlSdrSource {
    api: Api,
    dev: *mut c_void,
    samprate: f64,
    frequency: f64,
    buf: Vec<u8>,
    pos: usize,
    samples: u64,
    name: String,
    ppm: i32,
    calibrate: f64,
}

// The device handle is only used from the owning thread.
unsafe impl Send for RtlSdrSource {}

impl RtlSdrSource {
    pub fn open(index: usize, samprate: f64, frequency: f64) -> Result<Self> {
        let api = Api::load()?;
        let mut dev: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { (api.open)(&mut dev, index as u32) };
        if rc != 0 || dev.is_null() {
            return Err(Error::frontend(format!(
                "rtlsdr_open({index}) failed: {rc}"
            )));
        }
        let name = api
            .get_name
            .map(|f| unsafe {
                let p = f(index as u32);
                if p.is_null() {
                    "RTL-SDR".to_string()
                } else {
                    std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            })
            .unwrap_or_else(|| "RTL-SDR".into());
        let s = Self {
            api,
            dev,
            samprate,
            frequency,
            buf: Vec::new(),
            pos: 0,
            samples: 0,
            name,
            ppm: 0,
            calibrate: 0.0,
        };
        unsafe {
            if let Some(f) = s.api.set_direct_sampling {
                f(s.dev, 0);
            }
            if let Some(f) = s.api.set_offset_tuning {
                f(s.dev, 0);
            }
            (s.api.set_freq_correction)(s.dev, 0);
            if let Some(f) = s.api.set_tuner_bandwidth {
                f(s.dev, 0);
            }
            if let Some(f) = s.api.set_agc_mode {
                f(s.dev, 0);
            }
            (s.api.set_gain_mode)(s.dev, 1);
            (s.api.set_sample_rate)(s.dev, samprate as u32);
            (s.api.set_center_freq)(s.dev, frequency as u32);
            (s.api.reset_buffer)(s.dev);
        }
        Ok(s)
    }

    pub fn set_ppm(&mut self, ppm: i32) {
        self.ppm = ppm;
        unsafe {
            (self.api.set_freq_correction)(self.dev, ppm);
        }
    }

    /// Enable the RTL-SDR direct-sampling input (0 = tuner, 1 = I, 2 = Q).
    pub fn set_direct_sampling(&mut self, mode: i32) -> Result<()> {
        match self.api.set_direct_sampling {
            Some(f) => {
                let rc = unsafe { f(self.dev, mode) };
                if rc < 0 {
                    Err(Error::frontend(format!("rtlsdr_set_direct_sampling: {rc}")))
                } else {
                    Ok(())
                }
            }
            None => Err(Error::Unavailable(
                "rtlsdr_set_direct_sampling symbol not present".into(),
            )),
        }
    }

    /// Enable RTL-SDR offset tuning (mostly rejected by R82xx tuners).
    pub fn set_offset_tuning(&mut self, on: bool) -> Result<()> {
        match self.api.set_offset_tuning {
            Some(f) => {
                let rc = unsafe { f(self.dev, on as c_int) };
                if rc < 0 {
                    Err(Error::frontend(format!("rtlsdr_set_offset_tuning: {rc}")))
                } else {
                    Ok(())
                }
            }
            None => Err(Error::Unavailable(
                "rtlsdr_set_offset_tuning symbol not present".into(),
            )),
        }
    }

    fn read_block(&mut self, bytes: usize) -> Result<()> {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let mut tmp = vec![0u8; bytes];
        let mut nread: c_int = 0;
        let rc = unsafe {
            (self.api.read_sync)(
                self.dev,
                tmp.as_mut_ptr() as *mut c_void,
                bytes as c_int,
                &mut nread,
            )
        };
        if rc < 0 {
            return Err(Error::frontend(format!("rtlsdr_read_sync: {rc}")));
        }
        tmp.truncate(nread.max(0) as usize);
        self.buf.extend_from_slice(&tmp);
        Ok(())
    }
}

impl Source for RtlSdrSource {
    fn sample_rate(&self) -> f64 {
        self.samprate
    }
    fn frequency(&self) -> f64 {
        self.frequency
    }
    fn is_real(&self) -> bool {
        false
    }
    fn bits_per_sample(&self) -> u32 {
        8
    }
    fn description(&self) -> String {
        format!("{} (librtlsdr)", self.name)
    }
    fn read(&mut self, out: &mut [Complex32]) -> Result<usize> {
        let need = out.len() * 2;
        while self.buf.len() - self.pos < need {
            let want = need - (self.buf.len() - self.pos);
            let bytes = (want + 511) / 512 * 512;
            self.read_block(bytes)?;
        }
        for (i, s) in out.iter_mut().enumerate() {
            let p = self.pos + i * 2;
            let i0 = self.buf[p];
            let q0 = self.buf[p + 1];
            *s = Complex32::new((i0 as f32 - 127.5) / 128.0, (q0 as f32 - 127.5) / 128.0);
        }
        self.pos += need;
        self.samples += out.len() as u64;
        Ok(out.len())
    }
    fn set_calibration(&mut self, cal: f64) -> Result<()> {
        self.calibrate = cal;
        let hz = self.frequency;
        self.tune(hz)?;
        Ok(())
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        let device_hz = hz / (1.0 + self.calibrate);
        let rc = unsafe { (self.api.set_center_freq)(self.dev, device_hz as u32) };
        if rc < 0 {
            return Err(Error::frontend(format!("set_center_freq: {rc}")));
        }
        let actual = self
            .api
            .get_center_freq
            .map(|f| unsafe { f(self.dev) as f64 })
            .unwrap_or(device_hz);
        self.frequency = actual * (1.0 + self.calibrate);
        unsafe {
            (self.api.reset_buffer)(self.dev);
        }
        Ok(self.frequency)
    }
    fn set_agc(&mut self, on: bool) -> Result<()> {
        let rc = unsafe { (self.api.set_gain_mode)(self.dev, if on { 0 } else { 1 }) };
        if rc < 0 {
            return Err(Error::frontend(format!("set_tuner_gain_mode: {rc}")));
        }
        Ok(())
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        unsafe {
            (self.api.set_gain_mode)(self.dev, 1);
        }
        let tenths = (db.max(0.0) * 10.0).round() as c_int;
        let rc = unsafe { (self.api.set_gain)(self.dev, tenths) };
        if rc < 0 {
            return Err(Error::frontend(format!("set_tuner_gain: {rc}")));
        }
        // Report the hardware step rather than the requested value.
        let actual = self
            .api
            .get_tuner_gain
            .map(|f| unsafe { f(self.dev) as f32 / 10.0 })
            .unwrap_or(db);
        Ok(actual)
    }
    fn set_bias_tee(&mut self, on: bool) -> Result<()> {
        match self.api.set_bias_tee {
            Some(f) => {
                let rc = unsafe { f(self.dev, on as c_int) };
                if rc < 0 {
                    Err(Error::frontend(format!("rtlsdr_set_bias_tee: {rc}")))
                } else {
                    Ok(())
                }
            }
            None => Err(Error::Unavailable("bias tee symbol not present".into())),
        }
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn shutdown(&mut self) -> Result<()> {
        if !self.dev.is_null() {
            unsafe {
                (self.api.close)(self.dev);
            }
            self.dev = std::ptr::null_mut();
        }
        Ok(())
    }
}

impl Drop for RtlSdrSource {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Check whether libRTL-SDR is available without opening a device.
pub fn is_available() -> bool {
    Api::load().is_ok()
}

/// List device names, if the library is available.
pub fn device_names() -> Vec<String> {
    // There is no enumeration symbol bound here; open index 0 name is enough
    // for diagnostics.
    let _ = CString::new("").is_ok();
    Vec::new()
}
