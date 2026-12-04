//! SoapySDR source loaded at run time with `dlopen`.
//!
//! SoapySDR covers RTL-SDR, Airspy, Airspy HF+, HackRF, LimeSDR, BladeRF,
//! PlutoSDR, SDRplay and many other devices through one API.  Binding it
//! dynamically keeps the build free of any vendor SDK.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_longlong, c_void};
type c_size_t = usize;
use std::sync::Arc;

use libloading::Library;
use num_complex::Complex32;

use super::{soapy_driver_name, FrontendConfig, Source};
use crate::{Error, Result};

const SOAPY_SDR_RX: c_int = 2;
const SOAPY_SDR_TIMEOUT: c_int = -1;

#[repr(C)]
struct SoapyKwargs {
    size: c_size_t,
    keys: *mut *mut c_char,
    vals: *mut *mut c_char,
}

type EnumerateFn = unsafe extern "C" fn(*const SoapyKwargs, *mut c_size_t) -> *mut SoapyKwargs;
type MakeFn = unsafe extern "C" fn(*const SoapyKwargs) -> *mut c_void;
type UnmakeFn = unsafe extern "C" fn(*mut c_void);
type SetSampleRateFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t, f64) -> c_int;
type SetFrequencyFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_size_t, f64, *const SoapyKwargs) -> c_int;
type SetGainFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t, f64) -> c_int;
type SetupStreamFn = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *const c_char,
    *const c_size_t,
    c_size_t,
    *const SoapyKwargs,
) -> *mut c_void;
type ActivateStreamFn = unsafe extern "C" fn(*mut c_void, c_int, c_longlong, c_size_t) -> c_int;
type ReadStreamFn = unsafe extern "C" fn(
    *mut c_void,
    *const *mut c_void,
    c_size_t,
    *mut c_int,
    *mut c_longlong,
    c_long,
) -> c_int;
type DeactivateStreamFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t) -> c_int;
type CloseStreamFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type KwargsClearFn = unsafe extern "C" fn(*mut SoapyKwargs);
type KwargsListClearFn = unsafe extern "C" fn(*mut SoapyKwargs, c_size_t);

struct Api {
    _lib: Arc<Library>,
    make: MakeFn,
    unmake: UnmakeFn,
    set_sample_rate: SetSampleRateFn,
    set_frequency: SetFrequencyFn,
    set_gain: SetGainFn,
    setup_stream: SetupStreamFn,
    activate_stream: ActivateStreamFn,
    read_stream: ReadStreamFn,
    deactivate_stream: DeactivateStreamFn,
    close_stream: CloseStreamFn,
    enumerate: Option<EnumerateFn>,
    kwargs_clear: Option<KwargsClearFn>,
    kwargs_list_clear: Option<KwargsListClearFn>,
}

impl Api {
    fn load() -> Result<Self> {
        let names = [
            "libSoapySDR.so.0.8",
            "libSoapySDR.so.0",
            "libSoapySDR.so",
            "/usr/lib/x86_64-linux-gnu/libSoapySDR.so.0",
            "/usr/local/lib/libSoapySDR.so",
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
                "SoapySDR not found ({}); install libsoapysdr0.8 or use sig_gen",
                last.map(|e| e.to_string()).unwrap_or_default()
            ))
        })?;
        unsafe {
            Ok(Self {
                make: *lib.get(b"SoapySDRDevice_make")?,
                unmake: *lib.get(b"SoapySDRDevice_unmake")?,
                set_sample_rate: *lib.get(b"SoapySDRDevice_setSampleRate")?,
                set_frequency: *lib.get(b"SoapySDRDevice_setFrequency")?,
                set_gain: *lib.get(b"SoapySDRDevice_setGain")?,
                setup_stream: *lib.get(b"SoapySDRDevice_setupStream")?,
                activate_stream: *lib.get(b"SoapySDRDevice_activateStream")?,
                read_stream: *lib.get(b"SoapySDRDevice_readStream")?,
                deactivate_stream: *lib.get(b"SoapySDRDevice_deactivateStream")?,
                close_stream: *lib.get(b"SoapySDRDevice_closeStream")?,
                enumerate: lib.get(b"SoapySDRDevice_enumerate").ok().map(|s| *s),
                kwargs_clear: lib.get(b"SoapySDRKwargs_clear").ok().map(|s| *s),
                kwargs_list_clear: lib.get(b"SoapySDRKwargsList_clear").ok().map(|s| *s),
                _lib: lib,
            })
        }
    }
}

/// Owned `SoapySDRKwargs`.
struct Kwargs {
    args: SoapyKwargs,
    _keys: Vec<CString>,
    _vals: Vec<CString>,
    _key_ptrs: Vec<*mut c_char>,
    _val_ptrs: Vec<*mut c_char>,
}

impl Kwargs {
    fn from_pairs(pairs: &[(String, String)]) -> Self {
        let keys: Vec<CString> = pairs
            .iter()
            .map(|(k, _)| CString::new(k.as_str()).unwrap_or_default())
            .collect();
        let vals: Vec<CString> = pairs
            .iter()
            .map(|(_, v)| CString::new(v.as_str()).unwrap_or_default())
            .collect();
        let mut key_ptrs: Vec<*mut c_char> =
            keys.iter().map(|s| s.as_ptr() as *mut c_char).collect();
        let mut val_ptrs: Vec<*mut c_char> =
            vals.iter().map(|s| s.as_ptr() as *mut c_char).collect();
        let args = SoapyKwargs {
            size: pairs.len(),
            keys: key_ptrs.as_mut_ptr(),
            vals: val_ptrs.as_mut_ptr(),
        };
        Self {
            args,
            _keys: keys,
            _vals: vals,
            _key_ptrs: key_ptrs,
            _val_ptrs: val_ptrs,
        }
    }
}

impl Default for Kwargs {
    fn default() -> Self {
        Self::from_pairs(&[])
    }
}

pub struct SoapySource {
    api: Api,
    dev: *mut c_void,
    stream: *mut c_void,
    samprate: f64,
    frequency: f64,
    description: String,
    samples: u64,
    _kwargs: Kwargs,
}

unsafe impl Send for SoapySource {}

impl SoapySource {
    pub fn open(cfg: &FrontendConfig) -> Result<Self> {
        let api = Api::load()?;
        let mut pairs = cfg.soapy_args.clone();
        if pairs.is_empty() || !pairs.iter().any(|(k, _)| k == "driver") {
            pairs.insert(
                0,
                (
                    "driver".to_string(),
                    soapy_driver_name(&cfg.hardware).to_string(),
                ),
            );
        }
        if let Some(serial) = &cfg.serial {
            pairs.push(("serial".to_string(), serial.clone()));
        }
        let kwargs = Kwargs::from_pairs(&pairs);
        let dev = unsafe { (api.make)(&kwargs.args) };
        if dev.is_null() {
            let desc: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
            return Err(Error::frontend(format!(
                "SoapySDRDevice_make failed for {}",
                desc.join(",")
            )));
        }
        let mut s = Self {
            api,
            dev,
            stream: std::ptr::null_mut(),
            samprate: cfg.samprate,
            frequency: cfg.frequency,
            description: cfg.description.clone(),
            samples: 0,
            _kwargs: kwargs,
        };
        unsafe {
            (s.api.set_sample_rate)(s.dev, SOAPY_SDR_RX, 0, cfg.samprate);
            (s.api.set_frequency)(s.dev, SOAPY_SDR_RX, 0, cfg.frequency, std::ptr::null());
            if let Some(g) = cfg.gain {
                (s.api.set_gain)(s.dev, SOAPY_SDR_RX, 0, g as f64);
            }
            let fmt = CString::new("CF32").unwrap();
            let channels: [c_size_t; 1] = [0];
            let stream = (s.api.setup_stream)(
                s.dev,
                SOAPY_SDR_RX,
                fmt.as_ptr(),
                channels.as_ptr(),
                1,
                std::ptr::null(),
            );
            if stream.is_null() {
                (s.api.unmake)(s.dev);
                return Err(Error::frontend("SoapySDRDevice_setupStream failed"));
            }
            s.stream = stream;
            let rc = (s.api.activate_stream)(s.stream, 0, 0, 0);
            if rc != 0 {
                (s.api.close_stream)(s.stream);
                (s.api.unmake)(s.dev);
                return Err(Error::frontend(format!("activateStream: {rc}")));
            }
        }
        Ok(s)
    }
}

impl Source for SoapySource {
    fn sample_rate(&self) -> f64 {
        self.samprate
    }
    fn frequency(&self) -> f64 {
        self.frequency
    }
    fn is_real(&self) -> bool {
        false
    }
    fn description(&self) -> String {
        self.description.clone()
    }
    fn read(&mut self, out: &mut [Complex32]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut buffs: [*mut c_void; 1] = [out.as_mut_ptr() as *mut c_void];
        let mut flags: c_int = 0;
        let mut time_ns: c_longlong = 0;
        let rc = unsafe {
            (self.api.read_stream)(
                self.stream,
                buffs.as_mut_ptr(),
                out.len(),
                &mut flags,
                &mut time_ns,
                1_000_000,
            )
        };
        if rc == SOAPY_SDR_TIMEOUT {
            return Ok(0);
        }
        if rc < 0 {
            return Err(Error::frontend(format!("SoapySDR readStream: {rc}")));
        }
        self.samples += rc as u64;
        Ok(rc as usize)
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        let rc =
            unsafe { (self.api.set_frequency)(self.dev, SOAPY_SDR_RX, 0, hz, std::ptr::null()) };
        if rc != 0 {
            return Err(Error::frontend(format!("setFrequency: {rc}")));
        }
        self.frequency = hz;
        Ok(hz)
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        let rc = unsafe { (self.api.set_gain)(self.dev, SOAPY_SDR_RX, 0, db as f64) };
        if rc != 0 {
            return Err(Error::frontend(format!("setGain: {rc}")));
        }
        Ok(db)
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn shutdown(&mut self) -> Result<()> {
        unsafe {
            if !self.stream.is_null() {
                (self.api.deactivate_stream)(self.stream, 0, 0);
                (self.api.close_stream)(self.stream);
                self.stream = std::ptr::null_mut();
            }
            if !self.dev.is_null() {
                (self.api.unmake)(self.dev);
                self.dev = std::ptr::null_mut();
            }
        }
        Ok(())
    }
}

impl Drop for SoapySource {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Enumerate available Soapy devices (for diagnostics).
pub fn enumerate() -> Vec<String> {
    let Ok(api) = Api::load() else {
        return Vec::new();
    };
    let Some(en) = api.enumerate else {
        return Vec::new();
    };
    let empty = Kwargs::default();
    let mut length: c_size_t = 0;
    let list = unsafe { en(&empty.args, &mut length) };
    if list.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    unsafe {
        for i in 0..length {
            let kw = &*list.add(i);
            let mut parts = Vec::new();
            for j in 0..kw.size {
                let k = CStr::from_ptr(*kw.keys.add(j)).to_string_lossy();
                let v = CStr::from_ptr(*kw.vals.add(j)).to_string_lossy();
                parts.push(format!("{k}={v}"));
            }
            out.push(parts.join(","));
        }
        if let Some(clear) = api.kwargs_list_clear {
            clear(list, length);
        }
    }
    out
}
