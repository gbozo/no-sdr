//! Native ISM-band decoder.
//!
//! This is an in-tree port of the parts of [rtl_433](https://github.com/merbanan/rtl_433)
//! that matter for a receive-only WebSDR: OOK envelope and pulse detection, the
//! PPM/PWM/PCM/Manchester pulse slicers, a bit buffer, CRC/checksum helpers, and
//! a registry of device decoders. The FSK path keeps the native 868 MHz sensor
//! decoders that were already in the tree.
//!
//! There is no C and no external ISM crate: `ism` is a pure-Rust feature.
//!
//! # Why channels
//!
//! A 2.4 MHz window holds the whole 433 MHz band and a lot of other traffic.
//! One gate on the total power is held open by any strong carrier in the window
//! and then never notices a five-millisecond sensor burst. Each known ISM centre
//! is downconverted to a 300 kHz channel, filtered and gated separately, which
//! is both more sensitive and the only way two devices in the same window can
//! be heard at once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use num_complex::Complex32;
use serde_json::{json, Value};

use crate::config::DecoderConfig;

use super::{RangeSpec, WindowSpec};

mod bitbuffer;
mod crc;
mod ddc;
mod demod;
mod gate;
mod proto;
mod pulse;
mod slice;
mod types;

use ddc::{Ddc, CHANNEL_RATE_HZ};
use gate::{Burst, Gate};
use types::{IsmChannelStatus, IsmFamily, IsmProtocol, IsmReport, IsmStatus};

const INV_U8_SCALE: f32 = 1.0 / 127.5;
const EMIT_INTERVAL_MS: i64 = 500;

/// Debug aid: `ISM_DUMP_DIR=/tmp/ism` writes the first few gated bursts as Cu8
/// files that can be replayed through upstream rtl_433. Never active unless the
/// environment variable is set.
static DUMPED: AtomicU64 = AtomicU64::new(0);

fn dump_burst(burst: &Burst) {
    let Ok(dir) = std::env::var("ISM_DUMP_DIR") else {
        return;
    };
    if DUMPED.fetch_add(1, Ordering::Relaxed) >= 20 {
        return;
    }
    let Ok(_) = std::fs::create_dir_all(&dir) else {
        return;
    };
    let name = format!(
        "{dir}/burst_{:08x}_{:.0}_{:.0}.cu8",
        DUMPED.load(Ordering::Relaxed),
        burst.center_hz,
        burst.rate_hz
    );
    let mut bytes = Vec::with_capacity(burst.iq.len() * 2);
    for z in &burst.iq {
        bytes.push((z.re * 127.5 + 127.5).clamp(0.0, 255.0) as u8);
        bytes.push((z.im * 127.5 + 127.5).clamp(0.0, 255.0) as u8);
    }
    let _ = std::fs::write(name, bytes);
}

/// A familiar ISM band centre. Each one that fits the receiver window gets its
/// own downconverter and gate.
struct Band {
    center_hz: f64,
    label: &'static str,
}

const BANDS: &[Band] = &[
    Band {
        center_hz: 315_000_000.0,
        label: "315 MHz remotes, TPMS",
    },
    Band {
        center_hz: 390_000_000.0,
        label: "390 MHz remotes, garage doors",
    },
    Band {
        center_hz: 433_420_000.0,
        label: "433.42 MHz remotes, sensors",
    },
    Band {
        center_hz: 433_920_000.0,
        label: "433.92 MHz sensors, meters, remotes",
    },
    Band {
        center_hz: 868_300_000.0,
        label: "868.3 MHz sensors, wM-Bus S, Z-Wave",
    },
    Band {
        center_hz: 868_950_000.0,
        label: "868.95 MHz wM-Bus T/C",
    },
    Band {
        center_hz: 915_000_000.0,
        label: "915 MHz sensors (FCC)",
    },
];

/// ISM centres this receiver window can host.
fn live_bands(center_hz: f64, rate_hz: f64) -> Vec<(f64, &'static str)> {
    let half = rate_hz * 0.45;
    BANDS
        .iter()
        .filter(|b| (b.center_hz - center_hz).abs() + CHANNEL_RATE_HZ / 2.0 <= half)
        .map(|b| (b.center_hz, b.label))
        .collect()
}

/// What the UI should draw while the ISM foreground decoder is active.
///
/// The decoder consumes a set of 300 kHz channels, not one narrow passband, so
/// the overlay is the union of those channels and `handled` lists each one. This
/// is what makes the ISM pane behave like every other decoder: a visible band on
/// the main spectrum and waterfall instead of a full-span rectangle that is
/// indistinguishable from no window at all.
pub(crate) fn plan_window(
    dial_hz: f64,
    center_hz: f64,
    rate_hz: f64,
    period_s: f64,
) -> WindowSpec {
    let bands = live_bands(center_hz, rate_hz);
    if bands.is_empty() {
        let window = RangeSpec::new(center_hz - rate_hz * 0.5, center_hz + rate_hz * 0.5);
        return WindowSpec {
            dial_hz,
            handled: vec![(window.clone(), "ISM receiver window".to_string())],
            display: window.clone(),
            window,
            decode_band: None,
            window_kind: "raw",
            tunable: false,
            scope: false,
            expected_audio_hz: 0.0,
            period_s,
        };
    }

    let handled: Vec<(RangeSpec, String)> = bands
        .iter()
        .map(|(f, _)| {
            (
                RangeSpec::new(f - CHANNEL_RATE_HZ / 2.0, f + CHANNEL_RATE_HZ / 2.0),
                format!("ISM {:.3} MHz", f / 1e6),
            )
        })
        .collect();
    let start = handled
        .iter()
        .map(|(r, _)| r.start_hz)
        .fold(f64::INFINITY, f64::min);
    let end = handled
        .iter()
        .map(|(r, _)| r.end_hz)
        .fold(f64::NEG_INFINITY, f64::max);
    let window = RangeSpec::new(start, end);
    WindowSpec {
        dial_hz: window.center_hz(),
        handled,
        display: window.expanded((CHANNEL_RATE_HZ * 0.5).max(25_000.0)),
        window,
        decode_band: None,
        window_kind: "fixed",
        tunable: false,
        scope: true,
        expected_audio_hz: 0.0,
        period_s,
    }
}

/// One downconverted channel.
struct Chan {
    center_hz: f64,
    ddc: Ddc,
    gate: Gate,
    iq: Vec<Complex32>,
    bursts: Vec<Burst>,
    dc_re: f32,
    dc_im: f32,
    dc_primed: bool,
    dc_alpha: f32,
    pending_iq: Vec<Complex32>,
    pending_rate: f64,
    pending_center: f64,
    pending_snr: f32,
    pending_last_ms: i64,
}

impl Chan {
    fn new(rate_in: f64, window_center: f64, center_hz: f64, threshold_db: f32) -> Chan {
        let mut ddc = Ddc::new(rate_in, center_hz - window_center, CHANNEL_RATE_HZ);
        ddc.reset();
        let out_rate = ddc.out_rate;
        Chan {
            center_hz,
            ddc,
            gate: Gate::new(out_rate, center_hz, threshold_db),
            iq: Vec::new(),
            bursts: Vec::new(),
            dc_re: 0.0,
            dc_im: 0.0,
            dc_primed: false,
            dc_alpha: (1.0 - (-std::f64::consts::TAU * 10.0 / out_rate).exp()) as f32,
            pending_iq: Vec::new(),
            pending_rate: out_rate,
            pending_center: center_hz,
            pending_snr: 0.0,
            pending_last_ms: 0,
        }
    }

    fn prepare(&mut self, iq: &[Complex32]) {
        self.iq.clear();
        self.ddc.process(iq, &mut self.iq);
        for z in self.iq.iter_mut() {
            if !self.dc_primed {
                self.dc_re = z.re;
                self.dc_im = z.im;
                self.dc_primed = true;
            }
            self.dc_re += self.dc_alpha * (z.re - self.dc_re);
            self.dc_im += self.dc_alpha * (z.im - self.dc_im);
            z.re -= self.dc_re;
            z.im -= self.dc_im;
        }
        self.bursts.clear();
        self.gate.push(&self.iq, &mut self.bursts);
    }

    fn take_pending(&mut self) -> Option<Burst> {
        if self.pending_iq.is_empty() {
            return None;
        }
        Some(Burst {
            iq: std::mem::take(&mut self.pending_iq),
            rate_hz: self.pending_rate,
            center_hz: self.pending_center,
            snr_db: self.pending_snr,
            truncated: false,
        })
    }
}

pub(crate) struct IsmChannel {
    pub(crate) cfg: DecoderConfig,
    center_hz: f64,
    rate_hz: f64,
    channels: Vec<Chan>,
    scratch: proto::Scratch,
    devices: HashMap<String, IsmReport>,
    bursts_seen: u64,
    decodes: u64,
    last_emit_ms: i64,
    max_devices: usize,
    unidentified: bool,
    pending: Vec<Value>,
}

impl IsmChannel {
    pub(crate) fn new(cfg: &DecoderConfig, center_hz: f64, rate_hz: f64) -> Self {
        let rate_hz = rate_hz.max(1.0);
        let threshold_db = cfg
            .settings
            .get("thresholdDb")
            .and_then(Value::as_f64)
            .unwrap_or(6.0) as f32;
        let max_devices = cfg
            .settings
            .get("maxDevices")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 10_000) as usize;
        let unidentified = cfg
            .settings
            .get("unidentified")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // A channel needs half its width plus room for the filter transition
        // inside the receiver's usable span.
        let mut channels: Vec<Chan> = live_bands(center_hz, rate_hz)
            .into_iter()
            .map(|(f, _)| Chan::new(rate_hz, center_hz, f, threshold_db))
            .collect();
        // An operator can tune anywhere, including between the named bands.
        // Give them one channel at the window centre when nothing else fits.
        if channels.is_empty() {
            channels.push(Chan::new(rate_hz, center_hz, center_hz, threshold_db));
        }

        Self {
            cfg: cfg.clone(),
            center_hz,
            rate_hz,
            channels,
            scratch: proto::Scratch::default(),
            devices: HashMap::new(),
            bursts_seen: 0,
            decodes: 0,
            last_emit_ms: 0,
            max_devices,
            unidentified,
            pending: Vec::new(),
        }
    }

    pub(crate) fn take_results(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.pending)
    }

    pub(crate) fn process_chunk(&mut self, chunk: &[u8], now_ms: i64) {
        if chunk.len() < 2 {
            return;
        }
        let mut iq: Vec<Complex32> = Vec::with_capacity(chunk.len() / 2);
        for pair in chunk.chunks_exact(2) {
            iq.push(Complex32::new(
                (pair[0] as f32 - 127.5) * INV_U8_SCALE,
                (pair[1] as f32 - 127.5) * INV_U8_SCALE,
            ));
        }

        let at = now_ms / 1000;
        let mut decoded = 0usize;
        for i in 0..self.channels.len() {
            self.channels[i].prepare(&iq);
            let mut results = Vec::new();
            let mut unknown = Vec::new();
            let segments = std::mem::take(&mut self.channels[i].bursts);
            let mut completed = Vec::new();
            let max_pending = (6.0 * CHANNEL_RATE_HZ) as usize;
            for segment in segments {
                let chan = &mut self.channels[i];
                if !chan.pending_iq.is_empty() && now_ms - chan.pending_last_ms > 100 {
                    if let Some(b) = chan.take_pending() {
                        completed.push(b);
                    }
                }
                if chan.pending_iq.is_empty() {
                    chan.pending_rate = segment.rate_hz;
                    chan.pending_center = segment.center_hz;
                    chan.pending_snr = 0.0;
                }
                chan.pending_snr = chan.pending_snr.max(segment.snr_db);
                chan.pending_iq.extend_from_slice(&segment.iq);
                chan.pending_last_ms = now_ms;
                if !segment.truncated || chan.pending_iq.len() >= max_pending {
                    if let Some(b) = chan.take_pending() {
                        completed.push(b);
                    }
                }
            }
            for burst in &completed {
                dump_burst(burst);
                let outcome = proto::decode(burst, &mut self.scratch);
                let empty = outcome.decoded.is_empty();
                let (freq_hz, snr_db) = (outcome.freq_hz, outcome.snr_db);
                results.extend(outcome.decoded.into_iter().map(|d| (d, freq_hz, snr_db)));
                if self.unidentified && empty {
                    unknown.push((
                        outcome.class,
                        outcome.measured_baud,
                        outcome.sync_hex,
                        freq_hz,
                        snr_db,
                    ));
                }
            }
            self.bursts_seen += completed.len() as u64;
            for (d, freq_hz, snr_db) in results {
                self.insert(d, freq_hz, snr_db, at);
                decoded += 1;
            }
            for (class, baud, sync_hex, freq_hz, snr_db) in unknown {
                if let Some(d) =
                    proto::unidentified(IsmProtocol::Unidentified, class, baud, &sync_hex, freq_hz)
                {
                    self.insert(d, freq_hz, snr_db, at);
                }
            }
        }

        self.decodes += decoded as u64;

        if now_ms - self.last_emit_ms >= EMIT_INTERVAL_MS {
            self.last_emit_ms = now_ms;
            let reports = self.reports_json();
            let status = self.status_json();
            self.pending.push(reports);
            self.pending.push(status);
        }
    }

    fn reports_json(&self) -> Value {
        let mut devices: Vec<&IsmReport> = self.devices.values().collect();
        devices.sort_by_key(|d| std::cmp::Reverse(d.last_at));
        json!({
            "kind": "reports",
            "devices": devices.iter().map(|d| report_json(d)).collect::<Vec<_>>(),
        })
    }

    fn status_json(&self) -> Value {
        let status = self.status();
        json!({
            "kind": "status",
            "channels": status.channels.iter().map(|c| json!({
                "freqHz": c.freq_hz,
                "label": c.label,
                "live": c.live,
                "reason": c.reason,
            })).collect::<Vec<_>>(),
            "unavailable": status.unavailable,
            "suggestCenterHz": status.suggest_center_hz,
            "bursts": status.bursts,
            "decodes": status.decodes,
            "windowCenterHz": status.window_center_hz,
            "windowRateHz": status.window_rate_hz,
        })
    }

    fn status(&self) -> IsmStatus {
        let mut channels = Vec::new();
        let mut live = 0usize;
        for band in BANDS {
            let chan = self
                .channels
                .iter()
                .find(|c| (c.center_hz - band.center_hz).abs() < 1.0);
            if chan.is_some() {
                live += 1;
            }
            channels.push(IsmChannelStatus {
                freq_hz: band.center_hz,
                label: band.label.to_string(),
                live: chan.is_some(),
                reason: if chan.is_some() {
                    None
                } else {
                    Some("outside the receiver window".into())
                },
            });
        }
        // A fallback channel between the named bands is not one of `BANDS`.
        for chan in &self.channels {
            if !BANDS
                .iter()
                .any(|b| (b.center_hz - chan.center_hz).abs() < 1.0)
            {
                channels.push(IsmChannelStatus {
                    freq_hz: chan.center_hz,
                    label: "receiver window".to_string(),
                    live: true,
                    reason: None,
                });
                live += 1;
            }
        }
        let nearest = BANDS
            .iter()
            .min_by(|a, b| {
                (a.center_hz - self.center_hz)
                    .abs()
                    .total_cmp(&(b.center_hz - self.center_hz).abs())
            })
            .map(|b| b.center_hz);
        IsmStatus {
            channels,
            unavailable: if live == 0 {
                Some("tune near an ISM band to hear devices".to_string())
            } else {
                None
            },
            suggest_center_hz: if live == 0 { nearest } else { None },
            bursts: self.bursts_seen,
            decodes: self.decodes,
            window_center_hz: self.center_hz,
            window_rate_hz: self.rate_hz,
        }
    }

    fn insert(&mut self, d: proto::Decoded, freq_hz: f64, snr_db: f32, at: i64) {
        let model = d.model.clone().unwrap_or_default();
        let key = format!("{}|{}|{}", d.protocol.label(), model, d.device);
        if self.devices.len() >= self.max_devices && !self.devices.contains_key(&key) {
            if let Some(old) = self
                .devices
                .iter()
                .min_by_key(|(_, r)| r.last_at)
                .map(|(k, _)| k.clone())
            {
                self.devices.remove(&old);
            }
        }
        let id = fnv1a(&key);
        let entry = self.devices.entry(key).or_insert_with(|| IsmReport {
            id,
            protocol: d.protocol,
            model: d.model.clone(),
            device: d.device.clone(),
            freq_hz,
            snr_db: snr_db as i16,
            first_at: at,
            last_at: at,
            count: 0,
            readings: Vec::new(),
            extra: Vec::new(),
            encrypted: false,
            raw_hex: String::new(),
        });
        entry.model = d.model;
        entry.device = d.device;
        entry.freq_hz = freq_hz;
        entry.snr_db = snr_db as i16;
        entry.last_at = at;
        entry.count = entry.count.saturating_add(1);
        entry.readings = d.readings;
        entry.extra = d.extra;
        entry.encrypted = d.encrypted;
        entry.raw_hex = d.raw_hex;
    }
}

fn report_json(report: &IsmReport) -> Value {
    let family = if report.protocol == IsmProtocol::Rtl433 {
        IsmFamily::for_model(report.model.as_deref())
    } else {
        report.protocol.family()
    };
    json!({
        "id": report.id,
        "protocol": report.protocol.label(),
        "family": family.label(),
        "kind": report.fmt_kind(),
        "model": report.model,
        "device": report.device,
        "freqHz": report.freq_hz,
        "snrDb": report.snr_db,
        "firstAt": report.first_at,
        "lastAt": report.last_at,
        "count": report.count,
        "readings": report.readings.iter().map(|r| json!({
            "quantity": r.quantity.label(),
            "value": r.value,
            "unit": r.quantity.unit(),
            "decimals": r.quantity.decimals(),
        })).collect::<Vec<_>>(),
        "readingsText": report.fmt_readings(),
        "extra": report.extra,
        "encrypted": report.encrypted,
        "rawHex": report.raw_hex,
    })
}

fn fnv1a(key: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn cfg() -> DecoderConfig {
        DecoderConfig {
            id: "ism-test".into(),
            enabled: true,
            dongle_id: "d1".into(),
            mode: "ism".into(),
            frequency_hz: 433_920_000,
            bandwidth_hz: 2_400_000,
            ..DecoderConfig::default()
        }
    }

    #[test]
    fn channel_builds_for_a_wide_window() {
        let channel = IsmChannel::new(&cfg(), 433_920_000.0, 2_400_000.0);
        assert!(channel
            .channels
            .iter()
            .any(|c| (c.center_hz - 433_920_000.0).abs() < 1.0));
    }

    #[test]
    fn id_is_stable_for_the_same_device() {
        assert_eq!(fnv1a("Nexus|Nexus-TH|12/1"), fnv1a("Nexus|Nexus-TH|12/1"));
        assert_ne!(fnv1a("Nexus|Nexus-TH|12/1"), fnv1a("Nexus|Nexus-TH|12/2"));
    }

    #[test]
    fn the_plan_window_is_the_union_of_live_channels() {
        let w = plan_window(433_920_000.0, 433_920_000.0, 2_400_000.0, 0.0);
        assert_eq!(w.handled.len(), 2);
        assert_eq!(w.window_kind, "fixed");
        assert!(w.window.start_hz <= 433_420_000.0 - 150_000.0);
        assert!(w.window.end_hz >= 433_920_000.0 + 150_000.0);
        assert!(w.window.bandwidth_hz() < 2_400_000.0);
    }

    #[test]
    fn the_status_strip_marks_bands_inside_the_window() {
        let channel = IsmChannel::new(&cfg(), 433_920_000.0, 2_400_000.0);
        let status = channel.status();
        assert!(status
            .channels
            .iter()
            .any(|c| c.live && (c.freq_hz - 433_920_000.0).abs() < 1.0));
        assert!(status.unavailable.is_none());
    }

    #[test]
    fn a_dc_blocked_chunk_does_not_panic() {
        let mut channel = IsmChannel::new(&cfg(), 433_920_000.0, 2_400_000.0);
        let chunk = vec![128u8; 8192];
        channel.process_chunk(&chunk, now_unix() * 1000);
    }

    #[cfg(test)]
    fn now_unix() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    // ---- end-to-end synthetic bursts -----------------------------------

    const TEST_RATE: f64 = 250_000.0;
    const TEST_CARRIER: f64 = 40_000.0;

    fn push_tone(iq: &mut Vec<Complex32>, us: f64, amp: f32, phase: &mut f64) {
        let n = (us * TEST_RATE / 1e6) as usize;
        for _ in 0..n {
            *phase += std::f64::consts::TAU * TEST_CARRIER / TEST_RATE;
            iq.push(Complex32::new(
                amp * phase.cos() as f32,
                amp * phase.sin() as f32,
            ));
        }
    }

    fn quiet(iq: &mut Vec<Complex32>, us: f64, phase: &mut f64) {
        let n = (us * TEST_RATE / 1e6) as usize;
        let mut seed = 0x1234_5678u32;
        for _ in 0..n {
            *phase += std::f64::consts::TAU * TEST_CARRIER / TEST_RATE;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = ((seed >> 8) as f32 / (1 << 24) as f32) - 0.5;
            let a = v * 0.002;
            iq.push(Complex32::new(
                a + 0.002 * phase.cos() as f32,
                a + 0.002 * phase.sin() as f32,
            ));
        }
    }

    fn to_u8(iq: &[Complex32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(iq.len() * 2);
        for z in iq {
            out.push((z.re * 127.5 + 127.5).clamp(0.0, 255.0) as u8);
            out.push((z.im * 127.5 + 127.5).clamp(0.0, 255.0) as u8);
        }
        out
    }

    fn push_ppm_packet(iq: &mut Vec<Complex32>, bits: &[u8], phase: &mut f64) {
        for bit in bits {
            push_tone(iq, 500.0, 0.9, phase);
            quiet(iq, if *bit == 0 { 1000.0 } else { 2000.0 }, phase);
        }
        // The packet's sync gap follows a final pulse of its own.
        push_tone(iq, 500.0, 0.9, phase);
        quiet(iq, 3800.0, phase);
    }

    fn nexus_bits() -> Vec<u8> {
        // id 0x12, battery ok, channel 1, 12.3 C, 85 % RH.
        let bytes = [0x12u8, 0x80, 0x7b, 0xf5, 0x50];
        let mut bits = Vec::new();
        for b in bytes {
            for i in (0..8).rev() {
                bits.push((b >> i) & 1);
            }
        }
        bits.truncate(36);
        bits
    }

    #[test]
    fn a_synthetic_nexus_packet_decodes_end_to_end() {
        let mut iq = Vec::new();
        let mut phase = 0.0;
        quiet(&mut iq, 5000.0, &mut phase);
        let bits = nexus_bits();
        for _ in 0..3 {
            push_ppm_packet(&mut iq, &bits, &mut phase);
        }
        quiet(&mut iq, 30_000.0, &mut phase);

        let mut channel = IsmChannel::new(&cfg(), 433_920_000.0, TEST_RATE);
        channel.process_chunk(&to_u8(&iq), 1_000_000);
        let text = serde_json::to_string(&channel.take_results()).unwrap();
        assert!(text.contains("Nexus-TH"), "no Nexus decode: {text}");
        assert!(text.contains("12.3"), "temperature missing: {text}");
        assert!(text.contains("85"), "humidity missing: {text}");
    }

    fn push_pwm_packet(iq: &mut Vec<Complex32>, bits: &[u8], phase: &mut f64) {
        for bit in bits {
            let long = *bit != 0;
            push_tone(iq, if long { 500.0 } else { 250.0 }, 0.9, phase);
            quiet(iq, if long { 250.0 } else { 500.0 }, phase);
        }
        quiet(iq, 1000.0, phase);
    }

    #[test]
    fn a_synthetic_bresser_3ch_packet_decodes_end_to_end() {
        let logical = [0x5au8, 0x26, 0x45, 0x3a, 0xff];
        let mut bits = Vec::new();
        for b in logical {
            for i in (0..8).rev() {
                bits.push((b >> i) & 1);
            }
        }
        bits.truncate(40);
        let mut iq = Vec::new();
        let mut phase = 0.0;
        quiet(&mut iq, 5000.0, &mut phase);
        for _ in 0..8 {
            push_pwm_packet(&mut iq, &bits, &mut phase);
        }
        quiet(&mut iq, 30_000.0, &mut phase);

        let mut channel = IsmChannel::new(&cfg(), 433_920_000.0, TEST_RATE);
        channel.process_chunk(&to_u8(&iq), 1_000_000);
        let text = serde_json::to_string(&channel.take_results()).unwrap();
        assert!(text.contains("Bresser-3CH"), "no Bresser decode: {text}");
        assert!(text.contains("58"), "humidity missing: {text}");
    }

    #[test]
    fn the_gate_keeps_repeated_ook_packets_together() {
        let mut iq = Vec::new();
        let mut phase = 0.0;
        quiet(&mut iq, 5000.0, &mut phase);
        let bits = nexus_bits();
        for _ in 0..3 {
            push_ppm_packet(&mut iq, &bits, &mut phase);
        }
        quiet(&mut iq, 30_000.0, &mut phase);
        let mut gate = Gate::new(TEST_RATE, 433_920_000.0, 12.0);
        let mut bursts = Vec::new();
        gate.push(&iq, &mut bursts);
        assert_eq!(
            bursts.len(),
            1,
            "three packets 3.8 ms apart must be one burst"
        );
        let pulses = pulse::pulses(&pulse::envelope(&bursts[0].iq), TEST_RATE);
        assert!(
            pulses.len() >= 100,
            "expected 3 x 36 pulses, got {}",
            pulses.len()
        );
    }
}
