//! Noise-density estimation from FFT bins (`n0.c`).
//!
//! The C implementation looks at the 10th-percentile bin energy, then averages
//! the bins below 1.5× that value, which are assumed to be noise-only.  This
//! gives a robust N0 estimate even when several signals are present.

use num_complex::Complex32;

/// Estimate the noise power spectral density (power per Hz, in the same units
/// as the FFT input) from a complex spectrum.
///
/// `fft_gain` compensates for window coherent gain and FFT scaling; pass 1.0
/// when the caller has already normalized the spectrum.
pub fn estimate_noise_density(spectrum: &[Complex32], sample_rate: f64, fft_gain: f32) -> f32 {
    if spectrum.is_empty() || sample_rate <= 0.0 {
        return 0.0;
    }
    let mut powers: Vec<f32> = spectrum.iter().map(|z| z.norm_sqr()).collect();
    // Ignore DC and Nyquist.
    powers[0] = 0.0;
    if powers.len() > 1 {
        let last = powers.len() - 1;
        powers[last] = 0.0;
    }
    let mut sorted = powers.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let q = (sorted.len() as f32 * 0.10) as usize;
    let floor = sorted.get(q).copied().unwrap_or(0.0).max(1e-30);
    let cutoff = floor * 1.5;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for p in &powers {
        if *p > 0.0 && *p <= cutoff {
            sum += *p as f64;
            count += 1;
        }
    }
    if count == 0 {
        return floor / (sample_rate / spectrum.len() as f64) as f32;
    }
    let mean_bin_power = (sum / count as f64) as f32;
    // The DFT is unnormalized: E|X[k]|^2 = N * sigma^2 for white noise.
    // PSD per Hz is therefore mean_bin / (N * sample_rate).
    mean_bin_power / (spectrum.len() as f32 * sample_rate as f32) / fft_gain.max(1e-30)
}

/// Estimate the noise density using a window's coherent gain.
pub fn estimate_noise_density_windowed(
    spectrum: &[Complex32],
    sample_rate: f64,
    window_gain: f32,
) -> f32 {
    estimate_noise_density(spectrum, sample_rate, window_gain * window_gain)
}

/// Per-bin SNR in dB for a channel of `bandwidth` Hz given N0.
pub fn snr_db(signal_power: f32, n0: f32, bandwidth: f32) -> f32 {
    if n0 <= 0.0 || bandwidth <= 0.0 {
        return f32::INFINITY;
    }
    crate::util::power2dB(signal_power / (n0 * bandwidth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::nco::nco_cycles;

    #[test]
    fn estimates_flat_noise() {
        let n = 8192;
        let mut rng = 0x1234_5678u32;
        let mut spectrum = Vec::with_capacity(n);
        for _ in 0..n {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let i = (rng as f32 / u32::MAX as f32) - 0.5;
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let q = (rng as f32 / u32::MAX as f32) - 0.5;
            spectrum.push(Complex32::new(i, q));
        }
        let n0 = estimate_noise_density(&spectrum, 2_400_000.0, 1.0);
        assert!(n0 > 0.0 && n0.is_finite(), "n0={n0}");
        let _ = nco_cycles(0.0);
    }
}
