//! FFT analysis and filter-design windows (`window.c`).

use std::f32::consts::PI;

/// Window type codes, wire-compatible with `enum window_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum WindowType {
    Invalid = -1,
    Kaiser = 0,
    Rect = 1,
    Blackman = 2,
    ExactBlackman = 3,
    #[default]
    Gaussian = 4,
    Hann = 5,
    Hamming = 6,
    BlackmanHarris = 7,
    Hp5ft = 8,
}

impl WindowType {
    pub fn from_i32(x: i32) -> Self {
        match x {
            -1 => Self::Invalid,
            0 => Self::Kaiser,
            1 => Self::Rect,
            2 => Self::Blackman,
            3 => Self::ExactBlackman,
            4 => Self::Gaussian,
            5 => Self::Hann,
            6 => Self::Hamming,
            7 => Self::BlackmanHarris,
            8 => Self::Hp5ft,
            _ => Self::Invalid,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Kaiser => "kaiser",
            Self::Rect => "rect",
            Self::Blackman => "blackman",
            Self::ExactBlackman => "exact-blackman",
            Self::Gaussian => "gaussian",
            Self::Hann => "hann",
            Self::Hamming => "hamming",
            Self::BlackmanHarris => "blackman-harris",
            Self::Hp5ft => "hp5ft",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "kaiser" => Self::Kaiser,
            "rect" | "rectangular" | "boxcar" => Self::Rect,
            "blackman" => Self::Blackman,
            "exact-blackman" => Self::ExactBlackman,
            "gaussian" => Self::Gaussian,
            "hann" | "hanning" => Self::Hann,
            "hamming" => Self::Hamming,
            "blackman-harris" | "blackmanharris" | "bh" => Self::BlackmanHarris,
            "hp5ft" | "flattop" => Self::Hp5ft,
            _ => return None,
        })
    }
}

/// `cos(πx)`.
#[inline]
fn cospif(x: f32) -> f32 {
    (PI * x).cos()
}

/// Value of a window at position `n` of `N`.
pub fn window_value(kind: WindowType, n: usize, n_total: usize, shape: f32) -> f32 {
    if n_total <= 1 {
        return 1.0;
    }
    if n >= n_total {
        return 0.0;
    }
    let x = n as f32 / (n_total - 1) as f32;
    match kind {
        WindowType::Rect => 1.0,
        WindowType::Hann => 0.5 - 0.5 * cospif(2.0 * x),
        WindowType::Hamming => {
            let alpha = 25.0 / 46.0;
            alpha - (1.0 - alpha) * cospif(2.0 * x)
        }
        WindowType::Blackman => 0.42 - 0.5 * cospif(2.0 * x) + 0.08 * cospif(4.0 * x),
        WindowType::ExactBlackman => {
            let a0 = 7938.0 / 18608.0;
            let a1 = 9240.0 / 18608.0;
            let a2 = 1430.0 / 18608.0;
            a0 - a1 * cospif(2.0 * x) + a2 * cospif(4.0 * x)
        }
        WindowType::BlackmanHarris => {
            let a0 = 0.35875;
            let a1 = 0.48829;
            let a2 = 0.14128;
            let a3 = 0.01168;
            a0 - a1 * cospif(2.0 * x) + a2 * cospif(4.0 * x) - a3 * cospif(6.0 * x)
        }
        WindowType::Hp5ft => {
            let a0 = 1.0;
            let a1 = 1.912_510_9;
            let a2 = 1.079_173_3;
            let a3 = 0.183_263_09;
            let a4 = 0.006_658_684_7;
            a0 - a1 * cospif(2.0 * x) + a2 * cospif(4.0 * x) - a3 * cospif(6.0 * x)
                + a4 * cospif(8.0 * x)
        }
        WindowType::Gaussian => {
            let alpha = if shape > 0.0 { shape } else { 2.5 };
            let c = (n_total - 1) as f32 / 2.0;
            let t = (n as f32 - c) / c;
            (-0.5 * (alpha * t) * (alpha * t)).exp()
        }
        WindowType::Kaiser => kaiser_value(n, n_total, if shape > 0.0 { shape } else { 11.0 }),
        WindowType::Invalid => 1.0,
    }
}

/// Generate a full window.
pub fn make_window(kind: WindowType, n: usize, shape: f32) -> Vec<f32> {
    (0..n).map(|i| window_value(kind, i, n, shape)).collect()
}

/// Generate a periodic ("DFT-even") analysis window of `n` points.
///
/// `generate_window()` in spectrum.c evaluates every window as an
/// `fft_n + 1` point function and then uses only the first `fft_n` values, so
/// the window repeats without the double endpoint of a symmetric window and
/// its leakage into adjacent bins matches the C output.
pub fn make_window_periodic(kind: WindowType, n: usize, shape: f32) -> Vec<f32> {
    (0..n)
        .map(|i| window_value(kind, i, n + 1, shape))
        .collect()
}

/// Scale a window so its coherent gain is unity (`normalize_windowf()` in
/// window.c): the sum of the coefficients becomes `len`.
pub fn normalize_coherent(w: &mut [f32]) {
    let m = w.len();
    let gain: f32 = w.iter().sum();
    if gain != 0.0 && gain.is_finite() {
        let scale = m as f32 / gain;
        for v in w.iter_mut() {
            *v *= scale;
        }
    }
}

/// Modified Bessel function of the first kind, order 0 (series expansion).
pub fn i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut k = 1.0;
    let y = x * x / 4.0;
    while term > 1e-17 * sum && k < 200.0 {
        term *= y / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

fn kaiser_value(n: usize, m: usize, beta: f32) -> f32 {
    if m <= 1 {
        return 1.0;
    }
    let p = 2.0 * n as f64 / (m - 1) as f64 - 1.0;
    let v = 1.0 - p * p;
    if v <= 0.0 && p.abs() >= 1.0 {
        return 0.0;
    }
    (i0(beta as f64 * v.max(0.0).sqrt()) / i0(beta as f64)) as f32
}

/// Generate and normalize a Kaiser window (peak = 1).
pub fn make_kaiser(m: usize, beta: f32) -> Vec<f32> {
    let mut w = make_window(WindowType::Kaiser, m, beta);
    let max = w.iter().cloned().fold(0.0f32, f32::max);
    if max > 0.0 {
        for v in &mut w {
            *v /= max;
        }
    }
    w
}

/// Coherent gain (DC sum) of a window.
pub fn coherent_gain(w: &[f32]) -> f32 {
    w.iter().sum()
}

/// Noise bandwidth of a window in bins.
pub fn noise_bandwidth(w: &[f32]) -> f32 {
    let s: f64 = w.iter().map(|&x| (x as f64) * (x as f64)).sum();
    let c: f64 = w.iter().map(|&x| x as f64).sum();
    if c == 0.0 {
        1.0
    } else {
        ((w.len() as f64) * s / (c * c)) as f32
    }
}

/// Remove the DC offset of a window (for filter design).
pub fn normalize_window(w: &mut [f32]) {
    let gain: f32 = w.iter().sum();
    if gain != 0.0 {
        for v in w.iter_mut() {
            *v /= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ward_pairs() {
        assert!((i0(0.0) - 1.0).abs() < 1e-12);
        assert!((i0(1.0) - 1.266_065_877_752_008).abs() < 1e-9);
    }

    #[test]
    fn windows_endpoints() {
        let w = make_window(WindowType::Hann, 1024, 0.0);
        assert!(w[0].abs() < 1e-6);
        assert!((w[512] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn periodic_window_has_unity_coherent_gain() {
        // `generate_window()` in spectrum.c uses a periodic window normalized
        // so that sum(w) == fft_n; this scale is what sets the reported dB.
        for kind in [
            WindowType::Hann,
            WindowType::Hamming,
            WindowType::Blackman,
            WindowType::BlackmanHarris,
            WindowType::Gaussian,
            WindowType::Kaiser,
            WindowType::Rect,
        ] {
            let mut w = make_window_periodic(kind, 600, 7.0);
            assert_eq!(w.len(), 600);
            let raw: f32 = w.iter().sum();
            assert!(raw > 0.0, "{kind:?}");
            normalize_coherent(&mut w);
            let sum: f32 = w.iter().sum();
            assert!((sum - 600.0).abs() < 0.5, "{kind:?} sum={sum}");
            // The periodic form repeats without duplicating the endpoint, so
            // its last point is not (numerically) zero like the symmetric one.
            if matches!(kind, WindowType::Hann | WindowType::Hamming) {
                assert!(w[599].abs() > 1e-5, "{kind:?} w[599]={}", w[599]);
            }
        }
    }

    #[test]
    fn default_spectrum_window_scale() {
        // The Hann window (spectrum.c default) is scaled to unity coherent
        // gain, so its peak is 2 and a full-scale on-bin tone reads 0 dB.
        let mut w = make_window_periodic(WindowType::Hann, 512, 0.0);
        normalize_coherent(&mut w);
        let sum: f32 = w.iter().sum();
        assert!((sum - 512.0).abs() < 0.1, "sum={sum}");
        assert!((w[256] - 2.0).abs() < 1e-3, "w[256]={}", w[256]);
        // Symmetric windows are left alone (`make_window` is used for filter
        // design, where the Kaiser peak stays at 1).
        let sym = make_window(WindowType::Hann, 512, 0.0);
        assert!((sym[256] - 1.0).abs() < 1e-5, "sym[256]={}", sym[256]);
    }
}
