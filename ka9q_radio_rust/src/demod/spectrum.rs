//! Spectrum-analysis pseudo-demodulator (`spectrum.c`).

use num_complex::Complex32;
use std::sync::Arc;

use super::{DemodBlock, DemodStats};
use crate::dsp::fft::{next_fast_len, plan, FftPlan};
use crate::dsp::filter::InputFrame;
use crate::dsp::window::{make_window, noise_bandwidth, WindowType};
use crate::modes::ChannelConfig;

pub struct SpectrumDemod {
    fs: f64,
    fft_n: usize,
    window: Vec<f32>,
    window_type: WindowType,
    plan: Arc<FftPlan>,
    input: Vec<Complex32>,
    avg: Vec<f32>,
    avg_count: i32,
    avg_target: i32,
    overlap: f32,
    bins: Vec<f32>,
    byte_bins: Vec<u8>,
    bin_count: usize,
    rbw_override: f32,
    base: f32,
    step: f32,
    noise_bw: f32,
    stats: DemodStats,
    blocktime: f64,
}

impl SpectrumDemod {
    pub fn new(cfg: &ChannelConfig, blocktime: f64) -> Self {
        let fs = cfg.samprate.max(1000) as f64;
        // Aim for a few hundred Hz per bin, but keep the FFT comfortable.
        let target_n = ((fs * blocktime * 8.0) as usize).clamp(256, 16384);
        let fft_n = next_fast_len(target_n);
        let window = make_window(cfg.spectrum_window, fft_n, cfg.spectrum_shape);
        let plan = plan(fft_n);
        Self {
            fs,
            fft_n,
            window,
            window_type: cfg.spectrum_window,
            plan,
            input: Vec::with_capacity(fft_n),
            avg: vec![0.0; fft_n],
            avg_count: 0,
            avg_target: cfg.spectrum_avg.max(1),
            overlap: cfg.spectrum_overlap.clamp(0.0, 0.95),
            bins: Vec::new(),
            byte_bins: Vec::new(),
            bin_count: if cfg.spectrum_bin_count > 0 {
                cfg.spectrum_bin_count as usize
            } else {
                2048
            },
            rbw_override: cfg.spectrum_rbw,
            base: -150.0,
            step: 0.5,
            noise_bw: 1.0,
            stats: DemodStats::default(),
            blocktime,
        }
    }

    pub fn reset(&mut self) {
        self.input.clear();
        self.avg.fill(-200.0);
        self.avg_count = 0;
        self.bins.clear();
        self.byte_bins.clear();
    }

    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        self.stats.n0 = n0;
        self.stats.bb_power = if baseband.is_empty() {
            0.0
        } else {
            baseband.iter().map(|z| z.norm_sqr()).sum::<f32>() / baseband.len() as f32
        };
        self.input.extend_from_slice(baseband);
        let hop = ((self.fft_n as f32 * (1.0 - self.overlap)) as usize).max(1);
        while self.input.len() >= self.fft_n {
            let mut block = self.input[..self.fft_n].to_vec();
            for (s, w) in block.iter_mut().zip(&self.window) {
                *s *= *w;
            }
            self.plan.forward(&mut block);
            let scale = 2.0 / (self.fft_n as f32 * self.fft_n as f32);
            for i in 0..self.fft_n {
                // BIN_DATA is linear power, exactly like spectrum.c.
                self.avg[i] += block[i].norm_sqr() * scale;
            }
            self.avg_count += 1;
            if self.avg_count >= self.avg_target {
                let inv = 1.0 / self.avg_count as f32;
                self.bins.clear();
                self.bins.reserve(self.fft_n);
                for v in &self.avg {
                    self.bins.push(*v * inv);
                }
                self.avg.fill(0.0);
                self.avg_count = 0;
                self.build_bytes();
            }
            self.input.drain(..hop);
        }
        self.stats.output_samples = self
            .stats
            .output_samples
            .wrapping_add(baseband.len() as u64);
        DemodBlock::silence(0, 1)
    }

    /// Analyze the shared front-end FFT.  This is the wideband path used by
    /// `SPECT_DEMOD`/`SPECT2_DEMOD`, so a spectrum channel sees the full
    /// front-end span instead of only its channel filter.
    pub fn process_input(&mut self, frame: &InputFrame, shift: i32, input_rate: f64) {
        let n = frame.spectrum.len();
        if n < 8 {
            return;
        }
        let want = self.bin_count.min(n);
        let group = (n / want).max(1);
        let mut powers = Vec::with_capacity(want);
        // Natural FFT order: DC, positive frequencies, then negative.
        for k in 0..want {
            let start = k * group;
            let end = (start + group).min(n);
            let mut sum = 0.0f32;
            for bin in &frame.spectrum[start..end] {
                sum += bin.norm_sqr();
            }
            powers.push(sum / (end - start).max(1) as f32);
        }
        // A non-zero shift rotates the bins so the tuned carrier is at the
        // centre of the reported span (useful for channel-scoped displays).
        if shift != 0 {
            let rot = (shift / group as i32).rem_euclid(want as i32) as usize;
            powers.rotate_left(rot);
        }
        if self.bins.len() != powers.len() {
            self.bins = powers.clone();
            self.avg_count = 0;
        }
        if self.avg.len() != powers.len() {
            self.avg = vec![0.0; powers.len()];
            self.avg_count = 0;
        }
        if self.avg_count == 0 {
            self.avg.copy_from_slice(&powers);
        } else {
            // Exponential average in linear power, like bin_data[].
            let a = 0.25;
            for (dst, p) in self.avg.iter_mut().zip(&powers) {
                *dst += a * (*p - *dst);
            }
        }
        self.avg_count += 1;
        self.bins.copy_from_slice(&self.avg);
        self.bin_count = powers.len();
        self.noise_bw = 1.0;
        self.build_bytes();
        let _ = input_rate;
    }

    fn build_bytes(&mut self) {
        let mut max_db = -200.0f32;
        let mut min_db = 200.0f32;
        for &p in &self.bins {
            let db = crate::util::power2dB(p);
            max_db = max_db.max(db);
            min_db = min_db.min(db);
        }
        self.base = if min_db.is_finite() { min_db } else { -200.0 };
        // spectrum.c uses a 1/256 dB step.
        self.step = ((max_db - self.base) / 256.0).max(0.01);
        self.byte_bins.clear();
        self.byte_bins.extend(self.bins.iter().map(|&p| {
            let x = (crate::util::power2dB(p) - self.base) / self.step;
            x.round().clamp(0.0, 255.0) as u8
        }));
        self.noise_bw = noise_bandwidth(&self.window);
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn bins(&self) -> &[f32] {
        &self.bins
    }
    pub fn byte_bins(&self) -> &[u8] {
        &self.byte_bins
    }
    pub fn base(&self) -> f32 {
        self.base
    }
    pub fn step(&self) -> f32 {
        self.step
    }
    pub fn fft_n(&self) -> usize {
        self.fft_n
    }
    pub fn noise_bw(&self) -> f32 {
        self.noise_bw
    }
    pub fn avg_count(&self) -> i32 {
        self.avg_count.max(1)
    }

    pub fn rbw(&self) -> f32 {
        if self.rbw_override > 0.0 {
            self.rbw_override
        } else {
            (self.fs / self.fft_n as f64 * self.noise_bw as f64) as f32
        }
    }

    pub fn set_bin_count(&mut self, n: usize) {
        if n >= 8 {
            self.bin_count = n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;

    #[test]
    fn produces_bins() {
        let cfg = ChannelConfig {
            demod: DemodType::Spectrum,
            samprate: 24000,
            spectrum_avg: 1,
            ..Default::default()
        };
        let mut d = SpectrumDemod::new(&cfg, 0.02);
        let block: Vec<Complex32> = (0..240)
            .map(|i| {
                let a = std::f32::consts::TAU * 1000.0 * i as f32 / 24000.0;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        for _ in 0..80 {
            d.process(&block, 0.0);
            if !d.bins().is_empty() {
                break;
            }
        }
        assert!(!d.bins().is_empty());
    }
}
