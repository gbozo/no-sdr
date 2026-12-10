//! Native WSJT-family decoders (FT8, FT4, FST4, Q65, JT65, JT9, WSPR,
//! MSK144) using `mfsk-core`.
//!
//! The channel already performs the downconversion, filtering and USB
//! demodulation; this module only buffers UTC-aligned 12 kHz slots and runs
//! the decoder in the channel worker.  Completed decodes can be handed to a
//! [`DecoderPersistence`] so they share `decoders.sqlite` with the raw-IQ
//! workers.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mfsk_core::prelude::{AnyDecoder, DecodeParams, Mode};
use num_complex::Complex32;
use serde_json::json;
use serverrs::decoders::store::{DecoderRecord, DecoderStore, HistoryQuery};

use crate::audio::LinearResampler;
use crate::config::{parse_number, Dictionary};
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
    /// UTC slot start in Unix milliseconds.  Used to bound the persistence
    /// duplicate check to the slot that produced this decode.
    pub slot_ms: i64,
}

/// Persisted foreground decoder rows live in the same `decoder_messages`
/// table as the raw-IQ workers, so one database and one retention policy cover
/// both.  Channel workers share this handle; the duplicate check reads the
/// database rather than an in-memory ring, which makes a restart mid-slot safe.
pub struct DecoderPersistence {
    store: Arc<DecoderStore>,
    dongle_id: String,
    global_retention_days: i64,
    retention: Vec<(String, i64)>,
    next_purge: Mutex<Instant>,
}

impl DecoderPersistence {
    /// Open `global.decoder-db` (default `decoders.sqlite`) and collect the
    /// configured per-decoder retention values.
    pub fn from_dictionary(dict: &Dictionary, dongle_id: &str) -> Self {
        let db = dict.get_string("global", "decoder-db", "decoders.sqlite");
        let store = DecoderStore::open(db);
        let mut retention = Vec::new();
        for sec in dict.section_names() {
            if sec.eq_ignore_ascii_case("global") {
                continue;
            }
            if dict.get(sec, "decoder").is_none() {
                continue;
            }
            let days = dict
                .get(sec, "retention")
                .or_else(|| dict.get(sec, "retention-days"))
                .and_then(parse_number)
                .unwrap_or(0.0)
                .max(0.0) as i64;
            if days > 0 {
                retention.push((sec.to_string(), days));
            }
        }
        let global_retention_days = dict
            .get("global", "decoder-retention")
            .or_else(|| dict.get("global", "decoder-retention-days"))
            .and_then(parse_number)
            .unwrap_or(0.0)
            .max(0.0) as i64;
        Self::new(store, dongle_id, global_retention_days, retention)
    }

    pub fn new(
        store: Arc<DecoderStore>,
        dongle_id: impl Into<String>,
        global_retention_days: i64,
        retention: Vec<(String, i64)>,
    ) -> Self {
        Self {
            store,
            dongle_id: dongle_id.into(),
            global_retention_days,
            retention,
            // Apply retention shortly after startup, then hourly.
            next_purge: Mutex::new(Instant::now()),
        }
    }

    pub fn store(&self) -> &Arc<DecoderStore> {
        &self.store
    }

    /// Persist one native decode.  `dial_hz` is the channel's tuned frequency;
    /// the decoder reports an audio offset, so the row keeps both the RF and
    /// audio frequency.
    ///
    /// Returns false when the exact slot/message is already in SQLite, which
    /// is the normal case after an overlapping decode or a channel restart.
    pub fn persist(&self, decoder_id: &str, dial_hz: f64, d: &Decode) -> bool {
        if d.text.is_empty() {
            return false;
        }
        let mode = d.mode.to_ascii_lowercase();
        let audio_hz = f64::from(d.freq_hz);
        let rf_hz = dial_hz + audio_hz;
        // A decode is inserted at the end of its slot.  Reading from the slot
        // start (with a little slack) finds a row written by the previous
        // process during that same slot.
        let since_ms = d.slot_ms.saturating_sub(5_000);
        let (rows, _) = self.store.history(&HistoryQuery {
            mode: Some(mode.clone()),
            decoder_id: Some(decoder_id.to_string()),
            since_ms: Some(since_ms),
            limit: 1_000,
            ..Default::default()
        });
        let duplicate = rows.iter().any(|row| {
            row.get("period").and_then(|v| v.as_i64()) == Some(d.period)
                && row.get("text").and_then(|v| v.as_str()) == Some(d.text.as_str())
                && (row
                    .get("audioHz")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(f64::NAN)
                    - audio_hz)
                    .abs()
                    <= f64::from(DEDUP_FREQ_HZ)
        });
        if duplicate {
            return false;
        }
        let payload = json!({
            "kind": "decode",
            "id": decoder_id,
            "mode": mode,
            "text": d.text,
            "audioHz": audio_hz,
            "rfHz": rf_hz,
            "snrDb": d.snr_db,
            "dtSec": d.dt_sec,
            "period": d.period,
            "dialHz": dial_hz,
        });
        let payload = payload.to_string();
        let record = DecoderRecord {
            decoder_id,
            dongle_id: &self.dongle_id,
            mode: &mode,
            text: &d.text,
            frequency_hz: rf_hz,
            audio_hz,
            snr_db: f64::from(d.snr_db),
            dt_sec: f64::from(d.dt_sec),
            period: d.period,
            payload: &payload,
        };
        self.store.insert(&record);
        self.maybe_purge();
        true
    }

    /// Apply configured retention at most once per hour.  Called after inserts
    /// and from the daemon's status tick so an idle decoder still expires.
    pub fn maybe_purge(&self) {
        let now = Instant::now();
        let mut next = self.next_purge.lock().unwrap();
        if now < *next {
            return;
        }
        *next = now + Duration::from_secs(3_600);
        if self.global_retention_days <= 0 && self.retention.is_empty() {
            return;
        }
        let _ = self
            .store
            .purge_with_decoders(self.global_retention_days, 0, &self.retention);
    }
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
        if input_rate == 0 {
            return Err(Error::config(
                "decoder input sample rate must be greater than zero",
            ));
        }
        // Keep the actual input rate: rates below 12 kHz are upsampled by the
        // resampler instead of being silently treated as 12 kHz (which would
        // misalign the UTC slot grid and shift every decoded frequency).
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
            let slot_ms = (slot_index as f64 * self.period_s * 1000.0).round() as i64;
            for row in result.rows {
                let d = Decode {
                    mode: self.mode.name(),
                    text: row.decoded.text,
                    freq_hz: row.decoded.freq_hz,
                    snr_db: row.decoded.snr_db,
                    dt_sec: row.decoded.dt_sec,
                    period: slot_index,
                    slot_ms,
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

    /// Samples currently buffered for the slot under construction.  Used by
    /// the channel tests to verify that a retune drops the partial slot.
    #[cfg(test)]
    pub(crate) fn buffered_samples(&self) -> usize {
        self.audio.len()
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
    fn input_below_12k_is_resampled_up() {
        let mut d = NativeDecoder::new("ft8", 8_000).unwrap();
        assert!(d.resampler.is_some(), "8 kHz input must be resampled");
        d.skip = 0;
        // One second at 8 kHz becomes one second at 12 kHz, not a short
        // 8 kHz slot fed to the 12 kHz decoder.
        d.push(&vec![0.0f32; 8_000]);
        assert!(
            (d.audio.len() as i64 - 12_000).abs() <= 2,
            "got {} samples",
            d.audio.len()
        );
    }

    #[test]
    fn fractional_input_rate_resamples_up() {
        let mut d = NativeDecoder::new("ft8", 6_000).unwrap();
        d.skip = 0;
        d.push(&vec![0.0f32; 6_000]);
        assert!(
            (d.audio.len() as i64 - 12_000).abs() <= 2,
            "got {} samples",
            d.audio.len()
        );
    }

    #[test]
    fn exact_12k_input_needs_no_resampler() {
        let d = NativeDecoder::new("ft8", DECODE_RATE).unwrap();
        assert!(d.resampler.is_none());
    }

    #[test]
    fn zero_input_rate_is_rejected() {
        let err = NativeDecoder::new("ft8", 0)
            .err()
            .expect("zero input rate must fail")
            .to_string();
        assert!(err.contains("greater than zero"), "{err}");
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
            slot_ms: slot * 15_000,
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

    fn temp_db(tag: &str) -> std::path::PathBuf {
        let nanos = utc_now_s() * 1e9;
        std::env::temp_dir().join(format!(
            "ka9q-decoder-{tag}-{}-{nanos:.0}.sqlite",
            std::process::id()
        ))
    }

    fn remove_db(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[test]
    fn foreground_decodes_persist_with_identity_and_dedupe() {
        let path = temp_db("persist");
        let store = DecoderStore::open(&path);
        let persistence = DecoderPersistence::new(store.clone(), "radiod", 0, Vec::new());
        let slot_ms = 1_700_000_000_000i64;
        let d = Decode {
            mode: "FT8",
            text: "CQ K1ABC FN42".into(),
            freq_hz: 1_500.0,
            snr_db: -3.5,
            dt_sec: 0.2,
            period: 113_333_333,
            slot_ms,
        };
        assert!(persistence.persist("20m FT8", 14_074_000.0, &d));

        let rows = store.recent(Some("ft8"), 0, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["decoderId"], "20m FT8");
        assert_eq!(rows[0]["dongleId"], "radiod");
        assert_eq!(rows[0]["mode"], "ft8");
        assert_eq!(rows[0]["frequencyHz"], 14_075_500.0);
        assert_eq!(rows[0]["audioHz"], 1_500.0);
        assert_eq!(rows[0]["snrDb"], -3.5);
        assert!((rows[0]["dtSec"].as_f64().unwrap() - 0.2).abs() < 1e-6);
        assert_eq!(rows[0]["period"], 113_333_333i64);
        assert_eq!(rows[0]["payload"]["rfHz"], 14_075_500.0);
        assert_eq!(rows[0]["payload"]["dialHz"], 14_074_000.0);

        // A new process opening the same database must not insert this slot
        // again after a restart.
        let restarted = DecoderPersistence::new(store.clone(), "radiod", 0, Vec::new());
        assert!(!restarted.persist("20m FT8", 14_074_000.0, &d));
        assert_eq!(store.recent(Some("ft8"), 0, 10).len(), 1);

        // A different message in the same slot is a distinct decode.
        let mut other = d.clone();
        other.text = "CQ N0CALL EM12".into();
        assert!(restarted.persist("20m FT8", 14_074_000.0, &other));
        assert_eq!(store.recent(Some("ft8"), 0, 10).len(), 2);

        remove_db(&path);
    }

    #[test]
    fn persistence_uses_configured_decoder_db() {
        let path = temp_db("config");
        let dict = Dictionary::parse(&format!(
            "[global]\ndecoder-db = {}\ndecoder-retention = 4\n\
             [20m FT8]\ndecoder = ft8\nfreq = 14.074m\nretention = 2\n",
            path.display()
        ))
        .unwrap();
        let persistence = DecoderPersistence::from_dictionary(&dict, "radiod");
        let d = decode("CQ TEST", 900.0, 100);
        assert!(persistence.persist("20m FT8", 14_074_000.0, &d));
        // Reopen through a fresh store handle to prove the row reached the
        // configured path and survives a process restart.
        let reopened = DecoderStore::open(&path);
        let rows = reopened.recent(Some("ft8"), 0, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], "CQ TEST");
        remove_db(&path);
    }
}
