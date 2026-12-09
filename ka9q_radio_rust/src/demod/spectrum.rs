//! Spectrum-analysis pseudo-demodulator (`spectrum.c`).

use num_complex::Complex32;
use std::sync::Arc;

use super::{DemodBlock, DemodStats};
use crate::dsp::fft::{next_fast_len, plan, FftPlan};
use crate::dsp::filter::{InputFrame, InputSpec};
use crate::dsp::window::{make_window_periodic, noise_bandwidth, normalize_coherent, WindowType};
use crate::modes::ChannelConfig;

/// Build the analysis window the way `generate_window()` in spectrum.c does:
/// periodic (length `n + 1` evaluated at `n` points) and normalized to unity
/// coherent gain, so `sum(window) == n`.
fn analysis_window(kind: WindowType, n: usize, shape: f32) -> Vec<f32> {
    let mut w = make_window_periodic(kind, n, shape);
    normalize_coherent(&mut w);
    w
}

pub struct SpectrumDemod {
    fs: f64,
    fft_n: usize,
    window: Vec<f32>,
    window_type: WindowType,
    wideband: bool,
    plan: Arc<FftPlan>,
    input: Vec<Complex32>,
    /// Recent time-domain input for wideband window averaging.
    history: Vec<Complex32>,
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

fn goodchoice(n: usize) -> bool {
    if n == 0 {
        return false;
    }
    let mut k = n;
    for p in [2usize, 3, 5, 7] {
        while k % p == 0 {
            k /= p;
        }
    }
    let mut e11 = 0;
    let mut e13 = 0;
    while k % 11 == 0 {
        k /= 11;
        e11 += 1;
    }
    while k % 13 == 0 {
        k /= 13;
        e13 += 1;
    }
    k == 1 && e11 + e13 <= 1
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn lcm(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 {
        0
    } else {
        (a / gcd(a, b)) * b
    }
}

/// Compute the narrowband output FFT size/rate like spectrum.c
/// `setup_narrowband()`.  Returns `None` for wideband mode.
pub fn narrowband_setup(
    cfg: &ChannelConfig,
    blocktime: f64,
    spec: &InputSpec,
) -> Option<(usize, u32)> {
    if cfg.spectrum_rbw <= 0.0
        || cfg.spectrum_rbw > cfg.spectrum_crossover
        || cfg.spectrum_bin_count <= 0
        || blocktime <= 0.0
        || spec.points == 0
    {
        return None;
    }
    let rbw = cfg.spectrum_rbw as f64;
    let margin = 400.0;
    let blockrate = (1.0 / blocktime).round() as u64;
    let ratio = (spec.block_len as f64 * blockrate as f64 / spec.points as f64).round() as u64;
    let samprate_base = lcm(blockrate, ratio);
    if samprate_base == 0 {
        return None;
    }
    let mut fft_n = (cfg.spectrum_bin_count as f64 + margin / rbw).round() as usize;
    while fft_n < 65536
        && (!goodchoice(fft_n) || ((fft_n as f64 * rbw).round() as u64) % samprate_base != 0)
    {
        fft_n += 1;
    }
    let rate = ((fft_n as f64 * rbw).round() as u32).max(1000);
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
        let window = analysis_window(cfg.spectrum_window, fft_n, cfg.spectrum_shape);
        let plan = plan(fft_n);
        let noise_bw = noise_bandwidth(&window) * (fs as f32 / fft_n as f32);
        Self {
            fs,
            fft_n,
            window,
            window_type: cfg.spectrum_window,
            wideband: !narrowband,
            plan,
            input: Vec::with_capacity(fft_n),
            history: Vec::new(),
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
            noise_bw,
            stats: DemodStats::default(),
            blocktime,
        }
    }

    pub fn is_narrowband(&self) -> bool {
        !self.wideband
    }

    pub fn reset(&mut self) {
        self.input.clear();
        self.history.clear();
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
                self.publish_block(powers);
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
    pub fn process_input(
        &mut self,
        frame: &InputFrame,
        shift: i32,
        input_rate: f64,
        input_real: bool,
    ) {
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
                let time = frame.time_domain();
                self.history.extend_from_slice(&time);
                let stride = (fft_n as f32 * (1.0 - self.overlap)) as usize;
                let keep = fft_n + (self.avg_target.max(1) as usize - 1) * stride + fft_n;
                if self.history.len() > keep + fft_n {
                    let excess = self.history.len() - (keep + fft_n);
                    self.history.drain(..excess);
                }
                self.wideband_powers(shift, input_rate, fft_n, input_real, frame.points);
                return;
            }
        }
        let want = self.bin_count.min(n).max(1);
        let group = (n / want).max(1);
        // Bin powers use the same convention as spectrum.c: a full-scale
        // complex tone reads 0 dB, i.e. the unnormalized DFT output is scaled
        // by 1/N^2, doubled for a real front end to account for the implicit
        // negative-frequency half that the display does not resolve.  Each
        // reported bin is the *sum* of its group of FFT bins, so it carries the
        // whole power of that sub-band.
        let real_gain = if input_real { 2.0 } else { 1.0 };
        let scale = real_gain / (n as f32 * n as f32);
        let mut powers = Vec::with_capacity(want);
        // Natural FFT order: DC, positive frequencies, then negative.
        for k in 0..want {
            let start = k * group;
            let end = (start + group).min(n);
            let mut sum = 0.0f32;
            for bin in &frame.spectrum[start..end] {
                sum += bin.norm_sqr();
            }
            powers.push(sum * scale);
        }
        // A non-zero shift rotates the bins so output bin 0 is the tuned
        // channel centre (the convention `wideband_poll()` uses in C).
        if shift != 0 {
            let rot = ((shift as f64 / group as f64).round() as i32).rem_euclid(want as i32);
            powers.rotate_left(rot as usize);
        }
        self.publish_powers(powers);
        self.rbw_actual = input_rate as f32 / group as f32;
    }

    fn wideband_powers(
        &mut self,
        shift: i32,
        input_rate: f64,
        fft_n: usize,
        input_real: bool,
        points: usize,
    ) {
        let want = self.bin_count.min(fft_n).max(8);
        let window = analysis_window(self.window_type, fft_n, self.shape);
        let time = &self.history;
        if time.len() < fft_n {
            return;
        }
        let mut buf = vec![Complex32::new(0.0, 0.0); fft_n];
        let plan = plan(fft_n);
        let gain = if input_real {
            2.0 / (fft_n as f32 * fft_n as f32)
        } else {
            1.0 / (fft_n as f32 * fft_n as f32)
        };
        let shift_fft = shift as i64 * fft_n as i64 / points as i64;
        let mut powers = vec![0.0f32; want];
        let hop = ((fft_n as f32 * (1.0 - self.overlap)) as usize).max(1);
        let mut count = 0usize;
        for iter in 0..self.avg_target.max(1) as usize {
            let back = iter * hop;
            if time.len() < fft_n + back {
                break;
            }
            let start = time.len() - fft_n - back;
            for i in 0..fft_n {
                buf[i] = time[start + i] * window[i];
            }
            plan.forward(&mut buf);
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
                *p += buf[bin as usize].norm_sqr() * gain;
            }
            count += 1;
        }
        if count == 0 {
            return;
        }
        if count > 1 {
            let inv = 1.0 / count as f32;
            for p in &mut powers {
                *p *= inv;
            }
        }
        self.fft_n = fft_n;
        self.window = window;
        self.rbw_actual = (input_rate / fft_n as f64) as f32;
        self.publish_block(powers);
    }

    fn publish_block(&mut self, powers: Vec<f32>) {
        self.bins = powers;
        self.bin_count = self.bins.len();
        self.update_noise_bw();
        self.build_bytes();
    }

    /// Per-bin noise bandwidth in Hz, as `generate_window()` computes it:
    /// `sum(w^2) * rbw / fft_n` with a unity-coherent-gain window.
    fn update_noise_bw(&mut self) {
        let rbw = self.fs as f32 / self.fft_n.max(1) as f32;
        self.noise_bw = noise_bandwidth(&self.window) * rbw;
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
        self.update_noise_bw();
        self.build_bytes();
    }

    fn build_bytes(&mut self) {
        let mut max_power = 0.0f32;
        let mut min_power = f32::INFINITY;
        for &p in &self.bins {
            if p < min_power {
                min_power = p;
            }
            if p > max_power {
                max_power = p;
            }
        }
        // spectrum.c only updates base/step when both extremes are positive,
        // so a single exactly-zero bin doesn't collapse the byte range.
        if max_power > 0.0 && min_power > 0.0 && min_power.is_finite() {
            self.base = crate::util::power2dB(min_power);
            // spectrum.c uses a 1/256 dB step across the observed range.
            self.step = ((crate::util::power2dB(max_power) - self.base) / 256.0).max(0.01);
        }
        self.byte_bins.clear();
        // encode_byte_data() starts at the most-negative bin (bin_count/2)
        // and wraps through DC to positive frequencies.
        let n = self.bins.len();
        self.byte_bins.extend((0..n).map(|k| {
            let p = self.bins[(n / 2 + k) % n];
            let x = (crate::util::power2dB(p) - self.base) / self.step;
            x.round().clamp(0.0, 255.0) as u8
        }));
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
            (self.fs / self.fft_n.max(1) as f64) as f32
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
        let spec = InputSpec {
            block_len: 480,
            impulse_len: 121,
            points: 600,
            overlap: 5,
            input_real: false,
        };
        let (fft_n, rate) = narrowband_setup(&cfg, 0.02, &spec).unwrap();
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

    fn narrowband_cfg() -> ChannelConfig {
        ChannelConfig {
            demod: DemodType::Spectrum,
            samprate: 64000,
            spectrum_rbw: 100.0,
            spectrum_bin_count: 256,
            spectrum_crossover: 200.0,
            spectrum_avg: 1,
            ..Default::default()
        }
    }

    /// Bin values use spectrum.c's scale: with the unity-coherent-gain window
    /// and `1/(fft_n^2 * avg)` the unnormalized DFT, a full-scale complex tone
    /// sitting on a bin reads 0 dB (power 1.0) and the reported noise
    /// bandwidth is `ENBW_bins * rbw` Hz.
    #[test]
    fn narrowband_bin_scale_is_db_fs() {
        let cfg = narrowband_cfg();
        let fs = 64000.0f32;
        let mut d = SpectrumDemod::new(&cfg, 0.02, 64000);
        assert_eq!(d.fft_n(), 640);
        assert!(d.is_narrowband());
        let bin = 8usize;
        let f = bin as f32 * 100.0;
        let block: Vec<Complex32> = (0..640)
            .map(|i| {
                let a = std::f32::consts::TAU * f * i as f32 / fs;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        d.process(&block, 0.0);
        let bins = d.bins();
        assert_eq!(bins.len(), 256);
        assert!(
            (bins[bin] - 1.0).abs() < 0.02,
            "bin={} expected 1.0 (-0 dBFS)",
            bins[bin]
        );
        // Periodic Hann: ENBW = 1.5 bins => 150 Hz at 100 Hz RBW.
        assert!(
            (d.noise_bw() - 150.0).abs() < 2.0,
            "noise_bw={}",
            d.noise_bw()
        );
        // encode_byte_data(): bytes run from the most negative bin (index
        // bin_count/2), through DC, to the most positive.
        let bytes = d.byte_bins();
        assert_eq!(bytes.len(), 256);
        let enc = |i: usize| -> u8 {
            let x = (crate::util::power2dB(bins[i]) - d.base()) / d.step();
            x.round().clamp(0.0, 255.0) as u8
        };
        for k in 0..256 {
            assert_eq!(bytes[k], enc((128 + k) % 256), "byte {k}");
        }
        assert_eq!(bytes[128 + bin], 255, "loudest bin maps to 255");
        assert_eq!(bytes[128], enc(0), "DC sits at byte 128");
    }

    fn tone_frame(points: usize, block_len: usize, bin: usize, amp: f32) -> InputFrame {
        let mut spectrum = vec![Complex32::new(0.0, 0.0); points];
        spectrum[bin] = Complex32::new(amp * points as f32, 0.0);
        InputFrame {
            jobnum: 0,
            sample_index: 0,
            block_len,
            points,
            spectrum,
        }
    }

    /// The shared-FFT ("wideband, no explicit RBW") path reports the same dB
    /// scale: group bins are summed and scaled by 1/N^2, so a full-scale tone
    /// reads 1.0 and the reported bins add up to the total input power.
    #[test]
    fn shared_fft_bin_scale_is_db_fs() {
        let cfg = ChannelConfig {
            demod: DemodType::Spectrum,
            samprate: 96000,
            spectrum_bin_count: 256,
            spectrum_avg: 1,
            ..Default::default()
        };
        let mut d = SpectrumDemod::new(&cfg, 0.02, 96000);
        assert!(!d.is_narrowband());
        let points = 1024usize;
        let frame = tone_frame(points, 512, 16, 1.0);
        d.process_input(&frame, 0, 96000.0, false);
        let bins = d.bins();
        assert_eq!(bins.len(), 256);
        let group = points / 256; // 4
        let idx = 16 / group;
        assert!(
            (bins[idx] - 1.0).abs() < 0.01,
            "bins[{idx}]={} expected 1.0",
            bins[idx]
        );
        let total: f32 = bins.iter().sum();
        assert!((total - 1.0).abs() < 0.01, "total power={total}");

        // Real front end: a full-scale sine (peak amplitude 1) reads its mean
        // square power, A^2/2, in the bin at +/-f (`gain = 2/N^2` in C).
        let mut spectrum = vec![Complex32::new(0.0, 0.0); points];
        spectrum[16] = Complex32::new(0.5 * points as f32, 0.0);
        spectrum[points - 16] = Complex32::new(0.5 * points as f32, 0.0);
        let frame = InputFrame {
            jobnum: 0,
            sample_index: 0,
            block_len: 512,
            points,
            spectrum,
        };
        let mut d = SpectrumDemod::new(&cfg, 0.02, 96000);
        d.process_input(&frame, 0, 96000.0, true);
        let bins = d.bins();
        assert!(
            (bins[idx] - 0.5).abs() < 0.01,
            "real bin {}={} expected 0.5",
            idx,
            bins[idx]
        );
    }
}
