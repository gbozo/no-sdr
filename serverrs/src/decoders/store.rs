//! SQLite persistence for decoder results.
//!
//! One connection guarded by a mutex is enough for the decoder workers and the
//! read API: writes are small, occasional and ordered. WAL keeps readers from
//! blocking a slot's insert.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Aggregated rows for the public decode analytics page.
#[derive(Default)]
struct CallsignStat {
    count: i64,
    last_ms: i64,
    frequencies: HashMap<i64, i64>,
}

#[derive(Default)]
struct CountryStat {
    count: i64,
    modes: HashMap<String, i64>,
}

use parking_lot::Mutex;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use tracing::{info, warn};

/// One decoded message as written to SQLite.
pub struct DecoderRecord<'a> {
    pub decoder_id: &'a str,
    pub dongle_id: &'a str,
    pub mode: &'a str,
    pub text: &'a str,
    pub frequency_hz: f64,
    pub audio_hz: f64,
    pub snr_db: f64,
    pub dt_sec: f64,
    pub period: i64,
    pub payload: &'a str,
}

/// Which configured decoders may appear in a public API response, and how long
/// each decoder's rows remain visible.
#[derive(Debug, Clone, Default)]
pub struct HistoryVisibility {
    /// Configured decoder id and its effective retention in days. 0 means no
    /// age cutoff for that decoder.
    pub decoders: Vec<(String, i64)>,
    /// Retention applied to foreground (`client-*`) decoders and to any
    /// decoder no longer present in the configuration.
    pub global_retention_days: i64,
}

/// Filters for the persisted-message history API.
#[derive(Debug, Clone, Default)]
pub struct HistoryQuery {
    pub mode: Option<String>,
    pub decoder_id: Option<String>,
    pub dongle_id: Option<String>,
    pub search: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub limit: usize,
    pub offset: usize,
    /// `None` disables configuration-based filtering (admin/audit mode).
    pub visibility: Option<HistoryVisibility>,
    /// Query time used to evaluate visibility retention. 0 means "now".
    pub now_ms: i64,
}

/// Rows removed by a retention/capacity purge.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct PurgeResult {
    pub messages: usize,
    pub entities: usize,
}

/// Decoder result store. A failed open leaves `conn` empty; decoding keeps
/// running and the API simply reports no history.
pub struct DecoderStore {
    conn: Option<Mutex<Connection>>,
    path: PathBuf,
    /// Last entity-table write per decoder/dongle. Snapshots arrive twice a
    /// second; persisting every one would turn an aircraft table into a
    /// thousand-row-per-second write storm for no extra information.
    entity_writes: Mutex<HashMap<String, i64>>,
}

/// Which field of an entity JSON payload is its stable key.
#[derive(Clone, Copy)]
enum EntityKey {
    Icao,
    Mmsi,
}

/// Simplified trajectory kept in the entity payload. It survives restarts and
/// avoids re-storing every raw position while still preserving turns and
/// altitude changes.
const TRAJECTORY_POINT_LIMIT: usize = 240;
const TRAJECTORY_LINE_TOLERANCE: f64 = 0.02;
const TRAJECTORY_ALTITUDE_TOLERANCE_FT: i64 = 500;

#[derive(Debug, Clone)]
struct TrajectoryPoint {
    lat: f64,
    lon: f64,
    altitude_ft: Option<i64>,
}

fn trajectory_point_key(lat: f64, lon: f64) -> String {
    format!("{lat:.6},{lon:.6}")
}

fn parse_trajectory(payload: &Value) -> (Vec<TrajectoryPoint>, Option<String>) {
    let mut points = Vec::new();
    if let Some(rows) = payload.get("trajectory").and_then(Value::as_array) {
        for row in rows {
            let Some(values) = row.as_array() else {
                continue;
            };
            let (Some(lat), Some(lon)) = (
                values.first().and_then(Value::as_f64),
                values.get(1).and_then(Value::as_f64),
            ) else {
                continue;
            };
            if !lat.is_finite() || !lon.is_finite() {
                continue;
            }
            points.push(TrajectoryPoint {
                lat,
                lon,
                altitude_ft: values.get(2).and_then(Value::as_i64),
            });
        }
    }
    let cursor = payload
        .get("trajectoryCursor")
        .and_then(Value::as_str)
        .map(str::to_string);
    (points, cursor)
}

fn parse_track(payload: &Value) -> Vec<(f64, f64)> {
    let Some(rows) = payload.get("track").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let values = row.as_array()?;
            let lat = values.first()?.as_f64()?;
            let lon = values.get(1)?.as_f64()?;
            (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
        })
        .collect()
}

fn trajectory_point_off_line(
    previous: &TrajectoryPoint,
    latest: &TrajectoryPoint,
    next: &TrajectoryPoint,
) -> bool {
    let scale = (((previous.lat + latest.lat) / 2.0) * std::f64::consts::PI / 180.0).cos();
    let bx = previous.lon * scale;
    let ax = latest.lon * scale;
    let cx = next.lon * scale;
    let base = ((ax - bx).powi(2) + (latest.lat - previous.lat).powi(2)).sqrt();
    if base < 1e-9 {
        return false;
    }
    let projection = ((ax - bx) * (cx - bx)
        + (latest.lat - previous.lat) * (next.lat - previous.lat))
        / (base * base);
    if projection <= 1.0 {
        return false;
    }
    let perpendicular =
        ((ax - bx) * (next.lat - previous.lat) - (latest.lat - previous.lat) * (cx - bx)).abs()
            / base;
    perpendicular <= base * TRAJECTORY_LINE_TOLERANCE
}

fn merge_trajectory(
    mut points: Vec<TrajectoryPoint>,
    cursor: Option<String>,
    track: &[(f64, f64)],
    altitude_ft: Option<i64>,
) -> (Vec<TrajectoryPoint>, Option<String>) {
    let mut start = 0;
    if let Some(cursor) = cursor.as_deref() {
        if let Some(index) = track
            .iter()
            .position(|(lat, lon)| trajectory_point_key(*lat, *lon) == cursor)
        {
            start = index + 1;
        } else {
            points.clear();
        }
    }
    let mut last_key = cursor;
    for (lat, lon) in track.iter().skip(start) {
        let key = trajectory_point_key(*lat, *lon);
        if last_key.as_deref() == Some(key.as_str()) {
            continue;
        }
        let next = TrajectoryPoint {
            lat: *lat,
            lon: *lon,
            altitude_ft,
        };
        if points.len() >= 2 {
            let previous = &points[points.len() - 2];
            let latest = &points[points.len() - 1];
            let altitude_change =
                (next.altitude_ft.unwrap_or(0) - latest.altitude_ft.unwrap_or(0)).abs();
            if altitude_change <= TRAJECTORY_ALTITUDE_TOLERANCE_FT
                && trajectory_point_off_line(previous, latest, &next)
            {
                let latest_index = points.len() - 1;
                points[latest_index] = next;
                last_key = Some(key);
                continue;
            }
        }
        points.push(next);
        last_key = Some(key);
    }
    if points.len() > TRAJECTORY_POINT_LIMIT {
        points.drain(..points.len() - TRAJECTORY_POINT_LIMIT);
    }
    (points, last_key)
}

/// Minimum interval between entity-table writes for one decoder. Last-seen
/// timestamps are minute-scale data, so five seconds is plenty.
const ENTITY_WRITE_INTERVAL_MS: i64 = 5_000;

/// Defensive upper bound for one history page.
const MAX_HISTORY_LIMIT: usize = 5_000;

impl DecoderStore {
    pub fn open(path: impl AsRef<Path>) -> Arc<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = match open_connection(&path) {
            Ok(conn) => {
                if let Err(e) = migrate(&conn) {
                    warn!(path = %path.display(), error = %e, "decoder database migration failed");
                    None
                } else {
                    info!(path = %path.display(), "decoder database ready");
                    Some(Mutex::new(conn))
                }
            }
            Err(e) => {
                warn!(path = %path.display(), error = %e, "decoder database unavailable");
                None
            }
        };
        Arc::new(Self {
            conn,
            path,
            entity_writes: Mutex::new(HashMap::new()),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Record a public client action used by the analytics page. The mode
    /// event gives demodulator popularity without storing per-client data.
    pub fn record_client_event(&self, kind: &str, mode: &str) {
        let Some(conn) = &self.conn else {
            return;
        };
        let mode = mode.trim();
        if mode.is_empty() {
            return;
        }
        let conn = conn.lock();
        if let Err(e) = conn.execute(
            "INSERT INTO client_events (received_ms, kind, mode) VALUES (?1, ?2, ?3)",
            params![now_ms(), kind, mode],
        ) {
            warn!(error = %e, "client analytics insert failed");
        }
    }

    pub fn insert(&self, record: &DecoderRecord<'_>) {
        let Some(conn) = &self.conn else {
            return;
        };
        let conn = conn.lock();
        let received_ms = now_ms();
        let result = conn.execute(
            "INSERT INTO decoder_messages
             (decoder_id, dongle_id, mode, received_ms, text, frequency_hz, audio_hz,
              snr_db, dt_sec, period, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                record.decoder_id,
                record.dongle_id,
                record.mode,
                received_ms,
                record.text,
                record.frequency_hz,
                record.audio_hz,
                record.snr_db,
                record.dt_sec,
                record.period,
                record.payload,
            ],
        );
        if let Err(e) = result {
            warn!(error = %e, "decoder database insert failed");
        }
    }

    /// Recent messages for the legacy `/api/decoder/messages` endpoint.
    pub fn recent(&self, mode: Option<&str>, since_ms: i64, limit: usize) -> Vec<Value> {
        let query = HistoryQuery {
            mode: mode.map(str::to_string),
            since_ms: Some(since_ms),
            limit,
            ..Default::default()
        };
        self.history(&query).0
    }

    /// One page of persisted messages plus the total number matching the
    /// filters. Newest first.
    pub fn history(&self, query: &HistoryQuery) -> (Vec<Value>, i64) {
        let Some(conn) = &self.conn else {
            return (Vec::new(), 0);
        };
        let conn = conn.lock();
        let (filter, params) = message_filter(query);
        let count_sql = format!("SELECT COUNT(*) FROM decoder_messages{filter}");
        let total = conn
            .query_row(&count_sql, params_from_iter(params.iter()), |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);

        let limit = query.limit.clamp(1, MAX_HISTORY_LIMIT) as i64;
        let offset = query.offset as i64;
        let sql = format!(
            "SELECT id, decoder_id, dongle_id, mode, received_ms, text,
                    frequency_hz, audio_hz, snr_db, dt_sec, period, payload
             FROM decoder_messages{filter}
             ORDER BY received_ms DESC, id DESC LIMIT ? OFFSET ?"
        );
        let mut page_params = params;
        page_params.push(SqlValue::Integer(limit));
        page_params.push(SqlValue::Integer(offset));

        let Ok(mut stmt) = conn.prepare(&sql) else {
            return (Vec::new(), total);
        };
        let rows = stmt.query_map(params_from_iter(page_params.iter()), row_to_json);
        let out = rows
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        (out, total)
    }

    /// Per-mode and per-decoder message counts for the admin/history summary.
    pub fn summary(&self) -> Value {
        let Some(conn) = &self.conn else {
            return json!({"modes": [], "decoders": [], "total": 0, "entities": []});
        };
        let conn = conn.lock();
        let mut decoders = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT mode, decoder_id, dongle_id, COUNT(*), MAX(received_ms), MIN(received_ms)
             FROM decoder_messages
             GROUP BY mode, decoder_id, dongle_id
             ORDER BY MAX(received_ms) DESC",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok(json!({
                    "mode": row.get::<_, String>(0)?,
                    "decoderId": row.get::<_, String>(1)?,
                    "dongleId": row.get::<_, String>(2)?,
                    "count": row.get::<_, i64>(3)?,
                    "latestMs": row.get::<_, i64>(4)?,
                    "oldestMs": row.get::<_, i64>(5)?,
                }))
            }) {
                decoders.extend(rows.flatten());
            }
        }

        // Aggregate the same rows by mode. Keeping this in Rust avoids a
        // second grouped query and guarantees both views agree.
        let mut modes: HashMap<String, (i64, i64, i64, i64)> = HashMap::new();
        for entry in &decoders {
            let mode = entry["mode"].as_str().unwrap_or_default().to_string();
            let count = entry["count"].as_i64().unwrap_or(0);
            let latest = entry["latestMs"].as_i64().unwrap_or(0);
            let oldest = entry["oldestMs"].as_i64().unwrap_or(0);
            let slot = modes.entry(mode).or_insert((0, 0, i64::MAX, 0));
            slot.0 += count;
            slot.1 += 1;
            slot.2 = slot.2.min(oldest);
            slot.3 = slot.3.max(latest);
        }
        let mut mode_rows: Vec<Value> = modes
            .into_iter()
            .map(|(mode, (count, decoders, oldest, latest))| {
                json!({
                    "mode": mode,
                    "count": count,
                    "decoders": decoders,
                    "oldestMs": oldest,
                    "latestMs": latest,
                })
            })
            .collect();
        mode_rows.sort_by(|a, b| {
            b["count"]
                .as_i64()
                .unwrap_or(0)
                .cmp(&a["count"].as_i64().unwrap_or(0))
        });

        let mut entities = Vec::new();
        if let Ok(mut stmt) = conn
            .prepare("SELECT kind, COUNT(*), MAX(last_seen_ms) FROM decoder_entities GROUP BY kind")
        {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok(json!({
                    "kind": row.get::<_, String>(0)?,
                    "count": row.get::<_, i64>(1)?,
                    "latestMs": row.get::<_, i64>(2)?,
                }))
            }) {
                entities.extend(rows.flatten());
            }
        }

        let total: i64 = decoders
            .iter()
            .map(|entry| entry["count"].as_i64().unwrap_or(0))
            .sum();
        json!({
            "modes": mode_rows,
            "decoders": decoders,
            "entities": entities,
            "total": total,
        })
    }

    /// Public analytics dashboard data. `since_ms == 0` means all retained
    /// history. Aggregation happens here so the browser does not download the
    /// whole message table.
    pub fn analytics(&self, since_ms: i64) -> Value {
        let Some(conn) = &self.conn else {
            return json!({
                "generatedAtMs": now_ms(),
                "sinceMs": since_ms.max(0),
                "totals": { "messages": 0, "decoders": 0, "modes": 0, "entities": 0 },
                "decoders": [], "demods": [], "modes": [], "hourly": [],
                "frequencies": [], "callsigns": [], "countries": [], "grids": [], "positions": []
            });
        };
        let conn = conn.lock();
        let now = now_ms();
        let since = since_ms.max(0).min(now);
        let filter = if since > 0 {
            format!(" WHERE received_ms >= {since}")
        } else {
            String::new()
        };

        let (messages, oldest, newest, decoder_count, mode_count) = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*), MIN(received_ms), MAX(received_ms),
                            COUNT(DISTINCT decoder_id), COUNT(DISTINCT mode)
                     FROM decoder_messages{filter}"
                ),
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or((0, None, None, 0, 0));

        let entities = conn
            .query_row("SELECT COUNT(*) FROM decoder_entities", [], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);

        let mut decoders = Vec::new();
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT mode, decoder_id, COUNT(*), MAX(received_ms)
             FROM decoder_messages{filter}
             GROUP BY mode, decoder_id ORDER BY COUNT(*) DESC LIMIT 100"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok(json!({
                    "mode": row.get::<_, String>(0)?,
                    "decoderId": row.get::<_, String>(1)?,
                    "count": row.get::<_, i64>(2)?,
                    "latestMs": row.get::<_, i64>(3)?,
                }))
            }) {
                decoders.extend(rows.flatten());
            }
        }

        let mut modes = Vec::new();
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT mode, COUNT(*), MAX(received_ms)
             FROM decoder_messages{filter}
             GROUP BY mode ORDER BY COUNT(*) DESC"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok(json!({
                    "mode": row.get::<_, String>(0)?,
                    "count": row.get::<_, i64>(1)?,
                    "latestMs": row.get::<_, i64>(2)?,
                }))
            }) {
                modes.extend(rows.flatten());
            }
        }

        let event_filter = if since > 0 {
            format!(" AND received_ms >= {since}")
        } else {
            String::new()
        };
        let mut demods = Vec::new();
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT mode, COUNT(*) FROM client_events
             WHERE kind = 'demod'{event_filter}
             GROUP BY mode ORDER BY COUNT(*) DESC LIMIT 30"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok(json!({
                    "mode": row.get::<_, String>(0)?,
                    "count": row.get::<_, i64>(1)?,
                }))
            }) {
                demods.extend(rows.flatten());
            }
        }

        // Last 24 hours, always hour buckets including empty hours, so the
        // chart has a stable x-axis even when the range filter is 7d/30d/all.
        const HOUR_MS: i64 = 3_600_000;
        let current_hour = now / HOUR_MS * HOUR_MS;
        let hourly_start = current_hour - 23 * HOUR_MS;
        let mut hourly_counts = vec![0i64; 24];
        if let Ok(mut stmt) = conn.prepare(
            "SELECT (received_ms / 3600000) * 3600000 AS bucket, COUNT(*)
             FROM decoder_messages WHERE received_ms >= ?1 GROUP BY bucket",
        ) {
            if let Ok(rows) = stmt.query_map(params![hourly_start], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            }) {
                for (bucket, count) in rows.flatten() {
                    let index = (bucket - hourly_start) / HOUR_MS;
                    if (0..24).contains(&index) {
                        hourly_counts[index as usize] = count;
                    }
                }
            }
        }
        let hourly: Vec<Value> = hourly_counts
            .into_iter()
            .enumerate()
            .map(|(index, count)| {
                json!({
                    "startMs": hourly_start + index as i64 * HOUR_MS,
                    "count": count,
                })
            })
            .collect();

        let mut frequencies = Vec::new();
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT CAST(ROUND(frequency_hz / 1000.0) * 1000 AS INTEGER) AS f,
                    COUNT(*), GROUP_CONCAT(DISTINCT mode), GROUP_CONCAT(DISTINCT decoder_id)
             FROM decoder_messages{filter}
             GROUP BY f ORDER BY COUNT(*) DESC LIMIT 25"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                let mode_text: String = row.get(2)?;
                let decoder_text: String = row.get(3)?;
                Ok(json!({
                    "frequencyHz": row.get::<_, i64>(0)?,
                    "count": row.get::<_, i64>(1)?,
                    "modes": split_aggregate(&mode_text),
                    "decoders": split_aggregate(&decoder_text),
                }))
            }) {
                frequencies.extend(rows.flatten());
            }
        }

        // Callsigns, countries, grids and map positions need the JSON payloads.
        // Recent rows are enough for a useful leaderboard; the top frequencies
        // and all totals above still cover the full selected range.
        let mut callsign_stats: HashMap<String, CallsignStat> = HashMap::new();
        let mut country_stats: HashMap<String, CountryStat> = HashMap::new();
        let mut grid_counts: HashMap<String, i64> = HashMap::new();
        let mut grid_modes: HashMap<String, HashMap<String, i64>> = HashMap::new();
        let mut positions: HashMap<String, (f64, f64, i64, String)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare(&format!(
            "SELECT mode, text, frequency_hz, received_ms, payload
             FROM decoder_messages{filter}
             ORDER BY received_ms DESC, id DESC LIMIT 50000"
        )) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, f64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            }) {
                for (mode, text, frequency, received, payload_text) in rows.flatten() {
                    let payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
                    let callsign = extract_callsign(&payload, &text);
                    if let Some(callsign) = &callsign {
                        let entry = callsign_stats.entry(callsign.clone()).or_default();
                        entry.count += 1;
                        entry.last_ms = entry.last_ms.max(received);
                        if frequency.is_finite() && frequency > 0.0 {
                            let key = (frequency / 1000.0).round() as i64 * 1000;
                            *entry.frequencies.entry(key).or_default() += 1;
                        }
                    }
                    let country = extract_country(&payload).or_else(|| {
                        callsign
                            .as_deref()
                            .and_then(callsign_country)
                            .map(str::to_string)
                    });
                    if let Some(country) = country {
                        let entry = country_stats.entry(country).or_default();
                        entry.count += 1;
                        *entry.modes.entry(mode.clone()).or_default() += 1;
                    }
                    if let Some(grid) = extract_grid_value(&payload, &mode, &text) {
                        *grid_counts.entry(grid.clone()).or_default() += 1;
                        *grid_modes
                            .entry(grid)
                            .or_default()
                            .entry(mode.clone())
                            .or_default() += 1;
                    }
                    if let Some((lat, lon)) = extract_position(&payload) {
                        let key = format!("{lat:.2},{lon:.2},{mode}");
                        let entry = positions.entry(key).or_insert((lat, lon, 0, mode.clone()));
                        entry.2 += 1;
                    }
                }
            }
        }

        let mut callsigns: Vec<_> = callsign_stats
            .into_iter()
            .map(|(callsign, stat)| {
                let frequency_hz = stat
                    .frequencies
                    .into_iter()
                    .max_by_key(|(_, count)| *count)
                    .map(|(frequency, _)| frequency)
                    .unwrap_or(0);
                (callsign, stat.count, stat.last_ms, frequency_hz)
            })
            .collect();
        callsigns.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        callsigns.truncate(25);
        let callsigns: Vec<Value> = callsigns
            .into_iter()
            .map(|(callsign, count, last_ms, frequency_hz)| {
                json!({
                    "callsign": callsign,
                    "count": count,
                    "lastMs": last_ms,
                    "frequencyHz": frequency_hz,
                })
            })
            .collect();

        let mut countries: Vec<_> = country_stats
            .into_iter()
            .map(|(country, stat)| {
                let mode = stat
                    .modes
                    .into_iter()
                    .max_by_key(|(_, count)| *count)
                    .map(|(mode, _)| mode)
                    .unwrap_or_default();
                (country, stat.count, mode)
            })
            .collect();
        countries.sort_by(|a, b| b.1.cmp(&a.1));
        countries.truncate(15);
        let countries: Vec<Value> = countries
            .into_iter()
            .map(|(country, count, mode)| {
                json!({ "country": country, "count": count, "mode": mode })
            })
            .collect();

        let mut grids: Vec<_> = grid_counts.into_iter().collect();
        grids.sort_by(|a, b| b.1.cmp(&a.1));
        grids.truncate(400);
        let grids: Vec<Value> = grids
            .into_iter()
            .map(|(grid, count)| {
                let mut mode_counts: Vec<(String, i64)> = grid_modes
                    .get(&grid)
                    .map(|modes| {
                        modes
                            .iter()
                            .map(|(mode, count)| (mode.clone(), *count))
                            .collect()
                    })
                    .unwrap_or_default();
                mode_counts.sort_by(|a, b| b.1.cmp(&a.1));
                let mode = mode_counts
                    .first()
                    .map(|(mode, _)| mode.clone())
                    .unwrap_or_default();
                let modes: Vec<Value> = mode_counts
                    .into_iter()
                    .map(|(mode, count)| json!({ "mode": mode, "count": count }))
                    .collect();
                json!({ "grid": grid, "count": count, "mode": mode, "modes": modes })
            })
            .collect();

        let mut positions: Vec<_> = positions.into_values().collect();
        positions.sort_by(|a, b| b.2.cmp(&a.2));
        positions.truncate(300);
        let positions: Vec<Value> = positions
            .into_iter()
            .map(|(lat, lon, count, mode)| {
                json!({ "lat": lat, "lon": lon, "count": count, "mode": mode })
            })
            .collect();

        json!({
            "generatedAtMs": now,
            "sinceMs": since,
            "totals": {
                "messages": messages,
                "decoders": decoder_count,
                "modes": mode_count,
                "entities": entities,
                "oldestMs": oldest,
                "newestMs": newest,
            },
            "decoders": decoders,
            "demods": demods,
            "modes": modes,
            "hourly": hourly,
            "frequencies": frequencies,
            "callsigns": callsigns,
            "countries": countries,
            "grids": grids,
            "positions": positions,
        })
    }

    /// Remove expired rows and enforce the optional row cap. Returns what was
    /// deleted so the maintenance loop can log only meaningful purges.
    pub fn purge(&self, retention_days: i64, max_messages: i64) -> PurgeResult {
        self.purge_with_decoders(retention_days, max_messages, &[])
    }

    /// Apply one decoder's own retention where configured, the global
    /// retention everywhere else, then enforce the global message cap.
    ///
    /// Per-decoder retention is allowed to be longer or shorter than the
    /// global value, so a single blanket DELETE cannot implement it.
    pub fn purge_with_decoders(
        &self,
        retention_days: i64,
        max_messages: i64,
        decoder_retention: &[(String, i64)],
    ) -> PurgeResult {
        let Some(conn) = &self.conn else {
            return PurgeResult::default();
        };
        let conn = conn.lock();
        let mut result = PurgeResult::default();
        let now = now_ms();
        let configured: HashMap<&str, i64> = decoder_retention
            .iter()
            .map(|(id, days)| (id.as_str(), *days))
            .collect();
        let effective_days = |decoder_id: &str| -> i64 {
            if decoder_id.starts_with("client-") {
                return retention_days;
            }
            configured
                .get(decoder_id)
                .copied()
                .filter(|days| *days > 0)
                .unwrap_or(retention_days)
        };

        // Messages: one DELETE per distinct decoder id, using that decoder's
        // effective retention.
        let mut decoder_ids = Vec::new();
        if let Ok(mut stmt) = conn.prepare("SELECT DISTINCT decoder_id FROM decoder_messages") {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                decoder_ids.extend(rows.flatten());
            }
        }
        for decoder_id in decoder_ids {
            let days = effective_days(&decoder_id);
            if days <= 0 {
                continue;
            }
            let cutoff = now - days.saturating_mul(86_400_000);
            result.messages += conn
                .execute(
                    "DELETE FROM decoder_messages
                     WHERE decoder_id = ?1 AND received_ms < ?2",
                    params![decoder_id, cutoff],
                )
                .unwrap_or(0);
        }

        // Entities: group by kind and originating decoder id. The decoder id
        // lives inside the JSON payload so ADS-B/AIS rows follow the same
        // per-decoder policy.
        let mut entity_groups: Vec<(String, Option<String>)> = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT kind, json_extract(payload, '$.decoderId')
             FROM decoder_entities",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            }) {
                entity_groups.extend(rows.flatten());
            }
        }
        for (kind, decoder_id) in entity_groups {
            let days = decoder_id
                .as_deref()
                .map(effective_days)
                .unwrap_or(retention_days);
            if days <= 0 {
                continue;
            }
            let cutoff = now - days.saturating_mul(86_400_000);
            let deleted = match decoder_id {
                Some(decoder_id) => conn.execute(
                    "DELETE FROM decoder_entities
                     WHERE kind = ?1
                       AND json_extract(payload, '$.decoderId') = ?2
                       AND last_seen_ms < ?3",
                    params![kind, decoder_id, cutoff],
                ),
                None => conn.execute(
                    "DELETE FROM decoder_entities
                     WHERE kind = ?1
                       AND json_extract(payload, '$.decoderId') IS NULL
                       AND last_seen_ms < ?2",
                    params![kind, cutoff],
                ),
            }
            .unwrap_or(0);
            result.entities += deleted;
        }

        if max_messages > 0 {
            result.messages += conn
                .execute(
                    "DELETE FROM decoder_messages
                     WHERE id NOT IN (
                         SELECT id FROM decoder_messages
                         ORDER BY received_ms DESC, id DESC LIMIT ?1
                     )",
                    params![max_messages],
                )
                .unwrap_or(0);
        }

        if result.messages > 0 || result.entities > 0 {
            info!(
                messages = result.messages,
                entities = result.entities,
                retention_days,
                max_messages,
                decoder_overrides = decoder_retention.len(),
                "decoder database purged"
            );
        }
        result
    }

    /// Delete all history for one mode, or everything when `mode` is `None`.
    /// ADS-B/AIS messages live in the entity table, so their mode also clears
    /// the corresponding entity kind.
    pub fn clear(&self, mode: Option<&str>) -> PurgeResult {
        let Some(conn) = &self.conn else {
            return PurgeResult::default();
        };
        let conn = conn.lock();
        let mut result = PurgeResult::default();
        let mode = mode.map(str::trim).filter(|value| !value.is_empty());

        if let Some(mode) = mode {
            result.messages += conn
                .execute(
                    "DELETE FROM decoder_messages WHERE mode = ?1 COLLATE NOCASE",
                    params![mode],
                )
                .unwrap_or(0);
            let kind = match mode.to_ascii_lowercase().as_str() {
                "adsb" => Some("aircraft"),
                "ais" => Some("vessel"),
                _ => None,
            };
            if let Some(kind) = kind {
                result.entities += conn
                    .execute(
                        "DELETE FROM decoder_entities WHERE kind = ?1",
                        params![kind],
                    )
                    .unwrap_or(0);
            }
        } else {
            result.messages += conn
                .execute("DELETE FROM decoder_messages", [])
                .unwrap_or(0);
            result.entities += conn
                .execute("DELETE FROM decoder_entities", [])
                .unwrap_or(0);
        }

        if result.messages > 0 || result.entities > 0 {
            info!(
                mode = mode.unwrap_or("*"),
                messages = result.messages,
                entities = result.entities,
                "decoder history cleared"
            );
        }
        result
    }

    /// Upsert one row per aircraft, keyed by its ICAO address.
    ///
    /// ADS-B re-sends the whole table twice a second: writing that into
    /// `decoder_messages` would bury real decodes in position spam, so the
    /// table is kept as keyed entities instead and only changes are written.
    pub fn upsert_aircraft(&self, decoder_id: &str, dongle_id: &str, aircraft: &[Value]) {
        self.upsert_entities(
            "aircraft",
            EntityKey::Icao,
            decoder_id,
            dongle_id,
            aircraft,
            now_ms(),
        );
    }

    /// Merge one ACARS block into a per-registration entity.
    ///
    /// ACARS carries airline application data (flight id, route, times,
    /// fuel/type tags) that the map wants on the aircraft bubble. The address
    /// is the tail number, which is also how the aircraft metadata index maps
    /// an ICAO address to a registration, so this row is the join key.
    pub fn upsert_acars(&self, decoder_id: &str, dongle_id: &str, data: &Value) {
        let Some(conn) = &self.conn else {
            return;
        };
        let Some(acars) = data.get("acars") else {
            return;
        };
        let Some(address) = acars.get("address").and_then(Value::as_str) else {
            return;
        };
        let address = address.trim().trim_matches('.').trim();
        if address.is_empty() {
            return;
        }
        let key = address.to_ascii_uppercase();
        let now = now_ms();
        let conn = conn.lock();
        let existing: Option<(String, i64)> = conn
            .query_row(
                "SELECT payload, first_seen_ms FROM decoder_entities
                 WHERE kind = 'acars' AND entity_key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (mut payload, first_seen) = existing
            .and_then(|(text, first)| {
                serde_json::from_str::<Value>(&text)
                    .ok()
                    .map(|v| (v, first))
            })
            .unwrap_or_else(|| (json!({}), now));
        if !payload.is_object() {
            payload = json!({});
        }
        let Some(object) = payload.as_object_mut() else {
            return;
        };
        object.insert("decoderId".to_string(), json!(decoder_id));
        object.insert("dongleId".to_string(), json!(dongle_id));
        object.insert("address".to_string(), json!(address));
        object.insert("lastSeenMs".to_string(), json!(now));
        for field in [
            "mode", "ack", "label", "blockId", "text", "flight", "msgNo", "body", "crcOk", "at",
        ] {
            if let Some(value) = acars.get(field) {
                object.insert(field.to_string(), value.clone());
            }
        }
        // Keep fields across blocks: one message may carry the route, another
        // the fuel figure, and the aircraft bubble should show both.
        if let Some(fields) = acars.get("fields").and_then(Value::as_object) {
            let entry = object
                .entry("fields".to_string())
                .or_insert_with(|| json!({}));
            if let Some(map) = entry.as_object_mut() {
                for (name, value) in fields {
                    map.insert(name.clone(), value.clone());
                }
            }
        }
        for field in ["lat", "lon", "callsign"] {
            if let Some(value) = data.get(field) {
                object.insert(field.to_string(), value.clone());
            }
        }
        if let Some(text) = data.get("text") {
            object.insert("lastText".to_string(), text.clone());
        }
        let _ = conn.execute(
            "INSERT INTO decoder_entities
             (kind, entity_key, payload, first_seen_ms, last_seen_ms)
             VALUES ('acars', ?1, ?2, ?3, ?4)
             ON CONFLICT(kind, entity_key) DO UPDATE SET
                 payload = excluded.payload,
                 first_seen_ms = MIN(decoder_entities.first_seen_ms, excluded.first_seen_ms),
                 last_seen_ms = excluded.last_seen_ms",
            params![key, payload.to_string(), first_seen, now],
        );
    }

    pub fn upsert_vessels(&self, decoder_id: &str, dongle_id: &str, vessels: &[Value]) {
        self.upsert_entities(
            "vessel",
            EntityKey::Mmsi,
            decoder_id,
            dongle_id,
            vessels,
            now_ms(),
        );
    }

    #[cfg(test)]
    fn upsert_aircraft_at(&self, decoder_id: &str, dongle_id: &str, aircraft: &[Value], now: i64) {
        self.upsert_entities(
            "aircraft",
            EntityKey::Icao,
            decoder_id,
            dongle_id,
            aircraft,
            now,
        );
    }

    fn upsert_entities(
        &self,
        kind: &str,
        key_kind: EntityKey,
        decoder_id: &str,
        dongle_id: &str,
        entities: &[Value],
        now: i64,
    ) {
        let Some(conn) = &self.conn else {
            return;
        };
        if entities.is_empty() {
            return;
        }
        let write_key = format!("{kind}\u{1f}{decoder_id}\u{1f}{dongle_id}");
        {
            let mut writes = self.entity_writes.lock();
            if let Some(last) = writes.get(&write_key) {
                if now - *last < ENTITY_WRITE_INTERVAL_MS {
                    return;
                }
            }
            writes.insert(write_key, now);
        }
        let conn = conn.lock();
        for entry in entities {
            let key = match key_kind {
                EntityKey::Icao => entry
                    .get("icao")
                    .and_then(Value::as_u64)
                    .map(|v| format!("{:06X}", v & 0xff_ffff)),
                EntityKey::Mmsi => entry
                    .get("mmsi")
                    .and_then(Value::as_u64)
                    .map(|v| v.to_string()),
            };
            let Some(key) = key else {
                continue;
            };
            let first_seen = entry
                .get("first_at")
                .and_then(Value::as_i64)
                .filter(|v| *v > 0)
                .map(|s| s.saturating_mul(1000))
                .unwrap_or(now);
            let last_seen = entry
                .get("last_at")
                .and_then(Value::as_i64)
                .filter(|v| *v > 0)
                .map(|s| s.saturating_mul(1000))
                .unwrap_or(now);
            let existing = conn
                .query_row(
                    "SELECT payload FROM decoder_entities WHERE kind = ?1 AND entity_key = ?2",
                    params![kind, key],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten();
            let (mut trajectory, cursor) = existing
                .as_deref()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .as_ref()
                .map(parse_trajectory)
                .unwrap_or_default();
            let track = parse_track(entry);
            let altitude_ft = entry.get("altitude_ft").and_then(Value::as_i64);
            let (merged, cursor) = merge_trajectory(trajectory, cursor, &track, altitude_ft);
            trajectory = merged;

            let mut payload = entry.clone();
            if let Some(object) = payload.as_object_mut() {
                object.insert("decoderId".to_string(), json!(decoder_id));
                object.insert("dongleId".to_string(), json!(dongle_id));
                object.insert(
                    "trajectory".to_string(),
                    Value::Array(
                        trajectory
                            .iter()
                            .map(|point| json!([point.lat, point.lon, point.altitude_ft]))
                            .collect(),
                    ),
                );
                object.insert("trajectoryCursor".to_string(), json!(cursor));
                // The simplified trajectory replaces the raw history in
                // SQLite; the live decoder snapshot still carries `track`.
                object.remove("track");
            }
            let result = conn.execute(
                "INSERT INTO decoder_entities
                 (kind, entity_key, payload, first_seen_ms, last_seen_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(kind, entity_key) DO UPDATE SET
                     payload = excluded.payload,
                     first_seen_ms = MIN(decoder_entities.first_seen_ms, excluded.first_seen_ms),
                     last_seen_ms = excluded.last_seen_ms",
                params![kind, key, payload.to_string(), first_seen, last_seen],
            );
            if let Err(e) = result {
                warn!(error = %e, "decoder entity upsert failed");
            }
        }
    }

    /// Read keyed entities of one kind, newest first.
    pub fn entities(&self, kind: &str, limit: usize) -> Vec<Value> {
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let conn = conn.lock();
        let limit = limit.clamp(1, 5000) as i64;
        let Ok(mut stmt) = conn.prepare(
            "SELECT kind, entity_key, payload, first_seen_ms, last_seen_ms
             FROM decoder_entities
             WHERE kind = ?1
             ORDER BY last_seen_ms DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![kind, limit], |row| {
            let payload: String = row.get(2)?;
            Ok(json!({
                "kind": row.get::<_, String>(0)?,
                "key": row.get::<_, String>(1)?,
                "firstSeenMs": row.get::<_, i64>(3)?,
                "lastSeenMs": row.get::<_, i64>(4)?,
                "payload": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
            }))
        });
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Entities of one kind updated at or after `since_ms`, oldest first.
    pub fn entities_since(&self, kind: &str, since_ms: i64, limit: usize) -> Vec<Value> {
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let conn = conn.lock();
        let limit = limit.clamp(1, 5000) as i64;
        let Ok(mut stmt) = conn.prepare(
            "SELECT kind, entity_key, payload, first_seen_ms, last_seen_ms
             FROM decoder_entities
             WHERE kind = ?1 AND last_seen_ms >= ?2
             ORDER BY last_seen_ms ASC LIMIT ?3",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![kind, since_ms, limit], |row| {
            let payload: String = row.get(2)?;
            Ok(json!({
                "kind": row.get::<_, String>(0)?,
                "key": row.get::<_, String>(1)?,
                "firstSeenMs": row.get::<_, i64>(3)?,
                "lastSeenMs": row.get::<_, i64>(4)?,
                "payload": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
            }))
        });
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Recent persisted decodes that carry a Maidenhead grid, plus FT8-family
    /// rows whose grid may only be extractable from the message text.
    pub fn grid_messages(&self, since_ms: i64, limit: usize) -> Vec<Value> {
        self.decode_messages_matching(
            "received_ms >= ?1 AND (json_extract(payload, '$.grid') IS NOT NULL \
             OR mode IN ('ft8', 'ft4', 'ft2'))",
            since_ms,
            limit,
        )
    }

    /// Recent APRS/HFDL-style decodes carrying latitude/longitude fixes.
    pub fn position_messages(&self, since_ms: i64, limit: usize) -> Vec<Value> {
        self.decode_messages_matching(
            "received_ms >= ?1 AND (json_extract(payload, '$.lat') IS NOT NULL \
             OR json_extract(payload, '$.aprs.lat') IS NOT NULL)",
            since_ms,
            limit,
        )
    }

    fn decode_messages_matching(&self, condition: &str, since_ms: i64, limit: usize) -> Vec<Value> {
        let Some(conn) = &self.conn else {
            return Vec::new();
        };
        let conn = conn.lock();
        let limit = limit.clamp(1, 5000) as i64;
        let sql = format!(
            "SELECT id, decoder_id, dongle_id, mode, received_ms, text,
                    frequency_hz, audio_hz, snr_db, dt_sec, period, payload
             FROM decoder_messages
             WHERE {condition}
             ORDER BY received_ms DESC, id DESC LIMIT ?2"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![since_ms, limit], row_to_json);
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn stats(&self) -> Value {
        let Some(conn) = &self.conn else {
            return json!({"enabled": false, "path": self.path});
        };
        let conn = conn.lock();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM decoder_messages", [], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);
        let entities: i64 = conn
            .query_row("SELECT COUNT(*) FROM decoder_entities", [], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0);
        let (oldest, newest): (Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT MIN(received_ms), MAX(received_ms) FROM decoder_messages",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or((None, None));
        let db_bytes = std::fs::metadata(&self.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        json!({
            "enabled": true,
            "path": self.path,
            "messages": count,
            "entities": entities,
            "oldestMs": oldest,
            "newestMs": newest,
            "dbBytes": db_bytes,
        })
    }
}

/// Build the shared WHERE clause and its positional parameters.
fn message_filter(query: &HistoryQuery) -> (String, Vec<SqlValue>) {
    let mut sql = String::from(" WHERE 1=1");
    let mut params = Vec::new();
    let now = if query.now_ms > 0 {
        query.now_ms
    } else {
        now_ms()
    };

    if let Some(visibility) = &query.visibility {
        sql.push_str(" AND ((decoder_id LIKE 'client-%'");
        if visibility.global_retention_days > 0 {
            sql.push_str(" AND received_ms >= ?");
            params.push(SqlValue::Integer(
                now - visibility.global_retention_days.saturating_mul(86_400_000),
            ));
        }
        sql.push(')');
        for (decoder_id, retention_days) in &visibility.decoders {
            sql.push_str(" OR (decoder_id = ?");
            params.push(SqlValue::Text(decoder_id.clone()));
            if *retention_days > 0 {
                sql.push_str(" AND received_ms >= ?");
                params.push(SqlValue::Integer(
                    now - retention_days.saturating_mul(86_400_000),
                ));
            }
            sql.push(')');
        }
        sql.push(')');
    }

    if let Some(mode) = query
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        sql.push_str(" AND mode = ? COLLATE NOCASE");
        params.push(SqlValue::Text(mode.to_string()));
    }
    if let Some(decoder_id) = query
        .decoder_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        sql.push_str(" AND decoder_id = ?");
        params.push(SqlValue::Text(decoder_id.to_string()));
    }
    if let Some(dongle_id) = query
        .dongle_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        sql.push_str(" AND dongle_id = ?");
        params.push(SqlValue::Text(dongle_id.to_string()));
    }
    if let Some(search) = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        sql.push_str(" AND text LIKE ? ESCAPE '\\'");
        params.push(SqlValue::Text(format!("%{}%", escape_like(search))));
    }
    if let Some(since_ms) = query.since_ms {
        sql.push_str(" AND received_ms >= ?");
        params.push(SqlValue::Integer(since_ms));
    }
    if let Some(until_ms) = query.until_ms {
        sql.push_str(" AND received_ms <= ?");
        params.push(SqlValue::Integer(until_ms));
    }
    (sql, params)
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn open_connection(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=5000;",
    )?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS decoder_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            decoder_id TEXT NOT NULL,
            dongle_id TEXT NOT NULL,
            mode TEXT NOT NULL,
            received_ms INTEGER NOT NULL,
            text TEXT NOT NULL,
            frequency_hz REAL NOT NULL,
            audio_hz REAL NOT NULL,
            snr_db REAL NOT NULL,
            dt_sec REAL NOT NULL,
            period INTEGER NOT NULL,
            payload TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_decoder_messages_mode_time
            ON decoder_messages(mode, received_ms);
        CREATE INDEX IF NOT EXISTS idx_decoder_messages_time
            ON decoder_messages(received_ms);
        CREATE INDEX IF NOT EXISTS idx_decoder_messages_decoder_time
            ON decoder_messages(decoder_id, received_ms);
        CREATE TABLE IF NOT EXISTS decoder_entities (
            kind TEXT NOT NULL,
            entity_key TEXT NOT NULL,
            payload TEXT NOT NULL,
            first_seen_ms INTEGER NOT NULL,
            last_seen_ms INTEGER NOT NULL,
            PRIMARY KEY(kind, entity_key)
        );
        CREATE INDEX IF NOT EXISTS idx_decoder_entities_seen
            ON decoder_entities(last_seen_ms);
        CREATE TABLE IF NOT EXISTS client_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            received_ms INTEGER NOT NULL,
            kind TEXT NOT NULL,
            mode TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_client_events_kind_time
            ON client_events(kind, received_ms);",
    )
}

fn row_to_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let payload: String = row.get(11)?;
    let payload = serde_json::from_str(&payload).unwrap_or(Value::Null);
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "decoderId": row.get::<_, String>(1)?,
        "dongleId": row.get::<_, String>(2)?,
        "mode": row.get::<_, String>(3)?,
        "receivedMs": row.get::<_, i64>(4)?,
        "text": row.get::<_, String>(5)?,
        "frequencyHz": row.get::<_, f64>(6)?,
        "audioHz": row.get::<_, f64>(7)?,
        "snrDb": row.get::<_, f64>(8)?,
        "dtSec": row.get::<_, f64>(9)?,
        "period": row.get::<_, i64>(10)?,
        "payload": payload,
    }))
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn split_aggregate(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

fn extract_callsign(payload: &Value, text: &str) -> Option<String> {
    for path in [
        "/callsign",
        "/from",
        "/src",
        "/flight",
        "/station",
        "/acars/flight",
        "/acars/address",
        "/vessel/name",
    ] {
        if let Some(raw) = payload.pointer(path).and_then(Value::as_str) {
            if let Some(value) = clean_identifier(raw, false) {
                return Some(value);
            }
        }
    }
    text.split_whitespace()
        .find_map(|token| clean_identifier(token, true))
}

fn clean_identifier(raw: &str, require_digit: bool) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase();
    let value = upper.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '/');
    if value.len() < 3 || value.len() > 16 {
        return None;
    }
    let has_alpha = value.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = value.chars().any(|c| c.is_ascii_digit());
    if !has_alpha || (require_digit && !has_digit) {
        return None;
    }
    if ["CQ", "DX", "QRZ", "TEST", "NA", "RR73", "73", "DE"].contains(&value) {
        return None;
    }
    // Four-character Maidenhead squares look like callsigns to a tokeniser.
    if value.len() == 4 {
        let bytes = value.as_bytes();
        if bytes[0].is_ascii_uppercase()
            && bytes[1].is_ascii_uppercase()
            && bytes[2].is_ascii_digit()
            && bytes[3].is_ascii_digit()
        {
            return None;
        }
    }
    Some(value.to_string())
}

fn extract_country(payload: &Value) -> Option<String> {
    for path in [
        "/country",
        "/operatorCountry",
        "/countryCode",
        "/vessel/flag",
    ] {
        if let Some(raw) = payload.pointer(path).and_then(Value::as_str) {
            let value = raw.trim();
            if !value.is_empty() && value.len() <= 48 {
                return Some(value.to_ascii_uppercase());
            }
        }
    }
    None
}

/// Common amateur prefixes. This is intentionally small and only used when a
/// payload has no explicit country/operator country. It covers the callsigns
/// seen most often on HF/VHF; unknown prefixes stay out of the country chart.
fn callsign_country(callsign: &str) -> Option<&'static str> {
    let value = callsign.trim().to_ascii_uppercase();
    const PREFIXES: &[(&str, &str)] = &[
        ("9A", "Croatia"),
        ("9K", "Kuwait"),
        ("4X", "Israel"),
        ("4O", "Montenegro"),
        ("A4", "Oman"),
        ("A6", "United Arab Emirates"),
        ("A7", "Qatar"),
        ("A9", "Bahrain"),
        ("BY", "China"),
        ("BD", "China"),
        ("BG", "China"),
        ("CE", "Chile"),
        ("CO", "Cuba"),
        ("CP", "Bolivia"),
        ("DL", "Germany"),
        ("DK", "Germany"),
        ("DO", "Germany"),
        ("DB", "Germany"),
        ("DS", "South Korea"),
        ("DU", "Philippines"),
        ("EA", "Spain"),
        ("EB", "Spain"),
        ("EC", "Spain"),
        ("ED", "Spain"),
        ("EE", "Spain"),
        ("EF", "Spain"),
        ("EG", "Spain"),
        ("E7", "Bosnia and Herzegovina"),
        ("F", "France"),
        ("G", "United Kingdom"),
        ("HA", "Hungary"),
        ("HC", "Ecuador"),
        ("HF", "Poland"),
        ("HI", "Dominican Republic"),
        ("HK", "Colombia"),
        ("HL", "South Korea"),
        ("HP", "Panama"),
        ("HS", "Thailand"),
        ("JA", "Japan"),
        ("JE", "Japan"),
        ("JF", "Japan"),
        ("JG", "Japan"),
        ("JH", "Japan"),
        ("JR", "Japan"),
        ("KP4", "Puerto Rico"),
        ("LZ", "Bulgaria"),
        ("LU", "Argentina"),
        ("M", "United Kingdom"),
        ("N", "United States"),
        ("OA", "Peru"),
        ("OE", "Austria"),
        ("OK", "Czechia"),
        ("OM", "Slovakia"),
        ("PY", "Brazil"),
        ("RA", "Russia"),
        ("RK", "Russia"),
        ("RV", "Russia"),
        ("RW", "Russia"),
        ("S5", "Slovenia"),
        ("SP", "Poland"),
        ("SQ", "Poland"),
        ("SO", "Poland"),
        ("SN", "Poland"),
        ("SU", "Egypt"),
        ("SV", "Greece"),
        ("SX", "Greece"),
        ("SY", "Greece"),
        ("SZ", "Greece"),
        ("TA", "Turkey"),
        ("TC", "Turkey"),
        ("TI", "Costa Rica"),
        ("UA", "Ukraine"),
        ("UR", "Ukraine"),
        ("UT", "Ukraine"),
        ("UY", "Ukraine"),
        ("VA", "Canada"),
        ("VE", "Canada"),
        ("VK", "Australia"),
        ("VU", "India"),
        ("XE", "Mexico"),
        ("YB", "Indonesia"),
        ("YO", "Romania"),
        ("YU", "Serbia"),
        ("YV", "Venezuela"),
        ("Z3", "North Macedonia"),
        ("ZL", "New Zealand"),
        ("ZS", "South Africa"),
        ("ZR", "South Africa"),
        ("W", "United States"),
        ("K", "United States"),
        ("I", "Italy"),
        ("R", "Russia"),
    ];
    PREFIXES
        .iter()
        .find_map(|(prefix, country)| value.starts_with(prefix).then_some(*country))
}

fn valid_grid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 4 && bytes.len() != 6 {
        return false;
    }
    if !(b'A'..=b'R').contains(&bytes[0]) || !(b'A'..=b'R').contains(&bytes[1]) {
        return false;
    }
    if !bytes[2].is_ascii_digit() || !bytes[3].is_ascii_digit() {
        return false;
    }
    if bytes.len() == 6
        && (!(b'A'..=b'X').contains(&bytes[4]) || !(b'A'..=b'X').contains(&bytes[5]))
    {
        return false;
    }
    // RR73 is a legal Maidenhead square but is an acknowledgement in WSJT
    // decodes, never a station location.
    if value.eq_ignore_ascii_case("RR73") {
        return false;
    }
    true
}

fn extract_grid_value(payload: &Value, mode: &str, text: &str) -> Option<String> {
    if let Some(raw) = payload.get("grid").and_then(Value::as_str) {
        let value = raw.trim().to_ascii_uppercase();
        if valid_grid(&value) {
            return Some(value);
        }
    }
    super::extract_grid(mode, text)
}

fn extract_position(payload: &Value) -> Option<(f64, f64)> {
    let lat = payload
        .get("lat")
        .and_then(Value::as_f64)
        .or_else(|| payload.pointer("/aprs/lat").and_then(Value::as_f64));
    let lon = payload
        .get("lon")
        .and_then(Value::as_f64)
        .or_else(|| payload.pointer("/aprs/lon").and_then(Value::as_f64));
    let (lat, lon) = (lat?, lon?);
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
        || (lat == 0.0 && lon == 0.0)
    {
        return None;
    }
    Some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_and_reads_messages() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let record = DecoderRecord {
            decoder_id: "ft8-20m",
            dongle_id: "d1",
            mode: "ft8",
            text: "CQ N0CALL",
            frequency_hz: 14_074_195.0,
            audio_hz: 1_500.0,
            snr_db: -12.0,
            dt_sec: 0.2,
            period: 42,
            payload: r#"{"text":"CQ N0CALL"}"#,
        };
        store.insert(&record);
        let rows = store.recent(Some("ft8"), 0, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], "CQ N0CALL");
        assert_eq!(rows[0]["mode"], "ft8");
        assert_eq!(rows[0]["frequencyHz"], 14_074_195.0);
    }

    #[test]
    fn analytics_aggregates_callsigns_countries_and_demods() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        store.insert(&DecoderRecord {
            decoder_id: "ft8-20m",
            dongle_id: "d1",
            mode: "ft8",
            text: "CQ SV1TST KM17UX",
            frequency_hz: 14_074_000.0,
            audio_hz: 1_500.0,
            snr_db: -12.0,
            dt_sec: 0.2,
            period: 42,
            payload: r#"{"callsign":"SV1TST","grid":"KM17UX","country":"Greece"}"#,
        });
        store.record_client_event("demod", "usb");

        let analytics = store.analytics(0);
        assert_eq!(analytics["totals"]["messages"], 1);
        assert_eq!(analytics["callsigns"][0]["callsign"], "SV1TST");
        assert_eq!(analytics["countries"][0]["country"], "GREECE");
        assert_eq!(analytics["grids"][0]["grid"], "KM17UX");
        assert_eq!(analytics["demods"][0]["mode"], "usb");
    }

    #[test]
    fn history_filters_paginates_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        for (mode, text, freq) in [
            ("ft8", "CQ N0CALL", 14_074_195.0),
            ("ft8", "CQ K1ABC", 14_074_400.0),
            ("ft4", "CQ DL1ABC", 14_080_100.0),
        ] {
            store.insert(&DecoderRecord {
                decoder_id: "decoder",
                dongle_id: "d1",
                mode,
                text,
                frequency_hz: freq,
                audio_hz: 1_500.0,
                snr_db: -12.0,
                dt_sec: 0.2,
                period: 42,
                payload: "{}",
            });
        }

        let (rows, total) = store.history(&HistoryQuery {
            mode: Some("ft8".to_string()),
            limit: 1,
            ..Default::default()
        });
        assert_eq!(total, 2);
        assert_eq!(rows.len(), 1);

        let (rows, total) = store.history(&HistoryQuery {
            mode: Some("ft8".to_string()),
            offset: 1,
            limit: 1,
            ..Default::default()
        });
        assert_eq!(total, 2);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], "CQ N0CALL");

        let (rows, total) = store.history(&HistoryQuery {
            search: Some("DL1".to_string()),
            ..Default::default()
        });
        assert_eq!(total, 1);
        assert_eq!(rows[0]["text"], "CQ DL1ABC");
    }

    #[test]
    fn purge_removes_old_rows_and_enforces_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        for i in 0..5 {
            store.insert(&DecoderRecord {
                decoder_id: "decoder",
                dongle_id: "d1",
                mode: "ft8",
                text: &format!("message {i}"),
                frequency_hz: 14_074_000.0,
                audio_hz: 1_500.0,
                snr_db: 0.0,
                dt_sec: 0.0,
                period: i,
                payload: "{}",
            });
        }
        let result = store.purge(0, 2);
        assert_eq!(result.messages, 3);
        assert_eq!(store.stats()["messages"], 2);

        let result = store.clear(Some("ft8"));
        assert_eq!(result.messages, 2);
        assert_eq!(store.stats()["messages"], 0);
    }

    fn insert_at(store: &DecoderStore, decoder_id: &str, mode: &str, text: &str, received_ms: i64) {
        let conn = store.conn.as_ref().unwrap().lock();
        conn.execute(
            "INSERT INTO decoder_messages
             (decoder_id, dongle_id, mode, received_ms, text, frequency_hz, audio_hz,
              snr_db, dt_sec, period, payload)
             VALUES (?1, 'd1', ?2, ?3, ?4, 14074000.0, 1500.0, -10.0, 0.0, 1, '{}')",
            params![decoder_id, mode, received_ms, text],
        )
        .unwrap();
    }

    #[test]
    fn per_decoder_retention_overrides_global_retention() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let now = now_ms();
        let old = now - 10 * 86_400_000;
        insert_at(&store, "decoder-a", "ft8", "A old", old);
        insert_at(&store, "decoder-b", "ft8", "B old", old);
        insert_at(&store, "client-1", "ft8", "client old", old);

        let old_secs = old / 1000;
        store.upsert_aircraft_at(
            "adsb-a",
            "d1",
            &[json!({"icao": 0x40621d, "last_at": old_secs})],
            now,
        );
        store.upsert_aircraft_at(
            "adsb-b",
            "d1",
            &[json!({"icao": 0x4ca123, "last_at": old_secs})],
            now + 1,
        );

        let result = store.purge_with_decoders(
            5, // global: 5 days
            0,
            &[
                ("decoder-a".to_string(), 30),
                ("decoder-b".to_string(), 1),
                ("adsb-a".to_string(), 30),
                ("adsb-b".to_string(), 1),
            ],
        );
        assert_eq!(result.messages, 2, "b and the foreground client expire");
        assert_eq!(result.entities, 1, "only adsb-b expires");
        let rows = store.recent(None, 0, 20);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["decoderId"], "decoder-a");
        let aircraft = store.entities("aircraft", 10);
        assert_eq!(aircraft.len(), 1);
        assert_eq!(aircraft[0]["payload"]["decoderId"], "adsb-a");
    }

    #[test]
    fn visibility_hides_removed_decoders_and_respects_retention() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let now = now_ms();
        let old = now - 10 * 86_400_000;
        let recent = now - 86_400_000;
        insert_at(&store, "decoder-a", "ft8", "A old", old);
        insert_at(&store, "decoder-a", "ft8", "A recent", recent);
        insert_at(&store, "decoder-b", "ft8", "B old", old);
        insert_at(&store, "decoder-b", "ft8", "B recent", recent);
        insert_at(&store, "client-1", "ft8", "client old", old);
        insert_at(&store, "client-1", "ft8", "client recent", recent);
        insert_at(&store, "removed", "ft8", "removed recent", recent);

        let visibility = HistoryVisibility {
            decoders: vec![("decoder-a".to_string(), 30), ("decoder-b".to_string(), 1)],
            global_retention_days: 5,
        };
        let (rows, total) = store.history(&HistoryQuery {
            visibility: Some(visibility),
            now_ms: now,
            limit: 20,
            ..Default::default()
        });
        assert_eq!(total, 4);
        let texts: Vec<&str> = rows.iter().filter_map(|row| row["text"].as_str()).collect();
        assert!(texts.contains(&"A old"));
        assert!(texts.contains(&"A recent"));
        assert!(texts.contains(&"B recent"));
        assert!(texts.contains(&"client recent"));
        assert!(!texts.contains(&"B old"));
        assert!(!texts.contains(&"client old"));
        assert!(!texts.contains(&"removed recent"));

        let (_, total_unfiltered) = store.history(&HistoryQuery {
            limit: 20,
            ..Default::default()
        });
        assert_eq!(total_unfiltered, 7);
    }

    #[test]
    fn aircraft_entities_upsert_by_icao() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let first = vec![json!({
            "icao": 0x40621d,
            "callsign": "",
            "altitude_ft": 38000,
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_001,
        })];
        store.upsert_aircraft_at("adsb-local", "d1", &first, 1_760_000_000_000);
        let second = vec![json!({
            "icao": 0x40621d,
            "callsign": "BAW123",
            "lat": 51.5,
            "lon": -0.1,
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_002,
        })];
        store.upsert_aircraft_at("adsb-local", "d1", &second, 1_760_000_010_000);

        let rows = store.entities("aircraft", 10);
        assert_eq!(rows.len(), 1, "one row per ICAO");
        assert_eq!(rows[0]["key"], "40621D");
        assert_eq!(rows[0]["payload"]["callsign"], "BAW123");
        assert_eq!(rows[0]["payload"]["dongleId"], "d1");
        assert_eq!(rows[0]["firstSeenMs"], 1_760_000_000_000i64);
        assert_eq!(rows[0]["lastSeenMs"], 1_760_000_002_000i64);
    }

    #[test]
    fn trajectory_keeps_significant_points_and_altitude_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let t0 = 1_760_000_000_000;
        let first = vec![json!({
            "icao": 0x40621d,
            "altitude_ft": 38_000,
            "track": [[51.0, -0.1], [51.001, -0.1]],
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_001,
        })];
        store.upsert_aircraft_at("adsb-local", "d1", &first, t0);
        let rows = store.entities("aircraft", 10);
        assert_eq!(
            rows[0]["payload"]["trajectory"].as_array().unwrap().len(),
            2
        );
        assert!(rows[0]["payload"].get("track").is_none());

        let second = vec![json!({
            "icao": 0x40621d,
            "altitude_ft": 38_100,
            "track": [[51.0, -0.1], [51.001, -0.1], [51.002, -0.1]],
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_002,
        })];
        store.upsert_aircraft_at("adsb-local", "d1", &second, t0 + 6_000);
        let rows = store.entities("aircraft", 10);
        assert_eq!(
            rows[0]["payload"]["trajectory"].as_array().unwrap().len(),
            2,
            "a collinear point replaces the latest one"
        );

        let third = vec![json!({
            "icao": 0x40621d,
            "altitude_ft": 39_000,
            "track": [[51.0, -0.1], [51.001, -0.1], [51.002, -0.1], [51.003, -0.1]],
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_003,
        })];
        store.upsert_aircraft_at("adsb-local", "d1", &third, t0 + 12_000);
        let rows = store.entities("aircraft", 10);
        assert_eq!(
            rows[0]["payload"]["trajectory"].as_array().unwrap().len(),
            3,
            "a significant altitude change is kept"
        );
    }

    #[test]
    fn vessels_upsert_by_mmsi() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        let first = vec![json!({
            "mmsi": 237123456,
            "name": "",
            "sog_kt": 8.4,
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_001,
        })];
        store.upsert_entities(
            "vessel",
            EntityKey::Mmsi,
            "ais-162",
            "d1",
            &first,
            1_760_000_000_000,
        );
        let second = vec![json!({
            "mmsi": 237123456,
            "name": "AGIOS NIKOLAOS",
            "lat": 37.95,
            "lon": 23.64,
            "first_at": 1_760_000_000,
            "last_at": 1_760_000_002,
        })];
        store.upsert_entities(
            "vessel",
            EntityKey::Mmsi,
            "ais-162",
            "d1",
            &second,
            1_760_000_010_000,
        );

        let rows = store.entities("vessel", 10);
        assert_eq!(rows.len(), 1, "one row per MMSI");
        assert_eq!(rows[0]["key"], "237123456");
        assert_eq!(rows[0]["payload"]["name"], "AGIOS NIKOLAOS");
        assert_eq!(rows[0]["payload"]["dongleId"], "d1");
    }

    #[test]
    fn acars_rows_merge_fields_across_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let store = DecoderStore::open(dir.path().join("decoders.sqlite"));
        store.upsert_acars(
            "acars-131",
            "d1",
            &json!({
                "text": "S12ADLH586",
                "acars": {
                    "address": ".D-AINR",
                    "flight": "DLH586",
                    "label": "Q1",
                    "fields": { "origin": "EDDF", "destination": "LGAV" }
                }
            }),
        );
        store.upsert_acars(
            "acars-131",
            "d1",
            &json!({
                "text": "S13ADLH586",
                "lat": 37.969,
                "lon": 23.988,
                "callsign": "D-AINR",
                "acars": {
                    "address": "D-AINR",
                    "label": "H1",
                    "fields": { "fuel": "12.3T" }
                }
            }),
        );

        let rows = store.entities("acars", 10);
        assert_eq!(rows.len(), 1, "one row per registration");
        assert_eq!(rows[0]["key"], "D-AINR");
        let payload = &rows[0]["payload"];
        assert_eq!(payload["address"], "D-AINR");
        assert_eq!(payload["flight"], "DLH586");
        assert_eq!(payload["fields"]["origin"], "EDDF");
        assert_eq!(payload["fields"]["fuel"], "12.3T");
        assert_eq!(payload["lat"], 37.969);
        assert_eq!(payload["lon"], 23.988);
    }
}

/// Default path when the config leaves it empty.
pub fn default_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("decoders.sqlite")
}
