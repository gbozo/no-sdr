//! Fast-convolution (overlap-save) multichannel filtering (`filter.c`).
//!
//! The front end computes one forward FFT per block.  Each channel selects
//! the bins around its tuning offset, multiplies by a Kaiser-windowed
//! bandpass response, and performs an inverse FFT at a lower ("output")
//! transform size.  That gives independent tuning, bandwidth and output
//! sample rate per channel at the cost of one IFFT per channel.

use std::f32::consts::TAU;

use num_complex::Complex32;
use std::sync::Arc;

use super::fft::{next_fast_len, plan, FftPlan};
use super::nco::Nco;
use super::window::{make_kaiser, WindowType};

/// One block of input data and its frequency-domain representation.
#[derive(Debug, Clone)]
pub struct InputFrame {
    /// Sample index of the first sample in the block (valid output region).
    pub sample_index: u64,
    /// Input block length `L`.
    pub block_len: usize,
    /// FFT size `N`.
    pub points: usize,
    /// Full complex spectrum, length `N`, bin 0 = DC.
    pub spectrum: Vec<Complex32>,
}

impl InputFrame {
    /// The complex baseband block, reconstructed from the spectrum (mostly for
    /// tests and the spectrum demodulator).
    pub fn time_domain(&self) -> Vec<Complex32> {
        let mut b = self.spectrum.clone();
        let plan = plan(self.points);
        plan.inverse(&mut b);
        b[self.points - self.block_len..].to_vec()
    }
}

/// Shared input half of the fast convolver.
pub struct FilterInput {
    pub block_len: usize,
    pub impulse_len: usize,
    pub points: usize,
    /// Previous `N - L` samples, used for overlap-save.
    history: Vec<Complex32>,
    pending: Vec<Complex32>,
    sample_index: u64,
    plan: Arc<FftPlan>,
}

impl FilterInput {
    /// Create an input filter.  `overlap` is the fast-convolution overlap
    /// factor (5 means 20% overlap), matching the C `overlap` config key.
    pub fn new(block_len: usize, sample_rate: f64, overlap: usize) -> Self {
        let block_len = block_len.max(8);
        let overlap = overlap.max(2);
        // M ~ L / (overlap - 1), but choose N to be a fast FFT length.
        let target_m = (block_len / (overlap - 1)).max(8);
        let mut points = next_fast_len(block_len + target_m - 1);
        if points <= block_len {
            points = next_fast_len(block_len + 1);
        }
        let impulse_len = points - block_len + 1;
        let plan = plan(points);
        let _ = sample_rate;
        Self {
            block_len,
            impulse_len,
            points,
            history: vec![Complex32::new(0.0, 0.0); points],
            pending: Vec::with_capacity(points * 2),
            sample_index: 0,
            plan,
        }
    }

    /// The impulse length in seconds.
    pub fn impulse_time(&self, sample_rate: f64) -> f64 {
        self.impulse_len as f64 / sample_rate
    }

    /// Feed samples and return any completed frames.
    pub fn push(&mut self, samples: &[Complex32]) -> Vec<InputFrame> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= self.block_len {
            let block: Vec<Complex32> = self.pending.drain(0..self.block_len).collect();
            // Build [history (N-L), block (L)] and transform.
            let guard = self.points - self.block_len;
            let mut time = vec![Complex32::new(0.0, 0.0); self.points];
            time[..guard].copy_from_slice(&self.history[..guard]);
            time[guard..].copy_from_slice(&block);
            // Save the last N-L samples of this window as the next history.
            if guard > 0 {
                self.history[..guard].copy_from_slice(&time[self.block_len..]);
            }
            self.plan.forward(&mut time);
            out.push(InputFrame {
                sample_index: self.sample_index,
                block_len: self.block_len,
                points: self.points,
                spectrum: time,
            });
            self.sample_index += self.block_len as u64;
        }
        out
    }

    /// Reset filter state (e.g. after retuning the front end).
    pub fn reset(&mut self) {
        self.history.fill(Complex32::new(0.0, 0.0));
        self.pending.clear();
        self.sample_index = 0;
    }
}

/// The output half of the fast convolver: one per channel.
pub struct FilterOutput {
    pub block_len: usize,
    pub out_points: usize,
    pub out_rate: f64,
    pub input_points: usize,
    pub low: f32,
    pub high: f32,
    pub kaiser_beta: f32,
    pub shift: i32,
    pub fine_offset: f64,
    response: Vec<Complex32>,
    plan: Arc<FftPlan>,
    nco: Nco,
    work: Vec<Complex32>,
}

impl FilterOutput {
    /// Create a filter output for `out_rate` and the given relative edges in
    /// Hz.  `input` provides the input FFT size and block length.
    pub fn new(input: &FilterInput, out_rate: f64, blocktime: f64) -> Self {
        let out_len = ((out_rate * blocktime).round() as usize).max(8);
        let out_points =
            ((out_len * input.points) as f64 / input.block_len as f64).round() as usize;
        let out_points = out_points.max(out_len + 8);
        let plan = plan(out_points);
        Self {
            block_len: out_len,
            out_points,
            out_rate,
            input_points: input.points,
            low: (-out_rate / 2.0 * 0.8) as f32,
            high: (out_rate / 2.0 * 0.8) as f32,
            kaiser_beta: 11.0,
            shift: 0,
            fine_offset: 0.0,
            response: vec![Complex32::new(0.0, 0.0); out_points],
            plan,
            nco: Nco::from_hz(0.0, out_rate),
            work: vec![Complex32::new(0.0, 0.0); out_points],
        }
    }

    /// Set the complex bandpass edges (Hz relative to the output rate).
    pub fn set_filter(&mut self, low: f32, high: f32, kaiser_beta: f32) {
        let mut low = low.clamp(-self.out_rate as f32 / 2.0, self.out_rate as f32 / 2.0);
        let mut high = high.clamp(-self.out_rate as f32 / 2.0, self.out_rate as f32 / 2.0);
        if low > high {
            std::mem::swap(&mut low, &mut high);
        }
        if (low - self.low).abs() < 1e-6
            && (high - self.high).abs() < 1e-6
            && (kaiser_beta - self.kaiser_beta).abs() < 1e-6
            && self.response.iter().any(|z| z.norm_sqr() > 0.0)
        {
            return;
        }
        self.low = low;
        self.high = high;
        self.kaiser_beta = kaiser_beta;
        self.build_response();
    }

    /// Rebuild the frequency response.  Edges are relative to the output
    /// sample rate, exactly like `set_filter()` in the C code.
    fn build_response(&mut self) {
        let n = self.out_points;
        let l = self.block_len;
        let m = n.saturating_sub(l) + 1;
        let fs = self.out_rate as f32;
        let bw2 = if (self.high - self.low).abs() < 1e-6 {
            0.0001
        } else {
            (self.high - self.low).abs() / 2.0 / fs
        };
        let center = (self.high + self.low) / 2.0 / fs;
        let window = make_kaiser(m, self.kaiser_beta);
        let mut time = vec![Complex32::new(0.0, 0.0); n];
        let mut window_gain = 0.0f32;
        let mid = (m - 1) as f32 / 2.0;
        for i in 0..m {
            let x = i as f32 - mid;
            let r = window[i] * 2.0 * bw2 * sinc_f32(2.0 * bw2 * x);
            window_gain += r;
            let phase = TAU * center * x;
            time[i] = Complex32::new(phase.cos(), phase.sin()) * r;
        }
        if window_gain.abs() < 1e-30 {
            window_gain = 1.0;
        }
        let fft_scale = self.out_points as f32 / self.input_points as f32;
        for v in time.iter_mut().take(m) {
            *v = *v / window_gain * fft_scale;
        }
        let plan = plan(n);
        plan.forward(&mut time);
        self.response = time;
    }

    /// Select the bins for this channel from the input frame and produce the
    /// complex output block.
    pub fn process(&mut self, frame: &InputFrame) -> &[Complex32] {
        let n_in = frame.points;
        let n_out = self.out_points;
        let start = self.shift as i64 - (n_out as i64) / 2;
        let half = n_out / 2;
        for i in 0..n_out {
            let src = rem_euclid_i64(start + i as i64, n_in as i64) as usize;
            let dst = (i + half) % n_out; // DC at bin 0, negative bins wrapped
            self.work[dst] = frame.spectrum[src] * self.response[dst];
        }
        // Enforce conjugate symmetry where it matters for real outputs is left
        // to the demodulator; the complex output is always well-defined.
        self.work[0].im = 0.0;
        if n_out % 2 == 0 {
            // Nyquist bin of the output; keep real to avoid a discontinuity.
            let ny = n_out / 2;
            self.work[ny].im = 0.0;
        }
        self.plan.inverse(&mut self.work);
        let out = &self.work[n_out - self.block_len..];
        // Apply the fine tuning NCO over the valid output samples.  `out` is
        // borrowed immutably; the NCO increment is already in the struct.
        out
    }

    /// Like [`process`] but writes into `output` and applies fine tuning.
    pub fn process_into(&mut self, frame: &InputFrame, output: &mut Vec<Complex32>) {
        let n_out = self.out_points;
        let start = self.shift as i64 - (n_out as i64) / 2;
        let half = n_out / 2;
        for i in 0..n_out {
            let src = rem_euclid_i64(start + i as i64, frame.points as i64) as usize;
            let dst = (i + half) % n_out;
            self.work[dst] = frame.spectrum[src] * self.response[dst];
        }
        self.work[0].im = 0.0;
        self.plan.inverse(&mut self.work);
        output.clear();
        output.extend_from_slice(&self.work[n_out - self.block_len..]);
        for s in output.iter_mut() {
            *s *= self.nco.conj_next();
        }
    }

    /// Set the tuning offset in bins and the residual offset in Hz.
    pub fn set_tuning(&mut self, shift: i32, fine_offset_hz: f64) {
        self.shift = shift;
        if (fine_offset_hz - self.fine_offset).abs() > 1e-9 {
            self.fine_offset = fine_offset_hz;
            self.nco.set_freq_hz(fine_offset_hz, self.out_rate);
        }
    }

    /// Compute the integer bin shift and residual for a target frequency.
    pub fn compute_tuning(
        input_points: usize,
        input_rate: f64,
        freq_hz: f64,
    ) -> Option<(i32, f64)> {
        if input_rate <= 0.0 || !freq_hz.is_finite() {
            return None;
        }
        let hz_per_bin = input_rate / input_points as f64;
        let r = (freq_hz / hz_per_bin).round_ties_even();
        if r.abs() >= input_points as f64 / 2.0 {
            return None;
        }
        Some((r as i32, freq_hz - r * hz_per_bin))
    }

    pub fn response(&self) -> &[Complex32] {
        &self.response
    }
}

#[inline]
fn rem_euclid_i64(x: i64, m: i64) -> i64 {
    let r = x % m;
    if r < 0 {
        r + m
    } else {
        r
    }
}

#[inline]
fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let a = std::f32::consts::PI * x;
        a.sin() / a
    }
}

#[inline]
fn sinc_f32(x: f32) -> f32 {
    sinc(x)
}

/// Convenience window maker for spectrum analysis.
pub fn analysis_window(kind: WindowType, n: usize, shape: f32) -> Vec<f32> {
    // `window::make_window` is re-exported here to keep demod code tidy.
    crate::dsp::window::make_window(kind, n, shape)
}

/// Apply a window in place.
pub fn apply_window(buffer: &mut [Complex32], window: &[f32]) {
    for (s, w) in buffer.iter_mut().zip(window) {
        *s *= *w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_filter_passes_tone_at_center() {
        let fs = 480_000.0;
        let l = 9600; // 20 ms
        let mut input = FilterInput::new(l, fs, 5);
        let mut out = FilterOutput::new(&input, 48_000.0, 0.02);
        out.set_filter(-5000.0, 5000.0, 11.0);
        out.set_tuning(0, 0.0);
        // 3 kHz tone at the input rate.
        let n = l * 20;
        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * 3000.0 * i as f32 / fs as f32;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let frames = input.push(&samples);
        let mut total = Complex32::new(0.0, 0.0);
        let mut count = 0usize;
        for (fi, f) in frames.iter().enumerate() {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            if fi > 5 {
                total += o.iter().sum::<Complex32>();
                count += o.len();
            }
        }
        let amp = total.norm() / count.max(1) as f32;
        // Integer numbers of cycles cancel in a simple sum; use RMS instead.
        let _ = amp;
        let mut rms = 0.0f32;
        let mut rms_n = 0usize;
        for (fi, f) in frames.iter().enumerate().skip(5) {
            let mut o = Vec::new();
            out.process_into(f, &mut o);
            rms += o.iter().map(|z| z.norm_sqr()).sum::<f32>();
            rms_n += o.len();
            let _ = fi;
        }
        let rms = (rms / rms_n.max(1) as f32).sqrt();
        assert!(rms > 0.5, "rms={rms}");
    }

    #[test]
    fn tuning_math() {
        let (shift, rem) = FilterOutput::compute_tuning(60000, 2_400_000.0, 100_500.0).unwrap();
        assert_eq!(shift, 2512);
        // 2512 bins * 40 Hz = 100480, remainder 20 Hz
        assert!((rem - 20.0).abs() < 1.0);
    }
}
