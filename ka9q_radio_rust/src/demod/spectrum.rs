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
    wideband: bool,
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
    rbw_actual: f32,
    crossover: f32,
    shape: f32,
    base: f32,
    step: f32,
    noise_bw: f32,
    stats: DemodStats,
    blocktime: f64,
}

/// Compute the narrowband output FFT size/rate like spectrum.c
/// `setup_narrowband()`.  Returns `None` for wideband mode.
pub fn narrowband_setup(
    cfg: &ChannelConfig,
    blocktime: f64,
    overlap: usize,
) -> Option<(usize, u32)> {
    if cfg.spectrum_rbw <= 0.0
        || cfg.spectrum_rbw > cfg.spectrum_crossover
        || cfg.spectrum_bin_count <= 0
    {
        return None;
    }
    let rbw = cfg.spectrum_rbw as f64;
    let margin = 400.0;
    let mut fft_n = ((cfg.spectrum_bin_count as f64 + margin / rbw).ceil() as usize).max(64);
    fft_n = next_fast_len(fft_n);
    let rate =
        crate::modes::round_samprate((fft_n as f64 * rbw).round() as u32, blocktime, overlap)
            .max(1000);
    Some((fft_n, rate))
}

impl SpectrumDemod {
    pub fn new(cfg: &ChannelConfig, blocktime: f64, input_rate: u32) -> Self {
        let fs = input_rate.max(1000) as f64;
        let narrowband = cfg.spectrum_rbw > 0.0
            && cfg.spectrum_rbw <= cfg.spectrum_crossover
            && cfg.spectrum_bin_count > 0;
        let fft_n = if narrowband {
            ((fs / cfg.spectrum_rbw as f64).round() as usize)
                .max(cfg.spectrum_bin_count as usize + 16)
        } else {
            // Aim for a few hundred Hz per bin, but keep the FFT comfortable.
            let target_n = ((fs * blocktime * 8.0) as usize).clamp(256, 16384);
            next_fast_len(target_n)
        };
        let window = make_window(cfg.spectrum_window, fft_n, cfg.spectrum_shape);
        let plan = plan(fft_n);
        Self {
            fs,
            fft_n,
            window,
            window_type: cfg.spectrum_window,
            wideband: !narrowband,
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
            rbw_actual: cfg.spectrum_rbw,
            crossover: cfg.spectrum_crossover,
            shape: cfg.spectrum_shape,
            base: -150.0,
            step: 0.5,
            noise_bw: 1.0,
            stats: DemodStats::default(),
            blocktime,
        }
    }

    pub fn is_narrowband(&self) -> bool {
        !self.wideband
    }

    pub fn reset(&mut self) {
        self.input.clear();
        self.avg.fill(0.0);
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
        let want = self.bin_count.min(self.fft_n).max(8);
        if self.avg.len() != want {
            self.avg = vec![0.0; want];
            self.avg_count = 0;
        }
        while self.input.len() >= self.fft_n {
            let mut block = self.input[..self.fft_n].to_vec();
            for (s, w) in block.iter_mut().zip(&self.window) {
                *s *= *w;
            }
            self.plan.forward(&mut block);
            let scale = 1.0 / (self.fft_n as f32 * self.fft_n as f32);
            for i in 0..want {
                // C: DC and positive bins first, then the negative bins.
                let bin = if i < want / 2 {
                    i
                } else {
                    self.fft_n - want + i
                };
                self.avg[i] += block[bin].norm_sqr() * scale;
            }
            self.avg_count += 1;
            if self.avg_count >= self.avg_target {
                let inv = 1.0 / self.avg_count as f32;
                let powers: Vec<f32> = self.avg.iter().map(|v| *v * inv).collect();
                self.avg.fill(0.0);
                self.avg_count = 0;
                self.publish_powers(powers);
                self.rbw_actual = (self.fs / self.fft_n as f64) as f32;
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
        // Wideband mode with an explicit RBW: window a time-domain block of
        // input_rate/rbw samples and FFT it, like wideband_poll().
        if self.rbw_override > 0.0
            && self.rbw_override > self.crossover
            && self.rbw_override.is_finite()
        {
            let fft_n = ((input_rate / self.rbw_override as f64).round() as usize)
                .clamp(64, frame.block_len.max(64));
            if fft_n >= 32 {
                self.wideband_powers(frame, shift, input_rate, fft_n);
                return;
            }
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
        self.publish_powers(powers);
        self.rbw_actual = input_rate as f32 / group as f32;
    }

    fn wideband_powers(&mut self, frame: &InputFrame, shift: i32, input_rate: f64, fft_n: usize) {
        let want = self.bin_count.min(fft_n).max(8);
        let window = make_window(self.window_type, fft_n, self.shape);
        let time = frame.time_domain();
        if time.len() < fft_n {
            return;
        }
        let mut buf = vec![Complex32::new(0.0, 0.0); fft_n];
        let start = time.len() - fft_n;
        for i in 0..fft_n {
            buf[i] = time[start + i] * window[i];
        }
        plan(fft_n).forward(&mut buf);
        let gain = 1.0 / (fft_n as f32 * fft_n as f32);
        let shift_fft = shift as i64 * fft_n as i64 / frame.points as i64;
        let mut powers = vec![0.0f32; want];
        let half = fft_n as i64 / 2;
        for (i, p) in powers.iter_mut().enumerate() {
            let offset = if i < want / 2 {
                i as i64
            } else {
                i as i64 - want as i64
            };
            let b = shift_fft + offset;
            if b < -half || b >= (fft_n as i64 + 1) / 2 {
                continue;
            }
            let bin = if b < 0 { b + fft_n as i64 } else { b };
            *p = buf[bin as usize].norm_sqr() * gain;
        }
        self.publish_powers(powers);
        self.fft_n = fft_n;
        self.rbw_actual = (input_rate / fft_n as f64) as f32;
    }

    fn publish_powers(&mut self, powers: Vec<f32>) {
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
        // encode_byte_data() starts at the most-negative bin (bin_count/2)
        // and wraps through DC to positive frequencies.
        let n = self.bins.len();
        self.byte_bins.extend((0..n).map(|k| {
            let p = self.bins[(n / 2 + k) % n];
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
        if self.rbw_actual > 0.0 {
            self.rbw_actual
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
    fn narrowband_setup_and_bins() {
        let cfg = ChannelConfig {
            demod: DemodType::Spectrum,
            samprate: 24000,
            spectrum_rbw: 100.0,
            spectrum_bin_count: 256,
            spectrum_crossover: 200.0,
            spectrum_avg: 1,
            ..Default::default()
        };
        let (fft_n, rate) = narrowband_setup(&cfg, 0.02, 5).unwrap();
        assert!(fft_n >= 256);
        assert!(rate > 0);
        let mut d = SpectrumDemod::new(&cfg, 0.02, rate);
        assert!(d.is_narrowband());
        let frames = (rate as f64 * 0.02).round() as usize;
        let block: Vec<Complex32> = (0..frames)
            .map(|i| {
                let a = std::f32::consts::TAU * 1000.0 * i as f32 / rate as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        for _ in 0..4 {
            d.process(&block, 0.0);
        }
        assert_eq!(d.bins().len(), 256);
    }

    #[test]
    fn produces_bins() {
        let cfg = ChannelConfig {
            demod: DemodType::Spectrum,
            samprate: 24000,
            spectrum_avg: 1,
            ..Default::default()
        };
        let mut d = SpectrumDemod::new(&cfg, 0.02, cfg.samprate);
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
