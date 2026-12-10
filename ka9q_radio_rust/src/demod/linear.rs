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

    /// Update live parameters in place (gain, squelch, AGC, PLL, filter
    /// bandwidth, tone/de-emphasis).  C applies these to `chan->*` fields
    /// while the channel keeps running; only structural changes rebuild the
    /// demodulator.
    pub fn apply_config(&mut self, cfg: &ChannelConfig) {
        // A 0->1 PLL enable starts acquisition from a fresh detector, just
        // like a rebuilt demodulator would.
        if cfg.pll && !self.pll_enabled {
            self.pll = Pll::new();
            self.lock_count = 0;
            self.set_pll_lock(false);
            self.stats.pll_rotations = 0;
        } else if !cfg.pll && self.pll_enabled {
            self.lock_count = -self.lock_limit;
            self.set_pll_lock(false);
        }
        self.envelope = cfg.envelope;
        self.agc = cfg.agc;
        self.pll_enabled = cfg.pll;
        self.square = cfg.square;
        self.bw = (cfg.high - cfg.low).abs().max(1.0);
        self.headroom = cfg.headroom;
        self.threshold = cfg.threshold;
        self.recovery = cfg.recovery_rate;
        self.hangtime = cfg.hangtime;
        self.gain = cfg.gain;
        // With AGC off the configured gain is the running gain; a rebuild
        // would restart the ramp from it, so do the same here.
        if !cfg.agc {
            self.gain_state = cfg.gain as f64;
        }
        if cfg.shift != self.shift {
            self.set_shift(cfg.shift);
        }
        self.pll_bw = cfg.pll_bw.max(0.0);
        self.squelch_open_threshold = cfg.squelch_open;
        self.squelch_close_threshold = cfg.squelch_close;
        self.squelch_tail = cfg.squelch_tail;
        self.snr_squelch = cfg.snr_squelch;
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
            // C leaves this NaN when there is no quadrature component at all
            // (`noise == 0`), which makes both lock comparisons false.
            self.stats.pll_snr = if noise_power > 0.0 {
                (signal_power / noise_power - 1.0).max(0.0)
            } else {
                f32::NAN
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
                        // C resets only the reported rotation count, not the
                        // PLL's internal wrap counter.
                        self.stats.pll_rotations = 0;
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

        // AGC, operating on the block (`linear.c` lines 125-176).
        let mut gain_change = 1.0f64;
        if self.agc {
            let bn = (self.bw * n0.max(0.0)).sqrt(); // noise amplitude
            let ampl = self.stats.bb_power.max(0.0).sqrt();
            self.agc_update(&buf, n, bn, ampl, &mut gain_change);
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
            // C: `s = gain * M_SQRT1_2 * (I + j*envelope)` for stereo
            // "I on left, envelope on right" mode.
            let mut gain = self.gain_state;
            for z in &buf {
                let i = (gain as f32) * std::f32::consts::FRAC_1_SQRT_2 * z.re;
                let mut q = (gain as f32) * std::f32::consts::FRAC_1_SQRT_2 * z.norm();
                gain *= gain_change;
                output_power += i * i + q * q;
                if self.dc_alpha != 0.0 {
                    self.am_dc += self.dc_alpha * (q - self.am_dc);
                    q -= self.am_dc;
                }
                output.push(i);
                output.push(q);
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
                // C: `chan->response_needed = true` (report the close) then
                // falls through to the shared `send_output(NULL,N,false)`.
                self.stats.output_power = 0.0;
                let mut block = DemodBlock::flush(self.channels);
                block.response_needed = true;
                return block;
            }
            2 | 1 => {
                // C only clears output.power in case 3; cases 2 and 1 fall
                // straight into the flush call.
                return DemodBlock::flush(self.channels);
            }
            0 => {
                self.stats.output_power = 0.0;
                self.stats.squelch_open = false;
                // `send_output(chan,NULL,N,true)`: keep track of timestamps
                // and mute state without emitting a packet.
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
        DemodBlock::audio(output, self.channels)
    }

    /// Block AGC, structured like `linear.c` lines 125-176.
    ///
    /// The target gain is `headroom/ampl`, limited by the noise gain
    /// (`threshold*headroom/bn`) and by the recovery rate
    /// (`gain * recovery^(N/fs)`), then applied as a per-sample exponential
    /// ramp.  A 2 ms sub-block peak more than 3 dB above headroom bypasses the
    /// ramp and clamps the gain immediately.
    fn agc_update(
        &mut self,
        buf: &[Complex32],
        n: usize,
        bn: f32,
        ampl: f32,
        gain_change: &mut f64,
    ) {
        let mut peak_level = 0.0f32;
        let slice = ((n as f64 * 0.002 / self.blocktime.max(1e-6)) as usize).max(1);
        let mut i = 0;
        while i + slice < n {
            let e = energy_slice(&buf[i..i + slice]);
            if e > peak_level {
                peak_level = e;
            }
            i += slice;
        }
        peak_level = (peak_level / slice as f32).sqrt();
        let mut newgain = 0.0f32;
        let sqrt2_headroom = std::f32::consts::SQRT_2 * self.headroom;
        if peak_level * self.gain_state as f32 > sqrt2_headroom {
            // Peak is more than 3 dB above headroom: clamp immediately, and
            // hold the gain for 80 ms.
            self.gain_state = (sqrt2_headroom / peak_level.max(1e-30)) as f64;
            *gain_change = 1.0;
            self.hangcount = (0.08 * self.fs as f64).round() as i64;
        } else {
            newgain = self.headroom / ampl.max(1e-30);
        }
        let noise_gain_limit = self.threshold * self.headroom / bn.max(1e-30);
        if newgain > noise_gain_limit {
            newgain = noise_gain_limit; // keep the noise floor under threshold
        } else if (newgain as f64) < self.gain_state {
            // Restart the hang timer on a gain reduction caused by signal (not noise).
            self.hangcount = (self.hangtime * self.fs as f32).round() as i64;
        }
        let gain_rate_limit =
            self.gain_state * (self.recovery as f64).powf(n as f64 / self.fs as f64);
        if newgain as f64 > gain_rate_limit {
            newgain = gain_rate_limit as f32;
        }
        if newgain > 0.0 {
            *gain_change = (newgain as f64 / self.gain_state).powf(1.0 / n as f64);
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

    fn tone_block(n: usize, fs: f32, amp: f32, freq: f32, phase: f32) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let a = phase + std::f32::consts::TAU * freq * i as f32 / fs;
                Complex32::new(a.cos(), a.sin()) * amp
            })
            .collect()
    }

    fn agc_cfg() -> ChannelConfig {
        ChannelConfig {
            demod: DemodType::Linear,
            samprate: 12000,
            channels: 1,
            agc: true,
            gain: 1.0,
            headroom: crate::util::dB2voltage(-15.0),
            threshold: crate::util::dB2voltage(-15.0),
            recovery_rate: crate::util::dB2voltage(20.0),
            hangtime: 1.1,
            low: -5000.0,
            high: 5000.0,
            envelope: false,
            pll: false,
            ..Default::default()
        }
    }

    /// C's AGC target is `headroom/ampl`, limited only by the noise gain and
    /// the recovery rate.  A weak, constant tone must therefore settle at
    /// -15 dBFS (headroom), not run away to full scale.
    #[test]
    fn agc_settles_at_headroom() {
        let c = agc_cfg();
        let mut d = LinearDemod::new(&c, 0.02);
        let block = tone_block(240, 12000.0, 1e-3, 1000.0, 0.0);
        for _ in 0..400 {
            d.process(&block, 0.0);
        }
        let st = d.stats();
        // Mono output power is doubled (0 dBFS = unit peak), so the amplitude
        // that saturates the DAC is headroom.
        let amp = st.output_power.sqrt();
        assert!(
            (amp / c.headroom - 1.0).abs() < 0.2,
            "amp={amp} headroom={}",
            c.headroom
        );
        assert!(d.gain() > 100.0, "gain={}", d.gain());
    }

    /// The gain may rise by at most `recovery_rate^(N/fs)` per block
    /// (20 dB/s by default, i.e. 0.4 dB per 20 ms block).
    #[test]
    fn agc_recovery_is_rate_limited() {
        let mut c = agc_cfg();
        c.recovery_rate = crate::util::dB2voltage(20.0); // 10x = 20 dB/s
        let mut d = LinearDemod::new(&c, 0.02);
        let block = tone_block(240, 12000.0, 1e-6, 1000.0, 0.0);
        d.process(&block, 0.0);
        let gain = d.gain();
        let expected = (10.0f32).powf(240.0 / 12000.0);
        assert!(gain <= expected * 1.01, "gain={gain} expected<={expected}");
        assert!(gain > 1.0, "gain={gain}");
    }

    /// The hang timer is informational only in `linear.c`: recovery resumes on
    /// the very next block after a gain reduction, it does not wait hangtime.
    #[test]
    fn agc_recovers_immediately_after_loud_block() {
        let c = agc_cfg();
        let mut d = LinearDemod::new(&c, 0.02);
        let loud = tone_block(240, 12000.0, 1.0, 1000.0, 0.0);
        let quiet = tone_block(240, 12000.0, 1e-3, 1000.0, 0.0);
        for _ in 0..3 {
            d.process(&loud, 0.0);
        }
        let g0 = d.gain();
        assert!(g0 < 1.0, "loud block should cut the gain, gain={g0}");
        d.process(&quiet, 0.0);
        let g1 = d.gain();
        // 240 samples at 20 dB/s is 4.7%, not a 1.1 s hang.
        assert!(g1 > g0 * 1.02, "g0={g0} g1={g1}");
    }

    /// Weak signal plus strong noise: the gain is capped at
    /// `threshold*headroom/bn` so the noise floor never fills the output.
    #[test]
    fn agc_noise_gain_limit() {
        let c = agc_cfg();
        let mut d = LinearDemod::new(&c, 0.02);
        let n0 = 1e-4f32; // bn = sqrt(10000 * 1e-4) = 1.0
        let block = tone_block(240, 12000.0, 1e-3, 1000.0, 0.0);
        for _ in 0..200 {
            d.process(&block, n0);
        }
        let limit = c.threshold * c.headroom / 1.0;
        assert!(
            (d.gain() / limit - 1.0).abs() < 0.05,
            "gain={} limit={limit}",
            d.gain()
        );
        let amp = d.stats().output_power.sqrt();
        assert!(amp < c.headroom, "amp={amp}");
    }

    /// Stereo envelope mode scales *both* channels by 1/sqrt(2) (C:
    /// `s = gain * M_SQRT1_2 * (I + j*envelope)`).
    #[test]
    fn stereo_envelope_channel_scaling() {
        let mut c = cfg();
        c.channels = 2;
        c.envelope = true;
        c.agc = false;
        let mut d = LinearDemod::new(&c, 0.02);
        let amp = 1.5f32;
        // Constant phase so I == envelope.
        let block: Vec<Complex32> = (0..64).map(|_| Complex32::new(amp, 0.0)).collect();
        let out = d.process(&block, 0.0);
        assert_eq!(out.channels, 2);
        let expect = amp * std::f32::consts::FRAC_1_SQRT_2;
        for pair in out.samples.chunks(2) {
            assert!(
                (pair[0] - expect).abs() < 1e-4,
                "I={} expect {expect}",
                pair[0]
            );
            assert!(
                (pair[1] - expect).abs() < 1e-4,
                "Q={} expect {expect}",
                pair[1]
            );
        }
    }

    /// The PLL reports NaN SNR when there is no quadrature component (C sets
    /// `chan->pll.snr = NAN`), and that must not lock the loop.
    #[test]
    fn pll_snr_is_nan_without_quadrature() {
        let mut c = cfg();
        c.pll = true;
        c.pll_bw = 10.0;
        c.squelch_open = 6.3;
        c.squelch_close = 4.0;
        let mut d = LinearDemod::new(&c, 0.02);
        let block: Vec<Complex32> = (0..240).map(|_| Complex32::new(1.0, 0.0)).collect();
        for _ in 0..10 {
            d.process(&block, 0.0);
        }
        assert!(d.stats().pll_snr.is_nan());
    }

    fn squelch_cfg(tail: i32) -> ChannelConfig {
        let mut c = cfg();
        c.snr_squelch = true;
        c.squelch_open = 2.0;
        c.squelch_close = 1.0;
        c.squelch_tail = tail;
        c.low = -5000.0;
        c.high = 5000.0;
        c
    }

    /// `linear.c` sends three zero-data, non-muted frames on the way down
    /// (`case 3/2/1: send_output(chan,NULL,N,false)`), then one muted frame
    /// that keeps the timestamp (`case 0`).  No silence() block may be used
    /// for the tail: those would advance the RTP clock once per block.
    #[test]
    fn squelch_tail_flushes_zero_data_frames() {
        let c = squelch_cfg(0);
        let mut d = LinearDemod::new(&c, 0.02);
        let loud = tone_block(240, 12000.0, 20.0, 1000.0, 0.0);
        let quiet = tone_block(240, 12000.0, 1e-3, 1000.0, 0.0);
        let n0 = 1e-3;

        let open = d.process(&loud, n0);
        assert!(!open.silent && !open.flush && !open.is_empty());

        // tail = 0 -> squelch_state_max = 4, so the first quiet block drops to
        // 3 and the close sequence runs 3, 2, 1, 0.
        let mut flushes = 0;
        let mut responses = 0;
        for _ in 0..3 {
            let b = d.process(&quiet, n0);
            assert!(b.flush, "tail block must flush, not mute");
            assert!(!b.silent, "tail blocks are not muted");
            assert!(b.is_empty(), "tail blocks carry no samples");
            if b.response_needed {
                // C clears output.power in case 3 only.
                assert_eq!(d.stats().output_power, 0.0);
                responses += 1;
            }
            flushes += 1;
        }
        assert_eq!(flushes, 3);
        // Only `case 3` forces a status update.
        assert_eq!(responses, 1);

        // State 0: muted frame, zero data but a full block for the clock.
        let closed = d.process(&quiet, n0);
        assert!(closed.silent && !closed.flush);
        assert_eq!(closed.samples.len(), 240);
        assert!(closed.samples.iter().all(|x| *x == 0.0));
    }

    /// Blocks counted as `squelch.tail` still go through the normal path:
    /// because the SNR has already fallen below the close threshold the linear
    /// demod mutes them (zero data, timestamp advances), exactly like C's
    /// `mute = ... || !squelch_open` check.  Only the four-state close
    /// sequence below that uses the non-muted flush.
    #[test]
    fn squelch_tail_blocks_mute_before_flushing() {
        let c = squelch_cfg(2);
        let mut d = LinearDemod::new(&c, 0.02);
        let loud = tone_block(240, 12000.0, 20.0, 1000.0, 0.0);
        let quiet = tone_block(240, 12000.0, 1e-3, 1000.0, 0.0);
        let n0 = 1e-3;
        d.process(&loud, n0);

        // max_state = 6: states 5 and 4 are the tail, muted with a full block
        // so the RTP clock keeps its cadence.
        for _ in 0..2 {
            let b = d.process(&quiet, n0);
            assert!(!b.flush, "tail block is not a flush");
            assert!(b.silent, "tail block is muted");
            assert_eq!(b.samples.len(), 240);
        }
        // Then 3, 2, 1 flush with no samples and no timestamp movement.
        for _ in 0..3 {
            let b = d.process(&quiet, n0);
            assert!(b.flush && b.is_empty());
            assert!(!b.silent);
        }
        assert!(d.process(&quiet, n0).silent);
    }
}
