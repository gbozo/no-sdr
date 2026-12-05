//! Gaia Weather — NOAA SWPC space-weather summary for this receiver.
//!
//! The server refreshes once every five minutes, caches one document, and
//! `/api/gaiaweather` serves that cache to clients. There is deliberately no
//! history endpoint. Receiver latitude/longitude weight the geomagnetic part of
//! the propagation score and decide which day/night column is current.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, Timelike, Utc};
use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::Config;

const POLL_SECS: u64 = 300;
const SOLAR_FLUX_URL: &str = "https://services.swpc.noaa.gov/json/f107_cm_flux.json";
const K_INDEX_URL: &str = "https://services.swpc.noaa.gov/products/noaa-planetary-k-index.json";
const SOLAR_WIND_URL: &str = "https://services.swpc.noaa.gov/json/rtsw/rtsw_mag_1m.json";
const XRAY_URL: &str = "https://services.swpc.noaa.gov/json/goes/primary/xrays-6-hour.json";
const WIND_SPEED_URL: &str = "https://services.swpc.noaa.gov/json/rtsw/rtsw_wind_1m.json";
const SSN_URL: &str = "https://services.swpc.noaa.gov/json/solar-cycle/swpc_observed_ssn.json";
const SCALES_URL: &str = "https://services.swpc.noaa.gov/products/noaa-scales.json";

const GEOMAG_POLE_LAT: f64 = 80.7;
const GEOMAG_POLE_LON: f64 = -72.7;

const QUALITY_EXCELLENT_AT: f64 = 2.95;
const QUALITY_GOOD_AT: f64 = 1.90;
const QUALITY_FAIR_AT: f64 = 0.95;

fn clamp_float(value: f64, lo: f64, hi: f64) -> f64 {
    value.max(lo).min(hi)
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ForecastData {
    pub geomagnetic_storm: String,
    pub radio_blackout: String,
    pub solar_radiation: String,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub g_scale: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub g_text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r_scale: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r_text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r_minor_prob: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r_major_prob: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub s_scale: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub s_text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub s_prob: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GaiaWeatherData {
    pub solar_flux: f64,
    pub k_index: i32,
    pub kp: f64,
    pub k_index_status: String,
    pub a_index: i32,
    pub solar_wind_bz: f64,
    pub solar_wind_speed: f64,
    pub xray_flux: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sunspot_number: Option<f64>,
    pub observed_r_scale: i32,
    pub band_conditions_day: BTreeMap<String, String>,
    pub band_conditions_night: BTreeMap<String, String>,
    pub propagation_quality: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forecast: Option<ForecastData>,
    pub last_update: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stale: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_day: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SolarFluxRow {
    #[serde(default)]
    flux: f64,
}

#[derive(Debug, Deserialize)]
struct KIndexRow {
    #[serde(default)]
    #[serde(rename = "Kp")]
    kp: Option<f64>,
    #[serde(default)]
    a_running: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct SolarWindRow {
    #[serde(default)]
    bz_gsm: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct XrayRow {
    #[serde(default)]
    energy: String,
    #[serde(default)]
    flux: f64,
}

#[derive(Debug, Deserialize)]
struct WindSpeedRow {
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    proton_speed: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct SsnRow {
    #[serde(default)]
    swpc_ssn: Option<f64>,
}

#[derive(Debug, Deserialize, Default)]
struct ScaleR {
    #[serde(default)]
    #[serde(rename = "Scale")]
    scale: Option<String>,
    #[serde(default)]
    #[serde(rename = "Text")]
    text: Option<String>,
    #[serde(default)]
    #[serde(rename = "MinorProb")]
    minor_prob: Option<String>,
    #[serde(default)]
    #[serde(rename = "MajorProb")]
    major_prob: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ScaleS {
    #[serde(default)]
    #[serde(rename = "Scale")]
    scale: Option<String>,
    #[serde(default)]
    #[serde(rename = "Text")]
    text: Option<String>,
    #[serde(default)]
    #[serde(rename = "Prob")]
    prob: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ScaleG {
    #[serde(default)]
    #[serde(rename = "Scale")]
    scale: Option<String>,
    #[serde(default)]
    #[serde(rename = "Text")]
    text: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ScaleDay {
    #[serde(default)]
    #[serde(rename = "R")]
    r: ScaleR,
    #[serde(default)]
    #[serde(rename = "S")]
    s: ScaleS,
    #[serde(default)]
    #[serde(rename = "G")]
    g: ScaleG,
}

pub struct GaiaWeatherService {
    cfg: Arc<RwLock<Config>>,
    client: reqwest::Client,
    cache: RwLock<Option<GaiaWeatherData>>,
}

impl GaiaWeatherService {
    pub fn new(cfg: Arc<RwLock<Config>>) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("no-sdr/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            cfg,
            client,
            cache: RwLock::new(None),
        })
    }

    /// Start the five-minute NOAA poll. The first tick fetches immediately.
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

    /// Cached document for HTTP clients. `None` until the first attempt has
    /// produced something.
    pub fn get(&self) -> Option<GaiaWeatherData> {
        self.cache.read().clone()
    }

    async fn fetch_json<T: DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let response = response.error_for_status().map_err(|e| e.to_string())?;
        response.json::<T>().await.map_err(|e| e.to_string())
    }

    async fn fetch_solar_flux(&self) -> Result<f64, String> {
        let rows: Vec<SolarFluxRow> = self.fetch_json(SOLAR_FLUX_URL).await?;
        rows.iter()
            .rev()
            .find(|row| row.flux.is_finite() && row.flux > 0.0)
            .map(|row| row.flux)
            .ok_or_else(|| "no solar flux rows".to_string())
    }

    async fn fetch_k_index(&self) -> Result<(i32, f64, i32), String> {
        let rows: Vec<KIndexRow> = self.fetch_json(K_INDEX_URL).await?;
        for row in rows.iter().rev() {
            if let Some(kp) = row.kp.filter(|kp| kp.is_finite()) {
                return Ok((kp.round() as i32, kp, row.a_running.unwrap_or(0)));
            }
        }
        Err("no K-index rows".to_string())
    }

    async fn fetch_solar_wind(&self) -> Result<f64, String> {
        let rows: Vec<SolarWindRow> = self.fetch_json(SOLAR_WIND_URL).await?;
        rows.iter()
            .rev()
            .find_map(|row| row.bz_gsm.filter(|bz| bz.is_finite()))
            .ok_or_else(|| "no solar-wind Bz rows".to_string())
    }

    async fn fetch_xray(&self) -> Result<f64, String> {
        let rows: Vec<XrayRow> = self.fetch_json(XRAY_URL).await?;
        rows.iter()
            .rev()
            .find(|row| row.energy == "0.1-0.8nm" && row.flux.is_finite())
            .map(|row| row.flux)
            .ok_or_else(|| "no long-band X-ray rows".to_string())
    }

    async fn fetch_wind_speed(&self) -> Result<f64, String> {
        let rows: Vec<WindSpeedRow> = self.fetch_json(WIND_SPEED_URL).await?;
        rows.iter()
            .find(|row| row.active == Some(true))
            .or_else(|| rows.first())
            .and_then(|row| row.proton_speed)
            .filter(|value| value.is_finite())
            .ok_or_else(|| "no solar-wind speed rows".to_string())
    }

    async fn fetch_sunspot_number(&self) -> Result<f64, String> {
        let rows: Vec<SsnRow> = self.fetch_json(SSN_URL).await?;
        rows.iter()
            .rev()
            .find_map(|row| row.swpc_ssn.filter(|value| value.is_finite()))
            .ok_or_else(|| "no sunspot-number rows".to_string())
    }

    async fn fetch_scales(&self) -> Result<(ForecastData, i32), String> {
        let days: BTreeMap<String, ScaleDay> = self.fetch_json(SCALES_URL).await?;
        let observed = days.get("0");
        let forecast_day = days
            .iter()
            .find(|(key, _)| key.parse::<i32>().is_ok_and(|n| n >= 1))
            .map(|(_, day)| day);

        let mut forecast = ForecastData::default();
        let observed_r = observed
            .and_then(|day| day.r.scale.as_deref())
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(0);

        if let Some(day) = forecast_day {
            forecast.g_scale = day.g.scale.clone().unwrap_or_default();
            forecast.g_text = day.g.text.clone().unwrap_or_default();
            forecast.r_scale = day.r.scale.clone().unwrap_or_default();
            forecast.r_text = day.r.text.clone().unwrap_or_default();
            forecast.r_minor_prob = day.r.minor_prob.clone().unwrap_or_default();
            forecast.r_major_prob = day.r.major_prob.clone().unwrap_or_default();
            forecast.s_scale = day.s.scale.clone().unwrap_or_default();
            forecast.s_text = day.s.text.clone().unwrap_or_default();
            forecast.s_prob = day.s.prob.clone().unwrap_or_default();

            forecast.geomagnetic_storm = if forecast.g_scale != "" && forecast.g_scale != "0" {
                format!(
                    "G{} - {}",
                    forecast.g_scale,
                    capitalize_first(&forecast.g_text)
                )
            } else {
                "None expected".to_string()
            };

            forecast.radio_blackout = if forecast.r_minor_prob != "" {
                let mut text = format!("{}% chance of R1+ events", forecast.r_minor_prob);
                if forecast.r_major_prob != "" && forecast.r_major_prob != "0" {
                    text.push_str(&format!(", {}% chance of R3+", forecast.r_major_prob));
                }
                text
            } else {
                "None expected".to_string()
            };

            forecast.solar_radiation = if forecast.s_prob != "" && forecast.s_prob != "0" {
                format!("{}% chance of S1+ event", forecast.s_prob)
            } else {
                "None expected".to_string()
            };

            forecast.summary = build_forecast_summary(&forecast);
        }

        Ok((forecast, observed_r))
    }

    async fn refresh(&self) {
        let previous = self.cache.read().clone();
        let now = Utc::now();
        let mut data = GaiaWeatherData {
            last_update: now.to_rfc3339(),
            timestamp: now.to_rfc3339(),
            ..GaiaWeatherData::default()
        };

        let (lat, lon) = {
            let cfg = self.cfg.read();
            (cfg.server.receiver_latitude, cfg.server.receiver_longitude)
        };
        data.is_day = is_daylight(lat, lon);

        match self.fetch_solar_flux().await {
            Ok(value) => data.solar_flux = value,
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: solar flux fetch failed");
                if let Some(prev) = &previous {
                    data.solar_flux = prev.solar_flux;
                }
                data.stale.push("solar_flux".to_string());
            }
        }

        match self.fetch_k_index().await {
            Ok((k_index, kp, a_index)) => {
                data.k_index = k_index;
                data.kp = kp;
                data.a_index = a_index;
            }
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: K-index fetch failed");
                if let Some(prev) = &previous {
                    data.k_index = prev.k_index;
                    data.kp = prev.kp;
                    data.a_index = prev.a_index;
                }
                data.stale.push("k_index".to_string());
            }
        }
        data.k_index_status = k_index_status(data.k_index).to_string();

        match self.fetch_solar_wind().await {
            Ok(value) => data.solar_wind_bz = value,
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: solar wind fetch failed");
                if let Some(prev) = &previous {
                    data.solar_wind_bz = prev.solar_wind_bz;
                }
                data.stale.push("solar_wind_bz".to_string());
            }
        }

        match self.fetch_xray().await {
            Ok(value) => data.xray_flux = value,
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: X-ray fetch failed");
                if let Some(prev) = &previous {
                    data.xray_flux = prev.xray_flux;
                }
                data.stale.push("xray_flux".to_string());
            }
        }

        match self.fetch_wind_speed().await {
            Ok(value) => data.solar_wind_speed = value,
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: solar-wind speed fetch failed");
                if let Some(prev) = &previous {
                    data.solar_wind_speed = prev.solar_wind_speed;
                }
                data.stale.push("solar_wind_speed".to_string());
            }
        }

        match self.fetch_sunspot_number().await {
            Ok(value) => data.sunspot_number = Some(value),
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: sunspot-number fetch failed");
                data.sunspot_number = previous.as_ref().and_then(|prev| prev.sunspot_number);
                data.stale.push("sunspot_number".to_string());
            }
        }

        match self.fetch_scales().await {
            Ok((forecast, observed_r)) => {
                data.forecast = Some(forecast);
                data.observed_r_scale = observed_r;
            }
            Err(error) => {
                tracing::warn!(%error, "Gaia Weather: scales fetch failed");
                if let Some(prev) = &previous {
                    data.forecast = prev.forecast.clone();
                    data.observed_r_scale = prev.observed_r_scale;
                }
                data.stale.push("scales".to_string());
            }
        }

        if data.solar_flux > 0.0 || data.kp > 0.0 {
            data.propagation_quality = calculate_propagation_quality(
                data.solar_flux,
                data.kp,
                data.observed_r_scale,
                data.forecast.as_ref(),
                lat,
                lon,
            );
            data.band_conditions_day =
                calculate_band_conditions(data.solar_flux, data.kp, true, data.forecast.as_ref());
            data.band_conditions_night =
                calculate_band_conditions(data.solar_flux, data.kp, false, data.forecast.as_ref());
        }

        *self.cache.write() = Some(data);
    }
}

fn capitalize_first(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn build_forecast_summary(forecast: &ForecastData) -> String {
    if forecast.geomagnetic_storm == "None expected"
        && forecast.radio_blackout == "None expected"
        && forecast.solar_radiation == "None expected"
    {
        return "Quiet conditions expected for the next 24 hours.".to_string();
    }

    let mut summary = "Space weather for the next 24 hours: ".to_string();
    if forecast.geomagnetic_storm != "None expected" {
        summary.push_str(&format!(
            "Geomagnetic storms reaching {} are likely. ",
            forecast.geomagnetic_storm
        ));
    }
    if !forecast.radio_blackout.is_empty() && forecast.radio_blackout != "None expected" {
        summary.push_str(&format!(
            "Radio blackouts possible ({}). ",
            forecast.radio_blackout
        ));
    }
    if forecast.solar_radiation != "None expected" {
        summary.push_str(&format!(
            "Solar radiation events possible ({}). ",
            forecast.solar_radiation
        ));
    }
    summary
}

fn k_index_status(k_index: i32) -> &'static str {
    match k_index {
        i32::MIN..=2 => "Quiet",
        3..=4 => "Unsettled",
        5..=6 => "Active",
        _ => "Storm",
    }
}

fn flux_score(solar_flux: f64) -> f64 {
    clamp_float(1.35 + (solar_flux - 65.0) * 0.0170, 0.0, 3.6)
}

fn geomagnetic_latitude(lat: f64, lon: f64) -> f64 {
    let lat_r = lat.to_radians();
    let lon_r = lon.to_radians();
    let pole_lat_r = GEOMAG_POLE_LAT.to_radians();
    let pole_lon_r = GEOMAG_POLE_LON.to_radians();
    let sin_geomag = lat_r.sin() * pole_lat_r.sin()
        + lat_r.cos() * pole_lat_r.cos() * (lon_r - pole_lon_r).cos();
    clamp_float(sin_geomag, -1.0, 1.0).asin().to_degrees()
}

fn geomagnetic_penalty(kp: f64, geomag_lat: f64) -> f64 {
    if kp <= 3.0 {
        return 0.0;
    }
    let lat_factor = clamp_float(0.6 + (geomag_lat.abs() - 30.0) * (0.8 / 35.0), 0.6, 1.4);
    0.44 * (kp - 3.0).powf(1.2) * lat_factor
}

fn g_scale_to_kp(g_scale: i32) -> f64 {
    if g_scale <= 0 {
        0.0
    } else {
        (g_scale.min(5) + 4) as f64
    }
}

fn forecast_g_scale(forecast: Option<&ForecastData>) -> i32 {
    let Some(forecast) = forecast else {
        return 0;
    };
    if forecast.geomagnetic_storm == "None expected" {
        return 0;
    }
    if let Ok(value) = forecast.g_scale.parse::<i32>() {
        if value > 0 {
            return value;
        }
    }
    forecast
        .geomagnetic_storm
        .strip_prefix('G')
        .and_then(|rest| rest.chars().next())
        .and_then(|ch| ch.to_digit(10))
        .map(|n| n as i32)
        .unwrap_or(0)
}

fn calculate_propagation_quality(
    solar_flux: f64,
    kp: f64,
    observed_r: i32,
    forecast: Option<&ForecastData>,
    lat: f64,
    lon: f64,
) -> String {
    let mut effective_kp = kp;
    let g = g_scale_to_kp(forecast_g_scale(forecast));
    if g > effective_kp {
        effective_kp = g;
    }

    let geomag_lat = geomagnetic_latitude(lat, lon);
    let mut score = flux_score(solar_flux) - geomagnetic_penalty(effective_kp, geomag_lat);

    match observed_r {
        3.. => return "Poor".to_string(),
        2 => score -= 1.2,
        1 => score -= 0.5,
        _ => {}
    }

    if effective_kp >= 7.0 {
        return "Poor".to_string();
    }

    if score >= QUALITY_EXCELLENT_AT {
        if effective_kp >= 6.0 {
            "Fair".to_string()
        } else {
            "Excellent".to_string()
        }
    } else if score >= QUALITY_GOOD_AT {
        if effective_kp >= 6.0 {
            "Fair".to_string()
        } else {
            "Good".to_string()
        }
    } else if score >= QUALITY_FAIR_AT {
        "Fair".to_string()
    } else {
        "Poor".to_string()
    }
}

fn calculate_band_conditions(
    solar_flux: f64,
    kp: f64,
    is_day: bool,
    forecast: Option<&ForecastData>,
) -> BTreeMap<String, String> {
    let mut conditions = BTreeMap::new();
    let mut effective_kp = kp;
    let g = g_scale_to_kp(forecast_g_scale(forecast));
    if g > effective_kp {
        effective_kp = g;
    }
    let effective_k = (effective_kp + 0.5).min(9.0) as i32;

    if is_day {
        conditions.insert("160m".to_string(), "Poor".to_string());
        conditions.insert(
            "80m".to_string(),
            if effective_k <= 2 { "Fair" } else { "Poor" }.to_string(),
        );
    } else if effective_k <= 3 {
        conditions.insert("160m".to_string(), "Excellent".to_string());
        conditions.insert("80m".to_string(), "Excellent".to_string());
    } else if effective_k <= 5 {
        conditions.insert("160m".to_string(), "Good".to_string());
        conditions.insert("80m".to_string(), "Good".to_string());
    } else {
        conditions.insert("160m".to_string(), "Fair".to_string());
        conditions.insert("80m".to_string(), "Fair".to_string());
    }

    if is_day {
        let quality = if effective_k <= 3 {
            "Good"
        } else if effective_k <= 5 {
            "Fair"
        } else {
            "Poor"
        };
        conditions.insert("60m".to_string(), quality.to_string());
        conditions.insert("40m".to_string(), quality.to_string());
    } else if effective_k <= 3 {
        conditions.insert("60m".to_string(), "Excellent".to_string());
        conditions.insert("40m".to_string(), "Excellent".to_string());
    } else if effective_k <= 5 {
        conditions.insert("60m".to_string(), "Good".to_string());
        conditions.insert("40m".to_string(), "Good".to_string());
    } else {
        conditions.insert("60m".to_string(), "Fair".to_string());
        conditions.insert("40m".to_string(), "Fair".to_string());
    }

    conditions.insert(
        "30m".to_string(),
        if effective_k <= 3 {
            "Good"
        } else if effective_k <= 5 {
            "Fair"
        } else {
            "Poor"
        }
        .to_string(),
    );

    if is_day {
        if solar_flux >= 120.0 && effective_k <= 3 {
            conditions.insert("20m".to_string(), "Excellent".to_string());
            conditions.insert("17m".to_string(), "Good".to_string());
            conditions.insert("15m".to_string(), "Good".to_string());
        } else if solar_flux >= 80.0 && effective_k <= 5 {
            conditions.insert("20m".to_string(), "Good".to_string());
            conditions.insert("17m".to_string(), "Fair".to_string());
            conditions.insert("15m".to_string(), "Fair".to_string());
        } else {
            conditions.insert("20m".to_string(), "Fair".to_string());
            conditions.insert("17m".to_string(), "Poor".to_string());
            conditions.insert("15m".to_string(), "Poor".to_string());
        }
    } else {
        conditions.insert(
            "20m".to_string(),
            if solar_flux >= 150.0 && effective_k <= 2 {
                "Fair"
            } else {
                "Poor"
            }
            .to_string(),
        );
        conditions.insert("17m".to_string(), "Poor".to_string());
        conditions.insert("15m".to_string(), "Poor".to_string());
    }

    if is_day {
        if solar_flux >= 150.0 && effective_k <= 2 {
            conditions.insert("12m".to_string(), "Good".to_string());
            conditions.insert("10m".to_string(), "Good".to_string());
        } else if solar_flux >= 100.0 && effective_k <= 4 {
            conditions.insert("12m".to_string(), "Fair".to_string());
            conditions.insert("10m".to_string(), "Fair".to_string());
        } else {
            conditions.insert("12m".to_string(), "Poor".to_string());
            conditions.insert("10m".to_string(), "Poor".to_string());
        }
    } else {
        conditions.insert("12m".to_string(), "Poor".to_string());
        conditions.insert("10m".to_string(), "Poor".to_string());
    }

    conditions
}

/// Approximate solar altitude for the receiver; `None` when no location is set.
fn is_daylight(lat: f64, lon: f64) -> Option<bool> {
    if !lat.is_finite() || !lon.is_finite() || (lat == 0.0 && lon == 0.0) {
        return None;
    }
    let now = Utc::now();
    let day = now.ordinal() as f64;
    let hour = now.hour() as f64 + now.minute() as f64 / 60.0 + now.second() as f64 / 3600.0;
    let declination =
        23.44_f64.to_radians() * (2.0 * std::f64::consts::PI * (284.0 + day) / 365.0).sin();
    let hour_angle = (hour + lon / 15.0 - 12.0) * 15.0;
    let lat_r = lat.to_radians();
    let altitude = (lat_r.sin() * declination.sin()
        + lat_r.cos() * declination.cos() * hour_angle.to_radians().cos())
    .clamp(-1.0, 1.0)
    .asin()
    .to_degrees();
    Some(altitude > 0.0)
}
