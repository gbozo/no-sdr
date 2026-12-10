//! Native raw-IQ decoder workers: ADS-B, AIS, VDL2, HFDL, ISM, NAVTEX,
//! SSTV and WEFAX.
//!
//! These reuse `serverrs::decoders::DecoderManager`, the same pure-Rust
//! workers used by the no-sdr backend, and publish their persisted results as
//! newline-delimited JSON on an optional UDP group.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use serverrs::config::DecoderConfig;
use serverrs::decoders::store::{DecoderStore, HistoryQuery};
use serverrs::decoders::DecoderManager;
use serverrs::ws::WsManager;

use crate::config::{parse_number, Dictionary};
use crate::multicast::UdpSender;
use crate::Error;

/// Keep one batch below the store's history cap while still draining bursts.
const POLL_PAGE: usize = 1_000;
/// Rows re-read around the last timestamp; duplicates are filtered by id.
const POLL_OVERLAP_MS: i64 = 2_000;
const PURGE_INTERVAL: Duration = Duration::from_secs(3_600);

pub struct RawDecoders {
    manager: DecoderManager,
    store: Arc<DecoderStore>,
    dongle_id: String,
    /// Highest row id already published.
    last_id: i64,
    /// Newest `receivedMs` already published (the next query's lower bound).
    last_ms: i64,
    output: Option<UdpSender>,
    count: u64,
    global_retention_days: i64,
    retention: Vec<(String, i64)>,
    next_purge: Instant,
}

/// Extract enabled raw-decoder sections and their per-decoder retention.
///
/// Kept separate from [`RawDecoders::new`] so configuration handling can be
/// tested without starting worker threads or opening a database.
pub(crate) fn collect_sections(
    dict: &Dictionary,
    dongle_id: &str,
) -> (Vec<DecoderConfig>, Vec<(String, i64)>) {
    let mut configs = Vec::new();
    let mut retention = Vec::new();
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
        if !enabled(dict.get(sec, "enabled")) || disabled(dict.get(sec, "disable")) {
            continue;
        }
        let freq = dict.get(sec, "freq").and_then(parse_number).unwrap_or(0.0);
        let bw = dict
            .get(sec, "bandwidth")
            .and_then(parse_number)
            .unwrap_or(0.0) as i32;
        let days = dict
            .get(sec, "retention")
            .or_else(|| dict.get(sec, "retention-days"))
            .and_then(parse_number)
            .unwrap_or(0.0)
            .max(0.0) as i64;
        if days > 0 {
            retention.push((sec.to_string(), days));
        }
        let mut settings = serde_json::Map::new();
        // Pass through any decoder-specific scalar settings.
        for (k, v) in dict.section(sec).map(|s| s.iter()).into_iter().flatten() {
            if matches!(
                k,
                "decoder"
                    | "freq"
                    | "bandwidth"
                    | "data"
                    | "enabled"
                    | "disable"
                    | "retention"
                    | "retention-days"
            ) {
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
            retention_days: days,
            settings,
        });
    }
    (configs, retention)
}

fn enabled(value: Option<&str>) -> bool {
    match value {
        None => true,
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off" | "disabled"
        ),
    }
}

/// `disable = 1` is the C configuration's inverse spelling.
fn disabled(value: Option<&str>) -> bool {
    match value {
        None => false,
        Some(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
    }
}

impl RawDecoders {
    /// Build workers from sections that contain `decoder = adsb|ais|...`.
    pub fn new(dict: &Dictionary, dongle_id: &str) -> Result<Option<Self>, Error> {
        let (configs, retention) = collect_sections(dict, dongle_id);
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
        let global_retention_days = dict
            .get("global", "decoder-retention")
            .or_else(|| dict.get("global", "decoder-retention-days"))
            .and_then(parse_number)
            .unwrap_or(0.0)
            .max(0.0) as i64;
        Ok(Some(Self {
            manager,
            store,
            dongle_id: dongle_id.to_string(),
            last_id: 0,
            last_ms: serverrs::decoders::store::now_ms(),
            output,
            count: 0,
            global_retention_days,
            retention,
            // Apply retention shortly after startup, then hourly.
            next_purge: Instant::now(),
        }))
    }

    pub fn push(&self, center_hz: f64, sample_rate: u32, raw_iq: &[u8]) {
        self.manager
            .push_chunk(&self.dongle_id, center_hz, sample_rate, raw_iq);
    }

    /// Poll the decoder database for new messages and publish them.
    ///
    /// Rows are drained by ascending id, so a burst larger than one SQL page
    /// is neither duplicated nor lost.  The previous timestamp is used with a
    /// small overlap and duplicates are rejected by id, which closes the
    /// insert-after-query race that a "now" cursor would lose.
    pub fn poll(&mut self) -> Vec<Value> {
        self.maybe_purge();
        let rows = self.drain_rows();
        if let Some(out) = &self.output {
            for row in &rows {
                let text = serde_json::to_vec(row).unwrap_or_default();
                let _ = out.send(&text);
            }
        }
        self.count += rows.len() as u64;
        rows
    }

    fn drain_rows(&mut self) -> Vec<Value> {
        let since = self.last_ms.saturating_sub(POLL_OVERLAP_MS).max(0);
        let mut out = Vec::new();
        let mut offset = 0usize;
        loop {
            let query = HistoryQuery {
                since_ms: Some(since),
                limit: POLL_PAGE,
                offset,
                ..Default::default()
            };
            let (page, _) = self.store.history(&query);
            let n = page.len();
            let mut newest_id = self.last_id;
            let mut newest_ms = self.last_ms;
            let mut seen = HashSet::new();
            for row in page {
                let id = row.get("id").and_then(Value::as_i64).unwrap_or(0);
                if id <= self.last_id || !seen.insert(id) {
                    continue;
                }
                let ms = row.get("receivedMs").and_then(Value::as_i64).unwrap_or(0);
                newest_id = newest_id.max(id);
                newest_ms = newest_ms.max(ms);
                out.push(row);
            }
            // Advance only after every row of the page was considered, so a
            // full page does not hide older rows behind the offset cursor.
            self.last_id = newest_id;
            self.last_ms = newest_ms;
            if n < POLL_PAGE || offset >= 50_000 {
                break;
            }
            offset += POLL_PAGE;
        }
        out.sort_by_key(|row| row.get("id").and_then(Value::as_i64).unwrap_or(0));
        // Do not keep re-scanning the whole table when nothing new has been
        // decoded; the overlap still covers rows inserted during this query.
        self.last_ms = self
            .last_ms
            .max(serverrs::decoders::store::now_ms().saturating_sub(POLL_OVERLAP_MS));
        out
    }

    fn maybe_purge(&mut self) {
        let now = Instant::now();
        if now < self.next_purge {
            return;
        }
        self.next_purge = now + PURGE_INTERVAL;
        if self.global_retention_days <= 0 && self.retention.is_empty() {
            return;
        }
        let _ = self
            .store
            .purge_with_decoders(self.global_retention_days, 0, &self.retention);
    }

    pub fn count(&self) -> u64 {
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(text: &str) -> Dictionary {
        Dictionary::parse(text).unwrap()
    }

    #[test]
    fn reads_enabled_raw_sections() {
        let d = dict(
            "[global]\ndecoder-db = /tmp/x.sqlite\ndecoder-retention = 5\n\
             [ADSB]\ndecoder = adsb\nfreq = 1090m\nbandwidth = 2m\nretention = 3\n\
             [AIS]\ndecoder = ais\nfreq = 161.975m\nbandwidth = 25k\n\
             [FT8]\ndecoder = ft8\nfreq = 14.074m\n",
        );
        let (configs, retention) = collect_sections(&d, "d1");
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].mode, "adsb");
        assert_eq!(configs[0].frequency_hz, 1_090_000_000);
        assert_eq!(configs[0].bandwidth_hz, 2_000_000);
        assert_eq!(configs[0].retention_days, 3);
        assert!(configs[0].settings.is_empty());
        assert_eq!(retention, vec![("ADSB".to_string(), 3)]);
    }

    #[test]
    fn disabled_sections_are_skipped() {
        let d = dict("[ADSB]\ndecoder = adsb\nenabled = false\nfreq = 1090m\n");
        assert!(collect_sections(&d, "d1").0.is_empty());
        let d = dict("[ADSB]\ndecoder = adsb\nenabled = yes\nfreq = 1090m\n");
        assert_eq!(collect_sections(&d, "d1").0.len(), 1);
        // C spells it the other way round.
        let d = dict("[ADSB]\ndecoder = adsb\ndisable = 1\nfreq = 1090m\n");
        assert!(collect_sections(&d, "d1").0.is_empty());
    }

    #[test]
    fn decoder_specific_settings_survive() {
        let d = dict("[AIS]\ndecoder = ais\nfreq = 161.975m\nchannel = A\nstrict = true\n");
        let (configs, _) = collect_sections(&d, "d1");
        assert_eq!(configs.len(), 1);
        assert_eq!(
            configs[0].settings.get("channel").and_then(Value::as_str),
            Some("A")
        );
        assert_eq!(
            configs[0].settings.get("strict").and_then(Value::as_bool),
            Some(true)
        );
    }
}
