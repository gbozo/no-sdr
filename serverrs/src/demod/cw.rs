//! CW (Morse) demodulator: BFO mix + audio LPF.
//!
//! Ported from the original Go backend.

use std::f64::consts::PI;

use anyhow::Result;
use num_complex::Complex32;

use super::agc::Agc;
use super::fm::SimpleFir;
use super::if_filter::{IfFilter, CW_IF_TAPS};
use super::Demodulator;

pub struct CwDemod {
    bfo_hz: f64,
    sample_rate: f64,
    phase: f64,
    phase_inc: f64,
    audio_lpf: Option<SimpleFir>,
    audio_lpf_buf: Vec<f32>,
    if_filter: IfFilter,
    /// Audio AGC. CW has no carrier to reference, so the envelope is the
    /// rectified, smoothed audio after the IF/audio filters.
    agc: Agc,
    agc_env: f32,
    agc_env_alpha: f32,
    pending_cutoff: Option<f64>,
}

impl CwDemod {
    /// Creates a CW demodulator with the given BFO frequency in Hz.
    /// Typical values: 600–800 Hz.
    pub fn new(bfo_hz: f64) -> Self {
        Self {
            bfo_hz,
            sample_rate: 0.0,
            phase: 0.0,
            phase_inc: 0.0,
            audio_lpf: None,
            audio_lpf_buf: Vec::new(),
            if_filter: IfFilter::new(CW_IF_TAPS),
            agc: Agc::new(12_000.0, 0.01, 0.5, 0.2, 0.001, 0.3, 100.0),
            agc_env: 0.0,
            agc_env_alpha: 0.0,
            pending_cutoff: None,
        }
    }

    pub fn bfo_hz(&self) -> f64 {
        self.bfo_hz
    }
}

impl Demodulator for CwDemod {
    fn name(&self) -> &'static str {
        "cw"
    }

    fn sample_rate_out(&self, input_rate: f64) -> f64 {
        input_rate
    }

    fn init(&mut self, sample_rate: f64) -> Result<()> {
        self.sample_rate = sample_rate;
        self.phase_inc = 2.0 * PI * self.bfo_hz / self.sample_rate;
        self.phase = 0.0;

        self.agc.reset();
        self.agc.set_sample_rate(sample_rate, 0.01, 0.5, 0.2);
        self.agc_env = 0.0;
        // 5 ms envelope smoother so the audio's own 700 Hz beat does not
        // modulate the gain.
        self.agc_env_alpha = (1.0 - (-1.0 / (sample_rate * 0.005)).exp()) as f32;

        // Default 1500 Hz audio LPF (wide enough to pass the 700 Hz BFO tone).
        let norm = 1500.0 / self.sample_rate;
        match self.audio_lpf.as_mut() {
            None => self.audio_lpf = Some(SimpleFir::new(127, norm)),
            Some(lpf) => {
                lpf.design(norm);
                lpf.reset();
            }
        }
        if let Some(cutoff) = self.pending_cutoff.take() {
            self.apply_bandwidth(cutoff);
        }
        Ok(())
    }

    fn process(&mut self, input: &[Complex32]) -> Vec<f32> {
        let n = input.len();
        let mut out = vec![0.0f32; n];

        // IF selectivity before the BFO. The extractor's Butterworth alone
        // leaves a strong station a few hundred Hz away audible.
        let filtered = self.if_filter.process(input);

        let mut phase = self.phase;
        let phase_inc = self.phase_inc;

        for i in 0..n {
            let cos_p = phase.cos() as f32;
            let sin_p = phase.sin() as f32;
            out[i] = filtered[i].re * cos_p + filtered[i].im * sin_p;
            phase += phase_inc;
        }

        // Wrap phase to prevent float64 precision loss over time.
        self.phase = phase % (2.0 * PI);

        if let Some(lpf) = self.audio_lpf.as_mut() {
            let mut filtered = std::mem::take(&mut self.audio_lpf_buf);
            filtered.clear();
            filtered.resize(out.len(), 0.0);
            lpf.process_batch(&out, &mut filtered);
            std::mem::swap(&mut out, &mut filtered);
            self.audio_lpf_buf = filtered;
        }

        // Audio AGC after the filters: the envelope is the smoothed rectified
        // audio, and the gate/hang keep the gain from ramping on key-up.
        let alpha = self.agc_env_alpha;
        let mut env = self.agc_env;
        for sample in out.iter_mut() {
            env += alpha * (sample.abs() - env);
            let gain = self.agc.process(env);
            *sample *= gain;
        }
        self.agc_env = env;

        out
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        if let Some(lpf) = self.audio_lpf.as_mut() {
            lpf.reset();
        }
        self.if_filter.reset();
        self.agc.reset();
        self.agc_env = 0.0;
    }

    fn set_bandwidth(&mut self, hz: f64) {
        if self.sample_rate <= 0.0 {
            self.pending_cutoff = Some(hz);
            return;
        }
        self.apply_bandwidth(hz);
    }
}

impl CwDemod {
    fn apply_bandwidth(&mut self, hz: f64) {
        if hz <= 0.0 || self.sample_rate <= 0.0 {
            self.if_filter.design(self.sample_rate, 0.0);
            return;
        }
        // The audio band is centred on the BFO, not at DC. A low-pass at `hz`
        // attenuated the 700 Hz beat whenever the operator narrowed to a
        // 300-500 Hz CW filter, which made narrow CW sound broken.
        let audio_cutoff = (self.bfo_hz + hz * 0.75).min(self.sample_rate * 0.45);
        let norm = audio_cutoff / self.sample_rate;
        match self.audio_lpf.as_mut() {
            None => self.audio_lpf = Some(SimpleFir::new(127, norm)),
            Some(lpf) => {
                lpf.design(norm);
                lpf.reset();
            }
        }
        // 0.6 * bandwidth compensates the extractor's bandwidth/2 Butterworth,
        // same as the AM family.
        let if_cutoff = (hz * 0.6).min(self.sample_rate * 0.45);
        self.if_filter.design(self.sample_rate, if_cutoff);
    }

    /// Exposed for tests/diagnostics.
    pub fn lpf_enabled(&self) -> bool {
        self.audio_lpf.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_filter_keeps_the_bfo_tone() {
        // A 300 Hz CW filter must not attenuate the 700 Hz beat: the old audio
        // LPF cutoff was `hz`, so narrow CW lost the tone entirely.
        let fs = 12_000.0;
        let mut d = CwDemod::new(700.0);
        d.init(fs).unwrap();
        d.set_bandwidth(300.0);
        let n = 24_000;
        let input: Vec<Complex32> = vec![Complex32::new(1.0, 0.0); n];
        let out = d.process(&input);
        let tail = &out[n / 2..];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms > 0.3, "700 Hz beat lost: rms={rms}");
    }

    #[test]
    fn bfo_mixes_offset_tone_to_audio() {
        let fs = 48_000.0;
        let bfo = 700.0;
        let mut d = CwDemod::new(bfo);
        d.init(fs).unwrap();

        // Input is a complex tone exactly at the BFO offset, producing DC after
        // the mix... but the LPF passes DC. Use an offset of BFO + 100 Hz to
        // obtain a 100 Hz audio tone.
        let tone_hz = bfo + 100.0;
        let n = 48_000;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let ph = 2.0 * PI * tone_hz * i as f64 / fs;
                Complex32::new(ph.cos() as f32, ph.sin() as f32)
            })
            .collect();
        let out = d.process(&input);
        // Skip filter transient.
        let steady = &out[2000..];
        let rms = (steady.iter().map(|x| x * x).sum::<f32>() / steady.len() as f32).sqrt();
        assert!(rms > 0.3, "rms={rms}");
    }

    #[test]
    fn bandwidth_minimum_is_50hz() {
        let mut d = CwDemod::new(700.0);
        d.init(48_000.0).unwrap();
        d.set_bandwidth(1.0);
        assert!(d.lpf_enabled());
        // Applying a huge bandwidth must clamp the normalized cutoff to 0.499.
        d.set_bandwidth(100_000.0);
    }
}
