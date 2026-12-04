//! General-purpose digital phase-locked loop (`pll.c`).

use num_complex::Complex32;

use super::nco::{nco, Phase};

#[derive(Debug, Clone, Copy)]
pub struct Pll {
    pub vco_phase: Phase,
    pub vco_step: i64,
    pub bw: f32,
    pub damping: f32,
    pub lower_limit: f32,
    pub upper_limit: f32,
    pub u: f32,
    pub phi: f32,
    pub k1: f32,
    pub k2: f32,
    pub wraps: i64,
}

impl Default for Pll {
    fn default() -> Self {
        let mut p = Self {
            vco_phase: 0,
            vco_step: 0,
            bw: 0.0,
            damping: 0.0,
            lower_limit: -0.5,
            upper_limit: 0.5,
            u: 0.0,
            phi: 0.0,
            k1: 0.0,
            k2: 0.0,
            wraps: 0,
        };
        p.set_limits(-0.5, 0.5);
        p.set_params(0.01, std::f32::consts::FRAC_1_SQRT_2);
        p
    }
}

impl Pll {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_limits(&mut self, mut low: f32, mut high: f32) {
        if low > high {
            std::mem::swap(&mut low, &mut high);
        }
        self.lower_limit = low;
        self.upper_limit = high;
    }

    pub fn set_params(&mut self, bw: f32, damping: f32) {
        if bw == 0.0 || (bw == self.bw && damping == self.damping) {
            return;
        }
        let denom = damping + 1.0 / (4.0 * damping);
        let wn = 4.0 * std::f32::consts::PI * bw.abs() / denom;
        self.bw = bw;
        self.damping = damping;
        let theta = wn;
        let d = 1.0 + 2.0 * damping * theta + theta * theta;
        self.k1 = 4.0 * damping * theta / d;
        self.k2 = 4.0 * theta * theta / d;
    }

    /// Step the loop with a phase error in cycles, returning the loop
    /// frequency in cycles/sample.
    pub fn run(&mut self, phase: f32) -> f32 {
        let mut u_new = self.u + self.k2 * phase;
        let mut dphi = u_new + self.k1 * phase;
        if dphi > self.upper_limit {
            dphi = self.upper_limit;
            if phase > 0.0 {
                u_new = self.u;
            }
        } else if dphi < self.lower_limit {
            dphi = self.lower_limit;
            if phase < 0.0 {
                u_new = self.u;
            }
        }
        self.u = u_new;
        self.phi += dphi;
        if self.phi > 1.0 {
            self.phi -= 1.0;
            self.wraps += 1;
        } else if self.phi < -1.0 {
            self.phi += 1.0;
            self.wraps -= 1;
        }
        self.vco_step = (dphi as f64 * 18446744073709551616.0) as i64;
        self.vco_phase = self.vco_phase.wrapping_add(self.vco_step as u64);
        self.u
    }

    pub fn phasor(&self) -> Complex32 {
        nco(self.vco_phase)
    }

    /// Loop frequency in cycles/sample.
    pub fn freq(&self) -> f64 {
        self.vco_step as f64 / 18446744073709551616.0
    }

    /// Loop phase in radians.
    pub fn phase_radians(&self) -> f64 {
        std::f64::consts::PI * self.vco_phase as f64 / 9223372036854775808.0
    }

    pub fn rotations(&self) -> i64 {
        self.wraps
    }

    pub fn reset(&mut self) {
        let bw = self.bw;
        let damping = self.damping;
        *self = Self::default();
        self.set_params(bw, damping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_to_offset_tone() {
        let mut pll = Pll::new();
        pll.set_params(0.001, std::f32::consts::FRAC_1_SQRT_2);
        pll.set_limits(-0.02, 0.02);
        let f = 0.005f32;
        let mut phase = 0u64;
        let inc = crate::dsp::nco::set_nco(f as f64);
        for _ in 0..200_000 {
            let tone = crate::dsp::nco::nco(phase);
            phase = phase.wrapping_add(inc);
            let z = tone * pll.phasor().conj();
            let err = z.arg() / std::f32::consts::TAU;
            pll.run(err);
        }
        assert!((pll.freq() as f32 - f).abs() < 1e-4, "freq={}", pll.freq());
    }
}
