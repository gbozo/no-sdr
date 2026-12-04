//! Native raw-IQ decoder workers: ADS-B, AIS, VDL2, HFDL, ISM, NAVTEX,
//! SSTV and WEFAX.
//!
//! These reuse `serverrs::decoders::DecoderManager`, the same pure-Rust
//! workers used by the no-sdr backend, and publish their persisted results as
//! newline-delimited JSON on an optional UDP group.

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::Value;
use serverrs::config::DecoderConfig;
use serverrs::decoders::store::DecoderStore;
use serverrs::decoders::DecoderManager;
use serverrs::ws::WsManager;

use crate::config::{parse_number, Dictionary};
use crate::multicast::UdpSender;
use crate::Error;

pub struct RawDecoders {
    manager: DecoderManager,
    store: Arc<DecoderStore>,
    dongle_id: String,
    last_ms: i64,
    output: Option<UdpSender>,
    count: u64,
}

impl RawDecoders {
    /// Build workers from sections that contain `decoder = adsb|ais|...`.
    pub fn new(dict: &Dictionary, dongle_id: &str) -> Result<Option<Self>, Error> {
        let mut configs = Vec::new();
        for sec in dict.section_names() {
            if sec.eq_ignore_ascii_case("global") {
                continue;
            }
            let Some(dec) = dict.get(sec, "decoder") else {
                continue;
            };
            if !crate::decoders::is_raw_mode(dec) {
                continue;
            }
            let freq = dict.get(sec, "freq").and_then(parse_number).unwrap_or(0.0);
            let bw = dict
                .get(sec, "bandwidth")
                .and_then(parse_number)
                .unwrap_or(0.0) as i32;
            let mut settings = serde_json::Map::new();
            // Pass through any decoder-specific scalar settings.
            for (k, v) in dict.section(sec).map(|s| s.iter()).into_iter().flatten() {
                if matches!(k, "decoder" | "freq" | "bandwidth" | "data" | "enabled") {
                    continue;
                }
                if let Some(n) = parse_number(v) {
                    if let Some(i) = serde_json::Number::from_f64(n) {
                        settings.insert(k.to_string(), Value::Number(i));
                    }
                } else if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false") {
                    settings.insert(k.to_string(), Value::Bool(v.eq_ignore_ascii_case("true")));
                } else {
                    settings.insert(k.to_string(), Value::String(v.to_string()));
                }
            }
            configs.push(DecoderConfig {
                id: sec.to_string(),
                enabled: true,
                dongle_id: dongle_id.to_string(),
                mode: dec.to_ascii_lowercase(),
                frequency_hz: freq as i64,
                bandwidth_hz: bw,
                retention_days: 0,
                settings,
            });
        }
        if configs.is_empty() {
            return Ok(None);
        }
        let db = dict.get_string("global", "decoder-db", "decoders.sqlite");
        let store = DecoderStore::open(db);
        let ws = Arc::new(WsManager::new());
        let manager = DecoderManager::new(&configs, ws, store.clone());
        let output = dict
            .get("global", "decoder-data")
            .and_then(|s| crate::multicast::parse_dest(s, 5008).ok())
            .and_then(|d: SocketAddr| UdpSender::new(d, 0, true, None).ok());
        Ok(Some(Self {
            manager,
            store,
            dongle_id: dongle_id.to_string(),
            last_ms: serverrs::decoders::store::now_ms(),
            output,
            count: 0,
        }))
    }

    pub fn push(&self, center_hz: f64, sample_rate: u32, raw_iq: &[u8]) {
        self.manager
            .push_chunk(&self.dongle_id, center_hz, sample_rate, raw_iq);
    }

    /// Poll the decoder database for new messages and publish them.
    pub fn poll(&mut self) -> Vec<Value> {
        let now = serverrs::decoders::store::now_ms();
        let rows = self.store.recent(None, self.last_ms, 200);
        self.last_ms = now;
        if let Some(out) = &self.output {
            for row in &rows {
                let text = serde_json::to_vec(row).unwrap_or_default();
                let _ = out.send(&text);
            }
        }
        self.count += rows.len() as u64;
        rows
    }

    pub fn count(&self) -> u64 {
        self.count
    }
}
