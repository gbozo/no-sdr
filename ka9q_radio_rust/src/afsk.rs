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

use num_complex::Complex32;

use crate::ax25::HdlcDecoder;

/// C `twist = mark_tone/space_tone`: scale the upper tone back after FM
/// demodulation pre-emphasis.
const TWIST: f32 = 1200.0 / 2200.0;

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
}

impl Afsk1200 {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_phase(sample_rate, 0.0)
    }

    pub fn with_phase(sample_rate: u32, phase: f64) -> Self {
        let fs = sample_rate.max(8000) as f64;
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
    seen: HashSet<Vec<u8>>,
    order: VecDeque<Vec<u8>>,
    pub good_frames: u64,
    pub bad_frames: u64,
}

/// Cap on remembered frames (roughly ten minutes of busy APRS).
const SEEN_CAP: usize = 512;

impl AfskBank {
    pub fn new(sample_rate: u32) -> Self {
        let demod = (0..8)
            .map(|i| Afsk1200::with_phase(sample_rate, i as f64 / 8.0))
            .collect();
        Self {
            demod,
            seen: HashSet::new(),
            order: VecDeque::new(),
            good_frames: 0,
            bad_frames: 0,
        }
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
        let mut bad = 0u64;
        for demod in &mut self.demod {
            for &x in samples {
                if let Some(frame) = demod.push_meta(x) {
                    good += 1;
                    decoded.push(frame);
                }
            }
            bad = bad.max(demod.bad_frames());
        }
        self.good_frames += good;
        self.bad_frames = bad;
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
}
