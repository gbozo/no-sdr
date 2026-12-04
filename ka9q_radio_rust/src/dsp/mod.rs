//! Digital signal processing blocks.

pub mod fft;
pub mod filter;
pub mod iir;
pub mod nco;
pub mod noise;
pub mod pll;
pub mod window;

pub use filter::{FilterInput, FilterOutput, InputFrame};
pub use nco::{phase_increment, set_nco, Nco, Phase};
pub use pll::Pll;
pub use window::WindowType;

use num_complex::Complex32;

/// Total energy of a complex buffer (sum of |z|²).
#[inline]
pub fn energy(buffer: &[Complex32]) -> f32 {
    buffer.iter().map(|z| z.norm_sqr()).sum()
}

/// RMS amplitude of a complex buffer.
#[inline]
pub fn rms(buffer: &[Complex32]) -> f32 {
    if buffer.is_empty() {
        return 0.0;
    }
    (energy(buffer) / buffer.len() as f32).sqrt()
}

/// Peak amplitude of a complex buffer.
#[inline]
pub fn peak(buffer: &[Complex32]) -> f32 {
    buffer.iter().map(|z| z.norm()).fold(0.0, f32::max)
}

/// Convert interleaved signed 16-bit I/Q to complex samples, scaled to ±1.
pub fn iq_i16_to_complex(input: &[i16], output: &mut Vec<Complex32>) {
    output.clear();
    output.reserve(input.len() / 2);
    for pair in input.chunks_exact(2) {
        output.push(Complex32::new(
            pair[0] as f32 / 32768.0,
            pair[1] as f32 / 32768.0,
        ));
    }
}

/// Convert interleaved unsigned 8-bit IQ (RTL-SDR) to complex samples.
pub fn iq_u8_to_complex(input: &[u8], output: &mut Vec<Complex32>) {
    output.clear();
    output.reserve(input.len() / 2);
    for pair in input.chunks_exact(2) {
        output.push(Complex32::new(
            (pair[0] as f32 - 127.5) / 128.0,
            (pair[1] as f32 - 127.5) / 128.0,
        ));
    }
}

/// Convert a real sample stream to analytic-ish complex (just I, Q=0).
pub fn real_to_complex(input: &[f32], output: &mut Vec<Complex32>) {
    output.clear();
    output.extend(input.iter().map(|&x| Complex32::new(x, 0.0)));
}

/// Decimate by an integer factor with a simple boxcar pre-filter.  Used only
/// for auxiliary streams; the main channels use the FFT filter.
pub fn decimate(input: &[Complex32], factor: usize) -> Vec<Complex32> {
    if factor <= 1 {
        return input.to_vec();
    }
    input
        .chunks_exact(factor)
        .map(|c| c.iter().sum::<Complex32>() / factor as f32)
        .collect()
}
