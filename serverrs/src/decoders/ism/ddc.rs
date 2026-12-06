//! Per-channel downconversion for the wide receiver window.
//!
//! A 2.4 MHz window contains the whole 433 MHz sensor band plus whatever else
//! is on the air. Running one gate on the total power means a strong carrier
//! anywhere in the window can hold the gate open and hide every short sensor
//! burst. Each ISM channel gets its own NCO, low-pass and decimator instead, so
//! its gate sees a narrow band with its own noise floor and its own neighbours.
//!
//! The filter is a windowed-sinc FIR followed by integer decimation. Nothing
//! here is tunable at runtime: the window rate and channel rate decide the
//! decimation, and the taps are built once.

use num_complex::Complex32;

/// Target width of one channel. Wide enough for every protocol in the
/// registry (the widest is 2-FSK at ±50 kHz plus crystal error), narrow enough
/// that a 2.4 MHz window still gets a useful noise reduction.
pub const CHANNEL_RATE_HZ: f64 = 300_000.0;

pub struct Ddc {
    decim: usize,
    /// Mixer phase, radians.
    phase: f64,
    /// Phase step per input sample, radians.
    step: f64,
    taps: Vec<f32>,
    /// Ring of downconverted samples, newest at `idx`.
    hist: Vec<Complex32>,
    idx: usize,
    count: usize,
    pub out_rate: f64,
}

impl Ddc {
    /// `offset_hz` is the channel centre relative to the window centre.
    pub fn new(rate_in: f64, offset_hz: f64, target_rate: f64) -> Ddc {
        let decim = (rate_in / target_rate.max(1.0)).round().max(1.0) as usize;
        let out_rate = rate_in / decim as f64;
        let taps = design_lowpass(rate_in, out_rate, decim);
        Ddc {
            decim,
            phase: 0.0,
            step: -std::f64::consts::TAU * offset_hz / rate_in,
            hist: vec![Complex32::default(); taps.len()],
            taps,
            idx: 0,
            count: 0,
            out_rate,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.count = 0;
        self.idx = 0;
        self.hist.fill(Complex32::default());
    }

    /// Downconvert and decimate one block, appending to `out`.
    pub fn process(&mut self, iq: &[Complex32], out: &mut Vec<Complex32>) {
        let n = self.hist.len();
        out.reserve(iq.len() / self.decim + 1);
        for z in iq {
            let (sin, cos) = self.phase.sin_cos();
            let mixed = Complex32::new(
                z.re * cos as f32 - z.im * sin as f32,
                z.re * sin as f32 + z.im * cos as f32,
            );
            self.phase += self.step;
            if self.phase > std::f64::consts::TAU {
                self.phase -= std::f64::consts::TAU;
            } else if self.phase < -std::f64::consts::TAU {
                self.phase += std::f64::consts::TAU;
            }

            self.idx = (self.idx + 1) % n;
            self.hist[self.idx] = mixed;
            self.count += 1;
            if self.count % self.decim != 0 {
                continue;
            }
            let mut acc = Complex32::default();
            for (k, tap) in self.taps.iter().enumerate() {
                let pos = (self.idx + 1 + k) % n;
                acc += self.hist[pos] * *tap;
            }
            out.push(acc);
        }
    }
}

/// Hamming-windowed sinc with its cutoff below the output Nyquist.
fn design_lowpass(rate_in: f64, out_rate: f64, decim: usize) -> Vec<f32> {
    let n = (8 * decim + 1).max(31) | 1;
    let mid = (n - 1) as f64 / 2.0;
    // Keep the transition inside the decimated Nyquist. At decim == 1 this is
    // effectively the whole band and the filter is close to a pass-through.
    let cutoff = (0.45 * out_rate).min(0.49 * rate_in);
    let fc = cutoff / rate_in; // cycles per input sample
    let mut taps = Vec::with_capacity(n);
    let mut sum = 0.0f64;
    for i in 0..n {
        let x = i as f64 - mid;
        let sinc = if x.abs() < 1e-9 {
            2.0 * fc
        } else {
            (std::f64::consts::TAU * fc * x).sin() / (std::f64::consts::PI * x)
        };
        let w = 0.54 - 0.46 * (std::f64::consts::TAU * i as f64 / (n - 1) as f64).cos();
        let v = sinc * w;
        taps.push(v as f32);
        sum += v;
    }
    if sum.abs() > 1e-12 {
        for t in taps.iter_mut() {
            *t = (*t as f64 / sum) as f32;
        }
    }
    taps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: f64, n: usize) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let p = std::f64::consts::TAU * freq * i as f64 / rate;
                Complex32::new(p.cos() as f32, p.sin() as f32)
            })
            .collect()
    }

    fn power(x: &[Complex32]) -> f32 {
        x.iter().map(|z| z.norm_sqr()).sum::<f32>() / x.len().max(1) as f32
    }

    #[test]
    fn a_tone_on_the_channel_survives() {
        let rate = 2_400_000.0;
        let mut ddc = Ddc::new(rate, 300_000.0, CHANNEL_RATE_HZ);
        let input = tone(300_000.0, rate, 240_000);
        let mut out = Vec::new();
        ddc.process(&input, &mut out);
        let body = &out[out.len() / 2..];
        assert!(power(body) > 0.5, "channel tone was lost: {}", power(body));
    }

    #[test]
    fn a_tone_off_the_channel_is_rejected() {
        let rate = 2_400_000.0;
        let mut ddc = Ddc::new(rate, 300_000.0, CHANNEL_RATE_HZ);
        let input = tone(900_000.0, rate, 240_000);
        let mut out = Vec::new();
        ddc.process(&input, &mut out);
        let body = &out[out.len() / 2..];
        assert!(
            power(body) < 0.05,
            "out-of-channel tone leaked: {}",
            power(body)
        );
    }

    #[test]
    fn output_rate_is_the_integer_decimation() {
        let ddc = Ddc::new(2_400_000.0, 0.0, 300_000.0);
        assert!((ddc.out_rate - 300_000.0).abs() < 1.0);
        let ddc = Ddc::new(250_000.0, 0.0, 300_000.0);
        assert!((ddc.out_rate - 250_000.0).abs() < 1.0);
    }
}
