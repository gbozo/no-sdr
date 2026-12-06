//! Domain types for the native ISM engine.
//!
//! The report shape is deliberately the one the ISM panel has always consumed,
//! so the device-table UI keeps working unchanged.

/// A family of device, used for the summary row and for future filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsmFamily {
    Weather,
    Meter,
    HomeAuto,
    Security,
    Tpms,
    Unidentified,
}

impl IsmFamily {
    /// Best-effort family for a bulk-ported rtl_433 model string. The upstream
    /// decoders do not carry a family field, so the model name is the only
    /// signal available to the summary row.
    pub fn for_model(model: Option<&str>) -> IsmFamily {
        let m = model.unwrap_or("").to_ascii_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
        if has(&["tpms", "tyre", "tire pressure"]) {
            IsmFamily::Tpms
        } else if has(&[
            "meter", "power", "energy", "current", "electric", "solar", "utility", "kwh",
        ]) {
            IsmFamily::Meter
        } else if has(&[
            "smoke", "security", "alarm", "contact", "motion", "pir", "leak", "door",
            "window", "panic", "garage", "gate", "remote", "keyfob", "key", "doorbell",
            "switch", "fan", "blind",
        ]) {
            IsmFamily::HomeAuto
        } else {
            IsmFamily::Weather
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            IsmFamily::Weather => "weather",
            IsmFamily::Meter => "meter",
            IsmFamily::HomeAuto => "home",
            IsmFamily::Security => "security",
            IsmFamily::Tpms => "tpms",
            IsmFamily::Unidentified => "unknown",
        }
    }
}

/// The protocol a report was decoded with.
///
/// The list is intentionally a little wider than the decoders currently
/// implemented: adding a decoder should be adding a variant plus a registry
/// row, not redesigning the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum IsmProtocol {
    LaCrosseIt,
    FineOffset,
    Bresser,
    ZWave,
    Homematic,
    Nexus,
    Rubicson,
    Acurite,
    Oregon,
    Auriol,
    Tfa,
    Emos,
    Solight,
    Prologue,
    GenericRemote,
    SmokeGs558,
    Somfy,
    Intertechno,
    SecplusV1,
    SecplusV2,
    Came,
    Chamberlain,
    Tpms,
    Efergy,
    CurrentCost,
    Unidentified,
    Rtl433,
}

impl IsmProtocol {
    pub fn label(self) -> &'static str {
        match self {
            IsmProtocol::LaCrosseIt => "LaCrosse IT+",
            IsmProtocol::FineOffset => "Fine Offset",
            IsmProtocol::Bresser => "Bresser",
            IsmProtocol::ZWave => "Z-Wave",
            IsmProtocol::Homematic => "Homematic",
            IsmProtocol::Nexus => "Nexus",
            IsmProtocol::Rubicson => "Rubicson",
            IsmProtocol::Acurite => "Acurite",
            IsmProtocol::Oregon => "Oregon Scientific",
            IsmProtocol::Auriol => "Auriol",
            IsmProtocol::Tfa => "TFA",
            IsmProtocol::Emos => "EMOS",
            IsmProtocol::Solight => "Solight",
            IsmProtocol::Prologue => "Prologue",
            IsmProtocol::GenericRemote => "remote",
            IsmProtocol::SmokeGs558 => "Smoke-GS558",
            IsmProtocol::Somfy => "Somfy",
            IsmProtocol::Intertechno => "Intertechno",
            IsmProtocol::SecplusV1 => "Security+ 1.0",
            IsmProtocol::SecplusV2 => "Security+ 2.0",
            IsmProtocol::Came => "CAME",
            IsmProtocol::Chamberlain => "Chamberlain",
            IsmProtocol::Tpms => "TPMS",
            IsmProtocol::Efergy => "Efergy",
            IsmProtocol::CurrentCost => "Current Cost",
            IsmProtocol::Unidentified => "unidentified",
            IsmProtocol::Rtl433 => "rtl_433",
        }
    }

    pub fn family(self) -> IsmFamily {
        match self {
            IsmProtocol::LaCrosseIt
            | IsmProtocol::FineOffset
            | IsmProtocol::Bresser
            | IsmProtocol::Nexus
            | IsmProtocol::Rubicson
            | IsmProtocol::Acurite
            | IsmProtocol::Oregon
            | IsmProtocol::Auriol
            | IsmProtocol::Tfa
            | IsmProtocol::Emos
            | IsmProtocol::Solight
            | IsmProtocol::Prologue => IsmFamily::Weather,
            IsmProtocol::ZWave
            | IsmProtocol::Homematic
            | IsmProtocol::GenericRemote
            | IsmProtocol::SmokeGs558
            | IsmProtocol::Somfy
            | IsmProtocol::Intertechno => IsmFamily::HomeAuto,
            IsmProtocol::SecplusV1
            | IsmProtocol::SecplusV2
            | IsmProtocol::Came
            | IsmProtocol::Chamberlain => IsmFamily::Security,
            IsmProtocol::Tpms => IsmFamily::Tpms,
            IsmProtocol::Efergy | IsmProtocol::CurrentCost => IsmFamily::Meter,
            IsmProtocol::Unidentified => IsmFamily::Unidentified,
            IsmProtocol::Rtl433 => IsmFamily::Weather,
        }
    }
}

/// A physical quantity a decoded frame can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum IsmQuantity {
    TempC,
    HumidityPct,
    WindAvgMs,
    WindGustMs,
    WindDirDeg,
    RainMm,
    PressureHpa,
    UvIndex,
    LuxLx,
    SoilMoisturePct,
    BatteryPct,
    BatteryVolts,
    LightningKm,
    StrikeCount,
    PowerW,
    EnergyKwh,
    VoltageV,
    CurrentA,
    /// Tyre pressure, kept in the unit the sensor actually resolves in.
    PressureKpa,
}

impl IsmQuantity {
    pub fn label(self) -> &'static str {
        match self {
            IsmQuantity::TempC => "temp",
            IsmQuantity::HumidityPct => "hum",
            IsmQuantity::WindAvgMs => "wind",
            IsmQuantity::WindGustMs => "gust",
            IsmQuantity::WindDirDeg => "dir",
            IsmQuantity::RainMm => "rain",
            IsmQuantity::PressureHpa => "press",
            IsmQuantity::UvIndex => "uv",
            IsmQuantity::LuxLx => "light",
            IsmQuantity::SoilMoisturePct => "soil",
            IsmQuantity::BatteryPct => "batt",
            IsmQuantity::BatteryVolts => "batt",
            IsmQuantity::LightningKm => "strike",
            IsmQuantity::StrikeCount => "strikes",
            IsmQuantity::PowerW => "pwr",
            IsmQuantity::EnergyKwh => "energy",
            IsmQuantity::VoltageV => "volt",
            IsmQuantity::CurrentA => "cur",
            IsmQuantity::PressureKpa => "pressure",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            IsmQuantity::TempC => "°C",
            IsmQuantity::HumidityPct | IsmQuantity::SoilMoisturePct | IsmQuantity::BatteryPct => {
                "%"
            }
            IsmQuantity::WindAvgMs | IsmQuantity::WindGustMs => "m/s",
            IsmQuantity::WindDirDeg => "°",
            IsmQuantity::RainMm => "mm",
            IsmQuantity::PressureHpa => "hPa",
            IsmQuantity::UvIndex | IsmQuantity::StrikeCount => "",
            IsmQuantity::LuxLx => "lx",
            IsmQuantity::BatteryVolts | IsmQuantity::VoltageV => "V",
            IsmQuantity::LightningKm => "km",
            IsmQuantity::PowerW => "W",
            IsmQuantity::EnergyKwh => "kWh",
            IsmQuantity::CurrentA => "A",
            IsmQuantity::PressureKpa => "kPa",
        }
    }

    pub fn decimals(self) -> usize {
        match self {
            IsmQuantity::TempC
            | IsmQuantity::WindAvgMs
            | IsmQuantity::WindGustMs
            | IsmQuantity::UvIndex => 1,
            IsmQuantity::RainMm
            | IsmQuantity::BatteryVolts
            | IsmQuantity::CurrentA
            | IsmQuantity::PressureKpa => 2,
            IsmQuantity::EnergyKwh => 3,
            IsmQuantity::VoltageV => 1,
            IsmQuantity::HumidityPct
            | IsmQuantity::WindDirDeg
            | IsmQuantity::PressureHpa
            | IsmQuantity::LuxLx
            | IsmQuantity::SoilMoisturePct
            | IsmQuantity::BatteryPct
            | IsmQuantity::LightningKm
            | IsmQuantity::StrikeCount
            | IsmQuantity::PowerW => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IsmReading {
    pub quantity: IsmQuantity,
    pub value: f64,
}

impl IsmReading {
    pub fn new(quantity: IsmQuantity, value: f64) -> IsmReading {
        IsmReading { quantity, value }
    }

    pub fn fmt_value(&self) -> String {
        let unit = self.quantity.unit();
        let n = format!("{:.*}", self.quantity.decimals(), self.value);
        if unit.is_empty() {
            n
        } else {
            format!("{n} {unit}")
        }
    }

    pub fn fmt_labelled(&self) -> String {
        format!("{} {}", self.quantity.label(), self.fmt_value())
    }
}

/// One decoded device report.
#[derive(Debug, Clone)]
pub struct IsmReport {
    pub id: u64,
    pub protocol: IsmProtocol,
    pub model: Option<String>,
    pub device: String,
    pub freq_hz: f64,
    pub snr_db: i16,
    pub first_at: i64,
    pub last_at: i64,
    pub count: u32,
    pub readings: Vec<IsmReading>,
    pub extra: Vec<(String, String)>,
    pub encrypted: bool,
    pub raw_hex: String,
}

impl IsmReport {
    pub fn fmt_readings(&self) -> String {
        if self.encrypted && self.readings.is_empty() {
            return "encrypted".to_string();
        }
        let mut parts: Vec<String> = self.readings.iter().map(|r| r.fmt_labelled()).collect();
        parts.extend(self.extra.iter().map(|(k, v)| format!("{k} {v}")));
        parts.join("  ")
    }

    pub fn fmt_kind(&self) -> String {
        match &self.model {
            Some(m) if self.protocol == IsmProtocol::Rtl433 => m.clone(),
            Some(m) => format!("{} {m}", self.protocol.label()),
            None => self.protocol.label().to_string(),
        }
    }
}

/// What kind of signal a burst is, decided from the burst alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsmBurstClass {
    Fsk2,
    Ook,
    Chirp,
    Carrier,
    Unknown,
}

impl IsmBurstClass {
    pub fn label(self) -> &'static str {
        match self {
            IsmBurstClass::Fsk2 => "2-FSK",
            IsmBurstClass::Ook => "OOK",
            IsmBurstClass::Chirp => "chirp",
            IsmBurstClass::Carrier => "carrier",
            IsmBurstClass::Unknown => "unclassified",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IsmChannelStatus {
    pub freq_hz: f64,
    pub label: String,
    pub live: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IsmStatus {
    pub channels: Vec<IsmChannelStatus>,
    pub unavailable: Option<String>,
    pub suggest_center_hz: Option<f64>,
    pub bursts: u64,
    pub decodes: u64,
    pub window_center_hz: f64,
    pub window_rate_hz: f64,
}
