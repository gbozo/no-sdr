//! Wideband FM stereo demodulator with pilot recovery, de-emphasis and an
//! optional RDS decoder (`wfm.c`, `rdsd.c`).
//!
//! The downconverter delivers a 256 kHz complex baseband (the C
//! `Composite_samprate`).  This demodulator runs the same secondary
//! fast-convolution filter bank as `wfm.c`: the discriminator output (MPX) is
//! filtered by independent output filters that decimate to 48 kHz — one for
//! the L+R mono component, one for the 19 kHz pilot, one for the 38 kHz L-R
//! subcarrier, and one for the 57 kHz RDS subcarrier.

use num_complex::Complex32;

use super::rds::{RdsData, RdsDecoder};
use super::{DemodBlock, DemodStats};
use crate::dsp::filter::{FilterInput, FilterOutput, InputFrame, InputSpec};
use crate::modes::{ChannelConfig, WFM_OUTPUT_SAMPRATE};
use crate::util::cargpif;

const PILOT_HZ: f64 = 19_000.0;
const SUB_CARRIER_HZ: f64 = 38_000.0;
const RDS_HZ: f64 = 57_000.0;
const LOW_CUT: f32 = 50.0;
const HIGH_CUT: f32 = 15_000.0;
const PILOT_BW: f32 = 50.0;
// rdsd.c uses a 2 kHz-wide subcarrier filter (RDS occupies +/-2.4 kHz but
// the C receiver's skirts are set at +/-1 kHz).
const RDS_BW: f32 = 2_000.0;

/// One output filter plus its fixed fine-tuning values.
struct WfmFilter {
    filter: FilterOutput,
    shift: i32,
    fine: f64,
}

impl WfmFilter {
    fn new(
        spec: InputSpec,
        audio_len: usize,
        rate: f64,
        low: f32,
        high: f32,
        beta: f32,
        real_output: bool,
    ) -> Self {
        let out_points = spec.output_points(audio_len).unwrap_or_else(|| {
            ((audio_len as f64 * spec.points as f64 / spec.block_len as f64).round() as usize)
                .max(1)
        });
        let mut filter = FilterOutput::with_len(spec, audio_len, out_points, rate);
        // `wfm.c` creates the L+R (mono) filter with REAL output, so its
        // passband is folded onto positive frequencies and the c2r mirror
        // reconstructs both sidebands.  The pilot, L-R and RDS filters stay
        // complex because they need baseband fine tuning / quadrature.
        filter.set_output_real(real_output);
        filter.set_filter(low, high, beta);
        Self {
            filter,
            shift: 0,
            fine: 0.0,
        }
    }

    fn set_tuning(&mut self, shift: i32, fine: f64) {
        self.shift = shift;
        self.fine = fine;
        self.filter.set_tuning(shift, fine);
    }

    fn process(&mut self, frame: &InputFrame, out: &mut Vec<Complex32>) {
        self.filter.process_into(frame, out);
    }

    /// Re-apply the Kaiser window to the existing passband (in-place
    /// `kaiser-beta` change).
    fn set_kaiser_beta(&mut self, beta: f32) {
        self.filter
            .set_filter(self.filter.low, self.filter.high, beta);
    }
}

pub struct WfmDemod {
    fs_in: u32,
    audio_rate: u32,
    bw: f32,
    output_gain: f32,
    foffset_alpha: f32,
    audio_len: usize,
    squelch_open: f32,
    squelch_close: f32,
    squelch_tail: i32,
    squelch_state: i32,
    deemph_rate: f32,
    deemph_gain: f32,
    deemph_l: f32,
    deemph_r: f32,
    previous: Complex32,
    composite: FilterInput,
    mono: WfmFilter,
    pilot: WfmFilter,
    lminusr: WfmFilter,
    rds_filter: WfmFilter,
    rds: Option<RdsDecoder>,
    stereo_enable: bool,
    /// Last output channel count, used for squelch-close silence blocks.
    squelch_channels: u8,
    stats: DemodStats,
}

impl WfmDemod {
    pub fn new(cfg: &ChannelConfig, blocktime: f64, input_rate: u32) -> Self {
        let fs_in = input_rate.max(200_000);
        let audio_rate = WFM_OUTPUT_SAMPRATE;
        let composite_len = ((fs_in as f64 * blocktime).round() as usize).max(8);
        let audio_len = ((audio_rate as f64 * blocktime).round() as usize).max(8);
        // 2:1 overlap, exactly like wfm.c (composite_M = composite_L + 1).
        let mut composite = FilterInput::new(composite_len, fs_in as f64, 2);
        // wfm.c creates this intermediate filter bank with REAL input; the
        // discriminator output is a real signal carried as I + j0 here.
        composite.set_real_input(true);
        let spec = composite.spec();
        let fs = fs_in as f64;
        let audio = audio_rate as f64;
        let beta = cfg.kaiser_beta;
        let mono = WfmFilter::new(spec, audio_len, audio, LOW_CUT, HIGH_CUT, beta, true);
        let mut pilot = WfmFilter::new(spec, audio_len, audio, -PILOT_BW, PILOT_BW, beta, false);
        let mut lminusr = WfmFilter::new(spec, audio_len, audio, -HIGH_CUT, HIGH_CUT, beta, false);
        let mut rds_filter = WfmFilter::new(spec, audio_len, audio, -RDS_BW, RDS_BW, beta, false);
        // Bin shift is computed on the composite input; the residual (Hz) is
        // applied by the output filter at the 48 kHz audio rate, exactly as in
        // downconvert().
        for (f, hz) in [
            (&mut pilot, PILOT_HZ),
            (&mut lminusr, SUB_CARRIER_HZ),
            (&mut rds_filter, RDS_HZ),
        ] {
            if let Some((shift, fine)) = FilterOutput::compute_tuning(spec.points, fs, hz) {
                f.set_tuning(shift, fine);
            }
        }
        let bw = (cfg.high - cfg.low).abs().max(1.0);
        // C: output.gain = 2 * headroom * Composite_samprate / |max_IF-min_IF|.
        // The discriminator output is in cycles/sample, so the audio filters
        // and this gain stay in the same units as wfm.c.
        let output_gain = 2.0 * cfg.headroom * fs_in as f32 / bw;
        let mut rds = Some(RdsDecoder::new(audio as f32));
        if let Some(r) = &mut rds {
            r.set_tuned_frequency_mhz(Some((cfg.freq / 1e6) as f32));
        }
        Self {
            fs_in,
            audio_rate,
            bw,
            output_gain,
            foffset_alpha: 1.0 - (-(blocktime as f32) / 1.0).exp(),
            audio_len,
            squelch_open: cfg.squelch_open,
            squelch_close: cfg.squelch_close,
            squelch_tail: cfg.squelch_tail,
            squelch_state: 0,
            deemph_rate: cfg.deemph_rate(audio_rate),
            deemph_gain: cfg.deemph_gain,
            deemph_l: 0.0,
            deemph_r: 0.0,
            previous: Complex32::new(0.0, 0.0),
            composite,
            mono,
            pilot,
            lminusr,
            rds_filter,
            rds,
            stereo_enable: cfg.channels != 1,
            squelch_channels: if cfg.channels == 1 { 1 } else { 2 },
            stats: DemodStats::default(),
        }
    }

    pub fn reset(&mut self) {
        self.previous = Complex32::new(0.0, 0.0);
        self.deemph_l = 0.0;
        self.deemph_r = 0.0;
        self.squelch_state = 0;
        self.composite.reset();
        if let Some(r) = &mut self.rds {
            r.reset();
        }
    }

    /// Update live parameters in place: squelch, de-emphasis, output gain and
    /// the filter-bank Kaiser beta.  Channel-count changes still rebuild the
    /// runtime because they change the payload/encoder layout.
    pub fn apply_config(&mut self, cfg: &ChannelConfig) {
        self.bw = (cfg.high - cfg.low).abs().max(1.0);
        self.output_gain = 2.0 * cfg.headroom * self.fs_in as f32 / self.bw;
        self.squelch_open = cfg.squelch_open;
        self.squelch_close = cfg.squelch_close;
        self.squelch_tail = cfg.squelch_tail;
        self.deemph_rate = cfg.deemph_rate(self.audio_rate);
        self.deemph_gain = cfg.deemph_gain;
        self.stereo_enable = cfg.channels != 1;
        self.squelch_channels = if cfg.channels == 1 { 1 } else { 2 };
        for f in [
            &mut self.mono,
            &mut self.pilot,
            &mut self.lminusr,
            &mut self.rds_filter,
        ] {
            f.set_kaiser_beta(cfg.kaiser_beta);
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
        let snr = if n0 > 0.0 {
            (self.stats.bb_power / (n0 * self.bw) - 1.0).max(0.0)
        } else {
            f32::INFINITY
        };
        self.stats.fm_snr = snr;
        // Power squelch with the same hysteresis/tail sequencer as wfm.c.
        let max_state = self.squelch_tail + 1;
        if snr >= self.squelch_open || (self.squelch_state > 0 && snr >= self.squelch_close) {
            self.squelch_state = max_state;
        } else if self.squelch_state > 0 {
            self.squelch_state -= 1;
        } else {
            self.squelch_state = 0;
        }
        if self.squelch_state == 0 {
            self.stats.output_power = 0.0;
            self.stats.gain = self.output_gain;
            self.stats.squelch_open = false;
            self.stats.output_channels = self.squelch_channels;
            return DemodBlock::silence(self.audio_len, self.squelch_channels);
        }
        self.stats.squelch_open = true;

        // FM discriminator: phase difference in cycles, then scale to Hz.
        let mut mpx = Vec::with_capacity(n);
        let mut foffset_sum = 0.0f32;
        let mut peak_pos = 0.0f32;
        let mut peak_neg = 0.0f32;
        for &s in baseband {
            let z = s * self.previous.conj();
            let phase = cargpif(z);
            self.previous = s;
            foffset_sum += phase;
            peak_pos = peak_pos.max(phase);
            peak_neg = peak_neg.min(phase);
            // Stay in half-cycles/sample like wfm.c; the output gain below
            // converts to full-scale audio.
            mpx.push(Complex32::new(phase, 0.0));
        }
        // Average frequency offset: half-cycles/sample * fs / 2.
        let foffset = foffset_sum / n as f32 * self.fs_in as f32 * 0.5;
        self.stats.foffset += self.foffset_alpha * (foffset - self.stats.foffset);
        let hz_per_unit = self.fs_in as f32 * 0.5;
        let peak_pos = peak_pos * hz_per_unit - self.stats.foffset;
        let peak_neg = peak_neg * hz_per_unit - self.stats.foffset;
        self.stats.peak_deviation = peak_pos.max(-peak_neg);
        let frames = self.composite.push(&mpx);

        let mut out = Vec::with_capacity(frames.len() * self.audio_rate as usize / 50 * 2);
        let mut energy = 0.0f32;
        let mut out_frames = 0usize;
        let mut block_channels = if self.stereo_enable { 2 } else { 1 };
        let mut mono_buf = Vec::new();
        let mut pilot_buf = Vec::new();
        let mut lr_buf = Vec::new();
        let mut rds_buf = Vec::new();
        for frame in &frames {
            self.mono.process(frame, &mut mono_buf);
            self.pilot.process(frame, &mut pilot_buf);
            self.lminusr.process(frame, &mut lr_buf);
            self.rds_filter.process(frame, &mut rds_buf);
            let count = self.mono.filter.block_len.min(mono_buf.len());
            // wfm.c uses the average pilot power to decide mono vs stereo.
            let pilot_power = if self.stereo_enable && count > 0 {
                pilot_buf[..count].iter().map(|z| z.norm_sqr()).sum::<f32>() / count as f32
            } else {
                0.0
            };
            let stereo = self.stereo_enable && pilot_power > 1e-6;
            block_channels = if stereo { 2 } else { 1 };
            for i in 0..count {
                let p = pilot_buf.get(i).copied().unwrap_or_default();
                let pn = p.norm().max(1e-9);
                let pu = p / pn;
                let subc = pu * pu;
                // The RDS subcarrier is the third harmonic of the pilot
                // (19 kHz * 3 = 57 kHz).  Cubing the recovered pilot gives a
                // DC phasor that coherently demodulates the RDS filter output.
                let rds_ref = subc * pu;
                let lr = lr_buf.get(i).copied().unwrap_or_default();
                // C: 2 * imag(conj(subc) * lminusr)
                let lr_diff = 2.0 * (subc.conj() * lr).im;
                // The L+R filter is a REAL-output filter (`mono.output.r` in
                // wfm.c): its output is already real and carries the c2r
                // scaling, so take `.re` without any extra gain.
                let mono = mono_buf[i].re;
                let (mut left, mut right) = if stereo {
                    (mono + lr_diff, mono - lr_diff)
                } else {
                    (mono, mono)
                };
                if self.deemph_rate != 1.0 {
                    let r = self.deemph_rate;
                    let g = self.deemph_gain;
                    self.deemph_l += r * (g * left - self.deemph_l);
                    self.deemph_r += r * (g * right - self.deemph_r);
                    left = self.deemph_l;
                    right = self.deemph_r;
                }
                let lg = left * self.output_gain;
                let rg = right * self.output_gain;
                out.push(lg.clamp(-1.0, 1.0));
                if stereo {
                    out.push(rg.clamp(-1.0, 1.0));
                    energy += lg * lg + rg * rg;
                } else {
                    energy += lg * lg;
                }
                out_frames += 1;
                if let Some(rds) = &mut self.rds {
                    // The RDS filter has already mixed 57 kHz to DC.  Feed
                    // the full complex baseband and let the decoder mix it
                    // coherently with the cubed pilot; taking only the real
                    // part here throws away half the BPSK information and
                    // fails when the residual carrier phase is in quadrature.
                    rds.process_complex(rds_buf.get(i).copied().unwrap_or_default(), rds_ref);
                }
            }
        }

        self.stats.output_power = if out_frames > 0 {
            energy / (out_frames as f32 * block_channels as f32)
        } else {
            0.0
        };
        self.stats.gain = self.output_gain;
        self.stats.output_channels = block_channels;
        self.squelch_channels = block_channels;
        self.stats.output_samples = self.stats.output_samples.wrapping_add(out_frames as u64);
        // `stats.foffset` and `stats.fm_snr` were updated above.
        DemodBlock::audio(out, block_channels)
    }

    pub fn stats(&self) -> DemodStats {
        self.stats.clone()
    }

    pub fn rds(&mut self) -> Option<&mut RdsDecoder> {
        self.rds.as_mut()
    }

    /// Read-only view of the decoded RDS state, for status beacons.
    pub fn rds_data(&self) -> Option<&RdsData> {
        self.rds.as_ref().map(|r| r.data())
    }

    /// Update the tuned frequency used to classify RDS AF Method B pairs.
    pub fn set_tuned_frequency_hz(&mut self, hz: f64) {
        if let Some(r) = &mut self.rds {
            r.set_tuned_frequency_mhz(Some((hz / 1e6) as f32));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::ChannelConfig;
    use crate::status::DemodType;
    use std::f32::consts::TAU;

    fn rds_syndrome(mut block: u32) -> u16 {
        for i in (10..26).rev() {
            if block & (1 << i) != 0 {
                block ^= 0x5B9 << (i - 10);
            }
        }
        (block & 0x3ff) as u16
    }

    fn rds_block(info: u16, offset: u16) -> u32 {
        let raw = (info as u32) << 10;
        raw | (rds_syndrome(raw) ^ offset) as u32
    }

    /// A repeating 0A PS sequence, differentially and biphase encoded for the
    /// 57 kHz subcarrier.
    fn rds_symbols() -> Vec<f32> {
        const OFFSET_A: u16 = 0x0FC;
        const OFFSET_B: u16 = 0x198;
        const OFFSET_C: u16 = 0x168;
        const OFFSET_D: u16 = 0x1B4;
        let mut bits = Vec::new();
        for _ in 0..6 {
            for (segment, ps) in [b"TE", b"ST", b"FM", b"  "].iter().enumerate() {
                let b = (1u16 << 10) | (10u16 << 5) | segment as u16;
                let d = ((ps[0] as u16) << 8) | ps[1] as u16;
                for (info, offset) in [
                    (0x1234u16, OFFSET_A),
                    (b, OFFSET_B),
                    (0u16, OFFSET_C),
                    (d, OFFSET_D),
                ] {
                    let block = rds_block(info, offset);
                    for bit in (0..26).rev() {
                        bits.push(block >> bit & 1 != 0);
                    }
                }
            }
        }

        let mut prev = false;
        let mut symbols = Vec::with_capacity(bits.len() * 2);
        for bit in bits {
            let raw = bit ^ prev;
            prev = bit;
            symbols.push(if raw { 1.0 } else { -1.0 });
            symbols.push(if raw { -1.0 } else { 1.0 });
        }
        symbols
    }

    #[test]
    fn stereo_pilot_matrix() {
        let cfg = ChannelConfig {
            demod: DemodType::Wfm,
            samprate: 256_000,
            channels: 2,
            ..Default::default()
        };
        let mut d = WfmDemod::new(&cfg, 0.02, 256_000);
        // Generate MPX = pilot + (L+R) with L=R=0.2 tone.
        let fs = 256_000.0f32;
        let mut phase = 0.0f32;
        let block: Vec<Complex32> = (0..5120)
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
        // 5120 composite samples at 256 kHz = 20 ms; the filter bank must
        // decimate them to 960 stereo frames at 48 kHz.
        assert_eq!(out.samples.len(), 960 * 2);
    }

    #[test]
    fn rds_feed_uses_complex_baseband_and_pilot_cube() {
        let cfg = ChannelConfig {
            demod: DemodType::Wfm,
            samprate: 256_000,
            channels: 2,
            ..Default::default()
        };
        let mut d = WfmDemod::new(&cfg, 0.02, 256_000);
        let fs = 256_000.0f32;
        let symbols = rds_symbols();
        let pilot_phase = std::f32::consts::FRAC_PI_6;
        // Deliberately put the RDS carrier in quadrature to the pilot cube.
        // A real-only feed (or a unity carrier) cannot recover this.
        let rds_phase = 3.0 * pilot_phase + std::f32::consts::FRAC_PI_2;
        let total = (symbols.len() as f32 / 2375.0 * fs) as usize;
        let mut phase = 0.0f32;
        let mut sym_pos = 0.0f32;
        let mut block = Vec::with_capacity(5120);
        let mut consumed = 0usize;
        for n in 0..total {
            let t = n as f32 / fs;
            let symbol = symbols[(sym_pos as usize).min(symbols.len() - 1)];
            let pilot = 0.09 * (TAU * 19_000.0 * t + pilot_phase).cos();
            let rds = 0.03 * symbol * (TAU * 57_000.0 * t + rds_phase).cos();
            let dev = (pilot + rds) * 75_000.0;
            phase = (phase + dev / fs).rem_euclid(1.0);
            let a = phase * TAU;
            block.push(Complex32::new(a.cos(), a.sin()));
            sym_pos += 2375.0 / fs;
            if block.len() == 5120 {
                d.process(&block, 0.0);
                block.clear();
                consumed += 5120;
            }
        }
        assert!(consumed > 0);
        let rds = d.rds().expect("RDS decoder");
        let data = rds.data();
        assert!(data.synced, "RDS did not sync");
        assert_eq!(data.pi, 0x1234);
        assert_eq!(data.ps, "TESTFM");
        assert_eq!(data.pty, 10);
        // The status projection exposes the same decoded fields.
        let status = crate::status::RdsStatus::from_rds(d.rds_data().expect("RDS data"));
        assert_eq!(status.pi, 0x1234);
        assert_eq!(status.ps, "TESTFM");
        assert_eq!(status.pty, 10);
        assert!(status.synced);
    }

    /// The WFM L+R (mono) path is a REAL-output filter, like `mono.output.r`
    /// in wfm.c.  For a sinusoidal deviation of peak `df` the discriminator
    /// emits `2*df/fs` (half-cycles/sample), the real filter applies its
    /// `sqrt(2)` c2r gain and the output gain is `2*headroom*fs/bw`, so the
    /// audio RMS is exactly `4*df*headroom/bw` — flat de-emphasis, tone near
    /// the middle of the 50 Hz..15 kHz passband.  The old code took `.re` of a
    /// complex filter, which is half that (6 dB low).
    #[test]
    fn mono_and_stereo_lr_levels_use_the_real_filter() {
        let fs = 256_000.0f32;
        let block_len = 5120usize; // 20 ms of composite at 256 kHz
        let blocks = 50usize;
        // 7.5 kHz audio tone at 15 kHz peak deviation; stereo adds the pilot.
        let audio_hz = 7_500.0f32;
        let df_hz = 15_000.0f32;
        let run = |channels: u8, pilot: bool| -> (f32, f32) {
            let cfg = ChannelConfig {
                demod: DemodType::Wfm,
                samprate: 256_000,
                channels,
                low: -100_000.0,
                high: 100_000.0,
                ..Default::default()
            };
            let mut d = WfmDemod::new(&cfg, 0.02, 256_000);
            let mut phase = 0.0f32;
            let mut n = 0usize;
            let mut energy = [0.0f64; 2];
            let mut count = 0usize;
            for b in 0..blocks {
                let mut block = Vec::with_capacity(block_len);
                for _ in 0..block_len {
                    // f64 time: f32 loses enough phase precision over ~1 s to
                    // smear the 19 kHz pilot outside its +/-50 Hz filter.
                    let t = n as f64 / fs as f64;
                    let audio = (audio_hz as f64 * t * std::f64::consts::TAU).sin() as f32;
                    let p = if pilot {
                        0.09 * (19_000.0f64 * t * std::f64::consts::TAU).sin() as f32
                    } else {
                        0.0
                    };
                    let dev = (df_hz * audio + 75_000.0 * p) / fs;
                    phase = (phase + dev).rem_euclid(1.0);
                    let a = phase * TAU;
                    block.push(Complex32::new(a.cos(), a.sin()));
                    n += 1;
                }
                let out = d.process(&block, 0.0);
                let ch = out.channels.max(1) as usize;
                // Skip the filter warm-up (first 10 blocks).
                if b >= 10 {
                    for (i, s) in out.samples.iter().enumerate() {
                        energy[i % ch] += (*s as f64) * (*s as f64);
                    }
                    count += out.samples.len() / ch;
                }
            }
            let e = energy[0] / count as f64;
            let e2 = if channels == 2 {
                energy[1] / count as f64
            } else {
                e
            };
            ((e.sqrt()) as f32, e2.sqrt() as f32)
        };
        // Expected RMS from the wfm.c gain chain (no de-emphasis, rate == 1).
        let cfg = ChannelConfig::default();
        let bw = 200_000.0f32;
        let expected = 4.0 * df_hz * cfg.headroom / bw;
        let (mono_l, _) = run(1, false);
        assert!(
            (mono_l / expected - 1.0).abs() < 0.05,
            "mono RMS {mono_l}, expected {expected}"
        );
        // With a pilot and L == R there is no 38 kHz difference signal, so
        // both stereo outputs must carry the same mono level (L+R correct).
        let (left, right) = run(2, true);
        assert!(
            (left / expected - 1.0).abs() < 0.05,
            "stereo L RMS {left}, expected {expected}"
        );
        assert!(
            (right / expected - 1.0).abs() < 0.05,
            "stereo R RMS {right}, expected {expected}"
        );
        assert!(
            (left - right).abs() < 1e-3,
            "L and R differ for an L==R signal: {left} vs {right}"
        );
    }
}
