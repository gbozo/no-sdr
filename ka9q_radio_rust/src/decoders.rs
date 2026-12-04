//! Native WSJT-family decoders (FT8, FT4, FST4, Q65, JT65, JT9, WSPR,
//! MSK144) using `mfsk-core`.
//!
//! The channel already performs the downconversion, filtering and USB
//! demodulation; this module only buffers UTC-aligned 12 kHz slots and runs
//! the decoder in the channel worker.

use std::time::{SystemTime, UNIX_EPOCH};

use mfsk_core::prelude::{AnyDecoder, DecodeParams, Mode};
use num_complex::Complex32;

use crate::audio::LinearResampler;
use crate::Error;

pub const RAW_MODES: &[&str] = &[
    "adsb", "ais", "vdl2", "hfdl", "ism", "navtex", "sstv", "wefax",
];

pub fn is_raw_mode(name: &str) -> bool {
    RAW_MODES.iter().any(|m| name.eq_ignore_ascii_case(m))
}

#[derive(Debug, Clone)]
pub struct Decode {
    pub mode: &'static str,
    pub text: String,
    pub freq_hz: f32,
    pub snr_db: f32,
    pub dt_sec: f32,
    pub period: i64,
}

pub struct NativeDecoder {
    mode: Mode,
    decoder: AnyDecoder,
    slot_len: usize,
    period_s: f64,
    audio: Vec<i16>,
    skip: usize,
    slots: i64,
    resampler: Option<LinearResampler>,
}

impl NativeDecoder {
    /// `mode_name` accepts the registry names (`ft8`, `wspr`, `fst4-60`, …).
    pub fn new(mode_name: &str, input_rate: u32) -> Result<Self, Error> {
        let want = mode_name.to_ascii_lowercase();
        let mode = Mode::ALL
            .iter()
            .copied()
            .find(|m| {
                let n = m.name().to_ascii_lowercase();
                n == want || n.starts_with(&want) || n.replace('-', "").starts_with(&want)
            })
            .ok_or_else(|| Error::config(format!("unknown decoder mode {mode_name}")))?;
        let slot_len = mode.meta().slot_samples_12k as usize;
        let period_s = mode.meta().t_slot_s as f64;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let until = period_s - (now % period_s);
        let skip = ((until * input_rate as f64) as usize).min(slot_len * 2);
        let resampler = if input_rate != 12_000 {
            Some(LinearResampler::new(input_rate, 12_000, 1, 1))
        } else {
            None
        };
        let band = if mode == Mode::Wspr {
            (1400.0, 1600.0)
        } else {
            (100.0, 3000.0)
        };
        Ok(Self {
            mode,
            decoder: AnyDecoder::new(mode, DecodeParams::for_band(band)),
            slot_len,
            period_s,
            audio: Vec::with_capacity(slot_len + 1024),
            skip,
            slots: 0,
            resampler,
        })
    }

    pub fn mode_name(&self) -> &'static str {
        self.mode.name()
    }

    /// Feed mono audio at the configured input rate.  Returns completed
    /// decodes when a slot boundary is crossed.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Decode> {
        let owned;
        let samples: &[f32] = if let Some(rs) = &mut self.resampler {
            owned = rs.process(samples);
            &owned
        } else {
            samples
        };
        let mut start = 0usize;
        if self.skip > 0 {
            let n = self.skip.min(samples.len());
            self.skip -= n;
            start = n;
        }
        for &s in &samples[start..] {
            self.audio.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        let mut out = Vec::new();
        while self.audio.len() >= self.slot_len {
            let slot: Vec<i16> = self.audio.drain(..self.slot_len).collect();
            self.slots += 1;
            let result = self.decoder.decode_i16(&slot, Some(self.slots));
            for row in result.rows {
                out.push(Decode {
                    mode: self.mode.name(),
                    text: row.decoded.text,
                    freq_hz: row.decoded.freq_hz,
                    snr_db: row.decoded.snr_db,
                    dt_sec: row.decoded.dt_sec,
                    period: self.slots,
                });
            }
        }
        let _ = self.period_s;
        out
    }

    pub fn reset(&mut self) {
        self.audio.clear();
        self.skip = 0;
    }
}

/// Convert interleaved stereo or mono complex audio to mono `f32`.
pub fn channel_audio(samples: &[f32], channels: u8) -> Vec<f32> {
    if channels <= 1 {
        samples.to_vec()
    } else {
        samples
            .chunks_exact(channels as usize)
            .map(|c| c.iter().sum::<f32>() / channels as f32)
            .collect()
    }
}

/// Convenience for tests/tools: complex baseband to mono real audio.
pub fn complex_to_audio(samples: &[Complex32]) -> Vec<f32> {
    samples.iter().map(|z| z.re).collect()
}
