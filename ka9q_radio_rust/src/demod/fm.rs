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
        let open = if cfg.squelch_open.is_finite() && cfg.squelch_open > 0.0 {
            cfg.squelch_open
        } else {
            4.0
        };
        let close = if cfg.squelch_close.is_finite() && cfg.squelch_close > 0.0 {
            cfg.squelch_close
        } else {
            2.5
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
        self.phase_memory = Complex32::new(0.0, 0.0);
        self.deemph_state = 0.0;
        self.squelch_state = 0;
        self.tone_mute = self.tone_freq != 0.0;
        self.tone_detect.reset();
        self.tone_lpf.reset();
        self.tone_count = 0;
    }

    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        let n = baseband.len();
        if n == 0 {
            return DemodBlock::silence(0, 1);
        }
        let inv_n = 1.0 / n as f32;
        self.stats.n0 = n0;
        self.stats.bb_power = baseband.iter().map(|z| z.norm_sqr()).sum::<f32>() * inv_n;
        let noise = n0.max(0.0) * self.bw;
        let snr_simple = if noise > 0.0 {
            (self.stats.bb_power / noise - 1.0).max(0.0)
        } else {
            f32::INFINITY
        };

        // Squelch hysteresis.
        let max_state = self.squelch_tail + 5;
        if snr_simple >= self.squelch_open_threshold {
            self.squelch_state = max_state;
        } else if self.squelch_state > 0
            && (snr_simple < self.squelch_close_threshold || self.squelch_state < max_state)
        {
            self.squelch_state -= 1;
        }
        match self.squelch_state {
            4 => {
                self.phase_memory = Complex32::new(0.0, 0.0);
                self.tone_count = 0;
                self.tone_detect.reset();
                self.stats.output_power = 0.0;
                return DemodBlock::silence(n, 1);
            }
            3 | 2 | 1 => {
                self.phase_memory = Complex32::new(0.0, 0.0);
                self.tone_count = 0;
                self.stats.output_power = 0.0;
                return DemodBlock::silence(n, 1);
            }
            0 => {
                self.stats.output_power = 0.0;
                self.stats.squelch_open = false;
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
            if self.pll.bw == 0.0 {
                let bw = 500.0 / self.fs as f32;
                self.pll.set_params(bw, std::f32::consts::FRAC_1_SQRT_2);
                let pdev = self.devmax / self.fs as f32;
                self.pll.set_limits(-pdev, pdev);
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
        let mut energy = 0.0f32;
        for x in out.iter_mut() {
            let s = gain * *x;
            energy += s * s;
            *x = s;
        }
        self.stats.output_power = energy / n as f32;
        self.stats.output_samples = self.stats.output_samples.wrapping_add(n as u64);
        self.stats.squelch_open = self.squelch_state == max_state;
        self.stats.fm_snr = snr_simple;
        DemodBlock {
            samples: out,
            channels: 1,
            silent: false,
        }
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn set_devmax(&mut self, hz: f32) {
        self.devmax = hz;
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
}
