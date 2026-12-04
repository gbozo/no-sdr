//! Wideband FM stereo demodulator with pilot recovery, de-emphasis and an
//! optional RDS decoder (`wfm.c`, `rdsd.c`).

use num_complex::Complex32;

use super::rds::RdsDecoder;
use super::{DemodBlock, DemodStats};
use crate::dsp::iir::Iir;
use crate::dsp::pll::Pll;
use crate::modes::{ChannelConfig, WFM_OUTPUT_SAMPRATE};
use crate::util::cargpif;

const PILOT_HZ: f32 = 19_000.0;
const RDS_HZ: f32 = 57_000.0;

/// One-pole complex lowpass.
#[derive(Debug, Clone, Copy)]
struct ComplexLp {
    state: Complex32,
    alpha: f32,
}

impl ComplexLp {
    fn new(alpha: f32) -> Self {
        Self {
            state: Complex32::new(0.0, 0.0),
            alpha,
        }
    }
    #[inline]
    fn apply(&mut self, x: Complex32) -> Complex32 {
        self.state += (x - self.state) * self.alpha;
        self.state
    }
    fn reset(&mut self) {
        self.state = Complex32::new(0.0, 0.0);
    }
}

pub struct WfmDemod {
    fs_in: u32,
    fs_out: u32,
    decim: usize,
    headroom: f32,
    deemph_rate: f32,
    deemph_gain: f32,
    deemph_l: f32,
    deemph_r: f32,
    previous: Complex32,
    pilot_pll: Pll,
    pilot_lp: ComplexLp,
    pilot_amp: f32,
    audio_lp_i: ComplexLp,
    audio_lp_q: ComplexLp,
    audio_lr_l: Iir,
    audio_lr_r: Iir,
    acc_l: f32,
    acc_r: f32,
    acc_count: usize,
    mute: bool,
    rds: Option<RdsDecoder>,
    rds_lp: ComplexLp,
    stats: DemodStats,
}

impl WfmDemod {
    pub fn new(cfg: &ChannelConfig, _blocktime: f64) -> Self {
        let fs_in = cfg.samprate.max(200_000);
        let fs_out = WFM_OUTPUT_SAMPRATE;
        let decim = ((fs_in as f64 / fs_out as f64).round() as usize).max(1);
        let pilot_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 1500.0 / fs_in as f32).exp();
        let audio_alpha = 1.0 - (-2.0 * std::f32::consts::PI * 15_000.0 / fs_in as f32).exp();
        let mut pll = Pll::new();
        pll.u = PILOT_HZ / fs_in as f32;
        pll.set_params(100.0 / fs_in as f32, std::f32::consts::FRAC_1_SQRT_2);
        pll.set_limits(-200.0 / fs_in as f32, 200.0 / fs_in as f32);
        Self {
            fs_in,
            fs_out,
            decim,
            headroom: cfg.headroom,
            deemph_rate: cfg.deemph_rate(fs_in),
            deemph_gain: cfg.deemph_gain,
            deemph_l: 0.0,
            deemph_r: 0.0,
            previous: Complex32::new(0.0, 0.0),
            pilot_pll: pll,
            pilot_lp: ComplexLp::new(pilot_alpha),
            pilot_amp: 0.0,
            audio_lp_i: ComplexLp::new(audio_alpha),
            audio_lp_q: ComplexLp::new(audio_alpha),
            audio_lr_l: Iir::lowpass(15_000.0 / fs_in as f32),
            audio_lr_r: Iir::lowpass(15_000.0 / fs_in as f32),
            acc_l: 0.0,
            acc_r: 0.0,
            acc_count: 0,
            mute: false,
            rds: Some(RdsDecoder::new(fs_in as f32)),
            rds_lp: ComplexLp::new(
                1.0 - (-2.0 * std::f32::consts::PI * 2400.0 / fs_in as f32).exp(),
            ),
            stats: DemodStats::default(),
        }
    }

    pub fn reset(&mut self) {
        self.previous = Complex32::new(0.0, 0.0);
        self.deemph_l = 0.0;
        self.deemph_r = 0.0;
        self.pilot_lp.reset();
        self.audio_lp_i.reset();
        self.audio_lp_q.reset();
        self.pilot_amp = 0.0;
        if let Some(r) = &mut self.rds {
            r.reset();
        }
    }

    pub fn process(&mut self, baseband: &[Complex32], n0: f32) -> DemodBlock {
        let n = baseband.len();
        if n == 0 {
            return DemodBlock::silence(0, 2);
        }
        let inv_n = 1.0 / n as f32;
        self.stats.n0 = n0;
        self.stats.bb_power = baseband.iter().map(|z| z.norm_sqr()).sum::<f32>() * inv_n;
        let out_capacity = (n / self.decim + 1) * 2;
        let mut out = Vec::with_capacity(out_capacity);
        let mut energy = 0.0f32;
        let mut peak = 0.0f32;
        let mut foffset_sum = 0.0f32;

        for &s in baseband {
            // FM discriminator: phase difference in cycles.
            let z = s * self.previous.conj();
            let phase = cargpif(z);
            self.previous = s;
            foffset_sum += phase;
            // MPX signal, scaled so ±1 corresponds to ±deviation.
            let mpx = phase * self.fs_in as f32;

            // Pilot recovery: mix 19 kHz to DC and lock a PLL to it.
            let pilot_mix = mpx * self.pilot_pll.phasor().conj();
            let pilot_lp = self.pilot_lp.apply(pilot_mix);
            let err = cargpif(pilot_lp);
            self.pilot_pll.run(err);
            let pilot = self.pilot_pll.phasor();
            let amp = pilot_lp.norm();
            self.pilot_amp += 0.0005 * (amp - self.pilot_amp);

            // L+R: lowpass the MPX.
            let lr_sum = self.audio_lp_i.apply(Complex32::new(mpx, 0.0)).re;
            // L-R: synchronous detection at 38 kHz (twice the pilot phase).
            let sc = pilot * pilot;
            let lr_diff_complex = self
                .audio_lp_q
                .apply(Complex32::new(mpx * sc.conj().re, mpx * sc.conj().im));
            let pilot_ref = self.pilot_amp.max(1e-3);
            let lr_diff = 2.0 * lr_diff_complex.re / pilot_ref;

            let (mut left, mut right) = if self.pilot_amp < 0.01 * 75_000.0 {
                (lr_sum, lr_sum)
            } else {
                (lr_sum + lr_diff, lr_sum - lr_diff)
            };

            // De-emphasis.
            if self.deemph_rate != 1.0 {
                let r = self.deemph_rate;
                let g = self.deemph_gain;
                self.deemph_l += r * (g * left - self.deemph_l);
                self.deemph_r += r * (g * right - self.deemph_r);
                left = self.deemph_l;
                right = self.deemph_r;
            }

            // Anti-alias before decimation.
            left = self.audio_lr_l.apply(left);
            right = self.audio_lr_r.apply(right);

            self.acc_l += left;
            self.acc_r += right;
            self.acc_count += 1;
            if self.acc_count >= self.decim {
                let l = self.acc_l / self.decim as f32 * self.headroom;
                let r = self.acc_r / self.decim as f32 * self.headroom;
                self.acc_l = 0.0;
                self.acc_r = 0.0;
                self.acc_count = 0;
                out.push(l.clamp(-1.0, 1.0));
                out.push(r.clamp(-1.0, 1.0));
                energy += l * l + r * r;
                peak = peak.max(l.abs()).max(r.abs());
            }

            // RDS subcarrier at 57 kHz = 3 * pilot.  The cubed pilot is an
            // exact coherent reference, avoiding a second PLL.
            if let Some(rds) = &mut self.rds {
                rds.process(mpx, pilot * pilot * pilot);
            }
        }

        let frames = out.len() / 2;
        self.stats.output_power = if frames > 0 {
            energy / frames as f32
        } else {
            0.0
        };
        self.stats.output_samples = self.stats.output_samples.wrapping_add(frames as u64);
        self.stats.foffset = foffset_sum / n as f32 * self.fs_in as f32;
        self.stats.fm_snr = if n0 > 0.0 {
            (self.stats.bb_power / (n0 * 200_000.0) - 1.0).max(0.0)
        } else {
            f32::INFINITY
        };
        self.stats.squelch_open = !self.mute;
        let _ = peak;
        DemodBlock {
            samples: out,
            channels: 2,
            silent: false,
        }
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn rds(&mut self) -> Option<&mut RdsDecoder> {
        self.rds.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;

    #[test]
    fn stereo_pilot_matrix() {
        let cfg = ChannelConfig {
            demod: DemodType::Wfm,
            samprate: 384_000,
            ..Default::default()
        };
        let mut d = WfmDemod::new(&cfg, 0.02);
        // Generate MPX = pilot + (L+R) with L=R=0.2 tone.
        let fs = 384_000.0f32;
        let mut phase = 0.0f32;
        let block: Vec<Complex32> = (0..3840)
            .map(|i| {
                let t = i as f32 / fs;
                let audio = 0.2 * (std::f32::consts::TAU * 440.0 * t).sin();
                let pilot = 0.09 * (std::f32::consts::TAU * 19_000.0 * t).sin();
                let dev = (audio + pilot) * 75_000.0;
                phase = (phase + dev / fs).rem_euclid(1.0);
                let a = phase * std::f32::consts::TAU;
                Complex32::new(a.cos(), a.sin())
            })
            .collect();
        let out = d.process(&block, 0.0);
        assert!(!out.samples.is_empty());
    }
}
