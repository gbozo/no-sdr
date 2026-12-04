//! Shared IF selectivity filter for narrowband demodulators.
//!
//! The extractor's 8th-order Butterworth is a roofing filter: 48 dB/octave is
//! not enough for AM/SSB/CW next to a strong neighbour. Each narrow demod used
//! to bolt on its own filter (AM had one, C-QUAM/SAM/CW did not). This is the
//! single implementation they all share: two real FIRs on I and Q, so it is a
//! symmetric complex filter with linear phase and a Blackman-Harris stopband.

use num_complex::Complex32;

use super::fm::SimpleFir;

/// Taps used by AM/C-QUAM/SAM at 48 kHz (~500 Hz transition).
pub const AM_IF_TAPS: usize = 383;
/// Taps used by CW at 8-12 kHz (~100-150 Hz transition).
pub const CW_IF_TAPS: usize = 383;

pub struct IfFilter {
    i: SimpleFir,
    q: SimpleFir,
    in_i: Vec<f32>,
    in_q: Vec<f32>,
    out_i: Vec<f32>,
    out_q: Vec<f32>,
    out: Vec<Complex32>,
    cutoff_hz: f64,
    sample_rate: f64,
}

impl IfFilter {
    pub fn new(taps: usize) -> Self {
        Self {
            i: SimpleFir::new(taps.max(31), 0.1),
            q: SimpleFir::new(taps.max(31), 0.1),
            in_i: Vec::new(),
            in_q: Vec::new(),
            out_i: Vec::new(),
            out_q: Vec::new(),
            out: Vec::new(),
            cutoff_hz: 0.0,
            sample_rate: 0.0,
        }
    }

    /// Designs the filter. `cutoff_hz` is the -6 dB point; the FIR is
    /// intentionally placed a little above the demod's nominal edge so the
    /// cascaded response keeps its passband.
    pub fn design(&mut self, sample_rate: f64, cutoff_hz: f64) {
        if !(sample_rate > 0.0) || !(cutoff_hz > 0.0) || cutoff_hz >= sample_rate * 0.5 {
            self.cutoff_hz = 0.0;
            return;
        }
        self.sample_rate = sample_rate;
        self.cutoff_hz = cutoff_hz;
        let norm = cutoff_hz / sample_rate;
        self.i.design(norm);
        self.q.design(norm);
        self.i.reset();
        self.q.reset();
    }

    pub fn enabled(&self) -> bool {
        self.cutoff_hz > 0.0
    }

    pub fn cutoff_hz(&self) -> f64 {
        self.cutoff_hz
    }

    /// Filters `input` and returns the I/Q result. The returned slice is valid
    /// until the next call.
    pub fn process(&mut self, input: &[Complex32]) -> &[Complex32] {
        let n = input.len();
        self.out.clear();
        if !self.enabled() || n == 0 {
            self.out.extend_from_slice(input);
            return &self.out;
        }
        self.in_i.clear();
        self.in_q.clear();
        self.in_i.reserve(n);
        self.in_q.reserve(n);
        for c in input {
            self.in_i.push(c.re);
            self.in_q.push(c.im);
        }
        self.out_i.resize(n, 0.0);
        self.out_q.resize(n, 0.0);
        self.i.process_batch(&self.in_i, &mut self.out_i);
        self.q.process_batch(&self.in_q, &mut self.out_q);
        self.out.reserve(n);
        for k in 0..n {
            self.out.push(Complex32::new(self.out_i[k], self.out_q[k]));
        }
        &self.out
    }

    pub fn reset(&mut self) {
        self.i.reset();
        self.q.reset();
        self.out.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn rms(v: &[Complex32]) -> f64 {
        (v.iter()
            .map(|c| (c.re * c.re + c.im * c.im) as f64)
            .sum::<f64>()
            / v.len() as f64)
            .sqrt()
    }

    fn run(cutoff: f64, hz: f64) -> f64 {
        let fs = 48_000.0;
        let n = 16_384;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let p = 2.0 * PI * hz * i as f64 / fs;
                Complex32::new(p.cos() as f32, p.sin() as f32)
            })
            .collect();
        let mut f = IfFilter::new(AM_IF_TAPS);
        f.design(fs, cutoff);
        let out = f.process(&input);
        rms(&out[n / 2..])
    }

    #[test]
    fn rejects_adjacent_complex_tone() {
        let pass = run(3600.0, 1000.0);
        let stop = run(3600.0, 5000.0);
        assert!(pass > 0.9, "pass={pass}");
        assert!(stop < pass * 0.01, "stop={stop}");
    }
}
