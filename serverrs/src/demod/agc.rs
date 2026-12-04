//! Shared carrier-level AGC for AM-family demodulators.
//!
//! The old AM/C-QUAM loops used a per-sample attack of 0.01 at 48 kHz (~2 ms),
//! which is shorter than an audio cycle: the loop tracked the modulation and
//! compressed/distorted it. This AGC works on the IF envelope with a slow
//! attack, a long decay, a hang timer and a noise gate, so it follows carriers
//! and fading rather than audio peaks, and does not ramp to maximum gain on
//! silence.

pub struct Agc {
    gain: f32,
    target: f32,
    attack: f32,
    decay: f32,
    hang_samples: u32,
    hang_left: u32,
    gate: f32,
    min_gain: f32,
    max_gain: f32,
    enabled: bool,
}

impl Agc {
    /// `attack_s`/`decay_s`/`hang_s` are time constants in seconds.
    /// `gate` is a linear envelope threshold below which the gain is frozen.
    pub fn new(
        sample_rate: f64,
        attack_s: f64,
        decay_s: f64,
        hang_s: f64,
        gate: f32,
        target: f32,
        max_gain: f32,
    ) -> Self {
        let mut agc = Self {
            gain: 1.0,
            target,
            attack: 0.0,
            decay: 0.0,
            hang_samples: 0,
            hang_left: 0,
            gate,
            min_gain: 0.001,
            max_gain,
            enabled: true,
        };
        agc.set_sample_rate(sample_rate, attack_s, decay_s, hang_s);
        agc
    }

    /// Bypasses the AGC. Disabling also resets the gain to unity so enabling
    /// again starts from a defined level.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.gain = 1.0;
            self.hang_left = 0;
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_sample_rate(&mut self, fs: f64, attack_s: f64, decay_s: f64, hang_s: f64) {
        let fs = fs.max(1.0);
        self.attack = (1.0 - (-1.0 / (fs * attack_s.max(0.001))).exp()) as f32;
        self.decay = (1.0 - (-1.0 / (fs * decay_s.max(0.001))).exp()) as f32;
        self.hang_samples = (fs * hang_s.max(0.0)) as u32;
    }

    /// Updates the gain from the current IF envelope and returns it.
    pub fn process(&mut self, envelope: f32) -> f32 {
        if !self.enabled {
            return 1.0;
        }
        if envelope > self.gate && envelope.is_finite() {
            let desired = (self.target / envelope.max(1e-12)).clamp(self.min_gain, self.max_gain);
            if desired < self.gain {
                // Signal got stronger (or a fade ended): attack quickly, then
                // hold the gain for the hang time before recovering.
                self.gain += (desired - self.gain) * self.attack;
                self.hang_left = self.hang_samples;
            } else if self.hang_left > 0 {
                self.hang_left -= 1;
            } else {
                self.gain += (desired - self.gain) * self.decay;
            }
        }
        self.gain
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn reset(&mut self) {
        self.gain = 1.0;
        self.hang_left = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_gain_below_the_gate_and_recovers_after_hang() {
        let mut agc = Agc::new(48_000.0, 0.05, 0.5, 0.25, 0.002, 0.3, 100.0);
        // Strong carrier pulls the gain down.
        for _ in 0..48_000 {
            agc.process(0.8);
        }
        let settled = agc.gain();
        assert!(settled < 1.0);
        // Silence must not ramp the gain to maximum.
        for _ in 0..48_000 {
            agc.process(0.0);
        }
        assert!((agc.gain() - settled).abs() < 1e-6);
    }

    #[test]
    fn disabled_agc_is_unity_and_does_not_accumulate_gain() {
        let mut agc = Agc::new(48_000.0, 0.05, 0.5, 0.2, 0.002, 0.3, 100.0);
        agc.set_enabled(false);
        for _ in 0..48_000 {
            assert!((agc.process(0.001) - 1.0).abs() < f32::EPSILON);
        }
        agc.set_enabled(true);
        assert!((agc.gain() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn slow_attack_does_not_track_audio() {
        // A 1 kHz modulation on a carrier: the gain should stay near the
        // carrier-derived value rather than follow the modulation.
        let mut agc = Agc::new(48_000.0, 0.05, 0.5, 0.1, 0.002, 0.3, 100.0);
        let mut min = f32::MAX;
        let mut max = 0.0f32;
        for i in 0..96_000 {
            let env = 0.5
                + 0.4 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48_000.0).sin() as f32;
            let g = agc.process(env);
            if i > 24_000 {
                min = min.min(g);
                max = max.max(g);
            }
        }
        assert!(max / min < 1.2, "min={min} max={max}");
    }
}
