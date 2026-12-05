//! Satellite catalogue, transponder schedules and TLEs.
//!
//! SatNOGS DB does not send a CORS header, so the server caches the active
//! satellite list, transmitter schedule and latest TLEs together and serves a
//! compact snapshot to the browser. The browser does the SGP4 propagation and
//! pass prediction locally.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde_json::{json, Value};

const POLL_SECS: u64 = 3600;
const SATELLITES_URL: &str = "https://db.satnogs.org/api/satellites/?format=json";
const TRANSMITTERS_URL: &str = "https://db.satnogs.org/api/transmitters/?format=json";
const TLE_URL: &str = "https://db.satnogs.org/api/tle/?format=json";

#[derive(Clone)]
pub struct SatellitesData {
    pub generated_at_ms: u64,
    pub satellites: Value,
    pub transmitters: Value,
    pub tles: Value,
}

pub struct SatellitesService {
    client: reqwest::Client,
    cache: RwLock<Option<SatellitesData>>,
}

impl SatellitesService {
    pub fn new() -> Arc<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("no-sdr/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            client,
            cache: RwLock::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let service = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(POLL_SECS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                service.refresh().await;
            }
        });
    }

    pub fn get(&self) -> Option<SatellitesData> {
        self.cache.read().clone()
    }

    async fn refresh(&self) {
        let (satellites, transmitters, tles) = tokio::join!(
            self.fetch_json(SATELLITES_URL),
            self.fetch_json(TRANSMITTERS_URL),
            self.fetch_json(TLE_URL),
        );

        let (Ok(satellites), Ok(transmitters), Ok(tles)) = (satellites, transmitters, tles) else {
            if self.cache.read().is_none() {
                tracing::warn!("satellite catalogue refresh failed before first snapshot");
            }
            return;
        };

        let tles = as_array(&tles);
        let tle_norads: HashSet<i64> = tles
            .iter()
            .filter(|tle| tle.get("tle1").and_then(Value::as_str).is_some())
            .filter(|tle| tle.get("tle2").and_then(Value::as_str).is_some())
            .filter_map(|tle| tle.get("norad_cat_id").and_then(as_i64))
            .collect();

        let mut satellite_norads = HashSet::new();
        let mut compact_satellites = Vec::new();
        for sat in as_array(&satellites) {
            let Some(norad) = sat.get("norad_cat_id").and_then(as_i64) else {
                continue;
            };
            if !tle_norads.contains(&norad)
                || !sat.get("decayed").map(Value::is_null).unwrap_or(true)
            {
                continue;
            }
            satellite_norads.insert(norad);
            compact_satellites.push(json!({
                "satId": sat.get("sat_id").cloned().unwrap_or(Value::Null),
                "norad": norad,
                "name": sat.get("name").cloned().unwrap_or(Value::Null),
                "names": sat.get("names").cloned().unwrap_or(Value::Null),
                "status": sat.get("status").cloned().unwrap_or(Value::Null),
                "launched": sat.get("launched").cloned().unwrap_or(Value::Null),
                "image": sat.get("image").cloned().unwrap_or(Value::Null),
                "countries": sat.get("countries").cloned().unwrap_or(Value::Null),
                "operator": sat.get("operator").cloned().unwrap_or(Value::Null),
                "telemetries": sat.get("telemetries").cloned().unwrap_or(Value::Null),
                "updated": sat.get("updated").cloned().unwrap_or(Value::Null),
            }));
        }
        compact_satellites.sort_by(|a, b| {
            a.get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
        });

        let mut compact_transmitters = Vec::new();
        for tx in as_array(&transmitters) {
            let Some(norad) = tx.get("norad_cat_id").and_then(as_i64) else {
                continue;
            };
            if !satellite_norads.contains(&norad)
                || tx.get("alive").and_then(Value::as_bool) != Some(true)
                || tx.get("downlink_low").and_then(as_i64).unwrap_or(0) <= 0
            {
                continue;
            }
            compact_transmitters.push(json!({
                "uuid": tx.get("uuid").cloned().unwrap_or(Value::Null),
                "satId": tx.get("sat_id").cloned().unwrap_or(Value::Null),
                "norad": norad,
                "description": tx.get("description").cloned().unwrap_or(Value::Null),
                "alive": true,
                "mode": tx.get("mode").cloned().unwrap_or(Value::Null),
                "downlinkLow": tx.get("downlink_low").cloned().unwrap_or(Value::Null),
                "downlinkHigh": tx.get("downlink_high").cloned().unwrap_or(Value::Null),
                "uplinkLow": tx.get("uplink_low").cloned().unwrap_or(Value::Null),
                "uplinkHigh": tx.get("uplink_high").cloned().unwrap_or(Value::Null),
                "invert": tx.get("invert").cloned().unwrap_or(Value::Null),
                "baud": tx.get("baud").cloned().unwrap_or(Value::Null),
                "status": tx.get("status").cloned().unwrap_or(Value::Null),
                "service": tx.get("service").cloned().unwrap_or(Value::Null),
                "updated": tx.get("updated").cloned().unwrap_or(Value::Null),
            }));
        }
        compact_transmitters
            .sort_by_key(|tx| tx.get("downlinkLow").and_then(as_i64).unwrap_or(i64::MAX));

        let mut compact_tles = Vec::new();
        for tle in tles {
            let Some(norad) = tle.get("norad_cat_id").and_then(as_i64) else {
                continue;
            };
            if !satellite_norads.contains(&norad) {
                continue;
            }
            compact_tles.push(json!({
                "norad": norad,
                "satId": tle.get("sat_id").cloned().unwrap_or(Value::Null),
                "tle0": tle.get("tle0").cloned().unwrap_or(Value::Null),
                "tle1": tle.get("tle1").cloned().unwrap_or(Value::Null),
                "tle2": tle.get("tle2").cloned().unwrap_or(Value::Null),
                "updated": tle.get("updated").cloned().unwrap_or(Value::Null),
            }));
        }

        *self.cache.write() = Some(SatellitesData {
            generated_at_ms: now_ms(),
            satellites: Value::Array(compact_satellites),
            transmitters: Value::Array(compact_transmitters),
            tles: Value::Array(compact_tles),
        });
    }

    async fn fetch_json(&self, url: &str) -> Result<Value, String> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let response = response.error_for_status().map_err(|e| e.to_string())?;
        response.json::<Value>().await.map_err(|e| e.to_string())
    }
}

fn as_array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
