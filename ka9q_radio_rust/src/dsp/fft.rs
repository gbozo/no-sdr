//! FFT helpers built on `rustfft`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Is `n` a size rustfft/FFTW handles efficiently (small prime factors)?
pub fn good_choice(n: usize) -> bool {
    let mut n = n;
    for p in [2usize, 3, 5, 7, 11] {
        while n % p == 0 {
            n /= p;
        }
    }
    // rustfft also handles 13 but the C code only allows one factor of 11/13.
    n == 1
}

/// Next efficient FFT length at or above `n`.
pub fn next_fast_len(n: usize) -> usize {
    if n <= 16 {
        return n;
    }
    // Search the 5-smooth numbers (2,3,5) plus one factor of 7, 11 or 13.
    let mut best = usize::MAX;
    let mut p2 = 1usize;
    while p2 < n.saturating_mul(2) {
        let mut p3 = p2;
        while p3 < n.saturating_mul(2) {
            let mut p5 = p3;
            while p5 < n.saturating_mul(2) {
                for extra in [1usize, 7, 11, 13] {
                    let cand = p5.saturating_mul(extra);
                    if cand >= n && cand < best {
                        best = cand;
                    }
                }
                if p5 > usize::MAX / 5 {
                    break;
                }
                p5 *= 5;
            }
            if p3 > usize::MAX / 3 {
                break;
            }
            p3 *= 3;
        }
        if p2 > usize::MAX / 2 {
            break;
        }
        p2 *= 2;
    }
    if best == usize::MAX {
        n
    } else {
        best
    }
}

/// A reusable pair of forward/inverse complex FFT plans.
pub struct FftPlan {
    pub n: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

impl FftPlan {
    pub fn new(n: usize) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(n);
        let inverse = planner.plan_fft_inverse(n);
        Self {
            n,
            forward,
            inverse,
        }
    }

    /// In-place forward transform.
    pub fn forward(&self, buffer: &mut [Complex32]) {
        debug_assert_eq!(buffer.len(), self.n);
        self.forward.process(buffer);
    }

    /// In-place inverse transform, normalized by 1/N.
    pub fn inverse(&self, buffer: &mut [Complex32]) {
        debug_assert_eq!(buffer.len(), self.n);
        self.inverse.process(buffer);
        let scale = 1.0 / self.n as f32;
        for v in buffer.iter_mut() {
            *v *= scale;
        }
    }
}

static PLAN_CACHE: OnceLock<Mutex<HashMap<usize, Arc<FftPlan>>>> = OnceLock::new();

/// Get a cached FFT plan.  Plans are immutable and share scratch-free
/// execution with rustfft, so `Arc` is enough for concurrent use.
pub fn plan(n: usize) -> Arc<FftPlan> {
    let cache = PLAN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(p) = cache.lock().unwrap().get(&n) {
        return p.clone();
    }
    // Build outside the lock, then insert; a duplicate plan is harmless.
    let p = Arc::new(FftPlan::new(n));
    cache.lock().unwrap().entry(n).or_insert_with(|| p.clone());
    p
}

/// Pre-create plans for a list of FFT sizes (from configuration or a wisdom
/// file).  Returns the number of distinct plans held in the cache.
pub fn prewarm(sizes: &[usize]) -> usize {
    for &n in sizes {
        if n > 0 {
            let _ = plan(n);
        }
    }
    PLAN_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .len()
}

/// Number of plans currently cached.
pub fn cached_count() -> usize {
    PLAN_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .len()
}

/// Read a `fft.log`-style wisdom file (`cf65536`, one size per line) and
/// pre-warm those plans.
pub fn prewarm_from_file(path: &std::path::Path) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    let sizes: Vec<usize> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("cf"))
        .filter_map(|l| l.trim().parse().ok())
        .collect();
    prewarm(&sizes)
}

/// Convenience: forward transform of a slice, allocating a plan.
pub fn fft(buffer: &mut [Complex32]) {
    FftPlan::new(buffer.len()).forward(buffer);
}

/// Convenience: inverse transform of a slice, allocating a plan and scaling.
pub fn ifft(buffer: &mut [Complex32]) {
    FftPlan::new(buffer.len()).inverse(buffer);
}

/// Convert a dB magnitude spectrum from complex bins.  `scale` is applied
/// before the logarithm (defaults to 1).
pub fn power_spectrum_db(spectrum: &[Complex32], scale: f32) -> Vec<f32> {
    spectrum
        .iter()
        .map(|z| {
            let p = z.norm_sqr() * scale;
            if p > 0.0 {
                10.0 * p.log10()
            } else {
                -200.0
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::nco::nco_cycles;

    #[test]
    fn transforms() {
        let n = 4096;
        let mut buf: Vec<Complex32> = (0..n).map(|i| nco_cycles(0.125 * i as f64)).collect();
        let original = buf.clone();
        let plan = FftPlan::new(n);
        plan.forward(&mut buf);
        plan.inverse(&mut buf);
        for (a, b) in buf.iter().zip(original.iter()) {
            assert!((a - b).norm() < 1e-4);
        }
    }

    #[test]
    fn plan_cache_reuses() {
        let a = plan(2048);
        let b = plan(2048);
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert!(cached_count() >= 1);
        let n = prewarm(&[1024, 2048, 4096]);
        assert!(n >= 2);
    }

    #[test]
    fn fast_sizes() {
        assert_eq!(next_fast_len(60000), 60000);
        assert!(good_choice(48000));
    }
}
