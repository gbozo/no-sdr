//! Narrowband FM/PM demodulator with squelch, de-emphasis and CTCSS/PL tone
//! squelch (`fm.c`).

use num_complex::Complex32;

use super::{DemodBlock, DemodStats};
use crate::dsp::iir::{Goertzel, Iir};
use crate::dsp::pll::Pll;
use crate::modes::ChannelConfig;
use crate::util::cargpif;

pub struct FmDemod {
    fs: u32,
    bw: f32,
    headroom: f32,
    devmax: f32,
    modbw: f32,
    threshold_extend: bool,
    pll_enabled: bool,
    pll: Pll,
    /// `chan->pll.was_on`: the FM PLL is (re)initialised only on a 0->1 edge.
    pll_was_on: bool,
    phase_memory: Complex32,
    deemph_rate: f32,
    deemph_gain: f32,
    deemph_state: f32,
    output_gain: f32,
    squelch_open_threshold: f32,
    squelch_close_threshold: f32,
    squelch_tail: i32,
    snr_squelch: bool,
    squelch_state: i32,
    tone_freq: f32,
    tone_detect: Goertzel,
    tone_lpf: Iir,
    tone_mute: bool,
    tone_count: usize,
    tone_lpf_energy: f32,
    tone_integrate: usize,
    foffset_alpha: f32,
    stats: DemodStats,
    blocktime: f64,
}

impl FmDemod {
    pub fn new(cfg: &ChannelConfig, blocktime: f64) -> Self {
        let fs = cfg.samprate.max(1000);
        let bw = (cfg.high - cfg.low).abs().max(1.0);
        let deemph_rate = cfg.deemph_rate(fs);
        // `fm.c` forces sane defaults for missing/invalid values.
        let open = if !cfg.squelch_open.is_finite() || cfg.squelch_open < 0.0 {
            6.3
        } else {
            cfg.squelch_open
        };
        let close = if !cfg.squelch_close.is_finite() || cfg.squelch_close < 0.0 {
            4.0
        } else {
            cfg.squelch_close
        };
        let tone_integrate = (fs as f32 * 0.24) as usize;
        let mut d = Self {
            fs,
            bw,
            headroom: cfg.headroom,
            devmax: 5000.0,
            modbw: 3000.0,
            threshold_extend: cfg.threshold_extend,
            pll_enabled: cfg.pll,
            pll: Pll::new(),
            pll_was_on: false,
            phase_memory: Complex32::new(0.0, 0.0),
            deemph_rate,
            deemph_gain: cfg.deemph_gain,
            deemph_state: 0.0,
            output_gain: 0.0,
            squelch_open_threshold: open,
            squelch_close_threshold: close,
            squelch_tail: cfg.squelch_tail,
            snr_squelch: cfg.snr_squelch,
            squelch_state: 0,
            tone_freq: cfg.tone_freq,
            tone_detect: Goertzel::new(cfg.tone_freq / fs as f32),
            tone_lpf: Iir::lowpass(300.0 / fs as f32),
            tone_mute: cfg.tone_freq != 0.0,
            tone_count: 0,
            tone_lpf_energy: 0.0,
            tone_integrate,
            foffset_alpha: 1.0 - (-(blocktime as f32) / 1.0).exp(),
            stats: DemodStats::default(),
            blocktime,
        };
        d.pll.set_limits(-0.5, 0.5);
        d
    }

    pub fn reset(&mut self) {
        self.pll = Pll::new();
        self.pll_was_on = false;
        self.phase_memory = Complex32::new(0.0, 0.0);
        self.deemph_state = 0.0;
        self.squelch_state = 0;
        self.tone_mute = self.tone_freq != 0.0;
        self.tone_detect.reset();
        self.tone_lpf.reset();
        self.tone_count = 0;
        self.tone_lpf_energy = 0.0;
    }

    /// Update live parameters in place (squelch, PLL, headroom, threshold
    /// extension, de-emphasis and CTCSS tone).  The rest of the demodulator
    /// state carries across, matching C's field updates.
    pub fn apply_config(&mut self, cfg: &ChannelConfig) {
        self.bw = (cfg.high - cfg.low).abs().max(1.0);
        self.headroom = cfg.headroom;
        self.threshold_extend = cfg.threshold_extend;
        self.pll_enabled = cfg.pll;
        self.deemph_rate = cfg.deemph_rate(self.fs);
        self.deemph_gain = cfg.deemph_gain;
        // fm.c substitutes sane defaults for missing/invalid squelch values.
        self.squelch_open_threshold = if !cfg.squelch_open.is_finite() || cfg.squelch_open < 0.0 {
            6.3
        } else {
            cfg.squelch_open
        };
        self.squelch_close_threshold = if !cfg.squelch_close.is_finite() || cfg.squelch_close < 0.0
        {
            4.0
        } else {
            cfg.squelch_close
        };
        self.squelch_tail = cfg.squelch_tail;
        self.snr_squelch = cfg.snr_squelch;
        if cfg.tone_freq != self.tone_freq {
            self.tone_freq = cfg.tone_freq;
            self.tone_detect = Goertzel::new(cfg.tone_freq / self.fs as f32);
            self.tone_mute = cfg.tone_freq != 0.0;
            self.tone_count = 0;
        }
    }

    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        let n = baseband.len();
        if n == 0 {
            return DemodBlock::silence(0, 1);
        }
        // `fm.c` forces mono output (`chan->output.channels = 1`) regardless of
        // the configured channel count.
        self.stats.output_channels = 1;
        let inv_n = 1.0 / n as f32;
        self.stats.n0 = n0;
        self.stats.bb_power = baseband.iter().map(|z| z.norm_sqr()).sum::<f32>() * inv_n;
        let noise = n0.max(0.0) * self.bw;
        let snr_simple = if noise > 0.0 {
            (self.stats.bb_power / noise - 1.0).max(0.0)
        } else {
            f32::INFINITY
        };
        // C uses the cheap power/N0 estimate while the channel is closed, and
        // the Rice-distribution amplitude-variance estimator otherwise.
        let snr = if self.snr_squelch
            || (self.squelch_state <= 0 && snr_simple < self.squelch_close_threshold)
        {
            snr_simple
        } else {
            fm_amplitude_snr(baseband)
        };
        self.stats.fm_snr = snr.max(0.0);

        // Squelch hysteresis.
        let max_state = self.squelch_tail + 5;
        if snr >= self.squelch_open_threshold {
            self.squelch_state = max_state;
        } else if self.squelch_state > 0
            && (snr < self.squelch_close_threshold || self.squelch_state < max_state)
        {
            self.squelch_state -= 1;
        }
        match self.squelch_state {
            4 => {
                // C: case 4 marks "squelch starting to close", forces a
                // status update and resets the tone integrator, then falls
                // through to the shared tail flush.
                self.phase_memory = Complex32::new(0.0, 0.0);
                self.tone_count = 0;
                self.tone_detect.reset();
                self.stats.output_power = 0.0;
                let mut block = DemodBlock::flush(1);
                block.response_needed = true;
                return block;
            }
            3 | 2 | 1 => {
                // `send_output(chan,NULL,N,false)`: flush queued audio, no
                // new timestamp.
                self.phase_memory = Complex32::new(0.0, 0.0);
                self.tone_count = 0;
                self.stats.output_power = 0.0;
                return DemodBlock::flush(1);
            }
            0 => {
                self.stats.output_power = 0.0;
                self.stats.squelch_open = false;
                // `send_output(chan,NULL,N,true)`: advance the timestamp and
                // mute, without sending a packet.
                return DemodBlock::silence(n, 1);
            }
            _ => {}
        }

        let mut out = Vec::with_capacity(n);
        let beta = 0.5f32;
        let mut foffset = 0.0f32;
        let mut peak_pos = 0.0f32;
        let mut peak_neg = 0.0f32;
        if self.pll_enabled {
            // `fm.c`: initialise the FM PLL only on a 0->1 transition of
            // pll.enable.  (Testing `pll.bw == 0` never fires because
            // `Pll::new()` installs a default bandwidth.)
            if !self.pll_was_on {
                self.pll_was_on = true;
                self.pll = Pll::new();
                let bw = 500.0 / self.fs as f32; // empirical
                self.pll.set_params(bw, std::f32::consts::FRAC_1_SQRT_2);
                let pdev = self.devmax / self.fs as f32;
                self.pll.set_limits(-pdev, pdev); // clip to +/- deviation
            }
            for &s in baseband {
                let z = s * self.pll.phasor().conj();
                let mut phase = cargpif(z);
                if self.threshold_extend {
                    let lim = self.devmax / self.fs as f32;
                    if phase.abs() > lim {
                        phase = lim.copysign(phase);
                    }
                    let p = s.norm_sqr();
                    if p > 0.0 {
                        phase *= p / (p + beta * noise);
                    } else {
                        phase = 0.0;
                    }
                }
                out.push(2.0 * self.pll.run(phase));
                self.phase_memory = s;
            }
            self.stats.foffset = self.pll.freq() as f32 * self.fs as f32;
        } else {
            self.pll_was_on = false;
            let mut p0 = self.phase_memory.norm_sqr();
            if p0 > 0.0 {
                p0 /= p0 + beta * noise;
            }
            for &s in baseband {
                let z = s * self.phase_memory.conj();
                let mut phase = cargpif(z);
                if self.threshold_extend {
                    let lim = self.devmax / self.fs as f32;
                    if phase.abs() > lim {
                        phase = lim.copysign(phase);
                    }
                    let p1 = s.norm_sqr();
                    let w = if p1 > 0.0 {
                        p1 / (p1 + beta * noise)
                    } else {
                        0.0
                    };
                    phase *= p0 * w;
                    p0 = w;
                }
                out.push(phase);
                self.phase_memory = s;
            }
        }

        if self.squelch_state == max_state {
            for &x in &out {
                foffset += x;
                if x > peak_pos {
                    peak_pos = x;
                } else if x < peak_neg {
                    peak_neg = x;
                }
            }
            foffset *= self.fs as f32 * 0.5 / n as f32;
            self.stats.foffset += self.foffset_alpha * (foffset - self.stats.foffset);
            peak_pos *= self.fs as f32 * 0.5;
            peak_neg *= self.fs as f32 * 0.5;
            peak_pos -= self.stats.foffset;
            peak_neg -= self.stats.foffset;
            self.stats.peak_deviation = peak_pos.max(-peak_neg);
        }

        // Remove the carrier offset before audio (PM).
        if self.deemph_rate != 1.0 {
            let dc = 2.0 * self.stats.foffset / self.fs as f32;
            for x in out.iter_mut() {
                *x -= dc;
            }
        }

        // PL/CTCSS tone squelch.
        if self.tone_freq != 0.0 {
            for x in out.iter_mut() {
                self.tone_detect.update(*x);
                let y = self.tone_lpf.apply(*x);
                self.tone_lpf_energy += y * y;
                self.tone_count += 1;
                if self.tone_count >= self.tone_integrate {
                    let c = self.tone_detect.output();
                    let g = c.norm() / self.tone_count as f32;
                    self.stats.pl_deviation = self.fs as f32 * g;
                    // NOTE: `fm.c` also mutes on a phase-jump test
                    // (`fabsf(np) > .10f`) between integration periods.  Its
                    // units don't line up (the tone-cycle advance is compared
                    // against a half-cycle phase), so any PL tone whose
                    // `tone_freq * 0.24` is not close to an integer is muted
                    // even when perfectly on frequency.  Deliberately not
                    // ported; the deviation test below is the usable part.
                    self.tone_mute = self.stats.pl_deviation < 250.0;
                    self.tone_detect.reset();
                    self.tone_lpf_energy = 0.0;
                    self.tone_count = 0;
                }
            }
            if self.tone_mute {
                self.stats.output_power = 0.0;
                self.stats.squelch_open = false;
                return DemodBlock::silence(n, 1);
            }
        }

        // De-emphasis.
        if self.deemph_rate != 1.0 {
            let rate = self.deemph_rate;
            let gain = self.deemph_gain;
            for x in out.iter_mut() {
                self.deemph_state += rate * (gain * *x - self.deemph_state);
                *x = self.deemph_state;
            }
        }

        let gain = 2.0 * self.headroom * self.fs as f32 / self.bw.max(1.0);
        self.output_gain = gain;
        self.stats.gain = gain;
        let mut energy = 0.0f32;
        for x in out.iter_mut() {
            let s = gain * *x;
            energy += s * s;
            *x = s;
        }
        self.stats.output_power = energy / n as f32;
        self.stats.output_samples = self.stats.output_samples.wrapping_add(n as u64);
        self.stats.squelch_open = self.squelch_state == max_state;
        DemodBlock::audio(out, 1)
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn set_devmax(&mut self, hz: f32) {
        self.devmax = hz;
    }
}

/// Amplitude-variance SNR estimator (C `fm_snr()` + `xi()`).
fn fm_amplitude_snr(baseband: &[Complex32]) -> f32 {
    let n = baseband.len();
    if n < 2 {
        return 0.0;
    }
    let mut amplitudes = Vec::with_capacity(n);
    let mut avg = 0.0f32;
    for z in baseband {
        let a = z.norm_sqr().sqrt();
        amplitudes.push(a);
        avg += a;
    }
    avg /= n as f32;
    let mut variance = 0.0f32;
    for a in &amplitudes {
        let d = a - avg;
        variance += d * d;
    }
    if variance <= 0.0 {
        return f32::INFINITY;
    }
    let r = avg * avg * (n as f32 - 1.0) / variance;
    fm_snr_from_rice(r)
}

fn fm_snr_from_rice(r: f32) -> f32 {
    if r <= std::f32::consts::PI / (4.0 - std::f32::consts::PI) {
        return 0.0;
    }
    if r > 100.0 {
        return r;
    }
    let mut thetasq = r;
    for _ in 0..10 {
        let old = thetasq;
        thetasq = xi(thetasq) * (1.0 + r) - 2.0;
        if (thetasq - old).abs() <= 0.01 {
            break;
        }
    }
    thetasq
}

fn xi(thetasq: f32) -> f32 {
    let a = 0.25 * thetasq;
    let t = (2.0 + thetasq) * bessel_i0(a) + thetasq * bessel_i1(a);
    let t = t * t;
    2.0 + thetasq - (0.125 * std::f32::consts::PI) * (-0.5 * thetasq).exp() * t
}

/// Modified Bessel I0, Abramowitz & Stegun 9.8.1/9.8.2.
fn bessel_i0(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 3.75 {
        let t = (x / 3.75) * (x / 3.75);
        1.0 + t
            * (3.515_622_9
                + t * (3.089_942_4
                    + t * (1.206_749_2 + t * (0.265_973_2 + t * (0.036_076_8 + t * 0.004_581_3)))))
    } else {
        let y = 3.75 / ax;
        (ax.exp() / ax.sqrt())
            * (0.398_942_28
                + y * (0.013_285_92
                    + y * (0.002_253_19
                        + y * (-0.001_575_65
                            + y * (0.009_162_81
                                + y * (-0.020_577_06
                                    + y * (0.026_355_37
                                        + y * (-0.016_476_33 + y * 0.003_923_77))))))))
    }
}

/// Modified Bessel I1, Abramowitz & Stegun 9.8.3/9.8.4.
fn bessel_i1(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 3.75 {
        let t = (x / 3.75) * (x / 3.75);
        x * (0.5
            + t * (0.878_905_94
                + t * (0.514_988_69
                    + t * (0.150_849_34
                        + t * (0.026_587_33 + t * (0.003_015_32 + t * 0.000_324_11))))))
    } else {
        let y = 3.75 / ax;
        let v = (ax.exp() / ax.sqrt())
            * (0.398_942_28
                + y * (-0.039_880_24
                    + y * (-0.003_620_18
                        + y * (0.001_638_01
                            + y * (-0.010_315_55
                                + y * (0.022_829_67
                                    + y * (-0.028_953_12
                                        + y * (0.017_876_33 + y * (-0.004_200_59)))))))));
        if x < 0.0 {
            -v
        } else {
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;

    #[test]
    fn discriminates_tone() {
        let cfg = ChannelConfig {
            demod: DemodType::Fm,
            samprate: 24000,
            channels: 1,
            low: -8000.0,
            high: 8000.0,
            deemph_tc_us: 0.0,
            squelch_open: 2.0,
            squelch_close: 1.0,
            ..Default::default()
        };
        let mut d = FmDemod::new(&cfg, 0.02);
        let fs = 24000.0f32;
        let mut phase = 0.0f32;
        let block: Vec<Complex32> = (0..480)
            .map(|_| {
                phase =
                    (phase + 2000.0 / fs * std::f32::consts::TAU).rem_euclid(std::f32::consts::TAU);
                Complex32::new(phase.cos(), phase.sin())
            })
            .collect();
        // Force the squelch open for this synthetic signal.
        d.squelch_state = 100;
        let out = d.process(&block, 0.0);
        assert!(out.samples.iter().any(|x| x.abs() > 1e-3));
    }

    fn fm_cfg() -> ChannelConfig {
        ChannelConfig {
            demod: DemodType::Fm,
            samprate: 24000,
            channels: 1,
            low: -8000.0,
            high: 8000.0,
            deemph_tc_us: 0.0,
            squelch_open: 2.0,
            squelch_close: 1.0,
            ..Default::default()
        }
    }

    fn rotating_tone(n: usize, fs: f32, hz: f32, start: f32) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let a = start + std::f32::consts::TAU * hz * i as f32 / fs;
                Complex32::new(a.cos(), a.sin())
            })
            .collect()
    }

    /// `fm.c` replaces a missing/negative squelch threshold with 6.3 (open)
    /// and 4.0 (close); valid values are left alone.
    #[test]
    fn squelch_defaults_match_c() {
        let mut c = fm_cfg();
        c.squelch_open = f32::NAN;
        c.squelch_close = -1.0;
        let d = FmDemod::new(&c, 0.02);
        assert!((d.squelch_open_threshold - 6.3).abs() < 1e-6);
        assert!((d.squelch_close_threshold - 4.0).abs() < 1e-6);

        let mut c = fm_cfg();
        c.squelch_open = 2.0;
        c.squelch_close = 1.0;
        let d = FmDemod::new(&c, 0.02);
        assert!((d.squelch_open_threshold - 2.0).abs() < 1e-6);
        assert!((d.squelch_close_threshold - 1.0).abs() < 1e-6);
    }

    /// The FM PLL is limited to +/- devmax (5 kHz) like `fm.c`:
    /// `set_pll_limits(&pll, -devmax/samprate, +devmax/samprate)`.  An
    /// 8 kHz carrier offset must therefore rail at 5 kHz, not track (or run to
    /// the old +/-fs/2 default limit).
    #[test]
    fn pll_frequency_limits_use_devmax() {
        let mut c = fm_cfg();
        c.pll = true;
        c.deemph_tc_us = 0.0;
        let mut d = FmDemod::new(&c, 0.02);
        let fs = 24000.0f32;
        let block = rotating_tone(480, fs, 8000.0, 0.0);
        for _ in 0..40 {
            d.process(&block, 0.0);
        }
        let f = d.stats().foffset;
        assert!(f.abs() <= 5001.0, "foffset={f}");
        assert!(f.abs() > 4000.0, "PLL never reached the clamp: {f}");
    }

    /// CTCSS/PL squelch opens on a tone with enough deviation and stays muted
    /// when the tone deviation is under 250 Hz.
    #[test]
    fn pl_tone_squelch_uses_deviation() {
        let fs = 24000.0f32;
        let run = |dev: f32| {
            let mut c = fm_cfg();
            c.tone_freq = 100.0;
            let mut d = FmDemod::new(&c, 0.02);
            let f_pl = 100.0f32;
            // PM with peak deviation `dev` at 100 Hz; the discriminator
            // output is then a 100 Hz tone.
            let block: Vec<Complex32> = (0..5760)
                .map(|i| {
                    let t = i as f32 / fs;
                    let phi = -(dev / f_pl) * (std::f32::consts::TAU * f_pl * t).cos();
                    Complex32::new(phi.cos(), phi.sin())
                })
                .collect();
            d.process(&block, 0.0);
            (d.tone_mute, d.stats().pl_deviation)
        };
        let (muted_loud, dev_loud) = run(300.0);
        assert!(!muted_loud, "300 Hz PL deviation should open: {dev_loud}");
        assert!(dev_loud > 250.0, "dev={dev_loud}");
        let (muted_quiet, dev_quiet) = run(50.0);
        assert!(
            muted_quiet,
            "50 Hz PL deviation should stay muted: {dev_quiet}"
        );
    }

    /// NBFM is always mono (`fm.c` sets `output.channels = 1`), even if the
    /// channel was configured for two.
    #[test]
    fn fm_forces_mono_output() {
        let mut c = fm_cfg();
        c.channels = 2;
        let mut d = FmDemod::new(&c, 0.02);
        let block = rotating_tone(480, 24000.0, 1000.0, 0.0);
        let out = d.process(&block, 0.0);
        assert_eq!(out.channels, 1);
        assert_eq!(d.stats().output_channels, 1);
    }

    /// `fm.c` runs 4, 3, 2, 1 through `send_output(chan,NULL,N,false)` and
    /// only mutes at state 0.  Case 4 also sets `response_needed` so the
    /// status beacon shows the squelch closing.
    #[test]
    fn squelch_tail_flushes_zero_data_frames() {
        let mut c = fm_cfg();
        c.snr_squelch = true;
        c.squelch_tail = 0;
        let mut d = FmDemod::new(&c, 0.02);
        // max_state = tail + 5 = 5.
        d.squelch_state = 5;
        let quiet = vec![Complex32::new(0.0, 0.0); 480];
        let n0 = 1e-3; // noise > 0, bb_power = 0 -> snr_simple = 0

        let mut responses = 0;
        for _ in 0..4 {
            let b = d.process(&quiet, n0);
            assert!(b.flush, "FM tail block must flush");
            assert!(!b.silent);
            assert!(b.is_empty());
            assert_eq!(b.channels, 1);
            if b.response_needed {
                responses += 1;
            }
        }
        assert_eq!(responses, 1, "only state 4 requests a status update");

        let closed = d.process(&quiet, n0);
        assert!(closed.silent && !closed.flush);
        assert_eq!(closed.samples.len(), 480);
        assert!(closed.samples.iter().all(|x| *x == 0.0));
    }

    /// With a non-zero tail FM keeps running the demodulator for states above
    /// 4 (`fm.c` only breaks out at states 4..0), so those blocks are real
    /// (unmuted) output blocks, not flushes.
    #[test]
    fn fm_tail_blocks_emit_audio_before_flushing() {
        let mut c = fm_cfg();
        c.snr_squelch = true;
        c.squelch_tail = 2;
        let mut d = FmDemod::new(&c, 0.02);
        d.squelch_state = 7; // tail + 5
        let quiet = vec![Complex32::new(0.0, 0.0); 480];
        let n0 = 1e-3;

        for _ in 0..2 {
            let b = d.process(&quiet, n0);
            assert!(!b.flush && !b.silent);
            assert_eq!(b.samples.len(), 480);
        }
        for i in 0..4 {
            let b = d.process(&quiet, n0);
            assert!(b.flush && b.is_empty());
            assert_eq!(b.response_needed, i == 0);
        }
        assert!(d.process(&quiet, n0).silent);
    }
}
