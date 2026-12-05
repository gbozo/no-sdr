//! Live HF propagation inputs for the planetary-weather page.
//!
//! KC2G publishes the GIRO ionosonde feed and the current MUF(3000) /
//! foF2 contour maps. The station feed does not send a CORS header, so
//! the server caches and re-serves all three together for the browser.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde::Serialize;
use serde_json::Value;

const POLL_SECS: u64 = 600;
const STATIONS_URL: &str = "https://prop.kc2g.com/api/stations.json";
const MUFD_URL: &str = "https://prop.kc2g.com/renders/current/mufd-normal-now.geojson";
const FOF2_URL: &str = "https://prop.kc2g.com/renders/current/fof2-normal-now.geojson";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PropagationData {
    pub generated_at_ms: u64,
    pub stations: Value,
    pub mufd: Value,
    pub fof2: Value,
}

pub struct PropagationService {
    client: reqwest::Client,
    cache: RwLock<Option<PropagationData>>,
}

impl PropagationService {
    pub fn new() -> Arc<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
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

    pub fn get(&self) -> Option<PropagationData> {
        self.cache.read().clone()
    }

    async fn refresh(&self) {
        let previous = self.cache.read().clone();
        let (stations, mufd, fof2) = tokio::join!(
            self.fetch_json(STATIONS_URL),
            self.fetch_json(MUFD_URL),
            self.fetch_json(FOF2_URL),
        );

        let fallback = |old: Option<&Value>| old.cloned().unwrap_or(Value::Null);
        let data = PropagationData {
            generated_at_ms: now_ms(),
            stations: stations
                .unwrap_or_else(|_| fallback(previous.as_ref().map(|p| &p.stations))),
            mufd: mufd.unwrap_or_else(|_| fallback(previous.as_ref().map(|p| &p.mufd))),
            fof2: fof2.unwrap_or_else(|_| fallback(previous.as_ref().map(|p| &p.fof2))),
        };
        *self.cache.write() = Some(data);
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
