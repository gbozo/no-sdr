//! Small IIR filters and tone detectors (`iir.c`).

use num_complex::Complex32;

pub const FILT_ORDER: usize = 6;

/// Direct-form II real IIR filter.
#[derive(Debug, Clone, Copy)]
pub struct Iir {
    pub order: usize,
    pub a: [f32; FILT_ORDER + 1],
    pub b: [f32; FILT_ORDER + 1],
    pub w: [f32; FILT_ORDER + 1],
}

impl Default for Iir {
    fn default() -> Self {
        Self {
            order: 0,
            a: [0.0; FILT_ORDER + 1],
            b: [0.0; FILT_ORDER + 1],
            w: [0.0; FILT_ORDER + 1],
        }
    }
}

impl Iir {
    pub fn new() -> Self {
        Self::default()
    }

    /// Simple 4-stage lowpass (`setIIRlp`), `f` relative to the sample rate.
    pub fn lowpass(f: f32) -> Self {
        let mut iir = Self::default();
        iir.set_lowpass(f);
        iir
    }

    /// Simple 2-pole notch filter (`setIIRnotch`).
    pub fn notch(rel_freq: f32) -> Self {
        let mut iir = Self::default();
        iir.set_notch(rel_freq);
        iir
    }

    pub fn set_lowpass(&mut self, f: f32) {
        let x = (-14.445f32 * f).exp();
        self.order = 4;
        self.b = [0.0; FILT_ORDER + 1];
        self.a = [0.0; FILT_ORDER + 1];
        self.b[0] = (1.0 - x).powi(4);
        self.a[1] = -4.0 * x;
        self.a[2] = 6.0 * x * x;
        self.a[3] = -4.0 * x * x * x;
        self.a[4] = x.powi(4);
        self.w = [0.0; FILT_ORDER + 1];
    }

    pub fn set_notch(&mut self, rel_freq: f32) {
        const R: f32 = 0.997;
        self.order = 2;
        self.b = [0.0; FILT_ORDER + 1];
        self.a = [0.0; FILT_ORDER + 1];
        self.b[0] = 1.0;
        self.b[1] = -2.0 * (std::f32::consts::TAU * rel_freq).cos();
        self.b[2] = 1.0;
        self.a[0] = 1.0;
        self.a[1] = self.b[1] * R;
        self.a[2] = R * R;
        self.w = [0.0; FILT_ORDER + 1];
    }

    pub fn set_dc_block(&mut self) {
        let c = 0.999f32;
        self.order = 1;
        self.b = [0.0; FILT_ORDER + 1];
        self.a = [0.0; FILT_ORDER + 1];
        self.b[0] = (1.0 + c) / 2.0;
        self.b[1] = -(1.0 + c) / 2.0;
        self.a[1] = -c;
        self.w = [0.0; FILT_ORDER + 1];
    }

    pub fn reset(&mut self) {
        self.w = [0.0; FILT_ORDER + 1];
    }

    #[inline]
    pub fn apply(&mut self, input: f32) -> f32 {
        if self.order == 0 {
            return input;
        }
        for i in (1..=self.order).rev() {
            self.w[i] = self.w[i - 1];
        }
        self.w[0] = input;
        for m in 1..=self.order {
            self.w[0] -= self.a[m] * self.w[m];
        }
        let mut out = 0.0;
        for m in 0..=self.order {
            out += self.b[m] * self.w[m];
        }
        out
    }
}

/// Complex notch filter (`struct notchfilter`).
#[derive(Debug, Clone, Copy)]
pub struct NotchFilter {
    pub osc_phase: Complex32,
    pub osc_step: Complex32,
    pub dcstate: Complex32,
    pub bw: f32,
}

impl NotchFilter {
    pub fn new(f: f32, bw: f32) -> Self {
        Self {
            osc_phase: Complex32::new(1.0, 0.0),
            osc_step: cispi(2.0 * f),
            dcstate: Complex32::new(0.0, 0.0),
            bw,
        }
    }

    #[inline]
    pub fn apply(&mut self, s: Complex32) -> Complex32 {
        let mut s = s * self.osc_phase.conj() - self.dcstate;
        self.dcstate += s * self.bw;
        s *= self.osc_phase;
        self.osc_phase *= self.osc_step;
        s
    }
}

#[inline]
fn cispi(x: f32) -> Complex32 {
    let a = std::f32::consts::PI * x;
    Complex32::new(a.cos(), a.sin())
}

/// Goertzel tone detector.
#[derive(Debug, Clone, Copy, Default)]
pub struct Goertzel {
    pub coeff: f32,
    pub cf: Complex32,
    pub s0: f32,
    pub s1: f32,
}

impl Goertzel {
    pub fn new(f: f32) -> Self {
        let mut g = Self::default();
        g.init(f);
        g
    }

    pub fn init(&mut self, f: f32) {
        self.s0 = 0.0;
        self.s1 = 0.0;
        let a = std::f32::consts::TAU * f;
        let (s, c) = a.sin_cos();
        self.coeff = 2.0 * c;
        self.cf = Complex32::new(c, -s);
    }

    pub fn reset(&mut self) {
        self.s0 = 0.0;
        self.s1 = 0.0;
    }

    #[inline]
    pub fn update(&mut self, x: f32) {
        let prev = self.s0;
        self.s0 = x + self.coeff * self.s0 - self.s1;
        self.s1 = prev;
    }

    /// Output magnitude over the accumulated window (`N/2` for a unit tone).
    pub fn output(&mut self) -> Complex32 {
        self.update(0.0);
        Complex32::new(self.s0, 0.0) - self.cf * self.s1
    }
}

/// First-order DC blocker with the given time constant coefficient.
#[derive(Debug, Clone, Copy, Default)]
pub struct DcBlocker {
    state: f32,
    alpha: f32,
}

impl DcBlocker {
    pub fn new(alpha: f32) -> Self {
        Self { state: 0.0, alpha }
    }
    #[inline]
    pub fn apply(&mut self, x: f32) -> f32 {
        self.state += self.alpha * (x - self.state);
        x - self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowpass_rejects_high_tone() {
        let mut lp_low = Iir::lowpass(0.01);
        let mut lp_high = Iir::lowpass(0.01);
        let mut low = 0.0;
        let mut high = 0.0;
        for i in 0..100_000 {
            let t = i as f32;
            low += lp_low
                .apply((std::f32::consts::TAU * 0.001 * t).sin())
                .abs();
            high += lp_high.apply((std::f32::consts::TAU * 0.3 * t).sin()).abs();
        }
        assert!(low > high * 10.0, "low={low} high={high}");
    }

    #[test]
    fn goertzel_detects_tone() {
        let f = 0.01f32;
        let mut g = Goertzel::new(f);
        for i in 0..1000 {
            g.update((std::f32::consts::TAU * f * i as f32).sin());
        }
        assert!(g.output().norm() > 400.0);
    }
}
