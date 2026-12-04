//! Channel filters: 8th-order Butterworth low-pass (4 cascaded biquads) and a
//! linear-phase complex band-pass used for one-sided (SSB) modes.
//!
//! Ported from the original Go backend.

use std::f64::consts::PI;

use num_complex::Complex32;

use super::block::ProcessorBlock;

#[derive(Debug, Clone, Copy, Default)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

pub struct ButterworthBlock {
    cutoff_hz: f64,
    sample_rate: f64,
    sections: [BiquadCoeffs; 4],
    state_i: [BiquadState; 4],
    state_q: [BiquadState; 4],
}

impl ButterworthBlock {
    pub fn new(cutoff_hz: f64) -> Self {
        Self {
            cutoff_hz,
            sample_rate: 0.0,
            sections: [BiquadCoeffs::default(); 4],
            state_i: [BiquadState::default(); 4],
            state_q: [BiquadState::default(); 4],
        }
    }

    pub fn set_cutoff(&mut self, hz: f64) {
        self.cutoff_hz = hz;
        if self.sample_rate > 0.0 {
            self.compute_coeffs();
        }
    }

    pub fn cutoff_hz(&self) -> f64 {
        self.cutoff_hz
    }

    fn compute_coeffs(&mut self) {
        for k in 0..4 {
            let theta = (2.0 * k as f64 + 1.0) * PI / 16.0;
            let q = 1.0 / (2.0 * theta.cos());
            self.sections[k] = compute_biquad(self.cutoff_hz, self.sample_rate, q);
        }
    }

    fn filter_sample(&mut self, x: f64, which: Channel) -> f64 {
        let states = match which {
            Channel::I => &mut self.state_i,
            Channel::Q => &mut self.state_q,
        };
        let mut val = x;
        for sec in 0..4 {
            let c = self.sections[sec];
            let st = &mut states[sec];
            let y = c.b0 * val + st.z1;
            st.z1 = c.b1 * val - c.a1 * y + st.z2;
            st.z2 = c.b2 * val - c.a2 * y;
            val = y;
        }
        val
    }
}

#[derive(Clone, Copy)]
enum Channel {
    I,
    Q,
}

fn compute_biquad(cutoff_hz: f64, sample_rate: f64, q: f64) -> BiquadCoeffs {
    let k = (PI * cutoff_hz / sample_rate).tan();
    let k2 = k * k;
    let norm = 1.0 + k / q + k2;
    BiquadCoeffs {
        b0: k2 / norm,
        b1: 2.0 * k2 / norm,
        b2: k2 / norm,
        a1: 2.0 * (k2 - 1.0) / norm,
        a2: (1.0 - k / q + k2) / norm,
    }
}

impl ProcessorBlock for ButterworthBlock {
    fn name(&self) -> &'static str {
        "butterworth_lpf"
    }

    fn sample_rate_out(&self, input_rate: f64) -> f64 {
        input_rate
    }

    fn init(&mut self, sample_rate: f64) -> anyhow::Result<()> {
        self.sample_rate = sample_rate;
        self.compute_coeffs();
        Ok(())
    }

    fn process_complex(&mut self, input: &[Complex32]) -> Vec<Complex32> {
        let mut out = input.to_vec();
        self.process_complex_inplace(&mut out);
        out
    }

    fn reset(&mut self) {
        self.state_i = [BiquadState::default(); 4];
        self.state_q = [BiquadState::default(); 4];
    }
}

impl ButterworthBlock {
    /// Filters `buf` in place.
    pub fn process_complex_inplace(&mut self, buf: &mut [Complex32]) {
        for s in buf.iter_mut() {
            let re = self.filter_sample(s.re as f64, Channel::I);
            let im = self.filter_sample(s.im as f64, Channel::Q);
            *s = Complex32::new(re as f32, im as f32);
        }
    }
}

/// Linear-phase complex band-pass FIR.
///
/// A windowed-sinc low-pass prototype shifted to the passband centre in the
/// frequency domain. Because the impulse response is complex, negative
/// frequencies are rejected independently of positive ones — a real I/Q
/// low-pass cannot do that. SSB uses this to select one sideband instead of
/// passing both and folding them together in a real-part detector.
pub struct ComplexBandpass {
    /// Reversed taps so every output is a forward dot product.
    taps: Vec<Complex32>,
    /// Previous `taps.len() - 1` input samples.
    history: Vec<Complex32>,
    work: Vec<Complex32>,
    fs: f64,
}

impl ComplexBandpass {
    /// Designs a band-pass from `low_hz` to `high_hz` (signed, so LSB uses
    /// negative edges) with the given transition width.
    ///
    /// Returns `None` for an empty band or one that reaches Nyquist.
    pub fn design(fs: f64, low_hz: f64, high_hz: f64, transition_hz: f64) -> Option<Self> {
        if !(fs > 0.0) || !low_hz.is_finite() || !high_hz.is_finite() {
            return None;
        }
        let (low, high) = if low_hz <= high_hz {
            (low_hz, high_hz)
        } else {
            (high_hz, low_hz)
        };
        let half = (high - low) / 2.0;
        let centre = (high + low) / 2.0;
        if half <= 1.0 || high.abs() >= fs * 0.5 || low < -fs * 0.5 {
            return None;
        }
        let transition = transition_hz.max(50.0).min(half.max(50.0));
        // 4/Δf taps with a Blackman-Harris window gives ~92 dB of stopband
        // rejection, which is what adjacent-channel sideband selection needs.
        let mut n = (4.0 * fs / transition).ceil() as usize;
        n = n.clamp(31, 2049);
        if n % 2 == 0 {
            n += 1;
        }
        let m = (n - 1) as f64 / 2.0;
        let cutoff = half / fs; // -6 dB point of the prototype
        let mut taps = vec![Complex32::default(); n];
        let mut sum = 0.0f64;
        for (i, tap) in taps.iter_mut().enumerate() {
            let x = i as f64 - m;
            let sinc = if x.abs() < 1e-12 {
                2.0 * PI * cutoff
            } else {
                (2.0 * PI * cutoff * x).sin() / x
            };
            let fi = i as f64;
            let fn_ = (n - 1) as f64;
            let w = 0.35875 - 0.48829 * (2.0 * PI * fi / fn_).cos()
                + 0.14128 * (4.0 * PI * fi / fn_).cos()
                - 0.01168 * (6.0 * PI * fi / fn_).cos();
            let a = sinc * w;
            sum += a;
            tap.re = a as f32;
        }
        if sum.abs() < 1e-12 {
            return None;
        }
        for (i, tap) in taps.iter_mut().enumerate() {
            let a = tap.re as f64 / sum;
            let phase = 2.0 * PI * centre * (i as f64 - m) / fs;
            *tap = Complex32::new((a * phase.cos()) as f32, (a * phase.sin()) as f32);
        }
        taps.reverse();
        Some(Self {
            taps,
            history: vec![Complex32::default(); n - 1],
            work: Vec::new(),
            fs,
        })
    }

    pub fn taps(&self) -> usize {
        self.taps.len()
    }

    pub fn sample_rate(&self) -> f64 {
        self.fs
    }

    /// Filters `block` in place, carrying history across calls.
    pub fn process_inplace(&mut self, block: &mut [Complex32]) {
        let n = self.taps.len();
        if block.is_empty() || n == 0 {
            return;
        }
        self.work.clear();
        self.work.reserve(n - 1 + block.len());
        self.work.extend_from_slice(&self.history);
        self.work.extend_from_slice(block);
        for i in 0..block.len() {
            let window = &self.work[i..i + n];
            let mut re0 = 0.0f32;
            let mut im0 = 0.0f32;
            let mut re1 = 0.0f32;
            let mut im1 = 0.0f32;
            let mut j = 0;
            while j + 2 <= n {
                let h0 = self.taps[j];
                let x0 = window[j];
                let h1 = self.taps[j + 1];
                let x1 = window[j + 1];
                re0 += h0.re * x0.re - h0.im * x0.im;
                im0 += h0.re * x0.im + h0.im * x0.re;
                re1 += h1.re * x1.re - h1.im * x1.im;
                im1 += h1.re * x1.im + h1.im * x1.re;
                j += 2;
            }
            if j < n {
                let h = self.taps[j];
                let x = window[j];
                re0 += h.re * x.re - h.im * x.im;
                im0 += h.re * x.im + h.im * x.re;
            }
            block[i] = Complex32::new(re0 + re1, im0 + im1);
        }
        let keep = n - 1;
        self.history.clear();
        self.history
            .extend_from_slice(&self.work[self.work.len() - keep..]);
    }

    pub fn reset(&mut self) {
        self.history.fill(Complex32::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: f64, n: usize) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI * freq * i as f64 / rate;
                Complex32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect()
    }

    fn rms(v: &[Complex32]) -> f64 {
        (v.iter()
            .map(|c| (c.re * c.re + c.im * c.im) as f64)
            .sum::<f64>()
            / v.len() as f64)
            .sqrt()
    }

    #[test]
    fn passes_dc_and_blocks_high_tone() {
        let mut f = ButterworthBlock::new(1000.0);
        f.init(48_000.0).unwrap();
        let dc = vec![Complex32::new(1.0, 0.0); 4096];
        let out = f.process_complex(&dc);
        assert!((rms(&out[2000..]) - 1.0).abs() < 0.05);

        f.reset();
        let high = tone(12_000.0, 48_000.0, 4096);
        let out = f.process_complex(&high);
        assert!(rms(&out[2000..]) < 0.05, "{}", rms(&out[2000..]));
    }

    fn run_bandpass(mut f: ComplexBandpass, hz: f64) -> f64 {
        let input = tone(hz, 24_000.0, 8192);
        let mut buf = input;
        f.process_inplace(&mut buf);
        rms(&buf[4096..])
    }

    #[test]
    fn complex_bandpass_selects_the_upper_sideband() {
        let f = ComplexBandpass::design(24_000.0, 144.0, 2400.0, 288.0).unwrap();
        let pass = run_bandpass(f, 1000.0);
        let f = ComplexBandpass::design(24_000.0, 144.0, 2400.0, 288.0).unwrap();
        let image = run_bandpass(f, -1000.0);
        let f = ComplexBandpass::design(24_000.0, 144.0, 2400.0, 288.0).unwrap();
        let carrier = run_bandpass(f, 0.0);
        assert!(pass > 0.9, "pass={pass}");
        assert!(image < pass * 0.01, "image={image}");
        // The carrier sits on the stopband edge (the guard starts at 0 Hz);
        // the demod's DC blocker removes what is left.
        assert!(carrier < pass * 0.05, "carrier={carrier}");
    }

    #[test]
    fn complex_bandpass_selects_the_lower_sideband() {
        let f = ComplexBandpass::design(24_000.0, -2400.0, -144.0, 288.0).unwrap();
        let pass = run_bandpass(f, -1000.0);
        let f = ComplexBandpass::design(24_000.0, -2400.0, -144.0, 288.0).unwrap();
        let image = run_bandpass(f, 1000.0);
        assert!(pass > 0.9, "pass={pass}");
        assert!(image < pass * 0.01, "image={image}");
    }
}
