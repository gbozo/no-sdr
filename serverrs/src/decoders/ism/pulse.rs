//! OOK envelope detector: turns a burst of IQ into pulses and gaps.
//!
//! rtl_433 runs a permanent adaptive high/low estimator on the envelope. Here
//! the gate has already decided a burst is present, so the level estimates only
//! have to describe *this* burst: the quiet gaps give the noise floor, the keyed
//! pulses give the high level, and the midpoint with hysteresis is the slicer.

use num_complex::Complex32;

use super::bitbuffer::Pulse;

/// A detected burst envelope, kept so the orchestrator can measure the carrier
/// and classify the burst without walking the IQ twice.
pub struct Envelope {
    pub mag: Vec<f32>,
    pub floor: f32,
    pub peak: f32,
}

impl Envelope {
    pub fn snr_db(&self) -> f32 {
        20.0 * (self.peak / self.floor.max(1e-12)).log10()
    }

    /// Fraction of the envelope that sits near the noise floor. OOK spends a
    /// large fraction there; FSK does not.
    pub fn quiet_fraction(&self) -> f32 {
        if self.mag.is_empty() {
            return 0.0;
        }
        let cut = self.floor * 2.0;
        self.mag.iter().filter(|m| **m < cut).count() as f32 / self.mag.len() as f32
    }
}

pub fn envelope(iq: &[Complex32]) -> Envelope {
    let mag: Vec<f32> = iq.iter().map(|z| z.norm()).collect();
    if mag.is_empty() {
        return Envelope {
            mag,
            floor: 0.0,
            peak: 0.0,
        };
    }
    let mut sorted: Vec<f32> = mag.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p10 = sorted[(sorted.len() as f32 * 0.10) as usize];
    let p95 = sorted[((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1)];
    Envelope {
        mag,
        floor: p10.max(1e-12),
        peak: p95.max(1e-12),
    }
}

/// Threshold above which a sample is signal rather than noise.
///
/// Midway between the burst's own floor and peak. A fixed fraction of the peak
/// would work for a strong signal and fail for a weak one; the floor term keeps
/// the slice in the right place at either end.
pub fn threshold(env: &Envelope) -> f32 {
    env.floor + (env.peak - env.floor) * 0.45
}

/// Extract pulse/gap widths in microseconds.
///
/// Returns an empty list when the envelope does not look keyed: a constant
/// carrier or 2-FSK burst has no usable on/off structure, and letting the OOK
/// decoders loose on it only produces noise rows for every protocol to reject.
pub fn pulses(env: &Envelope, rate_hz: f64) -> Vec<Pulse> {
    if env.mag.len() < 8 || rate_hz <= 0.0 {
        return Vec::new();
    }
    // Less than 6 dB between the quiet part and the loud part is not OOK.
    if env.peak < env.floor * 2.0 {
        return Vec::new();
    }
    let hi = threshold(env) * 1.15;
    let lo = threshold(env) * 0.85;
    let to_us = 1e6 / rate_hz;

    let mut out: Vec<Pulse> = Vec::new();
    let mut high = false;
    let mut high_start = 0usize;
    let mut high_end = 0usize;
    let mut have = false;

    for (i, &m) in env.mag.iter().enumerate() {
        if !high {
            if m > hi {
                if have {
                    let gap = i.saturating_sub(high_end);
                    if gap > 0 {
                        out.push(Pulse {
                            high_us: (high_end - high_start) as f32 * to_us as f32,
                            low_us: gap as f32 * to_us as f32,
                        });
                    }
                }
                high = true;
                high_start = i;
            }
        } else if m < lo {
            high = false;
            high_end = i;
            have = true;
        }
    }
    if high {
        high_end = env.mag.len();
        have = true;
    }
    if have && high_end > high_start {
        out.push(Pulse {
            high_us: (high_end - high_start) as f32 * to_us as f32,
            low_us: 0.0,
        });
    }
    out
}

/// Carrier offset from the window centre, in Hz.
///
/// The mean phase step over samples that carry signal, weighted by amplitude.
/// Keyed-off samples are excluded: they are noise, and averaging their random
/// phase in would drag every OOK device onto the window centre.
pub fn carrier_offset_hz(env: &Envelope, iq: &[Complex32], rate_hz: f64) -> f32 {
    if iq.len() < 2 || rate_hz <= 0.0 {
        return 0.0;
    }
    let cut = threshold(env);
    let scale = (rate_hz / std::f64::consts::TAU) as f32;
    let mut acc = 0.0f64;
    let mut weight = 0.0f64;
    for i in 1..iq.len() {
        let a = env.mag.get(i - 1).copied().unwrap_or(0.0);
        let b = env.mag[i];
        if a < cut || b < cut {
            continue;
        }
        let d = iq[i] * iq[i - 1].conj();
        let f = d.im.atan2(d.re) * scale;
        let w = f64::from(b);
        acc += f64::from(f) * w;
        weight += w;
    }
    if weight <= 0.0 {
        return 0.0;
    }
    (acc / weight) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ook(bits: &[u8], sps: usize, amp: f32) -> Vec<Complex32> {
        let mut out = Vec::new();
        for &b in bits {
            let a = if b != 0 { amp } else { 0.0 };
            for _ in 0..sps {
                out.push(Complex32::new(a, 0.0));
            }
        }
        out
    }

    #[test]
    fn detects_ook_pulses() {
        let iq = ook(&[1, 0, 1, 0, 1, 0], 100, 1.0);
        let env = envelope(&iq);
        let p = pulses(&env, 1_000_000.0);
        assert!(!p.is_empty());
        // The idealised square wave has sharp edges, so widths are near 100 us.
        assert!((p[0].high_us - 100.0).abs() < 5.0);
        assert!((p[0].low_us - 100.0).abs() < 5.0);
    }

    #[test]
    fn a_constant_carrier_is_not_ook() {
        let iq = vec![Complex32::new(1.0, 0.0); 1000];
        let env = envelope(&iq);
        assert!(pulses(&env, 1_000_000.0).is_empty());
    }
}
