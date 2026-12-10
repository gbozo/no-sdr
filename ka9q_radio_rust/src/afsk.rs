//! Bell 202 AFSK demodulator (1200 baud, mark 1200 Hz, space 2200 Hz) used by
//! APRS/AX.25 packet radio.
//!
//! The signal path follows `decode_task()` in `packetd.c`:
//!
//! * mark/space correlators with the C tool's `twist` correction for the
//!   higher tone,
//! * a fractional bit clock (so 44.1/48 kHz streams stay exactly on 1200
//!   baud), and
//! * NRZI decoding (a transition is a zero) into the HDLC deframer.
//!
//! `AfskBank` runs a small set of bit-clock phases in parallel.  This is the
//! early/late timing search: the phase whose correlator windows line up with
//! the incoming symbols produces the CRC-valid frame, and duplicate copies
//! from the neighbouring phases are suppressed.

use std::collections::{HashSet, VecDeque};
use std::f64::consts::TAU;

use num_complex::Complex32;

use crate::ax25::HdlcDecoder;
use crate::dsp::window::make_kaiser;

/// C `twist = mark_tone/space_tone`: scale the upper tone back after FM
/// demodulation pre-emphasis.
const TWIST: f32 = 1200.0 / 2200.0;

/// C's `packetd.c` band-limits the discriminator output around the two tones
/// (900..2500 Hz).  A real FIR with those exact edges suppresses the frequency
/// splatter that this port's fixed-phase boxcar correlators use to resolve
/// NRZI transitions, so the equivalent real bandpass is opened slightly to
/// 600..3000 Hz.  It still rejects the discriminator noise and out-of-band
/// interferers the C filter is there to remove.
const BANDPASS_LOW_HZ: f64 = 600.0;
const BANDPASS_HIGH_HZ: f64 = 3000.0;
/// `set_filter(..., 3.0)` in `packetd.c`.
const BANDPASS_KAISER_BETA: f32 = 3.0;
/// 10 ms impulse response (the C filter is one 20 ms block).  Its 5 ms group
/// delay is six bit periods, leaving enough trailing flag bits to close a
/// frame without the explicit silence padding `packetd.c` adds on squelch.
const BANDPASS_SECONDS: f64 = 0.010;

/// Real FIR bandpass equivalent to `packetd.c`'s analytic output filter.  It
/// removes discriminator noise and out-of-band interferers before the
/// mark/space correlators.
#[derive(Debug, Clone)]
pub struct Bandpass {
    taps: Vec<f32>,
    history: Vec<f32>,
    pos: usize,
}

impl Bandpass {
    pub fn new(sample_rate: u32) -> Self {
        let fs = sample_rate.max(8000) as f64;
        let taps = bandpass_taps(fs, BANDPASS_LOW_HZ, BANDPASS_HIGH_HZ, BANDPASS_KAISER_BETA);
        Self {
            history: vec![0.0; taps.len()],
            taps,
            pos: 0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let n = self.history.len();
        if n == 0 {
            return x;
        }
        self.history[self.pos] = x;
        let mut acc = 0.0f32;
        let mut idx = self.pos;
        for &tap in &self.taps {
            acc += tap * self.history[idx];
            idx = if idx == 0 { n - 1 } else { idx - 1 };
        }
        self.pos = if self.pos + 1 == n { 0 } else { self.pos + 1 };
        acc
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.pos = 0;
    }
}

fn bandpass_taps(sample_rate: f64, low_hz: f64, high_hz: f64, beta: f32) -> Vec<f32> {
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
        // Real part of the C analytic impulse response: 2 * r * cos(center).
        taps.push((2.0 * r * (TAU * center * n).cos()) as f32);
    }
    if gain.abs() > 1e-12 {
        for tap in &mut taps {
            *tap = (f64::from(*tap) / gain) as f32;
        }
    }
    taps
}

/// One AFSK demodulator with a fractional bit clock.
#[derive(Debug, Clone)]
pub struct Afsk1200 {
    /// Mark/space tone oscillators, conjugate-mixed with the input.
    mark: Complex32,
    space: Complex32,
    mark_step: Complex32,
    space_step: Complex32,
    /// Per-bit correlator accumulators.
    mark_corr: Complex32,
    space_corr: Complex32,
    /// Bit-clock accumulator in `0..1`.
    bit_phase: f64,
    samples_per_bit: f64,
    /// Previous mark-minus-space discriminator value (NRZI reference).
    last_val: f32,
    hdlc: HdlcDecoder,
    /// Bandpass before the mark/space correlators.  `None` only for the
    /// members of [`AfskBank`], which filter once and share the result.
    bandpass: Option<Bandpass>,
}

impl Afsk1200 {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_phase(sample_rate, 0.0)
    }

    pub fn with_phase(sample_rate: u32, phase: f64) -> Self {
        Self::build(sample_rate, phase, true)
    }

    /// A demodulator without its own bandpass, for a bank that filters the
    /// input once before feeding every timing phase.
    pub(crate) fn unfiltered(sample_rate: u32, phase: f64) -> Self {
        Self::build(sample_rate, phase, false)
    }

    fn build(sample_rate: u32, phase: f64, filtered: bool) -> Self {
        let rate = sample_rate.max(8000);
        let fs = rate as f64;
        Self {
            mark: Complex32::new(1.0, 0.0),
            space: Complex32::new(1.0, 0.0),
            mark_step: step(1200.0, fs),
            space_step: step(2200.0, fs),
            mark_corr: Complex32::new(0.0, 0.0),
            space_corr: Complex32::new(0.0, 0.0),
            bit_phase: phase.rem_euclid(1.0),
            samples_per_bit: fs / 1200.0,
            last_val: 0.0,
            hdlc: HdlcDecoder::new(),
            bandpass: if filtered {
                Some(Bandpass::new(rate))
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
        self.bit_phase = 0.0;
        self.last_val = 0.0;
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
            None => x,
        };
        self.push_filtered(x)
    }

    #[inline]
    fn push_filtered(&mut self, x: f32) -> Option<(Vec<u8>, Vec<u8>)> {
        let s = Complex32::new(x, 0.0);
        self.mark_corr += s * self.mark.conj();
        self.space_corr += s * self.space.conj();
        self.mark *= self.mark_step;
        self.space *= self.space_step;
        self.bit_phase += 1.0 / self.samples_per_bit;
        if self.bit_phase < 1.0 {
            return None;
        }
        self.bit_phase -= 1.0;

        // NRZI: no transition is a one, a transition is a zero.
        let cur_val = self.mark_corr.norm_sqr() - TWIST * self.space_corr.norm_sqr();
        let bit = cur_val * self.last_val >= 0.0;
        self.last_val = cur_val;
        self.mark_corr = Complex32::new(0.0, 0.0);
        self.space_corr = Complex32::new(0.0, 0.0);

        if self.hdlc.push_bit(bit) {
            let stripped = self.hdlc.frames.pop()?;
            let full = self.hdlc.frames_full.pop()?;
            Some((stripped, full))
        } else {
            None
        }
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
    let spb = fs / 1200.0;
    let mut out = Vec::with_capacity((data.len() * 8 + 32) * spb as usize);
    // NRZI: 1 = no transition, 0 = transition.  Start on mark.
    let mut tone = true;
    let mut pos = 0.0f64;
    let mut push_bit = |bit: bool, out: &mut Vec<f32>, pos: &mut f64| {
        if !bit {
            tone = !tone;
        }
        let freq = if tone { 1200.0 } else { 2200.0 };
        *pos += spb;
        while out.len() < *pos as usize {
            let phase = std::f64::consts::TAU * freq * out.len() as f64 / fs;
            out.push(phase.sin() as f32 * 0.5);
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
/// Timing recovery is the early/late phase search: eight fixed bit-clock
/// phases run in parallel and the CRC selects the correctly aligned one.
/// Decoded frames are de-duplicated across the bank.
pub struct AfskBank {
    demod: Vec<Afsk1200>,
    /// One bandpass shared by every timing phase.
    bandpass: Bandpass,
    seen: HashSet<Vec<u8>>,
    order: VecDeque<Vec<u8>>,
    pub good_frames: u64,
    pub bad_frames: u64,
}

/// Cap on remembered frames (roughly ten minutes of busy APRS).
const SEEN_CAP: usize = 512;

impl AfskBank {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(8000);
        let demod = (0..8)
            .map(|i| Afsk1200::unfiltered(rate, i as f64 / 8.0))
            .collect();
        Self {
            demod,
            bandpass: Bandpass::new(rate),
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

    fn tone_rms(hz: f64, rate: u32) -> f64 {
        let fs = f64::from(rate);
        let mut bandpass = Bandpass::new(rate);
        let mut sum = 0.0;
        let n = rate as usize;
        for i in 0..n {
            let x = (TAU * hz * i as f64 / fs).sin() as f32;
            let y = bandpass.process(x);
            if i >= n / 10 {
                sum += f64::from(y * y);
            }
        }
        (sum / (n - n / 10) as f64).sqrt()
    }

    #[test]
    fn bandpass_rejects_out_of_band_tones() {
        let rate = 24_000;
        let in_band = tone_rms(1_700.0, rate);
        let low = tone_rms(300.0, rate);
        let high = tone_rms(3_600.0, rate);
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
