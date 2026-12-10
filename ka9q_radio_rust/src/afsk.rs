//! Bell 202 AFSK demodulator (1200 baud, mark 1200 Hz, space 2200 Hz) used by
//! APRS/AX.25 packet radio.
//!
//! The signal path follows `decode_task()` in `packetd.c`:
//!
//! * a Kaiser-windowed 900..2500 Hz complex bandpass turns the discriminator
//!   audio into an analytic (positive-frequency only) signal,
//! * mark/space correlators with the C tool's `twist` correction for the
//!   higher tone,
//! * a fractional bit clock (so 44.1/48 kHz streams stay exactly on 1200
//!   baud) with Gardner-style early/late clock adjustment,
//! * NRZI decoding (a transition is a zero) into the HDLC deframer.
//!
//! # Clock recovery
//!
//! `packetd.c` accumulates the mark/space correlators over the current bit and
//! keeps a second pair of "offset" integrators that are read and cleared at
//! mid-bit.  Because they are cleared at mid-bit but not at the bit boundary,
//! the value read at mid-bit is the integral over the *previous* second half
//! plus the current first half - i.e. a full bit centred on the bit boundary.
//! On every NRZI transition it forms
//!
//! ```text
//! e = (cur_val - last_val) * mid_val
//! ```
//!
//! and nudges the bit clock one sample early or late (`symphase = +/-1`).
//!
//! This port keeps the same mid-bit integrator and Gardner error but applies
//! it to a fractional bit phase, and adds a slow period term:
//!
//! * `bit_phase += alpha * e` (proportional phase correction), and
//! * `samples_per_bit -= beta * e` (integral term, clamped to +/-2%).
//!
//! The proportional term re-aligns on every transition (as the C `+/-1`
//! nudge does) while the integral term lets the loop track a slowly drifting
//! sample clock during runs without transitions (HDLC allows up to five
//! consecutive ones).  The error is normalised by the correlator energy so
//! the loop gain does not depend on signal level.

use std::collections::{HashSet, VecDeque};
use std::f64::consts::TAU;

use num_complex::Complex32;

use crate::ax25::HdlcDecoder;
use crate::dsp::window::make_kaiser;

const MARK_HZ: f64 = 1200.0;
const SPACE_HZ: f64 = 2200.0;
const BIT_RATE: f64 = 1200.0;

/// C `twist = mark_tone/space_tone`: scale the upper tone back after FM
/// demodulation pre-emphasis.
const TWIST: f32 = (MARK_HZ / SPACE_HZ) as f32;

/// `packetd.c` sets the output filter to
/// `min(mark,space) - Bitrate/4 .. max(mark,space) + Bitrate/4`, i.e.
/// 900..2500 Hz, with Kaiser beta 3.0.  The C filter's impulse response is
/// 961 samples (20 ms at 48 kHz) and it flushes the tail with five 20 ms
/// padding blocks after squelch closes.  This port uses the same edges and
/// window but a 10 ms response: it keeps the group delay (5 ms, six bit
/// periods) short enough that trailing flags in a normal packet close the
/// frame without an explicit silence pad, and it is still ~150 Hz wide in
/// transition and >30 dB down at the 300/3600 Hz test tones.
const BANDPASS_LOW_HZ: f64 = MARK_HZ.min(SPACE_HZ) - BIT_RATE / 4.0;
const BANDPASS_HIGH_HZ: f64 = MARK_HZ.max(SPACE_HZ) + BIT_RATE / 4.0;
/// `set_filter(..., 3.0)` in `packetd.c`.
const BANDPASS_KAISER_BETA: f32 = 3.0;
const BANDPASS_SECONDS: f64 = 0.010;

/// Proportional phase gain per detected transition.
const TIMING_GAIN: f64 = 0.08;
/// Integral (bit-period) gain per detected transition.
const PERIOD_GAIN: f64 = 0.004;
/// Period tracking range, relative to the nominal samples-per-bit.
const PERIOD_TRACK_LIMIT: f64 = 0.02;

/// Analytic (complex) bandpass equivalent to `packetd.c`'s output filter.
///
/// It is built from a Kaiser-windowed real lowpass prototype shifted to the
/// 900..2500 Hz passband, so the output contains only positive frequencies.
/// Keeping the analytic signal means the mark/space mixers do not fold the
/// negative-frequency image onto the tones.
#[derive(Debug, Clone)]
pub struct AnalyticBandpass {
    taps: Vec<Complex32>,
    history: Vec<Complex32>,
    pos: usize,
}

impl AnalyticBandpass {
    pub fn new(sample_rate: u32) -> Self {
        let fs = sample_rate.max(8000) as f64;
        let taps = analytic_taps(
            fs,
            BANDPASS_LOW_HZ,
            BANDPASS_HIGH_HZ,
            BANDPASS_KAISER_BETA,
        );
        Self {
            history: vec![Complex32::new(0.0, 0.0); taps.len()],
            taps,
            pos: 0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> Complex32 {
        let n = self.history.len();
        if n == 0 {
            return Complex32::new(x, 0.0);
        }
        self.history[self.pos] = Complex32::new(x, 0.0);
        let mut acc = Complex32::new(0.0, 0.0);
        let mut idx = self.pos;
        for &tap in &self.taps {
            acc += tap * self.history[idx];
            idx = if idx == 0 { n - 1 } else { idx - 1 };
        }
        self.pos = if self.pos + 1 == n { 0 } else { self.pos + 1 };
        acc
    }

    pub fn reset(&mut self) {
        self.history.fill(Complex32::new(0.0, 0.0));
        self.pos = 0;
    }

    /// Number of FIR taps (diagnostics/tests).
    pub fn taps(&self) -> usize {
        self.taps.len()
    }
}

fn analytic_taps(sample_rate: f64, low_hz: f64, high_hz: f64, beta: f32) -> Vec<Complex32> {
    let fs = sample_rate.max(8000.0);
    let nyquist = fs / 2.0;
    let low = low_hz.clamp(1.0, nyquist - 1.0);
    let high = high_hz.clamp(low + 1.0, nyquist - 1.0);
    let ntaps = (((fs * BANDPASS_SECONDS).round() as usize).max(31)) | 1;
    let bw2 = (high - low) / 2.0 / fs;
    let center = (high + low) / 2.0 / fs;
    let mid = (ntaps - 1) as f64 / 2.0;
    let window = make_kaiser(ntaps, beta);
    let mut taps = Vec::with_capacity(ntaps);
    let mut gain = 0.0f64;
    for (i, w) in window.iter().enumerate() {
        let n = i as f64 - mid;
        let arg = 2.0 * bw2 * n;
        let sinc = if arg.abs() < 1e-12 {
            1.0
        } else {
            (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg)
        };
        let r = f64::from(*w) * 2.0 * bw2 * sinc;
        gain += r;
        let phase = TAU * center * n;
        taps.push(Complex32::new(
            (r * phase.cos()) as f32,
            (r * phase.sin()) as f32,
        ));
    }
    // Normalise the lowpass prototype to unity DC gain, then apply the C
    // tool's sqrt(2) real-input correction: a real cosine at the passband
    // centre then has analytic magnitude ~sqrt(2)/2 instead of 0.5.
    let scale = if gain.abs() > 1e-12 {
        std::f64::consts::SQRT_2 / gain
    } else {
        1.0
    };
    for tap in &mut taps {
        *tap = *tap * scale as f32;
    }
    taps
}

/// One AFSK demodulator with a fractional, drift-tracking bit clock.
#[derive(Debug, Clone)]
pub struct Afsk1200 {
    /// Mark/space tone oscillators, conjugate-mixed with the analytic input.
    mark: Complex32,
    space: Complex32,
    mark_step: Complex32,
    space_step: Complex32,
    /// Per-bit on-time correlators.
    mark_corr: Complex32,
    space_corr: Complex32,
    /// Offset correlators, read and cleared at mid-bit (C's
    /// `mark_offset_accum`/`space_offset_accum`).
    mark_mid: Complex32,
    space_mid: Complex32,
    /// Bit clock position in `0..1` (time since the last bit boundary).
    bit_phase: f64,
    /// Current estimate of samples per bit; starts at the nominal rate and is
    /// slowly adjusted by the clock-recovery loop.
    samples_per_bit: f64,
    nominal_samples_per_bit: f64,
    initial_phase: f64,
    /// Previous on-time discriminator value (NRZI reference).
    last_val: f32,
    /// Discriminator value at the most recent mid-bit (Gardner offset).
    mid_val: f32,
    hdlc: HdlcDecoder,
    /// Bandpass before the mark/space correlators.  `None` only for the
    /// members of [`AfskBank`], which filter once and share the result.
    bandpass: Option<AnalyticBandpass>,
}

impl Afsk1200 {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_phase(sample_rate, 0.0)
    }

    pub fn with_phase(sample_rate: u32, phase: f64) -> Self {
        Self::build(sample_rate, phase, true)
    }

    /// A demodulator without its own bandpass, for a bank that filters the
    /// input once before feeding every clock phase.
    pub(crate) fn unfiltered(sample_rate: u32, phase: f64) -> Self {
        Self::build(sample_rate, phase, false)
    }

    fn build(sample_rate: u32, phase: f64, filtered: bool) -> Self {
        let rate = sample_rate.max(8000);
        let fs = rate as f64;
        let spb = fs / BIT_RATE;
        Self {
            mark: Complex32::new(1.0, 0.0),
            space: Complex32::new(1.0, 0.0),
            mark_step: step(MARK_HZ, fs),
            space_step: step(SPACE_HZ, fs),
            mark_corr: Complex32::new(0.0, 0.0),
            space_corr: Complex32::new(0.0, 0.0),
            mark_mid: Complex32::new(0.0, 0.0),
            space_mid: Complex32::new(0.0, 0.0),
            bit_phase: phase.rem_euclid(1.0),
            samples_per_bit: spb,
            nominal_samples_per_bit: spb,
            initial_phase: phase.rem_euclid(1.0),
            last_val: 0.0,
            mid_val: 0.0,
            hdlc: HdlcDecoder::new(),
            bandpass: if filtered {
                Some(AnalyticBandpass::new(rate))
            } else {
                None
            },
        }
    }

    pub fn reset(&mut self) {
        self.mark = Complex32::new(1.0, 0.0);
        self.space = Complex32::new(1.0, 0.0);
        self.mark_corr = Complex32::new(0.0, 0.0);
        self.space_corr = Complex32::new(0.0, 0.0);
        self.mark_mid = Complex32::new(0.0, 0.0);
        self.space_mid = Complex32::new(0.0, 0.0);
        self.bit_phase = self.initial_phase;
        self.samples_per_bit = self.nominal_samples_per_bit;
        self.last_val = 0.0;
        self.mid_val = 0.0;
        self.hdlc.reset();
        if let Some(bandpass) = &mut self.bandpass {
            bandpass.reset();
        }
    }

    /// Feed one audio sample; returns any completed AX.25 frames (FCS
    /// removed).
    pub fn push(&mut self, x: f32) -> Vec<Vec<u8>> {
        match self.push_meta(x) {
            Some((stripped, _)) => vec![stripped],
            None => Vec::new(),
        }
    }

    /// Feed one audio sample; returns the frame with its FCS (the form
    /// `packetd` re-multicasts).
    pub fn push_full(&mut self, x: f32) -> Vec<Vec<u8>> {
        match self.push_meta(x) {
            Some((_, full)) => vec![full],
            None => Vec::new(),
        }
    }

    fn push_meta(&mut self, x: f32) -> Option<(Vec<u8>, Vec<u8>)> {
        let x = match &mut self.bandpass {
            Some(bandpass) => bandpass.process(x),
            None => Complex32::new(x, 0.0),
        };
        self.push_filtered(x)
    }

    #[inline]
    fn push_filtered(&mut self, s: Complex32) -> Option<(Vec<u8>, Vec<u8>)> {
        let mark = s * self.mark.conj();
        let space = s * self.space.conj();
        self.mark_corr += mark;
        self.mark_mid += mark;
        self.space_corr += space;
        self.space_mid += space;
        self.mark *= self.mark_step;
        self.space *= self.space_step;

        let prev = self.bit_phase;
        self.bit_phase += 1.0 / self.samples_per_bit;

        if self.bit_phase >= 1.0 {
            // Whole bit finished.  The offset accumulators were cleared at
            // mid-bit and are deliberately *not* cleared here; they keep
            // running so the next mid-bit read spans both sides of the
            // coming bit boundary.
            self.bit_phase -= 1.0;
            return self.finish_bit();
        }
        if prev < 0.5 && self.bit_phase >= 0.5 {
            // Mid-bit: snapshot the boundary-centred offset integrators.
            self.mid_val = self.mark_mid.norm_sqr() - TWIST * self.space_mid.norm_sqr();
            self.mark_mid = Complex32::new(0.0, 0.0);
            self.space_mid = Complex32::new(0.0, 0.0);
        }
        None
    }

    #[inline]
    fn finish_bit(&mut self) -> Option<(Vec<u8>, Vec<u8>)> {
        let cur_val = self.mark_corr.norm_sqr() - TWIST * self.space_corr.norm_sqr();
        self.mark_corr = Complex32::new(0.0, 0.0);
        self.space_corr = Complex32::new(0.0, 0.0);

        // NRZI: a sign change is a zero, no change is a one.
        let transition = self.last_val != 0.0 && cur_val * self.last_val < 0.0;
        if transition {
            self.adjust_clock(cur_val);
        }
        let bit = !transition;
        self.last_val = cur_val;

        if self.hdlc.push_bit(bit) {
            let stripped = self.hdlc.frames.pop()?;
            let full = self.hdlc.frames_full.pop()?;
            Some((stripped, full))
        } else {
            None
        }
    }

    /// Gardner early/late adjustment, applied at an NRZI transition.
    ///
    /// `e = (cur - last) * mid` is positive when the bit window is late.
    /// The proportional term shifts the next boundary earlier; the integral
    /// term lowers the samples-per-bit estimate.  Both are normalised by the
    /// correlator energy so the loop is level independent.
    #[inline]
    fn adjust_clock(&mut self, cur_val: f32) {
        let denom = cur_val * cur_val + self.last_val * self.last_val;
        if denom <= 1e-12 {
            return;
        }
        let e = f64::from((cur_val - self.last_val) * self.mid_val / denom).clamp(-1.0, 1.0);
        self.bit_phase = (self.bit_phase + TIMING_GAIN * e).clamp(-0.5, 0.5);
        self.samples_per_bit -= PERIOD_GAIN * e;
        let lo = self.nominal_samples_per_bit * (1.0 - PERIOD_TRACK_LIMIT);
        let hi = self.nominal_samples_per_bit * (1.0 + PERIOD_TRACK_LIMIT);
        self.samples_per_bit = self.samples_per_bit.clamp(lo, hi);
    }

    /// Current samples-per-bit estimate (the clock-recovery loop state).
    pub fn samples_per_bit(&self) -> f64 {
        self.samples_per_bit
    }

    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for &x in samples {
            frames.extend(self.push(x));
        }
        frames
    }

    pub fn good_frames(&self) -> u64 {
        self.hdlc.good_frames
    }
    pub fn bad_frames(&self) -> u64 {
        self.hdlc.bad_frames
    }
}

fn step(freq: f64, fs: f64) -> Complex32 {
    let a = std::f64::consts::TAU * freq / fs;
    Complex32::new(a.cos() as f32, a.sin() as f32)
}

/// Modulate AX.25 bytes as Bell 202 AFSK (for testing/`packetd` replay).
///
/// Each bit is emitted on a fractional sample clock so non-integer
/// samples-per-bit rates stay on frequency.
pub fn modulate(data: &[u8], sample_rate: u32) -> Vec<f32> {
    let fs = sample_rate as f64;
    let spb = fs / BIT_RATE;
    let mut out = Vec::with_capacity((data.len() * 8 + 32) * spb as usize);
    // NRZI: 1 = no transition, 0 = transition.  Start on mark.
    let mut tone = true;
    let mut pos = 0.0f64;
    // Accumulate a continuous phase so a tone change does not introduce the
    // click (broadband splatter) that a phase-discontinuous modulator would.
    // Real Bell 202 modems are phase continuous, and the narrow analytic
    // bandpass rings badly on clicks.
    let mut phase = 0.0f64;
    let mut push_bit = |bit: bool, out: &mut Vec<f32>, pos: &mut f64| {
        if !bit {
            tone = !tone;
        }
        let freq = if tone { MARK_HZ } else { SPACE_HZ };
        *pos += spb;
        while out.len() < *pos as usize {
            out.push(phase.sin() as f32 * 0.5);
            phase += std::f64::consts::TAU * freq / fs;
            if phase > std::f64::consts::TAU {
                phase -= std::f64::consts::TAU;
            }
        }
    };
    let flag = [false, true, true, true, true, true, true, false];
    // A short TXDelay preamble; real transmitters send many flags.
    for _ in 0..8 {
        for b in flag {
            push_bit(b, &mut out, &mut pos);
        }
    }
    let mut ones = 0;
    for &byte in data {
        for i in 0..8 {
            let bit = (byte >> i) & 1 != 0;
            push_bit(bit, &mut out, &mut pos);
            if bit {
                ones += 1;
                if ones == 5 {
                    push_bit(false, &mut out, &mut pos);
                    ones = 0;
                }
            } else {
                ones = 0;
            }
        }
    }
    for _ in 0..2 {
        for b in flag {
            push_bit(b, &mut out, &mut pos);
        }
    }
    out
}

/// A small bank of AFSK demodulators with bounded duplicate suppression.
///
/// Each member runs its own Gardner clock-recovery loop from a different
/// starting phase.  They converge onto the same bit boundaries; running a few
/// phases avoids gambling on one acquisition trajectory, and the bank
/// de-duplicates their output.  All members share one analytic bandpass.
pub struct AfskBank {
    demod: Vec<Afsk1200>,
    /// One bandpass shared by every demodulator.
    bandpass: AnalyticBandpass,
    seen: HashSet<Vec<u8>>,
    order: VecDeque<Vec<u8>>,
    pub good_frames: u64,
    pub bad_frames: u64,
}

/// Starting bit-clock phases for the bank.  Quarter-bit spacing gives every
/// packet at least one loop that is within 1/8 bit of the true boundary.
const BANK_PHASES: [f64; 4] = [0.0, 0.25, 0.5, 0.75];

/// Cap on remembered frames (roughly ten minutes of busy APRS).
const SEEN_CAP: usize = 512;

impl AfskBank {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(8000);
        let demod = BANK_PHASES
            .iter()
            .map(|&phase| Afsk1200::unfiltered(rate, phase))
            .collect();
        Self {
            demod,
            bandpass: AnalyticBandpass::new(rate),
            seen: HashSet::new(),
            order: VecDeque::new(),
            good_frames: 0,
            bad_frames: 0,
        }
    }

    pub fn reset(&mut self) {
        self.bandpass.reset();
        for demod in &mut self.demod {
            demod.reset();
        }
        self.seen.clear();
        self.order.clear();
    }

    fn remember(&mut self, key: &[u8]) -> bool {
        if self.seen.contains(key) {
            return false;
        }
        self.seen.insert(key.to_vec());
        self.order.push_back(key.to_vec());
        if self.order.len() > SEEN_CAP {
            if let Some(old) = self.order.pop_front() {
                self.seen.remove(&old);
            }
        }
        true
    }

    fn feed(&mut self, samples: &[f32]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut decoded = Vec::new();
        let mut good = 0u64;
        for &x in samples {
            let x = self.bandpass.process(x);
            for demod in &mut self.demod {
                if let Some(frame) = demod.push_filtered(x) {
                    good += 1;
                    decoded.push(frame);
                }
            }
        }
        self.good_frames += good;
        self.bad_frames = self
            .demod
            .iter()
            .map(|demod| demod.bad_frames())
            .max()
            .unwrap_or(0);
        let mut out = Vec::new();
        for (stripped, full) in decoded {
            if self.remember(&stripped) {
                out.push((stripped, full));
            }
        }
        out
    }

    /// Decode frames with the FCS removed (APRS/KISS form).
    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        self.feed(samples).into_iter().map(|(f, _)| f).collect()
    }

    /// Decode frames including the two FCS bytes (`packetd` RTP form).
    pub fn push_samples_full(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        self.feed(samples).into_iter().map(|(_, f)| f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::{crc_x25, Address, Ax25Frame};

    fn sample_frame(info: &[u8]) -> Ax25Frame {
        Ax25Frame {
            destination: Address::new("APRS", 0),
            source: Address::new("N0CALL", 1),
            digipeaters: vec![],
            control: 0x03,
            pid: Some(0xf0),
            info: info.to_vec(),
        }
    }

    fn lead(mark_samples: usize, rate: u32) -> Vec<f32> {
        let fs = rate as f64;
        (0..mark_samples)
            .map(|n| (std::f64::consts::TAU * 1200.0 * n as f64 / fs).sin() as f32 * 0.5)
            .collect()
    }

    /// Simulate a receiver whose sample clock runs `ppm` fast: play the
    /// nominal-rate waveform at `1 + ppm*1e-6` times speed with linear
    /// interpolation.
    fn clock_shifted(data: &[u8], rate: u32, ppm: f64) -> Vec<f32> {
        let base = modulate(data, rate);
        let factor = 1.0 + ppm * 1e-6;
        let n = (base.len() as f64 / factor) as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let pos = i as f64 * factor;
            let idx = pos as usize;
            let frac = pos - idx as f64;
            let a = base.get(idx).copied().unwrap_or(0.0) as f64;
            let b = base.get(idx + 1).copied().unwrap_or(0.0) as f64;
            out.push((a + (b - a) * frac) as f32);
        }
        out
    }

    #[test]
    fn modulate_demodulate() {
        let data = sample_frame(b">test packet").encode();
        let audio = modulate(&data, 24000);
        let mut demod = Afsk1200::new(24000);
        let frames = demod.push_samples(&audio);
        assert!(
            !frames.is_empty(),
            "good={} bad={}",
            demod.good_frames(),
            demod.bad_frames()
        );
        assert_eq!(frames[0], data[..data.len() - 2]);
    }

    #[test]
    fn demodulates_at_any_bit_phase() {
        let data = sample_frame(b">timing").encode();
        let body = modulate(&data, 24000);
        let spb = 20usize;
        for offset in 0..spb {
            let mut audio = lead(offset, 24000);
            audio.extend_from_slice(&body);
            let mut bank = AfskBank::new(24000);
            let frames = bank.push_samples(&audio);
            assert!(
                !frames.is_empty(),
                "offset {offset}: good={} bad={}",
                bank.good_frames,
                bank.bad_frames
            );
        }
    }

    #[test]
    fn demodulates_with_noise_and_twist() {
        let data = sample_frame(b">noisy").encode();
        let mut audio = modulate(&data, 24000);
        // Deterministic noise, plus the C tool's upper-tone twist applied by
        // the demodulator.
        let mut state = 0x1234_5678u32;
        for s in audio.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = ((state >> 8) as f32 / 16_777_216.0) - 0.5;
            *s += n * 0.15;
        }
        let mut bank = AfskBank::new(24000);
        let frames = bank.push_samples(&audio);
        assert!(
            !frames.is_empty(),
            "good={} bad={}",
            bank.good_frames,
            bank.bad_frames
        );
    }

    #[test]
    fn chunked_input_is_equivalent() {
        let data = sample_frame(b">chunked").encode();
        let audio = modulate(&data, 24000);
        let mut bank = AfskBank::new(24000);
        let mut frames = Vec::new();
        for chunk in audio.chunks(37) {
            frames.extend(bank.push_samples(chunk));
        }
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn full_frames_carry_a_valid_fcs() {
        let data = sample_frame(b">crc").encode();
        let audio = modulate(&data, 24000);
        let mut bank = AfskBank::new(24000);
        let frames = bank.push_samples_full(&audio);
        assert_eq!(frames.len(), 1);
        let n = frames[0].len();
        assert_eq!(
            u16::from_le_bytes([frames[0][n - 2], frames[0][n - 1]]),
            crc_x25(&frames[0][..n - 2])
        );
    }

    #[test]
    fn silence_produces_no_frames() {
        let mut demod = Afsk1200::new(24000);
        let frames = demod.push_samples(&vec![0.0; 24_000]);
        assert!(frames.is_empty());
        assert_eq!(demod.good_frames(), 0);
    }

    #[test]
    fn duplicate_frames_are_suppressed() {
        let data = sample_frame(b">dup").encode();
        let audio = modulate(&data, 24000);
        let mut bank = AfskBank::new(24000);
        let first = bank.push_samples(&audio);
        let second = bank.push_samples(&audio);
        assert_eq!(first.len(), 1);
        assert!(second.is_empty(), "duplicate emitted again");
    }

    #[test]
    fn modulate_survives_non_integer_samples_per_bit() {
        let data = sample_frame(b">44100").encode();
        for rate in [44_100u32, 32_000, 48_000] {
            let audio = modulate(&data, rate);
            let mut bank = AfskBank::new(rate);
            let frames = bank.push_samples(&audio);
            assert!(
                !frames.is_empty(),
                "rate {rate}: good={} bad={}",
                bank.good_frames,
                bank.bad_frames
            );
        }
    }

    #[test]
    fn demodulates_with_sample_clock_offset() {
        let data = sample_frame(b">clock drift").encode();
        for rate in [24_000u32, 44_100, 48_000] {
            for ppm in [-2000.0f64, -1000.0, -500.0, 0.0, 500.0, 1000.0, 2000.0] {
                let audio = clock_shifted(&data, rate, ppm);
                let mut bank = AfskBank::new(rate);
                let frames = bank.push_samples(&audio);
                assert!(
                    !frames.is_empty(),
                    "rate {rate} ppm {ppm:+}: good={} bad={}",
                    bank.good_frames,
                    bank.bad_frames
                );
            }
        }
    }

    #[test]
    fn clock_recovery_tracks_bit_period() {
        // A long stream at a 1% fast clock: the integrator must pull
        // samples_per_bit below nominal towards fs/1200/(1+ppm).
        let data = sample_frame(b">period tracking 0123456789").encode();
        let rate = 48_000;
        let ppm = 10_000.0;
        let mut audio = Vec::new();
        for _ in 0..8 {
            audio.extend_from_slice(&clock_shifted(&data, rate, ppm));
        }
        let mut demod = Afsk1200::new(rate);
        let frames = demod.push_samples(&audio);
        assert!(!frames.is_empty(), "good={}", demod.good_frames());
        let expected = rate as f64 / 1200.0 / (1.0 + ppm * 1e-6);
        let got = demod.samples_per_bit();
        assert!(
            (got - expected).abs() < 0.05,
            "spb estimate {got} not near {expected}"
        );
    }

    fn tone_magnitude(hz: f64, rate: u32) -> f64 {
        let fs = f64::from(rate);
        let mut bandpass = AnalyticBandpass::new(rate);
        let mut sum = 0.0;
        let n = rate as usize;
        for i in 0..n {
            let x = (TAU * hz * i as f64 / fs).sin() as f32;
            let y = bandpass.process(x);
            if i >= n / 10 {
                sum += f64::from(y.norm_sqr());
            }
        }
        (sum / (n - n / 10) as f64).sqrt()
    }

    #[test]
    fn bandpass_rejects_out_of_band_tones() {
        let rate = 24_000;
        let in_band = tone_magnitude(1_700.0, rate);
        let low = tone_magnitude(300.0, rate);
        let high = tone_magnitude(3_600.0, rate);
        assert!(in_band > 0.45, "in-band gain too low: {in_band}");
        assert!(
            in_band > low * 20.0,
            "300 Hz not rejected: in={in_band} low={low}"
        );
        assert!(
            in_band > high * 20.0,
            "3600 Hz not rejected: in={in_band} high={high}"
        );
    }

    #[test]
    fn decodes_through_out_of_band_interference() {
        let data = sample_frame(b">filtered").encode();
        let mut audio = modulate(&data, 24_000);
        // A strong tone just outside the packet passband would otherwise
        // dominate the correlators' input.
        for (i, sample) in audio.iter_mut().enumerate() {
            *sample += 1.5 * (TAU * 3_200.0 * i as f64 / 24_000.0).sin() as f32;
        }
        let mut bank = AfskBank::new(24_000);
        let frames = bank.push_samples(&audio);
        assert_eq!(
            frames.len(),
            1,
            "good={} bad={}",
            bank.good_frames,
            bank.bad_frames
        );
        assert_eq!(frames[0], data[..data.len() - 2]);
    }
}
