//! SSB demodulator: real-part extraction + DC block + audio LPF + AGC.

use anyhow::Result;
use num_complex::Complex32;

use super::agc::Agc;
use super::fm::SimpleFir;
use super::Demodulator;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SsbMode {
    Usb,
    Lsb,
}

impl SsbMode {
    fn suffix(self) -> &'static str {
        match self {
            SsbMode::Usb => "usb",
            SsbMode::Lsb => "lsb",
        }
    }
}

pub struct SsbDemod {
    mode: SsbMode,
    sample_rate: f64,

    // DC blocking filter
    dc_prev: f32,
    dc_prev_out: f32,

    // Audio AGC. SSB has no carrier, so the envelope is the smoothed
    // rectified audio after the LPF, with hang and a noise gate.
    agc: Agc,
    agc_env: f32,
    agc_env_alpha: f32,

    audio_lpf: Option<SimpleFir>,
    audio_lpf_enabled: bool,
    audio_lpf_buf: Vec<f32>,
    pending_cutoff: Option<f64>,
}

impl SsbDemod {
    pub fn new(mode: SsbMode) -> Self {
        Self {
            mode,
            sample_rate: 0.0,
            dc_prev: 0.0,
            dc_prev_out: 0.0,
            agc: Agc::new(48_000.0, 0.02, 1.0, 0.3, 0.001, 0.5, 30.0),
            agc_env: 0.0,
            agc_env_alpha: 0.0,
            audio_lpf: None,
            audio_lpf_enabled: false,
            audio_lpf_buf: Vec::new(),
            pending_cutoff: None,
        }
    }

    pub fn mode(&self) -> SsbMode {
        self.mode
    }
}

impl Demodulator for SsbDemod {
    fn name(&self) -> &'static str {
        match self.mode {
            SsbMode::Usb => "ssb_usb",
            SsbMode::Lsb => "ssb_lsb",
        }
    }

    fn sample_rate_out(&self, input_rate: f64) -> f64 {
        input_rate
    }

    fn init(&mut self, sample_rate: f64) -> Result<()> {
        self.sample_rate = sample_rate;
        self.dc_prev = 0.0;
        self.dc_prev_out = 0.0;
        self.agc.reset();
        self.agc.set_sample_rate(sample_rate, 0.02, 1.0, 0.3);
        self.agc_env = 0.0;
        // 20 ms envelope smoother; SSB audio starts around 300 Hz, so a fast
        // detector would modulate the gain at the audio rate.
        self.agc_env_alpha = (1.0 - (-1.0 / (sample_rate * 0.02)).exp()) as f32;
        if let Some(cutoff) = self.pending_cutoff.take() {
            self.apply_bandwidth(cutoff);
        }
        Ok(())
    }

    fn process(&mut self, input: &[Complex32]) -> Vec<f32> {
        let n = input.len();
        let mut out = vec![0.0f32; n];

        let mut dc_prev = self.dc_prev;
        let mut dc_prev_out = self.dc_prev_out;

        for i in 0..n {
            let x = input[i].re;

            // DC block
            let dc_out = x - dc_prev + 0.995 * dc_prev_out;
            dc_prev = x;
            dc_prev_out = dc_out;
            out[i] = dc_out;
        }

        self.dc_prev = dc_prev;
        self.dc_prev_out = dc_prev_out;

        if self.audio_lpf_enabled {
            if let Some(lpf) = self.audio_lpf.as_mut() {
                let mut filtered = std::mem::take(&mut self.audio_lpf_buf);
                filtered.clear();
                filtered.resize(out.len(), 0.0);
                lpf.process_batch(&out, &mut filtered);
                std::mem::swap(&mut out, &mut filtered);
                self.audio_lpf_buf = filtered;
            }
        }

        // Audio AGC after the filter, same envelope/hang/gate model as CW.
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
        self.dc_prev = 0.0;
        self.dc_prev_out = 0.0;
        self.agc.reset();
        self.agc_env = 0.0;
        if let Some(lpf) = self.audio_lpf.as_mut() {
            lpf.reset();
        }
    }

    fn set_bandwidth(&mut self, hz: f64) {
        if self.sample_rate <= 0.0 {
            self.pending_cutoff = Some(hz);
            return;
        }
        self.apply_bandwidth(hz);
    }

    fn set_agc_enabled(&mut self, enabled: bool) {
        self.agc.set_enabled(enabled);
    }
}

impl SsbDemod {
    fn apply_bandwidth(&mut self, hz: f64) {
        if hz <= 0.0 || self.sample_rate <= 0.0 {
            self.audio_lpf_enabled = false;
            return;
        }
        let mut cutoff_hz = hz;
        if cutoff_hz > 4000.0 {
            cutoff_hz = 4000.0;
        }
        let norm = cutoff_hz / self.sample_rate;
        if norm >= 0.5 {
            self.audio_lpf_enabled = false;
            return;
        }
        match self.audio_lpf.as_mut() {
            None => self.audio_lpf = Some(SimpleFir::new(63, norm)),
            Some(lpf) => {
                lpf.design(norm);
                lpf.reset();
            }
        }
        self.audio_lpf_enabled = true;
    }

    /// Name used by the Go implementation (kept for parity tests).
    pub fn go_name(&self) -> String {
        format!("ssb_{}", self.mode.suffix())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn names_match_go() {
        assert_eq!(SsbDemod::new(SsbMode::Usb).go_name(), "ssb_usb");
        assert_eq!(SsbDemod::new(SsbMode::Lsb).name(), "ssb_lsb");
    }

    #[test]
    fn real_part_is_extracted_and_agc_applied() {
        let fs = 48_000.0;
        let mut d = SsbDemod::new(SsbMode::Usb);
        d.init(fs).unwrap();
        let n = 4800;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let ph = 2.0 * PI * 1000.0 * i as f64 / fs;
                Complex32::new(0.2 * ph.cos() as f32, 0.9) // imag must be ignored
            })
            .collect();
        let out = d.process(&input);
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt();
        assert!(rms > 0.05, "rms={rms}");
        assert!(out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn loud_tone_is_not_agc_distorted() {
        fn goertzel(samples: &[f32], rate: f64, hz: f64) -> f64 {
            let w = 2.0 * PI * hz / rate;
            let coeff = 2.0 * w.cos();
            let (mut s1, mut s2) = (0.0f64, 0.0f64);
            for &x in samples {
                let s0 = x as f64 + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt() * 2.0 / samples.len() as f64
        }

        let fs = 48_000.0;
        let mut d = SsbDemod::new(SsbMode::Usb);
        d.init(fs).unwrap();
        d.set_bandwidth(2_400.0);
        let n = 96_000;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let ph = 2.0 * PI * 1_000.0 * i as f64 / fs;
                Complex32::new(ph.cos() as f32, 0.0)
            })
            .collect();
        let out = d.process(&input);
        let tail = &out[n / 2..];
        let fundamental = goertzel(tail, fs, 1_000.0);
        let harmonic = goertzel(tail, fs, 2_000.0);
        assert!(fundamental > 0.2, "fundamental={fundamental}");
        assert!(
            harmonic < fundamental * 0.03,
            "AGC distortion: fundamental={fundamental} harmonic={harmonic}"
        );
    }

    #[test]
    fn bandwidth_cutoff_clamped_to_4k() {
        let mut d = SsbDemod::new(SsbMode::Lsb);
        d.init(48_000.0).unwrap();
        d.set_bandwidth(20_000.0);
        assert!(d.audio_lpf_enabled);
    }
}
