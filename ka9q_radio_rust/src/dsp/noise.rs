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

/// Estimate N0 the way `n0.c` does: select a window of at least
/// `Min_noise_bins` bins around the channel's FFT bin shift, take the 10th
/// percentile, average the bins up to 1.5x that value, and apply the exact
/// exponential-distribution correction.
///
/// `channel_bins` is the number of output filter bins (`Nout`); C uses it as
/// the window size but never fewer than 1000 bins.
pub fn estimate_noise_density_shifted(
    spectrum: &[Complex32],
    shift: i32,
    channel_bins: usize,
    input_real: bool,
    input_rate: f64,
) -> f32 {
    let n = spectrum.len();
    if n == 0 || input_rate <= 0.0 {
        return 0.0;
    }
    let master_bins = if input_real { n / 2 + 1 } else { n };
    let nbins = channel_bins.max(1000).min(master_bins);
    if nbins == 0 {
        return 0.0;
    }
    let mut energies = Vec::with_capacity(nbins);
    if input_real {
        // C selects a positive-frequency window centred on |shift| and
        // clamps it into [0, master_bins].
        let mut mbin = (shift.unsigned_abs() as usize).saturating_sub(nbins / 2);
        if mbin + nbins > master_bins {
            mbin = master_bins.saturating_sub(nbins);
        }
        for i in 0..nbins {
            energies.push(spectrum[mbin + i].norm_sqr());
        }
    } else {
        let mut mbin = shift - nbins as i32 / 2;
        if mbin < 0 {
            mbin += n as i32;
        } else if mbin >= n as i32 {
            mbin -= n as i32;
        }
        if mbin < 0 || mbin >= n as i32 {
            return 0.0;
        }
        for _ in 0..nbins {
            energies.push(spectrum[mbin as usize].norm_sqr());
            mbin += 1;
            if mbin == n as i32 {
                mbin = 0;
            }
            if mbin == n as i32 / 2 {
                break; // walked off the right edge of the spectrum
            }
        }
    }
    if energies.is_empty() {
        return 0.0;
    }
    let q = quantile(&mut energies, 0.10);
    let cutoff = q * 1.5;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for p in &energies {
        if *p <= cutoff {
            sum += *p as f64;
            count += 1;
        }
    }
    if count == 0 {
        return 0.0;
    }
    let z = 1.5 * -(1.0f64 - 0.10).ln();
    let correction = 1.0 / (1.0 - z * (-z).exp() / (1.0 - (-z).exp()));
    let mean_bin = sum / count as f64;
    let noise_bin_energy = mean_bin * correction;
    (noise_bin_energy / (master_bins.max(1) as f64 * input_rate)) as f32
}

/// Linearly interpolated p-quantile (C `quantile()`).
fn quantile(values: &mut [f32], p: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let pos = p * (values.len() - 1) as f32;
    let i = pos.floor() as usize;
    let frac = pos - i as f32;
    let q1 = select(values, i);
    if frac == 0.0 {
        return q1;
    }
    let q2 = select(values, (i + 1).min(values.len() - 1));
    q1 + frac * (q2 - q1)
}

/// Quickselect (C `quickselect()`), mutating `values`.
fn select(values: &mut [f32], k: usize) -> f32 {
    let mut left = 0usize;
    let mut right = values.len() - 1;
    loop {
        if left >= right {
            return values[left];
        }
        let pivot_index = left + (right - left) / 2;
        let pivot_new = partition(values, left, right, pivot_index);
        if pivot_new == k {
            return values[k];
        } else if k < pivot_new {
            right = pivot_new.saturating_sub(1);
        } else {
            left = pivot_new + 1;
        }
    }
}

fn partition(values: &mut [f32], left: usize, right: usize, pivot_index: usize) -> usize {
    let pivot_value = values[pivot_index];
    values.swap(pivot_index, right);
    let mut store = left;
    for i in left..right {
        if values[i] < pivot_value {
            values.swap(store, i);
            store += 1;
        }
    }
    values.swap(right, store);
    store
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
