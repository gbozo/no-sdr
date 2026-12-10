//! Native WSJT-family decoders (FT8, FT4, FST4, Q65, JT65, JT9, WSPR,
//! MSK144) using `mfsk-core`.
//!
//! The channel already performs the downconversion, filtering and USB
//! demodulation; this module only buffers UTC-aligned 12 kHz slots and runs
//! the decoder in the channel worker.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use mfsk_core::prelude::{AnyDecoder, DecodeParams, Mode};
use num_complex::Complex32;

use crate::audio::LinearResampler;
use crate::Error;

pub const RAW_MODES: &[&str] = &[
    "adsb", "ais", "vdl2", "hfdl", "ism", "navtex", "sstv", "wefax",
];

pub fn is_raw_mode(name: &str) -> bool {
    RAW_MODES.iter().any(|m| m.eq_ignore_ascii_case(name))
}

/// Decoder audio rate used by mfsk-core and `slot_samples_12k`.
const DECODE_RATE: u32 = 12_000;

/// Identical text/frequency seen within this many slots is the same
/// transmission decoded twice (overlapping windows after a reset or a rate
/// change).  Two-slot beacons are still delivered.
const DEDUP_SLOTS: i64 = 1;
/// Two frequencies closer than this are the same signal.
const DEDUP_FREQ_HZ: f32 = 15.0;
const DEDUP_HISTORY: usize = 256;

#[derive(Debug, Clone)]
pub struct Decode {
    pub mode: &'static str,
    pub text: String,
    pub freq_hz: f32,
    pub snr_db: f32,
    pub dt_sec: f32,
    /// UTC slot index (`t / period`), as mfsk-core's `SlotInput::period`
    /// expects.
    pub period: i64,
}

/// Seconds since the Unix epoch (UTC).  The slot grid is UTC, unlike GPS time
/// which is ahead by the leap-second offset.
fn utc_now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// Skip samples needed to reach the next UTC slot boundary, and the index of
/// the first slot that will be decoded.
///
/// A stream started exactly on a boundary must not throw away a whole slot.
pub(crate) fn align_skip(now_s: f64, period_s: f64, input_rate: u32) -> (usize, i64) {
    if !(period_s > 0.0) || !now_s.is_finite() {
        return (0, 0);
    }
    let phase = now_s.rem_euclid(period_s);
    let current = (now_s / period_s).floor() as i64;
    if phase < 1e-6 {
        // Exactly (or effectively) on a boundary: this slot starts now.
        return (0, current);
    }
    let until = period_s - phase;
    let skip = (until * input_rate as f64).round().max(0.0) as usize;
    (skip, current + 1)
}

pub struct NativeDecoder {
    mode: Mode,
    decoder: AnyDecoder,
    slot_len: usize,
    period_s: f64,
    audio: Vec<i16>,
    /// Samples to discard before the first whole slot (input rate).
    skip: usize,
    input_rate: u32,
    /// UTC index of the slot currently being accumulated.
    next_slot: i64,
    resampler: Option<LinearResampler>,
    /// Recently delivered decodes, for repeat suppression.
    seen: VecDeque<(i64, String, f32)>,
}

impl NativeDecoder {
    /// `mode_name` accepts the registry names (`ft8`, `wspr`, `fst4-60`, …).
    pub fn new(mode_name: &str, input_rate: u32) -> Result<Self, Error> {
        let want = mode_name.to_ascii_lowercase();
        let mode = Mode::ALL
            .iter()
            .copied()
            .find(|m| {
                let n = m.name().to_ascii_lowercase();
                n == want || n.starts_with(&want) || n.replace('-', "").starts_with(&want)
            })
            .ok_or_else(|| Error::config(format!("unknown decoder mode {mode_name}")))?;
        let slot_len = mode.meta().slot_samples_12k as usize;
        let period_s = mode.meta().t_slot_s as f64;
        let input_rate = input_rate.max(DECODE_RATE);
        let (skip, next_slot) = align_skip(utc_now_s(), period_s, input_rate);
        let resampler = if input_rate != DECODE_RATE {
            Some(LinearResampler::new(input_rate, DECODE_RATE, 1, 1))
        } else {
            None
        };
        let band = if mode == Mode::Wspr {
            (1400.0, 1600.0)
        } else {
            (100.0, 3000.0)
        };
        Ok(Self {
            mode,
            decoder: AnyDecoder::new(mode, DecodeParams::for_band(band)),
            slot_len,
            period_s,
            audio: Vec::with_capacity(slot_len + 1024),
            skip,
            input_rate,
            next_slot,
            resampler,
            seen: VecDeque::new(),
        })
    }

    pub fn mode_name(&self) -> &'static str {
        self.mode.name()
    }

    /// Feed mono audio at the configured input rate.  Returns completed
    /// decodes when a slot boundary is crossed.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Decode> {
        // Align in the *input* rate's sample domain; the resampler runs after
        // the skip so the two never disagree about units.
        let mut start = 0usize;
        if self.skip > 0 {
            let n = self.skip.min(samples.len());
            self.skip -= n;
            start = n;
        }
        if start >= samples.len() {
            return Vec::new();
        }
        let input = &samples[start..];
        let owned;
        let input: &[f32] = if let Some(rs) = &mut self.resampler {
            owned = rs.process(input);
            &owned
        } else {
            input
        };
        for &s in input {
            self.audio
                .push((s.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
        let mut out = Vec::new();
        while self.audio.len() >= self.slot_len {
            let slot: Vec<i16> = self.audio.drain(..self.slot_len).collect();
            let slot_index = self.next_slot;
            self.next_slot = self.next_slot.wrapping_add(1);
            let result = self.decoder.decode_i16(&slot, Some(slot_index));
            for row in result.rows {
                let d = Decode {
                    mode: self.mode.name(),
                    text: row.decoded.text,
                    freq_hz: row.decoded.freq_hz,
                    snr_db: row.decoded.snr_db,
                    dt_sec: row.decoded.dt_sec,
                    period: slot_index,
                };
                if self.accept(&d) {
                    out.push(d);
                }
            }
        }
        out
    }

    /// Reject the same text/frequency delivered again from an overlapping
    /// slot.  Kept small and bounded; two-slot beacons fall outside the
    /// window.
    fn accept(&mut self, d: &Decode) -> bool {
        let duplicate = self.seen.iter().any(|(slot, text, freq)| {
            d.period - *slot <= DEDUP_SLOTS
                && *slot >= d.period - DEDUP_SLOTS
                && *text == d.text
                && (*freq - d.freq_hz).abs() <= DEDUP_FREQ_HZ
        });
        if duplicate {
            return false;
        }
        self.seen.push_back((d.period, d.text.clone(), d.freq_hz));
        while self
            .seen
            .front()
            .map(|(slot, _, _)| d.period - *slot > DEDUP_SLOTS * 4)
            .unwrap_or(false)
        {
            self.seen.pop_front();
        }
        while self.seen.len() > DEDUP_HISTORY {
            self.seen.pop_front();
        }
        true
    }

    /// Drop buffered audio and re-align to the next UTC boundary.  Used when
    /// the channel retunes so a slot never straddles two bands.
    pub fn reset(&mut self) {
        self.audio.clear();
        let (skip, next_slot) = align_skip(utc_now_s(), self.period_s, self.input_rate);
        self.skip = skip;
        self.next_slot = next_slot;
    }

    /// Current UTC slot index being accumulated (0 until the clock is read).
    pub fn slot_index(&self) -> i64 {
        self.next_slot
    }
}

/// Convert interleaved stereo or mono complex audio to mono `f32`.
pub fn channel_audio(samples: &[f32], channels: u8) -> Vec<f32> {
    if channels <= 1 {
        samples.to_vec()
    } else {
        samples
            .chunks_exact(channels as usize)
            .map(|c| c.iter().sum::<f32>() / channels as f32)
            .collect()
    }
}

/// Convenience for tests/tools: complex baseband to mono real audio.
pub fn complex_to_audio(samples: &[Complex32]) -> Vec<f32> {
    samples.iter().map(|z| z.re).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_boundary_does_not_skip_a_slot() {
        for period in [15.0f64, 7.5, 60.0, 120.0] {
            let (skip, first) = align_skip(period * 7.0, period, 12_000);
            assert_eq!(skip, 0, "period {period}");
            assert_eq!(first, 7);
        }
    }

    #[test]
    fn just_before_boundary_belongs_to_the_next_slot() {
        let (skip, first) = align_skip(14.999_999_9, 15.0, 12_000);
        assert_eq!(skip, 0);
        assert_eq!(first, 1);
    }

    #[test]
    fn mid_slot_skips_to_the_next_boundary() {
        // 10 s into a 15 s slot: 5 s of input at 24 kHz.
        let (skip, first) = align_skip(10.0, 15.0, 24_000);
        assert_eq!(skip, 5 * 24_000);
        assert_eq!(first, 1);
        // 1 ms before the boundary is rounded up, never backwards.
        let (skip, _) = align_skip(14.999, 15.0, 12_000);
        assert!(skip <= 12 * 3);
    }

    #[test]
    fn skip_is_applied_before_resampling() {
        let mut d = NativeDecoder::new("ft8", 24_000).unwrap();
        d.skip = 4_800; // 0.2 s at 24 kHz
        let before = d.audio.len();
        // 9600 input samples minus the 4800 skipped leaves 4800 input
        // samples, which resample to 2400 at 12 kHz.
        d.push(&vec![0.0f32; 9_600]);
        assert_eq!(d.audio.len() - before, 2_400);
    }

    #[test]
    fn reset_realigns_and_clears_audio() {
        let mut d = NativeDecoder::new("ft8", 12_000).unwrap();
        d.skip = 0;
        d.push(&vec![0.1f32; 1_000]);
        assert!(!d.audio.is_empty());
        d.reset();
        assert!(d.audio.is_empty());
        // The next slot index follows the UTC grid, not a running counter.
        let now = utc_now_s();
        let expected = (now / 15.0).floor() as i64 + i64::from((now.rem_euclid(15.0)) > 1e-6);
        assert!((d.slot_index() - expected).abs() <= 1);
    }

    fn decode(text: &str, freq: f32, slot: i64) -> Decode {
        Decode {
            mode: "FT8",
            text: text.to_string(),
            freq_hz: freq,
            snr_db: 0.0,
            dt_sec: 0.0,
            period: slot,
        }
    }

    #[test]
    fn repeat_suppression_is_narrow() {
        let mut d = NativeDecoder::new("ft8", 12_000).unwrap();
        assert!(d.accept(&decode("CQ K1ABC FN42", 1500.0, 10)));
        // Same transmission from an overlapping window.
        assert!(!d.accept(&decode("CQ K1ABC FN42", 1505.0, 10)));
        assert!(!d.accept(&decode("CQ K1ABC FN42", 1500.0, 11)));
        // A different message in the next slot is legitimate.
        assert!(d.accept(&decode("CQ K1ABC FN42", 900.0, 11)));
        // A two-slot beacon repeat is not suppressed.
        assert!(d.accept(&decode("CQ K1ABC FN42", 1500.0, 12)));
        // Far-away identical text is new again.
        assert!(d.accept(&decode("CQ K1ABC FN42", 1500.0, 40)));
    }

    #[test]
    fn unknown_mode_is_an_error() {
        assert!(NativeDecoder::new("not-a-mode", 12_000).is_err());
    }
}
