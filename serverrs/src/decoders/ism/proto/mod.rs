//! Protocol registry and burst decoding.
//!
//! Two physical layers feed one registry:
//!
//! * **FSK** — the discriminator trace is sliced against each protocol's declared
//!   symbol rate and sync word. This is the path the 868 MHz sensors use and it
//!   is the same one the previous ISM lane had.
//! * **OOK** — the envelope is cut into pulses and each protocol's line code
//!   (PPM, PWM, PCM, Manchester) turns them into bit rows. This is the path most
//!   of the 433 MHz band uses, and it is the part that was missing.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::decoders::ism::bitbuffer::{self, BitBuffer};
use crate::decoders::ism::demod::{self, Stats};
use crate::decoders::ism::gate::Burst;
use crate::decoders::ism::pulse;
use crate::decoders::ism::slice::{self, Phy};
use crate::decoders::ism::types::{IsmBurstClass, IsmProtocol, IsmQuantity, IsmReading};

pub mod bresser;
pub mod devices;
pub mod fineoffset;
pub mod homematic;
pub mod lacrosse;
pub mod ook;
pub mod zwave;

/// A decoded frame, before it is folded into the device table.
pub struct Decoded {
    pub protocol: IsmProtocol,
    pub model: Option<String>,
    pub device: String,
    pub readings: Vec<IsmReading>,
    pub extra: Vec<(String, String)>,
    pub encrypted: bool,
    pub raw_hex: String,
}

impl Decoded {
    pub fn simple(protocol: IsmProtocol, model: &str) -> Decoded {
        Decoded {
            protocol,
            model: Some(model.to_string()),
            device: String::new(),
            readings: Vec::new(),
            extra: Vec::new(),
            encrypted: false,
            raw_hex: String::new(),
        }
    }

    pub fn reading(mut self, q: IsmQuantity, value: f64) -> Self {
        self.readings.push(IsmReading::new(q, value));
        self
    }

    pub fn extra(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra.push((key.into(), value.into()));
        self
    }

    pub fn device(mut self, device: impl Into<String>) -> Self {
        self.device = device.into();
        self
    }

    pub fn raw(mut self, bytes: &[u8]) -> Self {
        self.raw_hex = hex(bytes);
        self
    }
}

/// Which physical layer a registry entry uses.
#[derive(Clone, Copy)]
pub enum Radio {
    /// FSK with a sync word and NRZ/Manchester slicing.
    Fsk(Phy),
    /// FSK whose decoder works on mark/space pulse widths (`FSK_PULSE_*`).
    FskPulse(bitbuffer::OokSpec),
    Ook(bitbuffer::OokSpec),
}

#[derive(Clone, Copy)]
pub struct Protocol {
    #[allow(dead_code)]
    pub protocol: IsmProtocol,
    pub radio: Radio,
    /// FSK: bytes after the sync word.
    pub parse_fsk: Option<fn(&[u8]) -> Option<Decoded>>,
    /// OOK: one or more rows of sliced bits.
    pub parse_ook: Option<fn(&BitBuffer) -> Vec<Decoded>>,
}

impl Protocol {
    pub const fn fsk(protocol: IsmProtocol, phy: Phy, parse: fn(&[u8]) -> Option<Decoded>) -> Self {
        Protocol {
            protocol,
            radio: Radio::Fsk(phy),
            parse_fsk: Some(parse),
            parse_ook: None,
        }
    }

    pub const fn fsk_pulse(
        protocol: IsmProtocol,
        spec: bitbuffer::OokSpec,
        parse: fn(&BitBuffer) -> Vec<Decoded>,
    ) -> Self {
        Protocol {
            protocol,
            radio: Radio::FskPulse(spec),
            parse_fsk: None,
            parse_ook: Some(parse),
        }
    }

    pub const fn ook(
        protocol: IsmProtocol,
        spec: bitbuffer::OokSpec,
        parse: fn(&BitBuffer) -> Vec<Decoded>,
    ) -> Self {
        Protocol {
            protocol,
            radio: Radio::Ook(spec),
            parse_fsk: None,
            parse_ook: Some(parse),
        }
    }
}

const fn fsk(protocol: IsmProtocol, phy: Phy, parse: fn(&[u8]) -> Option<Decoded>) -> Protocol {
    Protocol::fsk(protocol, phy, parse)
}

const fn fsk_pulse(
    protocol: IsmProtocol,
    spec: bitbuffer::OokSpec,
    parse: fn(&BitBuffer) -> Vec<Decoded>,
) -> Protocol {
    Protocol::fsk_pulse(protocol, spec, parse)
}

const fn ook(
    protocol: IsmProtocol,
    spec: bitbuffer::OokSpec,
    parse: fn(&BitBuffer) -> Vec<Decoded>,
) -> Protocol {
    Protocol::ook(protocol, spec, parse)
}

const BASE_PROTOCOLS: &[Protocol] = &[
    // ---- 868 MHz FSK sensors and home automation ------------------------
    fsk(IsmProtocol::LaCrosseIt, lacrosse::PHY, lacrosse::parse),
    fsk(IsmProtocol::FineOffset, fineoffset::PHY, fineoffset::parse),
    fsk(IsmProtocol::Bresser, bresser::PHY, bresser::parse),
    fsk(IsmProtocol::Homematic, homematic::PHY, homematic::parse),
    fsk(IsmProtocol::ZWave, zwave::PHY, zwave::parse),
    // ---- 433/315 MHz OOK weather and utility ---------------------------
    ook(
        IsmProtocol::Nexus,
        bitbuffer::OokSpec {
            tolerance_us: 300.0,
            ..bitbuffer::OokSpec::ppm(1000.0, 2000.0, 3000.0, 5200.0)
        },
        ook::nexus,
    ),
    ook(
        IsmProtocol::Rubicson,
        bitbuffer::OokSpec {
            tolerance_us: 300.0,
            ..bitbuffer::OokSpec::ppm(1000.0, 2000.0, 3000.0, 5200.0)
        },
        ook::rubicson,
    ),
    ook(
        IsmProtocol::Acurite,
        bitbuffer::OokSpec {
            tolerance_us: 120.0,
            sync_us: 620.0,
            ..bitbuffer::OokSpec::pwm(220.0, 408.0, 500.0, 4000.0)
        },
        ook::acurite_tower,
    ),
    ook(
        IsmProtocol::Acurite,
        bitbuffer::OokSpec {
            tolerance_us: 600.0,
            ..bitbuffer::OokSpec::ppm(2000.0, 4000.0, 7000.0, 10000.0)
        },
        ook::acurite_606,
    ),
    ook(
        IsmProtocol::FineOffset,
        bitbuffer::OokSpec {
            tolerance_us: 160.0,
            ..bitbuffer::OokSpec::pwm(500.0, 1500.0, 0.0, 1200.0)
        },
        ook::fineoffset_wh2,
    ),
    ook(
        IsmProtocol::Bresser,
        bitbuffer::OokSpec {
            tolerance_us: 80.0,
            sync_us: 750.0,
            ..bitbuffer::OokSpec::pwm(250.0, 500.0, 625.0, 1250.0)
        },
        ook::bresser_3ch,
    ),
    ook(
        IsmProtocol::Tpms,
        bitbuffer::OokSpec {
            tolerance_us: 30.0,
            ..bitbuffer::OokSpec::manchester(122.0, 375.0)
        },
        ook::tpms_schrader,
    ),
    fsk_pulse(
        IsmProtocol::CurrentCost,
        bitbuffer::OokSpec::pcm(250.0, 4000.0, 8000.0),
        ook::current_cost,
    ),
    fsk_pulse(
        IsmProtocol::Efergy,
        bitbuffer::OokSpec {
            tolerance_us: 20.0,
            ..bitbuffer::OokSpec::pwm(64.0, 136.0, 200.0, 400.0)
        },
        ook::efergy_e2,
    ),
    ook(
        IsmProtocol::Auriol,
        bitbuffer::OokSpec {
            tolerance_us: 250.0,
            ..bitbuffer::OokSpec::ppm(576.0, 1536.0, 2012.0, 3954.0)
        },
        ook::auriol_afw2a1,
    ),
    ook(
        IsmProtocol::Prologue,
        bitbuffer::OokSpec {
            tolerance_us: 600.0,
            ..bitbuffer::OokSpec::ppm(2000.0, 4000.0, 7000.0, 10000.0)
        },
        ook::prologue,
    ),
    ook(
        IsmProtocol::GenericRemote,
        bitbuffer::OokSpec {
            tolerance_us: 250.0,
            ..bitbuffer::OokSpec::pwm(464.0, 1404.0, 0.0, 1800.0)
        },
        ook::generic_remote,
    ),
    ook(
        IsmProtocol::SmokeGs558,
        bitbuffer::OokSpec { tolerance_us: 300.0, ..bitbuffer::OokSpec::pwm(436.0, 1202.0, 1948.0, 14117.0) },
        ook::smoke_gs558,
    ),
    ook(
        IsmProtocol::GenericRemote,
        bitbuffer::OokSpec { tolerance_us: 200.0, ..bitbuffer::OokSpec::pwm(367.0, 1100.0, 1160.0, 7000.0) },
        ook::generic_pwm_remote,
    ),
    ook(
        IsmProtocol::Intertechno,
        bitbuffer::OokSpec {
            tolerance_us: 180.0,
            ..bitbuffer::OokSpec::ppm(330.0, 1400.0, 1700.0, 10000.0)
        },
        ook::intertechno,
    ),
    ook(
        IsmProtocol::Somfy,
        bitbuffer::OokSpec {
            tolerance_us: 60.0,
            ..bitbuffer::OokSpec::pcm(604.0, 3000.0, 10000.0)
        },
        ook::somfy_rts,
    ),
    ook(
        IsmProtocol::Oregon,
        bitbuffer::OokSpec {
            tolerance_us: 100.0,
            ..bitbuffer::OokSpec::manchester(440.0, 2400.0)
        },
        ook::oregon_v2,
    ),
];

/// The base registry plus every bulk-ported rtl_433 device.
///
/// `LazyLock` keeps the registry allocation off the per-burst path; the device
/// modules only need to append entries here as they are ported.
static ALL_PROTOCOLS: LazyLock<Vec<Protocol>> = LazyLock::new(|| {
    let mut all = BASE_PROTOCOLS.to_vec();
    all.extend(devices::entries());
    all
});

/// Every protocol the native decoder can currently run.
pub fn protocols() -> &'static [Protocol] {
    &ALL_PROTOCOLS
}

/// Scratch buffers reused across bursts.
#[derive(Default)]
pub struct Scratch {
    pub disc: Vec<f32>,
    pub pick: Vec<f32>,
}

/// Everything one burst turned out to be.
pub struct Outcome {
    pub decoded: Vec<Decoded>,
    pub freq_hz: f64,
    pub snr_db: f32,
    pub class: IsmBurstClass,
    pub measured_baud: Option<(f64, f32)>,
    pub sync_hex: String,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decode one gated burst.
fn ook_key(spec: &bitbuffer::OokSpec) -> [u32; 7] {
    [
        spec.short_us.to_bits(),
        spec.long_us.to_bits(),
        spec.sync_us.to_bits(),
        spec.gap_limit_us.to_bits(),
        spec.reset_limit_us.to_bits(),
        spec.tolerance_us.to_bits(),
        spec.coding as u32,
    ]
}

pub fn decode(burst: &Burst, scratch: &mut Scratch) -> Outcome {
    let mut decoded: Vec<Decoded> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // ---- FSK -----------------------------------------------------------
    demod::discriminate(&burst.iq, burst.rate_hz, &mut scratch.disc);
    let stats = demod::stats(&burst.iq, &scratch.disc, &mut scratch.pick);
    let body = &scratch.disc[stats.signal.clone()];
    let measured_baud = demod::estimate_baud_free(body, stats.center_hz, burst.rate_hz);

    for p in protocols() {
        let Radio::Fsk(phy) = p.radio else { continue };
        let Some(parse) = p.parse_fsk else { continue };
        for frame in slice::frames(body, stats.center_hz, burst.rate_hz, &phy) {
            if let Some(mut d) = parse(&frame.bytes) {
                if d.raw_hex.is_empty() {
                    d.raw_hex = hex(&frame.bytes);
                }
                let key = format!(
                    "{:?}|{}|{}|{}",
                    d.protocol,
                    d.model.as_deref().unwrap_or(""),
                    d.device,
                    d.raw_hex
                );
                if seen.insert(key) {
                    decoded.push(d);
                }
            }
        }
    }

    // ---- FSK pulse-width line codes -----------------------------------
    let mut fsk_pulse_decodes = 0usize;
    if !body.is_empty() {
        let pulses = bitbuffer::pulses_from_disc(body, burst.rate_hz, stats.center_hz);
        let mut cache: HashMap<[u32; 7], BitBuffer> = HashMap::new();
        for p in protocols() {
            let Radio::FskPulse(spec) = p.radio else {
                continue;
            };
            let Some(parse) = p.parse_ook else { continue };
            if pulses.is_empty() {
                continue;
            }
            let rows = cache
                .entry(ook_key(&spec))
                .or_insert_with(|| bitbuffer::slice(&pulses, &spec));
            let before = decoded.len();
            for d in parse(&rows) {
                let key = format!(
                    "{:?}|{}|{}|{}",
                    d.protocol,
                    d.model.as_deref().unwrap_or(""),
                    d.device,
                    d.raw_hex
                );
                if seen.insert(key) {
                    decoded.push(d);
                }
            }
            if decoded.len() > before {
                fsk_pulse_decodes += 1;
            }
        }
    }

    // ---- OOK -----------------------------------------------------------
    let env = pulse::envelope(&burst.iq);
    let pulses = pulse::pulses(&env, burst.rate_hz);
    let mut ook_decodes = 0usize;
    if !pulses.is_empty() {
        let mut cache: HashMap<[u32; 7], BitBuffer> = HashMap::new();
        for p in protocols() {
            let Radio::Ook(spec) = p.radio else { continue };
            let Some(parse) = p.parse_ook else { continue };
            let rows = cache
                .entry(ook_key(&spec))
                .or_insert_with(|| bitbuffer::slice(&pulses, &spec));
            if rows.rows.is_empty() {
                continue;
            }
            let before = decoded.len();
            for d in parse(&rows) {
                let key = format!(
                    "{:?}|{}|{}|{}",
                    d.protocol,
                    d.model.as_deref().unwrap_or(""),
                    d.device,
                    d.raw_hex
                );
                if seen.insert(key) {
                    decoded.push(d);
                }
            }
            if decoded.len() > before {
                ook_decodes += 1;
            }
        }
    }

    // A 24-bit GS558 frame also looks like a generic PWM remote; keep the
    // named protocol and drop the fallback explanation.
    if decoded.iter().any(|d| d.protocol == IsmProtocol::SmokeGs558) {
        decoded.retain(|d| d.protocol != IsmProtocol::GenericRemote);
    }

    let carrier = pulse::carrier_offset_hz(&env, &burst.iq, burst.rate_hz);
    let class = classify(
        &env,
        &stats,
        !pulses.is_empty(),
        ook_decodes + fsk_pulse_decodes > 0,
    );
    let freq_hz = burst.center_hz
        + if class == IsmBurstClass::Ook {
            f64::from(carrier)
        } else {
            f64::from(stats.center_hz)
        };

    let snr_db = if class == IsmBurstClass::Ook {
        env.snr_db()
    } else {
        burst.snr_db
    };

    // The sync word behind the preamble is what identifies an unknown burst.
    let sync_hex = if decoded.is_empty() {
        let bits = slice::slice_at(body, stats.center_hz, burst.rate_hz / 4_000.0);
        let packed = slice::pack_bits(&bits[..bits.len().min(64)]);
        hex(&packed)
    } else {
        String::new()
    };

    Outcome {
        decoded,
        freq_hz,
        snr_db,
        class,
        measured_baud,
        sync_hex,
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::decoders::ism::bitbuffer::BitRow;

    fn pseudo_bytes(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x & 0xff) as u8
            })
            .collect()
    }

    #[test]
    fn every_registered_parser_survives_empty_input() {
        let empty = BitBuffer::default();
        for p in protocols() {
            if let Some(parse) = p.parse_ook {
                let _ = parse(&empty);
            }
            if let Some(parse) = p.parse_fsk {
                let _ = parse(&[]);
            }
        }
    }

    #[test]
    fn every_registered_parser_survives_short_and_random_rows() {
        for bits in [1usize, 7, 8, 16, 24, 25, 32, 33, 36, 48, 64, 92, 128, 160] {
            let n = bits.div_ceil(8);
            for seed in [0x1234_5678u32, 0x9e37_79b9, 0xdead_beef] {
                let bb = BitBuffer {
                    rows: vec![BitRow {
                        bytes: pseudo_bytes(n, seed),
                        bits,
                    }],
                };
                for p in protocols() {
                    if let Some(parse) = p.parse_ook {
                        let _ = parse(&bb);
                    }
                    if let Some(parse) = p.parse_fsk {
                        let _ = parse(&bb.rows[0].bytes[..n]);
                    }
                }
            }
        }
    }
}

fn classify(
    env: &pulse::Envelope,
    stats: &Stats,
    has_pulses: bool,
    ook_decoded: bool,
) -> IsmBurstClass {
    if ook_decoded {
        return IsmBurstClass::Ook;
    }
    if has_pulses && env.quiet_fraction() > 0.15 {
        return IsmBurstClass::Ook;
    }
    if stats.bimodal > 0.7 {
        return IsmBurstClass::Fsk2;
    }
    if stats.dev_hz > 40_000.0 && stats.bimodal < 0.5 {
        return IsmBurstClass::Chirp;
    }
    if stats.dev_hz < 2_000.0 {
        return IsmBurstClass::Carrier;
    }
    IsmBurstClass::Unknown
}

/// Unidentified bursts are reported with their measured rate and sync so the
/// panel can show that something is on the band even when nothing reads it.
pub fn unidentified(
    protocol: IsmProtocol,
    class: IsmBurstClass,
    measured_baud: Option<(f64, f32)>,
    sync_hex: &str,
    freq_hz: f64,
) -> Option<Decoded> {
    if class == IsmBurstClass::Unknown {
        return None;
    }
    let mut d =
        Decoded::simple(protocol, class.label()).device(format!("{:.3} MHz", freq_hz / 1e6));
    d.model = Some(class.label().to_string());
    d.extra
        .push(("class".to_string(), class.label().to_string()));
    if let Some((baud, _fit)) = measured_baud.filter(|(_, f)| *f >= 0.9) {
        d.extra
            .push(("rate".to_string(), format!("{:.1} kbaud", baud / 1000.0)));
    }
    if !sync_hex.is_empty() {
        d.extra.push(("sync".to_string(), sync_hex.to_string()));
    }
    Some(d)
}


