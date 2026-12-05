//! HTTP API layer: router, admin, band plan, bookmarks, recognition.

pub mod admin;
pub mod aircraft_db;
pub mod aviation;
pub mod bandplan;
pub mod bookmarks;
pub mod decoder_catalog;
#[cfg(feature = "decoders")]
pub mod decoders;
pub mod gaiaweather;
pub mod identify;
pub mod map;
pub mod propagation;
pub mod recognizer;
pub mod router;
pub mod satellites;
pub mod system;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::RwLock;

use crate::config::{Config, ConfigVersion};
use crate::dongle::Manager;
use crate::ws::WsManager;

pub use admin::AdminAuth;
pub use aircraft_db::AircraftDb;
pub use aviation::AviationService;
pub use bandplan::{BandEntry, BandPlanService};
pub use bookmarks::PublicBookmark;
pub use decoder_catalog::DecoderCatalogService;
pub use gaiaweather::GaiaWeatherService;
pub use identify::IdentifyService;
pub use propagation::PropagationService;
pub use router::build_router;
pub use satellites::SatellitesService;

/// Shared state for all HTTP handlers.
#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<RwLock<Config>>,
    pub ws: Arc<WsManager>,
    pub mgr: Arc<Manager>,
    pub cfg_path: PathBuf,
    pub cfg_version: Arc<ConfigVersion>,
    pub bookmarks_dir: String,
    pub bandplan: Arc<BandPlanService>,
    pub decoder_catalog: Arc<DecoderCatalogService>,
    pub gaia_weather: Arc<GaiaWeatherService>,
    pub propagation: Arc<PropagationService>,
    pub satellites: Arc<SatellitesService>,
    pub aviation: Arc<AviationService>,
    pub aircraft_db: Arc<AircraftDb>,
    pub identify: Arc<IdentifyService>,
    pub auth: Arc<admin::AdminAuth>,
    pub static_dir: PathBuf,
    pub start_time: Instant,
    #[cfg(feature = "decoders")]
    pub decoder_store: Arc<crate::decoders::store::DecoderStore>,
    #[cfg(feature = "geoip")]
    pub geoip: Option<Arc<crate::geoip::GeoIpService>>,
}
