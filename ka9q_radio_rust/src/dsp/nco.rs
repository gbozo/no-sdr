//! 64-bit phase accumulator NCO (`nco.h`).
//!
//! Phase units are `1/2^64` cycle.  The mixer uses a modest lookup table with
//! linear interpolation; it is accurate to well below the noise floor of the
//! 12–16 bit signal paths and is fast enough for the multi-megasample input
//! stream.

use num_complex::Complex32;
use std::f64::consts::TAU;
use std::sync::OnceLock;

const TABLE_BITS: usize = 12;
const TABLE_SIZE: usize = 1 << TABLE_BITS;

struct Table {
    sin: Vec<f32>,
    cos: Vec<f32>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut sin = Vec::with_capacity(TABLE_SIZE + 1);
        let mut cos = Vec::with_capacity(TABLE_SIZE + 1);
        for i in 0..=TABLE_SIZE {
            let a = i as f64 / TABLE_SIZE as f64 * TAU;
            sin.push(a.sin() as f32);
            cos.push(a.cos() as f32);
        }
        Table { sin, cos }
    })
}

/// A phase in 1/2^64 cycles.
pub type Phase = u64;

/// Convert frequency in cycles/sample (`-0.5 ≤ f < 0.5`) to a phase increment.
#[inline]
pub fn set_nco(f: f64) -> Phase {
    debug_assert!(f >= -0.5 && f < 0.5);
    (f * (u64::MAX as f64 + 1.0)) as i64 as u64
}

/// Convert Hz to a phase increment at a sample rate.
#[inline]
pub fn phase_increment(hz: f64, sample_rate: f64) -> Phase {
    set_nco(hz / sample_rate)
}

/// The complex phasor at `phase`.
#[inline]
pub fn nco(phase: Phase) -> Complex32 {
    let x = phase as f64 / (u64::MAX as f64 + 1.0); // cycles, 0..1
    let pos = x * TABLE_SIZE as f64;
    let idx = pos as usize & (TABLE_SIZE - 1);
    let frac = (pos - pos.floor()) as f32;
    let t = table();
    // sin/cos are smooth; linear interpolation is adequate at 4096 points.
    let s0 = t.sin[idx];
    let s1 = t.sin[idx + 1];
    let c0 = t.cos[idx];
    let c1 = t.cos[idx + 1];
    Complex32::new(c0 + (c1 - c0) * frac, s0 + (s1 - s0) * frac)
}

/// The complex phasor at a phase expressed in cycles.
#[inline]
pub fn nco_cycles(cycles: f64) -> Complex32 {
    let a = cycles * TAU;
    Complex32::new(a.cos() as f32, a.sin() as f32)
}

/// Mix a buffer down by a fixed frequency.  Returns the updated phase.
pub fn mixdown(buffer: &mut [Complex32], mut phase: Phase, increment: Phase) -> Phase {
    for s in buffer.iter_mut() {
        *s *= nco(phase).conj();
        phase = phase.wrapping_add(increment);
    }
    phase
}

/// Mix a buffer with a chirp (linearly changing frequency).  `chirp` is the
/// per-sample increment of `increment`.
pub fn mixdown_chirp(
    buffer: &mut [Complex32],
    mut phase: Phase,
    mut increment: Phase,
    chirp: Phase,
) -> (Phase, Phase) {
    for s in buffer.iter_mut() {
        *s *= nco(phase).conj();
        phase = phase.wrapping_add(increment);
        increment = increment.wrapping_add(chirp);
    }
    (phase, increment)
}

/// Mix one sample up by `phase`.
#[inline]
pub fn mix_up(s: Complex32, phase: Phase) -> Complex32 {
    s * nco(phase)
}

/// A stateful oscillator.
#[derive(Debug, Clone, Copy, Default)]
pub struct Nco {
    pub phase: Phase,
    pub increment: Phase,
}

impl Nco {
    pub fn new(freq_cycles: f64) -> Self {
        Self {
            phase: 0,
            increment: set_nco(freq_cycles),
        }
    }

    pub fn from_hz(hz: f64, sample_rate: f64) -> Self {
        Self {
            phase: 0,
            increment: phase_increment(hz, sample_rate),
        }
    }

    #[inline]
    pub fn next(&mut self) -> Complex32 {
        let z = nco(self.phase);
        self.phase = self.phase.wrapping_add(self.increment);
        z
    }

    #[inline]
    pub fn conj_next(&mut self) -> Complex32 {
        let z = nco(self.phase).conj();
        self.phase = self.phase.wrapping_add(self.increment);
        z
    }

    pub fn set_freq_cycles(&mut self, f: f64) {
        self.increment = set_nco(f);
    }

    pub fn set_freq_hz(&mut self, hz: f64, sample_rate: f64) {
        self.increment = phase_increment(hz, sample_rate);
    }

    /// Phase in cycles (0..1).
    pub fn cycles(&self) -> f64 {
        self.phase as f64 / (u64::MAX as f64 + 1.0)
    }

    /// Set phase from cycles.
    pub fn set_cycles(&mut self, cycles: f64) {
        self.phase = set_nco(cycles.rem_euclid(1.0) - 0.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phasor_accuracy() {
        for f in [0.0, 0.001, 0.1, 0.25, -0.25, 0.499] {
            let p = set_nco(f);
            let z = nco(p);
            let expect = nco_cycles(f as f64);
            assert!((z - expect).norm() < 1e-5, "{f}: {z} vs {expect}");
        }
    }

    #[test]
    fn mixdown_removes_tone() {
        let n = 1024;
        let f = 0.037;
        let mut buf: Vec<Complex32> = (0..n).map(|i| nco_cycles((f * i as f64).fract())).collect();
        let inc = set_nco(f);
        let mut phase = 0;
        mixdown(&mut buf, phase, inc);
        let mean = buf.iter().sum::<Complex32>() / n as f32;
        assert!(mean.norm() > 0.9, "mean={mean}");
        phase = phase.wrapping_add(inc);
        let _ = phase;
    }

    /// The mixer's 64-bit phase accumulator must carry across block
    /// boundaries: a tone exactly on the mixdown frequency comes out as
    /// constant DC with no phase jump at the joins.
    #[test]
    fn mixdown_phase_continuous_across_blocks() {
        let n = 256;
        let f = 0.031f64;
        let inc = set_nco(f);
        let mut phase = 0u64;
        let mut out = Vec::new();
        for block in 0..4 {
            let mut buf: Vec<Complex32> = (0..n)
                .map(|i| nco_cycles(((block * n + i) as f64 * f).fract()))
                .collect();
            phase = mixdown(&mut buf, phase, inc);
            out.extend(buf);
        }
        for (i, z) in out.iter().enumerate() {
            let err = (z - Complex32::new(1.0, 0.0)).norm();
            assert!(err < 1e-3, "sample {i}: {z}");
        }
        assert_eq!(phase, inc.wrapping_mul(4 * n as u64));
    }

    /// `mixdown_chirp` advances the increment after each sample, exactly like
    /// kernels.c (so a linear sweep integrates to the same phase).
    #[test]
    fn chirp_matches_manual_integration() {
        let n = 64;
        let mut buf = vec![Complex32::new(1.0, 0.0); n];
        let inc = set_nco(0.01);
        let chirp = set_nco(0.0005);
        let (phase, increment) = mixdown_chirp(&mut buf, 0, inc, chirp);
        // Manual: multiply by exp(-j2π * integrated frequency).
        let mut acc = 0.0f64;
        let mut step = 0.01f64;
        for z in &buf {
            let expect = nco_cycles(-acc.fract());
            assert!((*z - expect).norm() < 1e-3, "{z} vs {expect}");
            acc += step;
            step += 0.0005;
        }
        let _ = (phase, increment);
        assert_eq!(increment, inc.wrapping_add(chirp.wrapping_mul(n as u64)));
    }
}
