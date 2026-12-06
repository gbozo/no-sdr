//! HTTP router: public API, admin API, WebSocket and SPA static files.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::json;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};

use crate::ws::UpgradeQuery;

use super::admin;
use super::bandplan::BandPlanQuery;
use super::bookmarks::{self as bookmark_loader};
use super::identify::IdentifyService;
use super::recognizer::{self, RecognizerConfig};
use super::AppState;

pub fn build_router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/system-info", get(admin::system_info))
        .route("/clients", get(admin::clients))
        .route("/devices", get(admin::local_devices))
        .route(
            "/dongles",
            get(admin::admin_dongles).post(admin::create_dongle),
        )
        .route(
            "/dongles/{id}",
            put(admin::update_dongle).delete(admin::delete_dongle),
        )
        .route("/dongles/{id}/profile", post(admin::switch_profile))
        .route("/dongles/{id}/start", post(admin::dongle_start))
        .route("/dongles/{id}/stop", post(admin::dongle_stop))
        .route("/dongles/{id}/profiles", post(admin::create_profile))
        .route(
            "/dongles/{id}/profiles/{profileId}",
            put(admin::update_profile).delete(admin::delete_profile),
        )
        .route("/dongles/{id}/profiles-order", put(admin::reorder_profiles))
        .route(
            "/bookmarks",
            get(admin::admin_bookmarks).post(admin::create_bookmark),
        )
        .route("/bookmarks/regions", get(admin::bookmark_regions))
        .route("/decoder-catalog", get(admin::decoder_catalog_status))
        .route(
            "/decoder-catalog/refresh",
            post(admin::refresh_decoder_catalog),
        )
        .route(
            "/bookmarks/{id}",
            put(admin::update_bookmark).delete(admin::delete_bookmark),
        )
        .route("/save-config", post(admin::save_config))
        .route(
            "/edge",
            get(admin::get_edge_config).put(admin::update_edge_config),
        )
        .route("/edge/status", get(admin::edge_status))
        .route("/edge/test", post(admin::test_edge))
        .route(
            "/server/config",
            get(admin::get_server_config).put(admin::update_server_config),
        )
        .route("/location-elevation", get(admin::location_elevation))
        .route("/recordings", get(admin::recordings))
        .route(
            "/dongles/{id}/record",
            post(admin::record_start).delete(admin::record_stop),
        );
    #[cfg(feature = "decoders")]
    let protected = protected
        .route(
            "/decoders",
            get(super::decoders::admin_list).post(super::decoders::admin_create),
        )
        .route("/decoders/reload", post(super::decoders::admin_reload))
        .route("/decoders/purge", post(super::decoders::admin_purge))
        .route(
            "/decoders/{id}",
            put(super::decoders::admin_update).delete(super::decoders::admin_delete),
        );
    #[cfg(feature = "geoip")]
    let protected = protected
        .route("/geoip", get(admin::geoip_status))
        .route("/geoip/update", post(admin::geoip_update));
    #[cfg(feature = "analytics")]
    let protected = protected
        .route("/users/map", get(admin::users_map))
        .route("/users/analytics", get(admin::users_analytics))
        .route("/users/purge", post(admin::users_purge));
    let protected = protected.route_layer(axum::middleware::from_fn_with_state(
        state.clone(),
        admin::require_auth,
    ));

    let admin_router = Router::new()
        .route("/login", post(admin::login))
        .route("/logout", post(admin::logout))
        .route("/check", get(admin::check_auth))
        .route("/session", get(admin::check_auth))
        .merge(protected);

    let api_router = Router::new()
        .route("/status", get(status))
        .route("/dongles", get(public_dongles))
        .route("/dongles/{id}/profiles", get(public_profiles))
        .route("/dongles/{id}/profiles.json", get(public_profiles))
        .route("/capabilities", get(capabilities))
        .route("/edge", get(edge_info))
        .route("/edge.json", get(edge_info))
        .route("/bookmarks", get(public_bookmarks))
        .route("/bookmarks.json", get(public_bookmarks))
        .route("/bandplan", get(bandplan))
        .route("/bandplan.json", get(bandplan))
        .route("/gaiaweather", get(gaiaweather))
        .route("/gaiaweather.json", get(gaiaweather))
        .route("/propagation", get(propagation))
        .route("/propagation.json", get(propagation))
        .route("/satellites", get(satellites))
        .route("/satellites.json", get(satellites))
        .route("/time", get(server_time))
        .route(
            "/decoder/catalog",
            get(super::decoder_catalog::catalog_json),
        )
        .route(
            "/decoder/catalog.json",
            get(super::decoder_catalog::catalog_json),
        )
        .route("/catalog", get(super::decoder_catalog::catalog_json))
        .route("/catalog.json", get(super::decoder_catalog::catalog_json))
        .route("/map/checkpoint", get(super::map::checkpoint))
        .route("/map/aviation", get(super::aviation::aviation))
        .route("/identify", get(identify).post(identify))
        .route("/identify/status", get(identify_status))
        .nest("/admin", admin_router);
    #[cfg(feature = "decoders")]
    let api_router = api_router
        .route("/analytics", get(super::decoders::analytics))
        .route("/decoder/messages", get(super::decoders::messages))
        .route("/decoder/history", get(super::decoders::history))
        .route("/decoder/summary", get(super::decoders::summary))
        .route("/decoder/modes", get(super::decoders::modes))
        .route("/decoder/stats", get(super::decoders::stats))
        .route("/decoder/aircraft", get(super::decoders::aircraft))
        .route("/decoder/vessels", get(super::decoders::vessels));

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers([header::ETAG, HeaderName::from_static("x-config-version")]);

    Router::new()
        .route("/ws", get(ws_handler))
        .route("/ws/map", get(super::map::ws_map))
        .route("/health", get(health))
        .nest("/api", api_router)
        .fallback(spa_handler)
        .layer(cors)
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn ws_handler(
    State(state): State<AppState>,
    ws: axum::extract::WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<UpgradeQuery>,
) -> Response {
    crate::ws::WsManager::handle_upgrade(
        State(state.ws.clone()),
        ws,
        ConnectInfo(addr),
        headers,
        Query(q),
    )
    .await
}

async fn health() -> Response {
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        r#"{"status":"ok"}"#,
    )
        .into_response()
}

/// Browser clock calibration. Satellite tracking runs from the receiver's
/// location on the server, so its position and pass calculations need the
/// server's UTC clock rather than the client's local clock.
async fn server_time() -> Response {
    let server_time_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "serverTimeMs": server_time_ms })),
    )
        .into_response()
}

async fn status(State(state): State<AppState>) -> Response {
    admin::json_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "clients": state.ws.client_count(),
            "uptime": state.start_time.elapsed().as_secs(),
        }),
        None,
    )
}

async fn public_dongles(State(state): State<AppState>) -> Response {
    let dongles = state.cfg.read().dongles.clone();
    let out: Vec<_> = dongles
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "deviceIndex": d.device_index,
                "name": d.name,
                "serial": "",
                "source": d.source.kind,
                "activeProfileId": state.mgr.active_profile_id(&d.id).unwrap_or_default(),
                "ppmCorrection": d.ppm,
                "running": state.mgr.is_dongle_running(&d.id),
                "clientCount": state.ws.subscribed_clients(&d.id).len(),
            })
        })
        .collect();
    admin::json_response(StatusCode::OK, json!(out), None)
}

async fn public_profiles(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let cfg = state.cfg.read();
    let Some(d) = cfg.dongles.iter().find(|d| d.id == id) else {
        return admin::json_response(
            StatusCode::NOT_FOUND,
            json!({"error": "dongle not found"}),
            None,
        );
    };
    let profiles: Vec<_> = d
        .profiles
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "centerFrequency": p.center_frequency,
                "sampleRate": p.sample_rate,
                "fftSize": p.fft_size,
                "fftFps": p.fft_fps,
                "defaultMode": p.mode,
                "defaultTuneOffset": p.tune_offset,
                "defaultBandwidth": p.bandwidth,
                "tuningStep": p.tuning_step,
                "gain": p.gain,
                "description": p.description,
                "directSampling": p.direct_sampling,
                "preFilterNb": p.pre_filter_nb,
                "preFilterNbThreshold": p.pre_filter_nb_threshold,
                "decoders": [],
                "dongleId": id,
            })
        })
        .collect();
    let version = state.cfg_version.get();
    drop(cfg);
    config_cached_json(&headers, version, json!(profiles))
}

async fn capabilities(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read();
    admin::json_response(
        StatusCode::OK,
        json!({
            "allowedFftCodecs": cfg.server.allowed_fft_codecs,
            "allowedIqCodecs": cfg.server.allowed_iq_codecs,
        }),
        None,
    )
}

/// Public edge descriptor for browser fallback. Never includes the ingest
/// token; the edge is only advertised when it is enabled.
async fn gaiaweather(State(state): State<AppState>) -> Response {
    match state.gaia_weather.get() {
        Some(data) => (
            StatusCode::OK,
            [(
                header::CACHE_CONTROL,
                "public, max-age=300, s-maxage=300",
            )],
            Json(data),
        )
            .into_response(),
        None => (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "public, max-age=30, s-maxage=30")],
        )
            .into_response(),
    }
}

async fn propagation(State(state): State<AppState>) -> Response {
    let (callsign, location, lat, lon) = {
        let cfg = state.cfg.read();
        (
            cfg.server.callsign.clone(),
            cfg.server.location.clone(),
            cfg.server.receiver_latitude,
            cfg.server.receiver_longitude,
        )
    };
    match state.propagation.get() {
        Some(data) => (
            StatusCode::OK,
            [(
                header::CACHE_CONTROL,
                "public, max-age=600, s-maxage=600",
            )],
            Json(json!({
                "generatedAtMs": data.generated_at_ms,
                "stations": data.stations,
                "mufd": data.mufd,
                "fof2": data.fof2,
                "station": {
                    "callsign": callsign,
                    "location": location,
                    "lat": lat,
                    "lon": lon,
                },
            })),
        )
            .into_response(),
        None => (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "public, max-age=30, s-maxage=30")],
        )
            .into_response(),
    }
}

async fn satellites(State(state): State<AppState>) -> Response {
    let (callsign, location, lat, lon, alt_m) = {
        let cfg = state.cfg.read();
        (
            cfg.server.callsign.clone(),
            cfg.server.location.clone(),
            cfg.server.receiver_latitude,
            cfg.server.receiver_longitude,
            cfg.server.receiver_altitude_m,
        )
    };
    match state.satellites.get() {
        Some(data) => (
            StatusCode::OK,
            [(
                header::CACHE_CONTROL,
                "public, max-age=600, s-maxage=600",
            )],
            Json(json!({
                "generatedAtMs": data.generated_at_ms,
                "satellites": data.satellites,
                "transmitters": data.transmitters,
                "tles": data.tles,
                "station": {
                    "callsign": callsign,
                    "location": location,
                    "lat": lat,
                    "lon": lon,
                    "altKm": alt_m / 1000.0,
                },
            })),
        )
            .into_response(),
        None => (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "public, max-age=30, s-maxage=30")],
        )
            .into_response(),
    }
}

/// Short revalidation for config-backed public JSON. The ETag follows the
/// in-memory config revision, so a changed dongle/edge setting is visible on
/// the next conditional request instead of waiting for the cache to expire.
fn config_cached_json(
    headers: &HeaderMap,
    version: u64,
    body: serde_json::Value,
) -> Response {
    const CACHE_CONTROL: &str = "public, max-age=30, s-maxage=30, must-revalidate";
    let etag = format!("\"{version}\"");
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(',')
                .any(|candidate| candidate.trim().trim_start_matches("W/") == etag)
        })
        .unwrap_or(false);
    if not_modified {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::CACHE_CONTROL, CACHE_CONTROL),
                (header::ETAG, etag.as_str()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, CACHE_CONTROL),
            (header::ETAG, etag.as_str()),
        ],
        Json(body),
    )
        .into_response()
}

async fn edge_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let cfg = state.cfg.read();
    let edge = &cfg.edge;
    let body = json!({
        "enabled": edge.enabled,
        "url": edge.url,
        "instanceId": edge.instance_id,
        "codec": edge.codec,
        "defaultTransport": edge.client_default_transport,
        "historyBins": edge.history.bins,
    });
    let version = state.cfg_version.get();
    drop(cfg);
    config_cached_json(&headers, version, body)
}

async fn public_bookmarks(State(state): State<AppState>) -> Response {
    let (config_bookmarks, regions, include_decoder_bookmarks) = {
        let cfg = state.cfg.read();
        (
            bookmark_loader::from_config(&cfg.bookmarks),
            cfg.server.bookmark_regions.clone(),
            cfg.server.decoder_bookmarks_enabled,
        )
    };
    let mut result = config_bookmarks;
    if !state.bookmarks_dir.is_empty() {
        result.extend(bookmark_loader::load_file_bookmarks(
            &state.bookmarks_dir,
            regions.as_deref(),
        ));
    }
    if include_decoder_bookmarks {
        result.extend(state.decoder_catalog.bookmarks());
    }
    // Config/file bookmarks win over generated decoder entries at the same
    // frequency + mode, so a curated bookmark is never duplicated by the
    // read-only catalogue.
    let mut seen = std::collections::HashSet::new();
    result.retain(|bookmark| {
        seen.insert((
            bookmark.frequency,
            bookmark.mode.trim().to_ascii_lowercase(),
        ))
    });
    (
        [(
            header::CACHE_CONTROL,
            "public, max-age=600, s-maxage=600",
        )],
        admin::json_response(
            StatusCode::OK,
            serde_json::to_value(result).unwrap_or_else(|_| json!([])),
            None,
        ),
    )
        .into_response()
}

async fn bandplan(
    State(state): State<AppState>,
    Query(mut q): Query<BandPlanQuery>,
) -> Response {
    // No explicit client region: use the admin-configured default.
    if q.region.as_deref().unwrap_or("").is_empty() {
        let configured = state.cfg.read().server.bandplan_region.clone();
        if !configured.is_empty() {
            q.region = Some(configured);
        }
    }
    (
        [(
            header::CACHE_CONTROL,
            "public, max-age=600, s-maxage=600",
        )],
        state.bandplan.clone().handler(Query(q)),
    )
        .into_response()
}

async fn identify_status(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read();
    let available =
        !cfg.server.audd_api_key.is_empty() || !cfg.server.acrcloud_access_key.is_empty();
    admin::json_response(StatusCode::OK, json!({"available": available}), None)
}

async fn identify(State(state): State<AppState>, mut multipart: Multipart) -> Response {
    let mut token = String::new();
    let mut uploaded: Option<Vec<u8>> = None;

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "token" => {
                token = field.text().await.unwrap_or_default();
            }
            "file" => {
                if let Ok(bytes) = field.bytes().await {
                    uploaded = Some(bytes.to_vec());
                }
            }
            _ => {}
        }
    }

    if token.is_empty() {
        return admin::json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error": "token required"}),
            None,
        );
    }

    let (_conn_id, pcm_snapshot) = match state.identify.consume(&token) {
        Ok(v) => v,
        Err(e) => return admin::json_response(StatusCode::UNAUTHORIZED, json!({"error": e}), None),
    };

    let wav = match uploaded {
        Some(wav) => {
            const MIN_WAV_BYTES: usize = 3 * 22050 * 2;
            if wav.len() < 44 {
                return admin::json_response(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "invalid WAV audio"}),
                    None,
                );
            }
            if wav.len() < MIN_WAV_BYTES {
                return admin::json_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error": format!(
                        "audio too short ({}s) — need at least 3s for recognition",
                        wav.len() / 44100
                    )}),
                    None,
                );
            }
            wav
        }
        None => {
            if pcm_snapshot.is_empty() {
                return admin::json_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error": "no audio buffered — ensure Opus codec is active and audio has been playing"}),
                    None,
                );
            }
            recognizer::encode_wav(&pcm_snapshot, 1, 48000)
        }
    };

    let rcfg = {
        let cfg = state.cfg.read();
        RecognizerConfig {
            audd_api_key: cfg.server.audd_api_key.clone(),
            acrcloud_host: cfg.server.acrcloud_host.clone(),
            acrcloud_access_key: cfg.server.acrcloud_access_key.clone(),
            acrcloud_access_secret: cfg.server.acrcloud_access_secret.clone(),
        }
    };

    match recognizer::recognize_wav(&rcfg, &wav).await {
        Ok(Some(result)) => admin::json_response(
            StatusCode::OK,
            json!({"match": true, "result": result}),
            None,
        ),
        Ok(None) => admin::json_response(StatusCode::OK, json!({"match": false}), None),
        Err(e) => admin::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": e.to_string()}),
            None,
        ),
    }
}

/// Creates the identification service used by `AppState`.
pub fn new_identify_service() -> Arc<IdentifyService> {
    Arc::new(IdentifyService::new())
}

async fn spa_handler(State(state): State<AppState>, uri: Uri) -> Response {
    let rel = uri.path().trim_start_matches('/');
    let safe = std::path::Path::new(rel).components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    });
    let candidate = state.static_dir.join(rel);
    let path = if safe && candidate.is_file() {
        candidate
    } else {
        state.static_dir.join("index.html")
    };
    serve_file(&path).await
}

async fn serve_file(path: &std::path::Path) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = mime_for(path);
            let cache = cache_control_for(path);
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain")],
            "not found",
        )
            .into_response(),
    }
}

/// Cache policy for the built client assets.
///
/// Vite emits content-hashed bundles under `assets/`, so those can live forever.
/// Stable-name files that participate in app updates (the HTML shell, service
/// worker, Workbox runtime, Whisper worker/weights) must revalidate.
fn cache_control_for(path: &std::path::Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let in_assets = path
        .components()
        .any(|component| component.as_os_str() == "assets");
    let in_whisper = path
        .components()
        .any(|component| component.as_os_str() == "whisper");

    if name == "index.html"
        || ext == "html"
        || name == "sw.js"
        || name.starts_with("workbox-")
        || name == "_headers"
    {
        return "no-store, no-cache, must-revalidate";
    }

    // Stable-name scripts that are part of the update path. Caching these
    // immutably would keep old Whisper workers/weights after a release.
    if in_whisper || name == "whisper-worker.js" {
        return "no-cache";
    }

    // Vite's content-hashed bundles: filename changes when content changes.
    if in_assets {
        return "public, max-age=31536000, immutable";
    }

    match ext.as_str() {
        "js" | "mjs" | "css" | "map" => "public, max-age=31536000, immutable",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "ico" | "webp" | "avif" | "woff" | "woff2"
        | "ttf" | "otf" | "wasm" => "public, max-age=31536000",
        "webmanifest" => "public, max-age=604800, stale-while-revalidate=86400",
        _ => "no-cache",
    }
}

fn mime_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
