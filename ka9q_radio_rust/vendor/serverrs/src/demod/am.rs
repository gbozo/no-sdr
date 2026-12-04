//! AM envelope demodulator with DC blocking, carrier AGC, and audio LPF.

use anyhow::Result;
use num_complex::Complex32;

use super::agc::Agc;
use super::fm::SimpleFir;
use super::if_filter::{IfFilter, AM_IF_TAPS};
use super::Demodulator;

pub struct AmDemod {
    sample_rate: f64,

    // DC blocking filter: y = x - x_prev + 0.995 * y_prev
    dc_prev: f32,
    dc_prev_out: f32,

    // Carrier-level AGC: slow attack, long decay, hang and noise gate.
    agc: Agc,

    // Linear-phase IF selectivity before the envelope detector. Shared with
    // C-QUAM/SAM/CW so every narrow mode gets the same stopband.
    if_filter: IfFilter,

    // Audio LPF (bandwidth-limiting); the AGC gain is applied after it.
    audio_lpf: Option<SimpleFir>,
    audio_lpf_enabled: bool,
    audio_lpf_buf: Vec<f32>,
    /// Per-sample AGC gain, applied after the audio LPF so the ordering
    /// matches SAM/C-QUAM/CW/SSB.
    gain_buf: Vec<f32>,
    /// Cutoff hint applied when `init` runs (Go stores it in the pre-init path
    /// only indirectly; kept for parity with the Node version).
    pending_cutoff: Option<f64>,
}

/// IF cutoff as a fraction of the requested bandwidth. Slightly above the
/// existing bandwidth/2 edge so the cascaded response keeps the passband.
const IF_CUTOFF_SCALE: f64 = 0.6;
/// Never let the AM IF run wider than the audio can use; a 20 kHz UI width
/// used to give a 12 kHz IF for a 5 kHz audio signal, which only let
/// neighbours and noise in.
const AM_IF_MAX_HZ: f64 = 6000.0;

impl Default for AmDemod {
    fn default() -> Self {
        Self::new()
    }
}

impl AmDemod {
    pub fn new() -> Self {
        Self {
            sample_rate: 0.0,
            dc_prev: 0.0,
            dc_prev_out: 0.0,
            agc: Agc::new(48_000.0, 0.05, 1.0, 0.4, 0.002, 0.3, 100.0),
            if_filter: IfFilter::new(AM_IF_TAPS),
            audio_lpf: None,
            audio_lpf_enabled: false,
            audio_lpf_buf: Vec::new(),
            gain_buf: Vec::new(),
            pending_cutoff: None,
        }
    }
}

impl Demodulator for AmDemod {
    fn name(&self) -> &'static str {
        "am"
    }

    fn sample_rate_out(&self, input_rate: f64) -> f64 {
        input_rate
    }

    fn init(&mut self, sample_rate: f64) -> Result<()> {
        self.sample_rate = sample_rate;
        self.dc_prev = 0.0;
        self.dc_prev_out = 0.0;
        self.agc.reset();
        self.agc.set_sample_rate(sample_rate, 0.05, 1.0, 0.4);
        self.if_filter.reset();
        if let Some(cutoff) = self.pending_cutoff.take() {
            self.apply_bandwidth(cutoff);
        }
        Ok(())
    }

    fn process(&mut self, input: &[Complex32]) -> Vec<f32> {
        let n = input.len();
        let mut out = vec![0.0f32; n];

        // IF selectivity before the envelope detector.
        let filtered = self.if_filter.process(input);

        let mut dc_prev = self.dc_prev;
        let mut dc_prev_out = self.dc_prev_out;
        self.gain_buf.clear();
        self.gain_buf.resize(n, 0.0);

        for i in 0..n {
            let re = filtered[i].re;
            let im = filtered[i].im;
            // Envelope detection. The AGC runs on this pre-detection envelope
            // with a slow attack, so it tracks the carrier rather than the
            // audio and does not compress the modulation.
            let env = (re * re + im * im).sqrt();
            self.gain_buf[i] = self.agc.process(env);

            // DC block
            let dc_out = env - dc_prev + 0.995 * dc_prev_out;
            dc_prev = env;
            dc_prev_out = dc_out;

            out[i] = dc_out;
        }

        self.dc_prev = dc_prev;
        self.dc_prev_out = dc_prev_out;

        if self.audio_lpf_enabled {
            if let Some(lpf) = self.audio_lpf.as_mut() {
                let mut filtered = std::mem::take(&mut self.audio_lpf_buf);
                filtered.clear();
                filtered.resize(out.len(), 0.0);
                lpf.process_batch(&out, &mut filtered);
                std::mem::swap(&mut out, &mut filtered);
                self.audio_lpf_buf = filtered;
            }
        }

        // Apply the AGC after the bandwidth-limiting LPF, matching the other
        // demodulators. The gain varies slowly, so this is equivalent to the
        // old pre-filter placement but keeps the chain consistent.
        for (sample, gain) in out.iter_mut().zip(self.gain_buf.iter()) {
            *sample *= *gain;
        }

        out
    }

    fn reset(&mut self) {
        self.dc_prev = 0.0;
        self.dc_prev_out = 0.0;
        self.agc.reset();
        if let Some(fir) = self.audio_lpf.as_mut() {
            fir.reset();
        }
        self.if_filter.reset();
    }

    fn set_bandwidth(&mut self, hz: f64) {
        if self.sample_rate <= 0.0 {
            self.pending_cutoff = Some(hz);
            return;
        }
        self.apply_bandwidth(hz);
    }

    fn set_agc_enabled(&mut self, enabled: bool) {
        self.agc.set_enabled(enabled);
    }
}

impl AmDemod {
    fn apply_bandwidth(&mut self, hz: f64) {
        if hz <= 0.0 || self.sample_rate <= 0.0 {
            self.audio_lpf_enabled = false;
            self.if_filter.design(self.sample_rate, 0.0);
            return;
        }
        let mut cutoff_hz = hz / 2.0;
        if cutoff_hz > 5000.0 {
            cutoff_hz = 5000.0;
        }
        let norm = cutoff_hz / self.sample_rate;
        if norm >= 0.5 {
            self.audio_lpf_enabled = false;
            self.if_filter.design(self.sample_rate, 0.0);
            return;
        }
        match self.audio_lpf.as_mut() {
            None => self.audio_lpf = Some(SimpleFir::new(31, norm)),
            Some(lpf) => {
                lpf.design(norm);
                lpf.reset();
            }
        }
        self.audio_lpf_enabled = true;

        // Sharp IF selectivity: 0.6 * bandwidth keeps the cascaded passband
        // edge near bandwidth/2 while putting the adjacent channel deep into
        // the stopband well before a 9/10 kHz MW neighbour. Cap it at 6 kHz:
        // wider UI settings only add noise and neighbours, never audio.
        let if_cutoff_hz = (hz * IF_CUTOFF_SCALE)
            .min(AM_IF_MAX_HZ)
            .min(self.sample_rate * 0.45);
        self.if_filter.design(self.sample_rate, if_cutoff_hz);
    }

    /// Whether the sharp IF selectivity filter is active (tests/diagnostics).
    pub fn if_filter_enabled(&self) -> bool {
        self.if_filter.enabled()
    }

    /// Current AGC gain (test/diagnostics).
    pub fn agc_gain(&self) -> f32 {
        self.agc.gain()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn envelope_am_tone_recovered() {
        let fs = 48_000.0;
        let mut d = AmDemod::new();
        d.init(fs).unwrap();
        // Carrier at 0 Hz with 1 kHz amplitude modulation.
        let n = 48_000;
        let input: Vec<Complex32> = (0..n)
            .map(|i| {
                let m = 0.5 + 0.5 * (2.0 * PI * 1000.0 * i as f64 / fs).sin() as f32;
                Complex32::new(m, 0.0)
            })
            .collect();
        let out = d.process(&input);
        assert_eq!(out.len(), n);
        // Output should contain a 1 kHz component and no large DC.
        let dc: f32 = out.iter().sum::<f32>() / n as f32;
        let rms: f32 = (out.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt();
        assert!(dc.abs() < 0.05, "dc={dc}");
        assert!(rms > 0.01, "rms={rms}");
    }

    #[test]
    fn bandwidth_sets_lpf_and_rejects_ultrasonic() {
        let fs = 48_000.0;
        let mut d = AmDemod::new();
        d.init(fs).unwrap();
        d.set_bandwidth(10_000.0); // cutoff 5 kHz
        assert!(d.audio_lpf_enabled);
        assert!(d.if_filter_enabled());
        // Feed a real carrier whose *envelope* is modulated at 15 kHz vs 1 kHz.
        // Envelope detection turns the modulation into audio, which the LPF must
        // then reject above 5 kHz.
        let modulated = |hz: f64, n: usize| -> Vec<Complex32> {
            (0..n)
                .map(|i| {
                    let m = 0.5 + 0.4 * (2.0 * PI * hz * i as f64 / fs).sin() as f32;
                    Complex32::new(m, 0.0)
                })
                .collect()
        };
        // Warm the slow carrier AGC up first, then measure a settled block.
        let measure = |hz: f64| -> f64 {
            let mut d = AmDemod::new();
            d.init(fs).unwrap();
            d.set_bandwidth(10_000.0);
            let _ = d.process(&modulated(hz, 24_000));
            let out = d.process(&modulated(hz, 24_000));
            ((out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt()) as f64
        };
        let hi = measure(15_000.0);
        let lo = measure(1_000.0);
        assert!(hi < lo * 0.35, "hi={hi} lo={lo}");
    }

    fn goertzel(samples: &[f32], rate: f64, hz: f64) -> f64 {
        let w = 2.0 * PI * hz / rate;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in samples {
            let s0 = x as f64 + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        ((s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)).sqrt() * 2.0 / samples.len() as f64
    }

    /// A strong adjacent carrier 5 kHz away must not dominate the desired
    /// station. The sharp IF FIR should improve the interferer/desired audio
    /// ratio by a wide margin compared with the unfiltered path.
    #[test]
    fn if_filter_rejects_strong_adjacent_carrier() {
        let fs = 48_000.0;
        let n = 48_000; // 1 s
        let make_input = || -> Vec<Complex32> {
            (0..n)
                .map(|i| {
                    let t = i as f64 / fs;
                    let desired = (1.0 + 0.5 * (2.0 * PI * 1_000.0 * t).sin()) * 0.1;
                    let interferer = (1.0 + 0.5 * (2.0 * PI * 1_500.0 * t).sin()) * 0.5;
                    let phase = 2.0 * PI * 5_000.0 * t;
                    Complex32::new(
                        (desired + interferer * phase.cos()) as f32,
                        (interferer * phase.sin()) as f32,
                    )
                })
                .collect()
        };

        let measure = |bandwidth: f64| -> (f64, f64) {
            let mut d = AmDemod::new();
            d.init(fs).unwrap();
            d.set_bandwidth(bandwidth);
            let audio = d.process(&make_input());
            let tail = &audio[audio.len() / 2..];
            (goertzel(tail, fs, 1_000.0), goertzel(tail, fs, 1_500.0))
        };

        let (d_on, i_on) = measure(6_000.0);
        let (d_off, i_off) = measure(0.0);
        let on_db = 20.0 * (i_on / d_on).log10();
        let off_db = 20.0 * (i_off / d_off).log10();
        assert!(
            on_db < off_db - 15.0,
            "IF filter did not improve adjacent rejection: on={on_db:.1} dB off={off_db:.1} dB"
        );
        assert!(
            on_db < -10.0,
            "adjacent audio still too strong: {on_db:.1} dB"
        );
        assert!(d_on > 0.02, "desired audio lost: {d_on}");
    }

    #[test]
    fn zero_bandwidth_disables_lpf() {
        let mut d = AmDemod::new();
        d.init(48_000.0).unwrap();
        d.set_bandwidth(0.0);
        assert!(!d.audio_lpf_enabled);
        assert!(!d.if_filter_enabled());
    }
}
