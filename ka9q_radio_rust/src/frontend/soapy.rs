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
const SOAPY_SDR_OVERFLOW: c_int = -4;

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
type GetSampleRateFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t) -> f64;
type SetFrequencyFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_size_t, f64, *const SoapyKwargs) -> c_int;
type GetFrequencyFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t) -> f64;
type SetGainFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t, f64) -> c_int;
type GetGainFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t) -> f64;
type SetGainModeFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t, bool) -> c_int;
type HasGainModeFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t) -> bool;
type SetAntennaFn = unsafe extern "C" fn(*mut c_void, c_int, c_size_t, *const c_char) -> c_int;
type GetNumChannelsFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_size_t;
type GetStreamFormatsFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_size_t, *mut c_size_t) -> *mut *mut c_char;
type StringsClearFn = unsafe extern "C" fn(*mut *mut *mut c_char, c_size_t);
type LastErrorFn = unsafe extern "C" fn() -> *const c_char;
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
    get_sample_rate: Option<GetSampleRateFn>,
    get_frequency: Option<GetFrequencyFn>,
    get_gain: Option<GetGainFn>,
    set_gain_mode: Option<SetGainModeFn>,
    has_gain_mode: Option<HasGainModeFn>,
    set_antenna: Option<SetAntennaFn>,
    get_num_channels: Option<GetNumChannelsFn>,
    get_stream_formats: Option<GetStreamFormatsFn>,
    strings_clear: Option<StringsClearFn>,
    last_error: Option<LastErrorFn>,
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
                get_sample_rate: lib.get(b"SoapySDRDevice_getSampleRate").ok().map(|s| *s),
                get_frequency: lib.get(b"SoapySDRDevice_getFrequency").ok().map(|s| *s),
                get_gain: lib.get(b"SoapySDRDevice_getGain").ok().map(|s| *s),
                set_gain_mode: lib.get(b"SoapySDRDevice_setGainMode").ok().map(|s| *s),
                has_gain_mode: lib.get(b"SoapySDRDevice_hasGainMode").ok().map(|s| *s),
                set_antenna: lib.get(b"SoapySDRDevice_setAntenna").ok().map(|s| *s),
                get_num_channels: lib.get(b"SoapySDRDevice_getNumChannels").ok().map(|s| *s),
                get_stream_formats: lib.get(b"SoapySDRDevice_getStreamFormats").ok().map(|s| *s),
                strings_clear: lib.get(b"SoapySDRStrings_clear").ok().map(|s| *s),
                last_error: lib.get(b"SoapySDRDevice_lastError").ok().map(|s| *s),
                _lib: lib,
            })
        }
    }

    fn error_text(&self) -> String {
        self.last_error
            .map(|f| unsafe {
                let p = f();
                if p.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    }

    /// `None` means the library is too old to expose the format list, in which
    /// case the caller simply tries the format.
    fn format_available(&self, dev: *mut c_void, channel: c_size_t, wanted: &str) -> Option<bool> {
        let get = self.get_stream_formats?;
        let mut count: c_size_t = 0;
        let mut list = unsafe { get(dev, SOAPY_SDR_RX, channel, &mut count) };
        if list.is_null() {
            return Some(false);
        }
        let mut found = false;
        unsafe {
            for i in 0..count {
                let p = *list.add(i);
                if !p.is_null() && CStr::from_ptr(p).to_string_lossy() == wanted {
                    found = true;
                    break;
                }
            }
            if let Some(clear) = self.strings_clear {
                clear(&mut list, count);
            }
        }
        Some(found)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleFormat {
    Cs16,
    Cf32,
    Cs8,
}

impl SampleFormat {
    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "CS16" => Some(Self::Cs16),
            "CF32" => Some(Self::Cf32),
            "CS8" => Some(Self::Cs8),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cs16 => "CS16",
            Self::Cf32 => "CF32",
            Self::Cs8 => "CS8",
        }
    }

    /// Bytes per complex sample in the Soapy stream.
    fn bytes_per_sample(self) -> usize {
        match self {
            Self::Cs16 => 4,
            Self::Cf32 => 8,
            Self::Cs8 => 2,
        }
    }

    /// A/D bits reported in status, matching `soapy.c`: CF32 is "1 bit".
    fn bits(self) -> u32 {
        match self {
            Self::Cs16 => 16,
            Self::Cf32 => 1,
            Self::Cs8 => 8,
        }
    }
}

pub struct SoapySource {
    api: Api,
    dev: *mut c_void,
    stream: *mut c_void,
    channel: c_size_t,
    format: SampleFormat,
    samprate: f64,
    frequency: f64,
    description: String,
    nominal_gain: f64,
    attenuation: f64,
    rf_gain: f32,
    agc: bool,
    gain_mode_supported: bool,
    calibrate: f64,
    raw: Vec<u8>,
    samples: u64,
    overranges: u64,
    _kwargs: Kwargs,
}

unsafe impl Send for SoapySource {}

impl SoapySource {
    pub fn open(cfg: &FrontendConfig) -> Result<Self> {
        let api = Api::load()?;
        let mut pairs = cfg.soapy_args.clone();
        if !pairs.iter().any(|(k, _)| k == "driver") {
            let driver = soapy_driver_name(&cfg.hardware);
            // `hardware = soapy` is only the section selector; the actual
            // Soapy driver must come from `driver =` or `args =`, as in
            // soapy.c.
            if driver != "soapy" {
                pairs.insert(0, ("driver".to_string(), driver.to_string()));
            }
        }
        if let Some(serial) = &cfg.serial {
            if !serial.is_empty() {
                pairs.push(("serial".to_string(), serial.clone()));
            }
        }
        if !pairs.iter().any(|(k, _)| k == "driver") {
            return Err(Error::config(
                "SoapySDR requires driver= or args= in the hardware section",
            ));
        }
        let kwargs = Kwargs::from_pairs(&pairs);
        let dev = unsafe { (api.make)(&kwargs.args) };
        if dev.is_null() {
            let desc: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
            return Err(Error::frontend(format!(
                "SoapySDRDevice_make failed for {}: {}",
                desc.join(","),
                api.error_text()
            )));
        }

        let channel = cfg.soapy_channel;
        if let Some(get_count) = api.get_num_channels {
            let channels = unsafe { get_count(dev, SOAPY_SDR_RX) };
            if channel >= channels {
                unsafe { (api.unmake)(dev) };
                return Err(Error::frontend(format!(
                    "SoapySDR RX channel {channel} requested; device has {channels}"
                )));
            }
        }

        let driver = pairs
            .iter()
            .find(|(k, _)| k == "driver")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        let description = if cfg.description_explicit && !cfg.description.is_empty() {
            cfg.description.clone()
        } else if cfg.hardware == "soapy" {
            if driver.is_empty() {
                "SoapySDR".to_string()
            } else {
                format!("SoapySDR {driver}")
            }
        } else {
            cfg.hardware.clone()
        };

        let mut s = Self {
            api,
            dev,
            stream: std::ptr::null_mut(),
            channel,
            format: SampleFormat::Cs16,
            samprate: cfg.samprate,
            frequency: cfg.frequency,
            description,
            nominal_gain: 0.0,
            attenuation: cfg.atten.map(|a| a.abs() as f64).unwrap_or(0.0),
            rf_gain: cfg.gain.unwrap_or(0.0),
            agc: false,
            gain_mode_supported: false,
            calibrate: cfg.calibrate,
            raw: Vec::new(),
            samples: 0,
            overranges: 0,
            _kwargs: kwargs,
        };

        unsafe {
            let rc = (s.api.set_sample_rate)(s.dev, SOAPY_SDR_RX, channel, cfg.samprate);
            if rc != 0 {
                return Err(Error::frontend(format!(
                    "SoapySDR setSampleRate({}): {}",
                    cfg.samprate,
                    s.api.error_text()
                )));
            }
            if let Some(get) = s.api.get_sample_rate {
                let actual = get(s.dev, SOAPY_SDR_RX, channel);
                if actual.is_finite() && actual > 0.0 {
                    s.samprate = actual;
                }
            }
        }

        // The antenna name is an explicit operator request.  A failure to set
        // it is an error, but a library without the symbol must not prevent
        // the receiver from opening.
        if let Some(antenna) = &cfg.antenna {
            match s.api.set_antenna {
                Some(set) => {
                    let name = CString::new(antenna.as_str()).unwrap_or_default();
                    let rc = unsafe { set(s.dev, SOAPY_SDR_RX, channel, name.as_ptr()) };
                    if rc != 0 {
                        return Err(Error::frontend(format!(
                            "SoapySDR setAntenna({antenna}): {}",
                            s.api.error_text()
                        )));
                    }
                }
                None => eprintln!(
                    "SoapySDR antenna '{antenna}' requested but setAntenna is unavailable"
                ),
            }
        }

        s.gain_mode_supported = s
            .api
            .has_gain_mode
            .map(|has| unsafe { has(s.dev, SOAPY_SDR_RX, channel) })
            .unwrap_or(false);
        if s.gain_mode_supported {
            if let Some(set_mode) = s.api.set_gain_mode {
                let rc = unsafe { set_mode(s.dev, SOAPY_SDR_RX, channel, cfg.agc) };
                if rc != 0 {
                    return Err(Error::frontend(format!(
                        "SoapySDR setGainMode({}): {}",
                        cfg.agc,
                        s.api.error_text()
                    )));
                }
                s.agc = cfg.agc;
            }
        } else if cfg.agc {
            // No query symbol: try the setter once, but a device that rejects
            // it must not stop the receiver from opening.
            if let Some(set_mode) = s.api.set_gain_mode {
                let rc = unsafe { set_mode(s.dev, SOAPY_SDR_RX, channel, true) };
                if rc == 0 {
                    s.agc = true;
                    s.gain_mode_supported = true;
                } else {
                    eprintln!(
                        "SoapySDR AGC requested but setGainMode failed: {}",
                        s.api.error_text()
                    );
                }
            }
        }

        let initial_gain = s
            .api
            .get_gain
            .map(|get| unsafe { get(s.dev, SOAPY_SDR_RX, channel) })
            .filter(|g| g.is_finite());
        s.nominal_gain = cfg.gain.map(|g| g as f64).or(initial_gain).unwrap_or(0.0);
        if cfg.gain.is_some() || cfg.atten.is_some() {
            // A manual gain/attenuation setting overrides AGC, exactly like
            // soapy.c.
            if s.agc {
                s.set_gain_mode(false)?;
            }
            s.apply_gain()?;
        } else {
            s.rf_gain = s.nominal_gain as f32;
        }

        // Pick the stream format: explicit config first, then CS16, CF32 and
        // CS8 in the same preference order as soapy.c.  If the library has no
        // format-list symbol, try each candidate in turn.
        let requested = match &cfg.soapy_format {
            Some(text) => Some(SampleFormat::parse(text).ok_or_else(|| {
                Error::config(format!(
                    "unsupported SoapySDR format '{text}' (use CF32, CS16 or CS8)"
                ))
            })?),
            None => None,
        };
        let candidates: Vec<SampleFormat> = match requested {
            Some(fmt) => vec![fmt],
            None => vec![SampleFormat::Cs16, SampleFormat::Cf32, SampleFormat::Cs8],
        };
        let mut last_error = String::new();
        let mut chosen = None;
        for fmt in candidates {
            if requested.is_none() {
                if let Some(false) = s.api.format_available(s.dev, channel, fmt.name()) {
                    continue;
                }
            }
            let name = CString::new(fmt.name()).unwrap();
            let channels: [c_size_t; 1] = [channel];
            let stream = unsafe {
                (s.api.setup_stream)(
                    s.dev,
                    SOAPY_SDR_RX,
                    name.as_ptr(),
                    channels.as_ptr(),
                    1,
                    std::ptr::null(),
                )
            };
            if !stream.is_null() {
                s.stream = stream;
                s.format = fmt;
                chosen = Some(fmt);
                break;
            }
            last_error = s.api.error_text();
        }
        let fmt = chosen.ok_or_else(|| {
            Error::frontend(format!(
                "SoapySDR setupStream failed ({}): {last_error}",
                requested.map(SampleFormat::name).unwrap_or("CS16/CF32/CS8")
            ))
        })?;
        s.format = fmt;
        s.raw
            .reserve(s.samprate.max(1.0) as usize / 10 * fmt.bytes_per_sample());
        if cfg.frequency.is_finite() && cfg.frequency > 0.0 {
            s.tune(cfg.frequency)?;
        }
        let rc = unsafe { (s.api.activate_stream)(s.stream, 0, 0, 0) };
        if rc != 0 {
            return Err(Error::frontend(format!(
                "SoapySDR activateStream: {}",
                s.api.error_text()
            )));
        }
        Ok(s)
    }

    fn set_gain_mode(&mut self, on: bool) -> Result<()> {
        if !self.gain_mode_supported {
            self.agc = false;
            return Ok(());
        }
        let Some(set_mode) = self.api.set_gain_mode else {
            self.agc = false;
            return Ok(());
        };
        let rc = unsafe { set_mode(self.dev, SOAPY_SDR_RX, self.channel, on) };
        if rc != 0 {
            return Err(Error::frontend(format!(
                "SoapySDR setGainMode({on}): {}",
                self.api.error_text()
            )));
        }
        self.agc = on;
        Ok(())
    }

    /// Apply the generic Soapy gain as `nominal gain - attenuation`, then
    /// report the hardware's actual gain.
    fn apply_gain(&mut self) -> Result<f32> {
        let requested = self.nominal_gain - self.attenuation;
        let rc = unsafe { (self.api.set_gain)(self.dev, SOAPY_SDR_RX, self.channel, requested) };
        if rc != 0 {
            return Err(Error::frontend(format!(
                "SoapySDR setGain({requested:.1} dB): {}",
                self.api.error_text()
            )));
        }
        let actual = self
            .api
            .get_gain
            .map(|get| unsafe { get(self.dev, SOAPY_SDR_RX, self.channel) })
            .unwrap_or(requested);
        // Keep radiod's gain-minus-attenuation representation even though
        // generic SoapySDR exposes only one overall gain control.
        self.rf_gain = (actual + self.attenuation) as f32;
        Ok(self.rf_gain)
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
    fn bits_per_sample(&self) -> u32 {
        self.format.bits()
    }
    fn description(&self) -> String {
        self.description.clone()
    }
    fn read(&mut self, out: &mut [Complex32]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let bytes = out.len() * self.format.bytes_per_sample();
        self.raw.resize(bytes, 0);
        let mut buffs: [*mut c_void; 1] = [self.raw.as_mut_ptr() as *mut c_void];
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
        if rc == SOAPY_SDR_TIMEOUT || rc == SOAPY_SDR_OVERFLOW {
            return Ok(0);
        }
        if rc < 0 {
            return Err(Error::frontend(format!(
                "SoapySDR readStream: {rc} {}",
                self.api.error_text()
            )));
        }
        let count = (rc as usize).min(out.len());
        let (written, overranges) = convert_samples(
            self.format,
            &self.raw[..count * self.format.bytes_per_sample()],
            out,
        );
        self.samples += written as u64;
        self.overranges += overranges;
        Ok(written)
    }
    fn tune(&mut self, hz: f64) -> Result<f64> {
        if !hz.is_finite() || hz <= 0.0 {
            return Ok(self.frequency);
        }
        let device_hz = hz / (1.0 + self.calibrate);
        let rc = unsafe {
            (self.api.set_frequency)(
                self.dev,
                SOAPY_SDR_RX,
                self.channel,
                device_hz,
                std::ptr::null(),
            )
        };
        if rc != 0 {
            return Err(Error::frontend(format!(
                "SoapySDR setFrequency({hz}): {}",
                self.api.error_text()
            )));
        }
        let actual_device = self
            .api
            .get_frequency
            .map(|get| unsafe { get(self.dev, SOAPY_SDR_RX, self.channel) })
            .unwrap_or(device_hz);
        self.frequency = actual_device * (1.0 + self.calibrate);
        Ok(self.frequency)
    }
    fn set_calibration(&mut self, cal: f64) -> Result<()> {
        self.calibrate = cal;
        if self.frequency.is_finite() && self.frequency > 0.0 {
            let hz = self.frequency;
            self.tune(hz)?;
        }
        Ok(())
    }
    fn set_agc(&mut self, on: bool) -> Result<()> {
        self.set_gain_mode(on)
    }
    fn agc_enabled(&self) -> bool {
        self.agc
    }
    fn set_gain(&mut self, db: f32) -> Result<f32> {
        if !db.is_finite() {
            return Ok(self.rf_gain);
        }
        if self.agc {
            self.set_gain_mode(false)?;
        }
        self.nominal_gain = db as f64;
        self.apply_gain()
    }
    fn set_attenuation(&mut self, db: f32) -> Result<f32> {
        if !db.is_finite() {
            return Ok(self.attenuation as f32);
        }
        if self.agc {
            self.set_gain_mode(false)?;
        }
        self.attenuation = db.abs() as f64;
        self.apply_gain()?;
        Ok(self.attenuation as f32)
    }
    fn samples(&self) -> u64 {
        self.samples
    }
    fn overranges(&self) -> u64 {
        self.overranges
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

/// Convert raw SoapySDR samples into the port's normalised `Complex32` form.
/// Returns `(samples written, overrange count)`.
fn convert_samples(format: SampleFormat, raw: &[u8], out: &mut [Complex32]) -> (usize, u64) {
    match format {
        SampleFormat::Cf32 => {
            let count = (raw.len() / 8).min(out.len());
            let mut overranges = 0u64;
            for (i, dst) in out.iter_mut().take(count).enumerate() {
                let p = unsafe { raw.as_ptr().add(i * 8) } as *const f32;
                let re = unsafe { std::ptr::read_unaligned(p) };
                let im = unsafe { std::ptr::read_unaligned(p.add(1)) };
                if re.abs() >= 1.0 || im.abs() >= 1.0 {
                    overranges += 1;
                }
                *dst = Complex32::new(re, im);
            }
            (count, overranges)
        }
        SampleFormat::Cs16 => {
            let count = (raw.len() / 4).min(out.len());
            let mut overranges = 0u64;
            for (i, dst) in out.iter_mut().take(count).enumerate() {
                let p = unsafe { raw.as_ptr().add(i * 4) } as *const i16;
                let re = unsafe { std::ptr::read_unaligned(p) };
                let im = unsafe { std::ptr::read_unaligned(p.add(1)) };
                if re == i16::MIN || re == i16::MAX || im == i16::MIN || im == i16::MAX {
                    overranges += 1;
                }
                *dst = Complex32::new(re as f32 / 32768.0, im as f32 / 32768.0);
            }
            (count, overranges)
        }
        SampleFormat::Cs8 => {
            let count = (raw.len() / 2).min(out.len());
            let mut overranges = 0u64;
            for (i, dst) in out.iter_mut().take(count).enumerate() {
                let re = raw[i * 2] as i8;
                let im = raw[i * 2 + 1] as i8;
                if re == i8::MIN || re == i8::MAX || im == i8::MIN || im == i8::MAX {
                    overranges += 1;
                }
                *dst = Complex32::new(re as f32 / 128.0, im as f32 / 128.0);
            }
            (count, overranges)
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_parse_and_report_bits() {
        assert_eq!(SampleFormat::parse("cf32"), Some(SampleFormat::Cf32));
        assert_eq!(SampleFormat::parse("CS16"), Some(SampleFormat::Cs16));
        assert_eq!(SampleFormat::parse("cs8"), Some(SampleFormat::Cs8));
        assert_eq!(SampleFormat::parse("nope"), None);
        assert_eq!(SampleFormat::Cf32.bits(), 1);
        assert_eq!(SampleFormat::Cs16.bits(), 16);
        assert_eq!(SampleFormat::Cs8.bits(), 8);
    }

    #[test]
    fn cs16_conversion_normalises_and_counts_overranges() {
        let mut raw = Vec::new();
        for (re, im) in [(0i16, 0i16), (i16::MAX, 0), (16384, -16384)] {
            raw.extend_from_slice(&re.to_ne_bytes());
            raw.extend_from_slice(&im.to_ne_bytes());
        }
        let mut out = vec![Complex32::new(0.0, 0.0); 3];
        let (n, over) = convert_samples(SampleFormat::Cs16, &raw, &mut out);
        assert_eq!(n, 3);
        assert_eq!(over, 1);
        assert!((out[2].re - 0.5).abs() < 1e-6);
        assert!((out[2].im + 0.5).abs() < 1e-6);
    }

    #[test]
    fn cs8_conversion_normalises() {
        let raw = [127u8, 128u8, 0u8, 64u8];
        let mut out = vec![Complex32::new(0.0, 0.0); 2];
        let (n, over) = convert_samples(SampleFormat::Cs8, &raw, &mut out);
        assert_eq!(n, 2);
        assert_eq!(over, 1);
        assert!((out[0].re - 127.0 / 128.0).abs() < 1e-6);
        assert!((out[0].im + 1.0).abs() < 1e-6);
        assert!((out[1].im - 0.5).abs() < 1e-6);
    }

    #[test]
    fn cf32_conversion_passes_through() {
        let mut raw = Vec::new();
        for f in [0.25f32, -0.5, 1.0, 0.0] {
            raw.extend_from_slice(&f.to_ne_bytes());
        }
        let mut out = vec![Complex32::new(0.0, 0.0); 2];
        let (n, over) = convert_samples(SampleFormat::Cf32, &raw, &mut out);
        assert_eq!(n, 2);
        assert_eq!(over, 1);
        assert!((out[0].re - 0.25).abs() < 1e-6);
        assert!((out[0].im + 0.5).abs() < 1e-6);
    }
}
