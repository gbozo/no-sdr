//! General linear demodulator: AM, DSB, SSB, CW, IQ, C-QUAM payloads all pass
//! through this block (`linear.c`).

use num_complex::Complex32;

use super::{DemodBlock, DemodStats};
use crate::dsp::nco::{mixdown, phase_increment, set_nco, Phase};
use crate::dsp::pll::Pll;
use crate::modes::ChannelConfig;
use crate::util::{cargpif, dB2power, power2dB};

pub struct LinearDemod {
    fs: u32,
    channels: u8,
    envelope: bool,
    agc: bool,
    pll_enabled: bool,
    square: bool,
    bw: f32,
    headroom: f32,
    threshold: f32,
    recovery: f32,
    hangtime: f32,
    gain: f32,
    gain_state: f64,
    hangcount: i64,
    dc_alpha: f32,
    am_dc: f32,
    shift: f64,
    shift_phase: Phase,
    shift_increment: Phase,
    pll: Pll,
    pll_bw: f32,
    lock_count: i64,
    lock_limit: i64,
    squelch_open_threshold: f32,
    squelch_close_threshold: f32,
    squelch_tail: i32,
    snr_squelch: bool,
    squelch_state: i32,
    squelch_open: bool,
    stats: DemodStats,
    blocktime: f64,
}

impl LinearDemod {
    pub fn new(cfg: &ChannelConfig, blocktime: f64) -> Self {
        let fs = cfg.samprate.max(1000);
        let bw = (cfg.high - cfg.low).abs().max(1.0);
        let dc_alpha = if cfg.dc_cut <= 0.0 {
            0.0
        } else {
            1.0 - (-2.0 * std::f32::consts::PI * cfg.dc_cut / fs as f32).exp()
        };
        // `mixdown()` conjugates the NCO, so negate to match C's positive
        // `set_nco(chan->tune.shift * samptime)` mixer.
        let shift_increment = phase_increment(-cfg.shift, fs as f64);
        let mut d = Self {
            fs,
            channels: cfg.channels.max(1),
            envelope: cfg.envelope,
            agc: cfg.agc,
            pll_enabled: cfg.pll,
            square: cfg.square,
            bw,
            headroom: cfg.headroom,
            threshold: cfg.threshold,
            recovery: cfg.recovery_rate,
            hangtime: cfg.hangtime,
            gain: cfg.gain,
            gain_state: cfg.gain as f64,
            hangcount: 0,
            dc_alpha,
            am_dc: 0.0,
            shift: cfg.shift,
            shift_phase: 0,
            shift_increment,
            pll: Pll::new(),
            pll_bw: cfg.pll_bw.max(0.0),
            lock_count: 0,
            lock_limit: (0.5 * fs as f64) as i64,
            squelch_open_threshold: cfg.squelch_open,
            squelch_close_threshold: cfg.squelch_close,
            squelch_tail: cfg.squelch_tail,
            snr_squelch: cfg.snr_squelch,
            squelch_state: if !cfg.pll && !cfg.snr_squelch {
                cfg.squelch_tail + 4
            } else {
                0
            },
            squelch_open: true,
            stats: DemodStats::default(),
            blocktime,
        };
        d.pll.set_limits(-0.5, 0.5);
        d
    }

    pub fn reset(&mut self) {
        self.pll = Pll::new();
        self.shift_phase = 0;
        self.am_dc = 0.0;
        self.gain_state = self.gain as f64;
        self.hangcount = 0;
        self.squelch_state = self.squelch_tail + 4;
    }

    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        let n = baseband.len();
        if n == 0 {
            return DemodBlock::silence(0, self.channels);
        }
        let samptime = 1.0 / self.fs as f32;
        let inv_n = 1.0 / n as f32;
        self.stats.bb_power = baseband.iter().map(|z| z.norm_sqr()).sum::<f32>() * inv_n;
        self.stats.n0 = n0;

        let mut buf = baseband.to_vec();

        // PLL carrier tracking.
        let mut signal_power = 0.0f32;
        let mut noise_power = 0.0f32;
        if self.pll_enabled {
            let bw = (if self.pll_lock() { 0.1 } else { 1.0 }) * self.pll_bw;
            // `bw` above is in Hz; convert to cycles/sample.
            self.pll
                .set_params(bw * samptime, std::f32::consts::FRAC_1_SQRT_2);
            for s in buf.iter_mut() {
                let vco = self.pll.phasor();
                let z = *s * vco.conj();
                *s = z;
                let arg = if self.square { z * z } else { z };
                let phase = 0.5 * cargpif(arg);
                let f = self.pll.run(phase);
                self.stats.foffset = f * self.fs as f32;
                signal_power += z.re * z.re;
                noise_power += z.im * z.im;
            }
            self.stats.pll_phase = self.pll.phase_radians() as f32;
            self.stats.pll_rotations = self.pll.rotations();
            self.stats.pll_snr = if noise_power > 0.0 {
                (signal_power / noise_power - 1.0).max(0.0)
            } else {
                f32::INFINITY
            };
            if self.stats.pll_snr < self.squelch_close_threshold {
                self.lock_count -= n as i64;
                if self.lock_count <= -self.lock_limit {
                    self.lock_count = -self.lock_limit;
                    self.set_pll_lock(false);
                }
            } else if self.stats.pll_snr > self.squelch_open_threshold {
                self.lock_count += n as i64;
                if self.lock_count >= self.lock_limit {
                    self.lock_count = self.lock_limit;
                    if !self.pll_lock() {
                        self.set_pll_lock(true);
                        self.stats.pll_rotations = 0;
                        self.pll.wraps = 0;
                    }
                }
            }
        } else {
            self.stats.pll_rotations = 0;
            self.lock_count = -self.lock_limit;
            self.set_pll_lock(false);
        }

        // Post-demod frequency shift (CW zero-beat offset).
        if self.shift != 0.0 {
            self.shift_phase = mixdown(&mut buf, self.shift_phase, self.shift_increment);
        }

        // AGC, operating on the block.
        let mut gain_change = 1.0f64;
        if self.agc {
            let bn = (self.bw * n0.max(0.0)).sqrt();
            let ampl = self.stats.bb_power.max(0.0).sqrt();
            let mut peak_level = 0.0f32;
            let slice = ((n as f64 * 0.002 / self.blocktime.max(1e-6)) as usize).max(1);
            let mut i = 0;
            while i + slice < n {
                let e = super::linear::energy_slice(&buf[i..i + slice]);
                if e > peak_level {
                    peak_level = e;
                }
                i += slice;
            }
            peak_level = (peak_level / slice as f32).sqrt();
            if peak_level * self.gain_state as f32 > std::f32::consts::SQRT_2 * self.headroom {
                let newgain = std::f32::consts::SQRT_2 * self.headroom / peak_level.max(1e-30);
                self.gain_state = newgain as f64;
                self.hangcount = (0.08 * self.fs as f64) as i64;
            } else if ampl * self.gain_state as f32 > self.headroom {
                let newgain = self.headroom / ampl.max(1e-30);
                gain_change = (newgain as f64 / self.gain_state).powf(1.0 / n as f64);
                self.hangcount = (self.hangtime * self.fs as f32) as i64;
            } else if bn * self.gain_state as f32 > self.threshold * self.headroom {
                let newgain = self.threshold * self.headroom / bn.max(1e-30);
                gain_change = (newgain as f64 / self.gain_state).powf(1.0 / n as f64);
            } else if self.hangcount > 0 {
                self.hangcount -= n as i64;
            } else {
                gain_change = (self.recovery as f64).powf(samptime as f64);
            }
        }

        // Final pass: detect and apply gain ramp.
        let mut output = Vec::with_capacity(n * self.channels as usize);
        let mut output_power = 0.0f32;
        if self.channels == 1 {
            if self.envelope {
                let mut gain = self.gain_state;
                for z in &buf {
                    let mut s = (gain as f32) * std::f32::consts::FRAC_1_SQRT_2 * z.norm();
                    gain *= gain_change;
                    output_power += s * s;
                    if self.dc_alpha != 0.0 {
                        self.am_dc += self.dc_alpha * (s - self.am_dc);
                        s -= self.am_dc;
                    }
                    output.push(s);
                }
                self.gain_state = gain;
            } else {
                let mut gain = self.gain_state;
                for z in &buf {
                    let s = (gain as f32) * z.re;
                    gain *= gain_change;
                    output_power += s * s;
                    output.push(s);
                }
                self.gain_state = gain;
            }
        } else if self.envelope {
            let mut gain = self.gain_state;
            for z in &buf {
                let mut i = (gain as f32) * z.re;
                let mut q = (gain as f32) * std::f32::consts::FRAC_1_SQRT_2 * z.norm();
                gain *= gain_change;
                output_power += i * i + q * q;
                if self.dc_alpha != 0.0 {
                    self.am_dc += self.dc_alpha * (q - self.am_dc);
                    q -= self.am_dc;
                }
                output.push(i);
                output.push(q);
                let _ = &mut i;
            }
            self.gain_state = gain;
        } else {
            let mut gain = self.gain_state;
            for z in &buf {
                let s = (gain as f32) * *z;
                gain *= gain_change;
                output_power += s.norm_sqr();
                output.push(s.re);
                output.push(s.im);
            }
            self.gain_state = gain;
        }
        output_power *= inv_n;
        if self.channels == 1 {
            output_power *= 2.0;
        }
        self.stats.output_power = output_power;
        self.stats.gain = self.gain_state as f32;
        self.stats.output_samples = self.stats.output_samples.wrapping_add(n as u64);

        // Squelch state machine.
        let snr = if self.snr_squelch {
            (self.stats.bb_power / (n0 * self.bw) - 1.0).max(0.0)
        } else if self.pll_enabled {
            self.stats.pll_snr
        } else {
            f32::INFINITY
        };
        let max_state = self.squelch_tail + 4;
        if !(self.snr_squelch || self.pll_enabled) || snr >= self.squelch_open_threshold {
            self.squelch_state = max_state;
        } else if self.squelch_state > 0 && snr < self.squelch_close_threshold {
            self.squelch_state -= 1;
        }
        match self.squelch_state {
            3 => {
                self.stats.output_power = 0.0;
                return DemodBlock::silence(n, self.channels);
            }
            2 | 1 => {
                return DemodBlock::silence(n, self.channels);
            }
            0 => {
                self.stats.output_power = 0.0;
                self.stats.squelch_open = false;
                return DemodBlock::silence(n, self.channels);
            }
            _ => {}
        }
        if self.snr_squelch || self.pll_enabled {
            if snr < self.squelch_close_threshold {
                self.squelch_open = false;
            } else if !self.squelch_open && snr > self.squelch_open_threshold {
                self.squelch_open = true;
                self.am_dc = 0.0;
            }
        } else {
            self.squelch_open = true;
        }
        self.stats.squelch_open = self.squelch_open;
        if output_power == 0.0 || !self.squelch_open {
            return DemodBlock::silence(n, self.channels);
        }
        DemodBlock {
            samples: output,
            channels: self.channels,
            silent: false,
        }
    }

    fn pll_lock(&self) -> bool {
        self.stats.pll_lock
    }
    fn set_pll_lock(&mut self, v: bool) {
        self.stats.pll_lock = v;
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn set_gain_db(&mut self, db: f32) {
        self.gain = dB2power(db / 20.0);
        self.gain_state = self.gain as f64;
    }

    pub fn gain_db(&self) -> f32 {
        power2dB(self.gain_state as f32) / 2.0
    }

    pub fn set_shift(&mut self, hz: f64) {
        self.shift = hz;
        self.shift_increment = set_nco(-hz / self.fs as f64);
    }

    /// Current AGC gain as a linear amplitude ratio.
    pub fn gain(&self) -> f32 {
        self.gain_state as f32
    }
}

fn energy_slice(buf: &[Complex32]) -> f32 {
    buf.iter().map(|z| z.norm_sqr()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;

    fn cfg() -> ChannelConfig {
        ChannelConfig {
            demod: DemodType::Linear,
            samprate: 12000,
            channels: 1,
            agc: false,
            gain: 1.0,
            headroom: 1.0,
            envelope: false,
            pll: false,
            ..Default::default()
        }
    }

    #[test]
    fn ssb_passes_tone() {
        let mut d = LinearDemod::new(&cfg(), 0.02);
        let fs = 12000.0f32;
        let block: Vec<Complex32> = (0..240)
            .map(|i| {
                let a = std::f32::consts::TAU * 1000.0 * i as f32 / fs;
                Complex32::new(a.cos(), 0.0)
            })
            .collect();
        let out = d.process(&block, 0.0);
        assert_eq!(out.samples.len(), 240);
        assert!(out.samples.iter().any(|x| x.abs() > 0.1));
    }

    #[test]
    fn envelope_detects_am() {
        let mut c = cfg();
        c.envelope = true;
        c.dc_cut = 100.0;
        let mut d = LinearDemod::new(&c, 0.02);
        let fs = 12000.0f32;
        let block: Vec<Complex32> = (0..240)
            .map(|i| {
                let a = std::f32::consts::TAU * 1000.0 * i as f32 / fs;
                let carrier = Complex32::new(a.cos(), a.sin());
                carrier * (1.0 + 0.5 * (std::f32::consts::TAU * 100.0 * i as f32 / fs).cos())
            })
            .collect();
        let out = d.process(&block, 0.0);
        assert!(out.samples.iter().map(|x| x.abs()).fold(0.0, f32::max) > 0.1);
    }
}
