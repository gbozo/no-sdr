//! Batch 34 of the native rtl_433 device port: Wireless M-Bus and RADIAN
//! meters, Security+ 1.0/2.0 keyfobs, and the Kidde smoke alarm.
//!
//! Each function follows the corresponding `src/devices/*.c` callback. M-Bus
//! shares the EN 13757-4 link layer and the OMS application layer between the
//! five frame modes and RADIAN's embedded wired telegram, so the parser is
//! written once (`mb_parse_ci` / `mb_parse_payload`) and reused exactly as
//! upstream does.
//!
//! `SKIPPED: acurite_txr` — `acurite.c` is not one decoder but a dispatcher
//! over nine independent sub-decoders (tower, 1190, 6045, 515, 3n1, 5n1,
//! optimus, 899, atlas) totalling roughly 1500 lines. Porting only part of the
//! dispatcher would silently drop whole device families, and porting all of it
//! does not fit the scope of this batch; it needs its own batch.
//!
//! `SKIPPED: oregon_scientific` — `oregon_scientific.c` dispatches between the
//! v2.1 (≈440 lines, ~20 models) and v3 (≈400 lines) application decoders.
//! The v2.1 line code is already covered by the base registry's `Oregon`
//! entry (`ook::oregon_v2`); the remaining model tables are too large to port
//! faithfully here.
//!
//! Both Security+ decoders are stateful upstream (they cache one half of a
//! two-packet transmission for up to 800 ms). Only the stateless frame decode
//! is implemented: a report is emitted when both halves arrive in the same
//! captured burst. A lone half is dropped instead of cached, so a transmission
//! split across two callback invocations will not be reported.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity, IsmReading};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// `bitbuffer_search` starting at an arbitrary bit offset.
fn find_pattern_from(
    row: &BitRow,
    pattern: &[u8],
    pattern_bits: usize,
    from: usize,
) -> Option<usize> {
    if pattern_bits == 0 || from >= row.bits || row.bits < pattern_bits {
        return None;
    }
    (from..=row.bits - pattern_bits).find(|&at| row.pattern_at(pattern, pattern_bits, at))
}

/// `bitbuffer_manchester_decode`: abort at the first chip pair that is not a
/// transition, keeping the second chip of every decoded pair.
fn manchester_decode_strict(row: &BitRow, start: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut len = row.bits;
    if max_bits != 0 && len > start + max_bits * 2 {
        len = start + max_bits * 2;
    }
    let mut ipos = start;
    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        let bit2 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break;
        }
        out.push_bit(bit2);
    }
    out
}

/// rtl_433's `reverse32` (a full 32-bit bit reversal).
fn reverse32(x: u32) -> u32 {
    x.reverse_bits()
}

// ===========================================================================
// m_bus.c — Wireless M-Bus (EN 13757-4) and RADIAN
// ===========================================================================

const BLOCK1A_SIZE: usize = 12;
const BLOCK1B_SIZE: usize = 10;
const BLOCK2B_SIZE: usize = 118;

/// `bcd2int`.
fn mb_bcd2int(bcd: u8) -> u32 {
    u32::from(10 * (bcd >> 4) + (bcd & 0x0f))
}

/// `m_bus_decode_3of6`: 6-bit values to 3-of-6 nibbles. `0xF` is an error.
fn mb_decode_3of6(byte: u8) -> u8 {
    match byte {
        22 => 0x0,
        13 => 0x1,
        14 => 0x2,
        11 => 0x3,
        28 => 0x4,
        25 => 0x5,
        26 => 0x6,
        19 => 0x7,
        44 => 0x8,
        37 => 0x9,
        38 => 0xA,
        35 => 0xB,
        52 => 0xC,
        49 => 0xD,
        50 => 0xE,
        41 => 0xF,
        _ => 0xF0,
    }
}

/// `m_bus_decode_3of6_buffer`. Returns the data bytes; the first bad 3-of-6
/// nibble is treated as a logical zero so the CRC can arbitrate.
fn mb_decode_3of6_buffer(row: &BitRow, bit_offset: usize, num_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(num_bytes);
    for n in 0..num_bytes {
        let nibble_h = mb_decode_3of6(get_byte(row, n * 12 + bit_offset) >> 2);
        let mut nibble_l = mb_decode_3of6(get_byte(row, n * 12 + bit_offset + 6) >> 2);
        if nibble_h > 0xf || nibble_l > 0xf {
            nibble_l &= 0x0F;
        }
        out.push((nibble_h << 4) | nibble_l);
    }
    out
}

/// `m_bus_crc_valid`: CRC-16/EN-13757 (poly 0x3d65, init 0, final complement).
fn mb_crc_valid(bytes: &[u8], crc_offset: usize) -> bool {
    let (Some(&hi), Some(&lo)) = (bytes.get(crc_offset), bytes.get(crc_offset + 1)) else {
        return false;
    };
    let crc_calc = !crc16(0x3d65, 0x0000, &bytes[..crc_offset]);
    let crc_read = (u16::from(hi) << 8) | u16::from(lo);
    crc_calc == crc_read
}

/// `m_bus_manuf_decode`.
fn mb_manuf_decode(m_field: u16) -> String {
    let mut s = String::with_capacity(3);
    for shift in [10, 5, 0] {
        s.push(char::from_u32(u32::from((m_field >> shift) & 0x1F) + 0x40).unwrap_or('?'));
    }
    s
}

/// `m_bus_device_type_str`.
fn mb_device_type_str(dev_type: u8) -> &'static str {
    match dev_type {
        0x00 => "Other",
        0x01 => "Oil",
        0x02 => "Electricity",
        0x03 => "Gas",
        0x04 => "Heat",
        0x05 => "Steam",
        0x06 => "Warm Water",
        0x07 => "Water",
        0x08 => "Heat Cost Allocator",
        0x09 => "Compressed Air",
        0x0A | 0x0B => "Cooling load meter",
        0x0C => "Heat",
        0x0D => "Heat/Cooling load meter",
        0x0E => "Bus/System component",
        0x0F => "Unknown",
        0x15 => "Hot Water",
        0x16 => "Cold Water",
        0x17 => "Hot/Cold Water meter",
        0x18 => "Pressure",
        0x19 => "A/D Converter",
        0x1A => "Smoke detector",
        0x1B => "Room sensor",
        0x1C => "Gas detector",
        0x20 => "Breaker (electricity)",
        0x21 => "Valve (gas or water)",
        0x25 => "Customer unit (display device)",
        0x28 => "Waste water meter",
        0x29 => "Garbage",
        0x2A => "Carbon dioxide",
        0x31 => "Communication controller",
        0x32 => "Unidirectional repeater",
        0x33 => "Bidirectional repeater",
        0x36 => "Radio converter (system side)",
        0x37 => "Radio converter (meter side)",
        _ => "",
    }
}

/// The EN 13757-4 link layer fields, matching `m_bus_block2_t`.
#[derive(Default, Clone)]
struct MbBlock2 {
    ci: u8,
    ac: u8,
    st: u8,
    cw: u16,
    pl_offset: usize,
    ell_ci: u8,
    ell_cc: u8,
    ell_acc: u8,
    ell_sec_mode: u8,
    knx_ctrl: u8,
    src: u16,
    dst: u16,
    l_npci: u8,
    tpci: u8,
    apci: u8,
    qds_walk_by: bool,
}

/// `m_bus_block1_t`.
#[derive(Default, Clone)]
struct MbBlock1 {
    l: u8,
    c: u8,
    m_str: String,
    a_id: u32,
    a_version: u8,
    a_dev_type: u8,
    block2: MbBlock2,
    knx_mode: bool,
    knx_sn: [u8; 6],
}

/// `m_bus_data_t`: a zero-padded 512-byte frame buffer plus its active length.
struct MbData {
    data: Vec<u8>,
    length: usize,
}

impl MbData {
    fn new() -> MbData {
        MbData {
            data: vec![0u8; 512],
            length: 0,
        }
    }

    fn from_bytes(bytes: &[u8], length: usize) -> MbData {
        let mut d = MbData::new();
        let n = bytes.len().min(d.data.len());
        d.data[..n].copy_from_slice(&bytes[..n]);
        d.length = length;
        d
    }
}

/// Accumulates the `data_t` output fields of one frame.
#[derive(Default)]
struct Report {
    extra: Vec<(String, String)>,
    readings: Vec<IsmReading>,
}

impl Report {
    fn extra(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.extra.push((key.into(), value.into()));
    }

    fn reading(&mut self, quantity: IsmQuantity, value: f64) {
        self.readings.push(IsmReading::new(quantity, value));
    }

    fn into_decoded(self, model: &str, raw: &[u8]) -> Decoded {
        let mut d = Decoded::simple(IsmProtocol::Rtl433, model);
        d.extra = self.extra;
        d.readings = self.readings;
        d.raw(raw)
    }
}

// --- OMS application layer ------------------------------------------------

const VALUE_TYPES: [(&str, &str); 4] =
    [("inst", ""), ("max", "Max"), ("min", "Min"), ("err", "Err")];

const UNIT_NAMES: [(&str, &str, &str); 26] = [
    ("energy_wh", "Energy", "Wh"),
    ("energy_j", "Energy", "J"),
    ("volume", "Volume", "m3"),
    ("mass", "Mass", "kg"),
    ("power_w", "Power", "W"),
    ("power_jh", "Power", "J/h"),
    ("volume_flow_h", "Volume flow", "m3/h"),
    ("volume_flow_min", "Volume flow", "m3/min"),
    ("volume_flow_s", "Volume flow", "l/s"),
    ("mass_flow", "Mass flow", "kg/h"),
    ("temperature_flow", "Flow temperature", "C"),
    ("temperature_return", "Return temperature", "C"),
    ("temperature_diff", "Temperature diff", "K"),
    ("temperature_ext", "Temperature extern", "C"),
    ("pressure", "Pressure", "bar"),
    ("timedate", "TimeDate", ""),
    ("date", "Date", ""),
    ("hca", "HCA", ""),
    ("ontime_s", "OnTime", "s"),
    ("ontime_m", "OnTime", "min"),
    ("ontime_h", "OnTime", "hours"),
    ("ontime_d", "OnTime", "days"),
    ("opertime_s", "OperTime", "s"),
    ("opertime_m", "OperTime", "min"),
    ("opertime_h", "OperTime", "hours"),
    ("opertime_d", "OperTime", "days"),
];

const U_ENERGY_WH: usize = 0;
const U_ENERGY_J: usize = 1;
const U_VOLUME: usize = 2;
const U_POWER_W: usize = 4;
const U_POWER_JH: usize = 5;
const U_VOLUME_FLOW_H: usize = 6;
const U_VOLUME_FLOW_MIN: usize = 7;
const U_VOLUME_FLOW_S: usize = 8;
const U_MASS_FLOW: usize = 9;
const U_TEMPERATURE_FLOW: usize = 10;
const U_TEMPERATURE_RETURN: usize = 11;
const U_TEMPERATURE_DIFF: usize = 12;
const U_TEMPERATURE_EXTERN: usize = 13;
const U_PRESSURE: usize = 14;
const U_TIMEDATE: usize = 15;
const U_DATE: usize = 16;
const U_HCA: usize = 17;
const U_ONTIME_S: usize = 18;
const U_ONTIME_M: usize = 19;
const U_ONTIME_H: usize = 20;
const U_ONTIME_D: usize = 21;
const U_OPERTIME_S: usize = 22;
const U_OPERTIME_M: usize = 23;
const U_OPERTIME_H: usize = 24;
const U_OPERTIME_D: usize = 25;

const POW10_TABLE: [f64; 8] = [0.001, 0.01, 0.1, 1.0, 10.0, 100.0, 1000.0, 10000.0];

const HISTORY_MONTHS: [[&str; 2]; 12] = [
    ["m1", "of month -1"],
    ["m2", "of month -2"],
    ["m3", "of month -3"],
    ["m4", "of month -4"],
    ["m5", "of month -5"],
    ["m6", "of month -6"],
    ["m7", "of month -7"],
    ["m8", "of month -8"],
    ["m9", "of month -9"],
    ["m10", "of month -10"],
    ["m11", "of month -11"],
    ["m12", "of month -12"],
];

const OMS_HUM: [[&str; 4]; 4] = [
    [
        "humidity",
        "average_humidity_1h",
        "average_humidity_24h",
        "error_04",
    ],
    [
        "maximum_humidity_1h",
        "maximum_humidity_24h",
        "error_13",
        "error_14",
    ],
    [
        "minimum_humidity_1h",
        "minimum_humidity_24h",
        "error_23",
        "error_24",
    ],
    ["error_31", "error_32", "error_33", "error_34"],
];

/// `b[i]` with the C zero-filled-buffer behaviour.
fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(0)
}

/// `append_str`.
fn append_str(
    rep: &mut Report,
    unit_type: usize,
    value_type: u8,
    sn: u8,
    key_extra: &str,
    value: &str,
) {
    let vt = usize::from(value_type & 0x3);
    let unit = UNIT_NAMES[unit_type].0;
    let key = if key_extra.is_empty() {
        format!("{}_{}_{}", VALUE_TYPES[vt].0, unit, sn)
    } else {
        format!("{}_{}_{}_{}", VALUE_TYPES[vt].0, unit, key_extra, sn)
    };
    rep.extra(key, value.to_string());
}

/// `append_val`. `exp` is the raw VIF exponent; the value is displayed with
/// the matching SI prefix and reported as an `IsmQuantity` where the unit has
/// an unambiguous analogue in the report model.
fn append_val(
    rep: &mut Report,
    unit_type: usize,
    value_type: u8,
    sn: u8,
    key_extra: &str,
    val: i64,
    exp: i32,
) {
    let base_value = val as f64 * 10f64.powi(exp);
    let mut exp = exp;
    let prefix: &str;
    if exp < -6 {
        exp += 6;
        prefix = "u";
    } else if exp < -3 {
        exp += 3;
        prefix = "m";
    } else if exp <= 0 {
        prefix = "";
    } else if exp <= 3 {
        exp -= 3;
        prefix = "k";
    } else if exp <= 6 {
        exp -= 6;
        prefix = "M";
    } else if exp <= 9 {
        exp -= 9;
        prefix = "G";
    } else {
        prefix = "";
    }
    let index = exp + 3;
    if !(0..=7).contains(&index) {
        return;
    }
    let fvalue = val as f64 * POW10_TABLE[index as usize];
    let value = format!("{fvalue:.3} {prefix}{}", UNIT_NAMES[unit_type].2);
    append_str(rep, unit_type, value_type, sn, key_extra, &value);

    match unit_type {
        U_TEMPERATURE_FLOW | U_TEMPERATURE_RETURN | U_TEMPERATURE_EXTERN => {
            rep.reading(IsmQuantity::TempC, base_value);
        }
        U_POWER_W => rep.reading(IsmQuantity::PowerW, base_value),
        U_ENERGY_WH => rep.reading(IsmQuantity::EnergyKwh, base_value / 1000.0),
        U_PRESSURE => rep.reading(IsmQuantity::PressureHpa, base_value * 1000.0),
        _ => {}
    }
}

/// `m_bus_tm_decode`: compound date/time fields.
fn mb_tm_decode(data: &[u8], data_size: usize) -> Option<String> {
    match data_size {
        6 => {
            if at(data, 1) & 0x80 != 0 {
                return Some("invalid".to_string());
            }
            let year = (at(data, 3) & 0xE0) >> 5 | (at(data, 4) & 0xF0) >> 1;
            Some(format!(
                "{:02}-{:02}-{:02}T{:02}:{:02}:{:02}",
                year,
                at(data, 4) & 0x0F,
                at(data, 3) & 0x1F,
                at(data, 2) & 0x1F,
                at(data, 1) & 0x3F,
                at(data, 0) & 0x3F
            ))
        }
        4 => {
            if at(data, 0) & 0x80 != 0 {
                return Some("invalid".to_string());
            }
            let year = (at(data, 2) & 0xE0) >> 5 | (at(data, 3) & 0xF0) >> 1;
            Some(format!(
                "{:02}-{:02}-{:02}T{:02}:{:02}:00",
                year,
                at(data, 3) & 0x0F,
                at(data, 2) & 0x1F,
                at(data, 1) & 0x1F,
                at(data, 0) & 0x3F
            ))
        }
        2 => {
            if (at(data, 1) & 0x0F) > 12 {
                return Some("invalid".to_string());
            }
            let year = (at(data, 0) & 0xE0) >> 5 | (at(data, 1) & 0xF0) >> 1;
            Some(format!(
                "{:02}-{:02}-{:02}",
                year,
                at(data, 1) & 0x0F,
                at(data, 0) & 0x1F
            ))
        }
        _ => Some("unknown".to_string()),
    }
}

/// `m_bus_decode_val`. Returns `(consumed, value)`; `consumed` is -1 on an
/// unsupported coding.
fn mb_decode_val(b: &[u8], dif_coding: u8) -> (i32, i64) {
    match dif_coding {
        15 => (-1, 0),
        14 => {
            let mut out: i64 = 0;
            for i in (0..=5).rev() {
                out = out * 10 + i64::from(at(b, i) >> 4);
                out = out * 10 + i64::from(at(b, i) & 0xF);
            }
            (6, out)
        }
        13 => {
            let lvar = at(b, 0);
            if lvar <= 0xbf {
                (i32::from(lvar) + 1, 0)
            } else if lvar <= 0xcf {
                (i32::from(lvar - 0xc0) * 2, 0)
            } else if lvar <= 0xdf {
                (i32::from(lvar - 0xd0) * 2, 0)
            } else if lvar <= 0xef {
                (i32::from(lvar - 0xe0), 0)
            } else if lvar <= 0xfa {
                (i32::from(lvar - 0xf0), 0)
            } else {
                (-1, 0)
            }
        }
        12 => {
            let mut out: i64 = 0;
            for i in (0..=3).rev() {
                out = out * 10 + i64::from(at(b, i) >> 4);
                out = out * 10 + i64::from(at(b, i) & 0xF);
            }
            (4, out)
        }
        11 => {
            let mut out: i64 = 0;
            for i in (0..=2).rev() {
                out = out * 10 + i64::from(at(b, i) >> 4);
                out = out * 10 + i64::from(at(b, i) & 0xF);
            }
            (3, out)
        }
        10 => {
            let mut out: i64 = 0;
            for i in (0..=1).rev() {
                out = out * 10 + i64::from(at(b, i) >> 4);
                out = out * 10 + i64::from(at(b, i) & 0xF);
            }
            (2, out)
        }
        9 => (1, i64::from(at(b, 0) >> 4) * 10 + i64::from(at(b, 0) & 0xF)),
        8 => (-1, 0),
        7 => {
            let mut out: i64 = 0;
            for i in (0..=7).rev() {
                out = (out << 8) | i64::from(at(b, i));
            }
            (8, out)
        }
        6 => {
            let mut val: u64 = if at(b, 5) & 0x80 != 0 { 0xFFFFFF } else { 0 };
            for i in (0..=5).rev() {
                val = val.wrapping_shl(8) | u64::from(at(b, i));
            }
            (6, val as i64)
        }
        5 => {
            let bits = u32::from(at(b, 0))
                | u32::from(at(b, 1)) << 8
                | u32::from(at(b, 2)) << 16
                | u32::from(at(b, 3)) << 24;
            let f = f32::from_bits(bits) as f64;
            (4, f.round() as i64)
        }
        4 => {
            let v = u32::from(at(b, 0))
                | u32::from(at(b, 1)) << 8
                | u32::from(at(b, 2)) << 16
                | u32::from(at(b, 3)) << 24;
            (4, i64::from(v as i32))
        }
        3 => {
            let mut val: u64 = if at(b, 2) & 0x80 != 0 {
                0xFF_FFFF_FFFF
            } else {
                0
            };
            val = val.wrapping_shl(8) | u64::from(at(b, 2));
            val = val.wrapping_shl(8) | u64::from(at(b, 1));
            val = val.wrapping_shl(8) | u64::from(at(b, 0));
            (3, val as i64)
        }
        2 => (
            2,
            i64::from((u16::from(at(b, 1)) << 8 | u16::from(at(b, 0))) as i16),
        ),
        1 => (1, i64::from(at(b, 0) as i8)),
        0 => (0, 0),
        _ => (-1, 0),
    }
}

/// `m_bus_decode_records`.
#[allow(clippy::too_many_arguments)]
fn mb_decode_records(
    rep: &mut Report,
    b: &[u8],
    dif_coding: u8,
    vif_linear: u8,
    vif_uam: u8,
    vif_combinable: u8,
    dif_sn: u8,
    dif_ff: u8,
    dif_su: u8,
) -> i32 {
    let (ret, val) = mb_decode_val(b, dif_coding);

    match vif_linear {
        0 => {
            if vif_uam & 0xF8 == 0 {
                append_val(
                    rep,
                    U_ENERGY_WH,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x08 {
                append_val(
                    rep,
                    U_ENERGY_J,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x10 {
                if dif_sn < 8 {
                    append_val(
                        rep,
                        U_VOLUME,
                        dif_ff,
                        dif_sn,
                        "",
                        val,
                        -6 + i32::from(vif_uam & 0x7),
                    );
                } else if dif_sn <= 19 {
                    let sn = dif_sn - 8;
                    let month = HISTORY_MONTHS[usize::from(sn)];
                    append_val(
                        rep,
                        U_VOLUME,
                        dif_ff,
                        sn,
                        month[0],
                        val,
                        -6 + i32::from(vif_uam & 0x7),
                    );
                }
            } else if vif_uam & 0xF8 == 0x18 {
                // Upstream reports mass with the energy_j unit type.
                append_val(
                    rep,
                    U_ENERGY_J,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xFC == 0x20 {
                let unit = match vif_uam & 3 {
                    0 => U_ONTIME_S,
                    1 => U_ONTIME_M,
                    2 => U_ONTIME_H,
                    _ => U_ONTIME_D,
                };
                append_val(rep, unit, dif_ff, dif_sn, "", val, 0);
            } else if vif_uam & 0xFC == 0x24 {
                let unit = match vif_uam & 3 {
                    0 => U_OPERTIME_S,
                    1 => U_OPERTIME_M,
                    2 => U_OPERTIME_H,
                    _ => U_OPERTIME_D,
                };
                append_val(rep, unit, dif_ff, dif_sn, "", val, 0);
            } else if vif_uam & 0xF8 == 0x28 {
                append_val(
                    rep,
                    U_POWER_W,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x30 {
                append_val(
                    rep,
                    U_POWER_JH,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x38 {
                append_val(
                    rep,
                    U_VOLUME_FLOW_H,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -6 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x40 {
                append_val(
                    rep,
                    U_VOLUME_FLOW_MIN,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -7 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x48 {
                append_val(
                    rep,
                    U_VOLUME_FLOW_S,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xF8 == 0x50 {
                append_val(
                    rep,
                    U_MASS_FLOW,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x7),
                );
            } else if vif_uam & 0xFC == 0x58 {
                append_val(
                    rep,
                    U_TEMPERATURE_FLOW,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x3),
                );
            } else if vif_uam & 0xFC == 0x5C {
                append_val(
                    rep,
                    U_TEMPERATURE_RETURN,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x3),
                );
            } else if vif_uam & 0xFC == 0x60 {
                append_val(
                    rep,
                    U_TEMPERATURE_DIFF,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x3),
                );
            } else if vif_uam & 0xFC == 0x64 {
                append_val(
                    rep,
                    U_TEMPERATURE_EXTERN,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x3),
                );
            } else if vif_uam & 0xFC == 0x68 {
                append_val(
                    rep,
                    U_PRESSURE,
                    dif_ff,
                    dif_sn,
                    "",
                    val,
                    -3 + i32::from(vif_uam & 0x3),
                );
            } else if vif_uam & 0xFE == 0x6C {
                if vif_uam & 1 != 0 {
                    if let Some(buff) = mb_tm_decode(b, usize::from(dif_coding)) {
                        if vif_combinable == 0x39 {
                            append_str(rep, U_TIMEDATE, dif_ff, dif_sn, "start", &buff);
                        } else {
                            append_str(rep, U_TIMEDATE, dif_ff, dif_sn, "", &buff);
                        }
                    }
                } else if let Some(buff) = mb_tm_decode(b, usize::from(dif_coding)) {
                    append_str(rep, U_DATE, dif_ff, dif_sn, "", &buff);
                }
            } else if vif_uam == 0x6E {
                append_val(rep, U_HCA, dif_ff, dif_sn, "", val, 0);
            } else if vif_uam == 0x78 || vif_uam == 0x79 || vif_uam == 0x7A {
                // Fabrication no / enhanced identification / bus address: not
                // decoded upstream.
            } else if vif_uam & 0xFC != 0x70 && vif_uam & 0xFC != 0x74 {
                rep.extra("unknown", "none");
            }
        }
        0x7B => {
            if vif_uam >> 1 == 0xD {
                let factor = if vif_uam & 1 != 0 { 1.0 } else { 0.1 };
                let key = OMS_HUM[usize::from(dif_ff & 0x3)][usize::from(dif_sn & 0x3)];
                let value = val as f64 * factor;
                rep.extra(key, format!("{value:.1} %"));
                rep.reading(IsmQuantity::HumidityPct, value);
            }
        }
        0x7D => match vif_uam {
            0x0c => rep.extra("model_version", val.to_string()),
            0x0d => rep.extra("hardware_version", val.to_string()),
            0x0e => rep.extra("firmware_version", val.to_string()),
            0x0f => rep.extra("software_version", val.to_string()),
            0x1b => {
                let state = at(b, 0) & 0x44;
                let text = if state == 0x44 { "open" } else { "closed" };
                rep.extra("switch", text);
            }
            0x3a => {
                let counter = u32::from(at(b, 0))
                    | u32::from(at(b, 1)) << 8
                    | u32::from(at(b, 2)) << 16
                    | u32::from(at(b, 3)) << 24;
                let key = if dif_su == 0 {
                    "counter_0"
                } else {
                    "counter_1"
                };
                rep.extra(key, (counter as i32).to_string());
            }
            _ => {}
        },
        _ => {}
    }

    ret
}

/// `parse_payload`: decode all DIF/VIF records and the QUNDIS walk-by fields.
fn mb_parse_payload(rep: &mut Report, block1: &MbBlock1, out: &MbData) {
    let b = &out.data;

    if block1.block2.qds_walk_by {
        let walk = |rep: &mut Report, di: usize, coding: u8, uam: u8, sn: u8, ff: u8| {
            mb_decode_records(
                rep,
                &b[BLOCK1A_SIZE - 2 + di..],
                coding,
                0x00,
                uam,
                0,
                sn,
                ff,
                0,
            );
        };

        if block1.a_dev_type == 6 {
            walk(rep, 17, 0x0c, 0x13, 0, 0);
            walk(rep, 21, 0x02, 0x6c, 1, 0);
            walk(rep, 23, 0x0c, 0x13, 1, 0);
            walk(rep, 27, 0x02, 0x6c, 17, 0);
            walk(rep, 29, 0x0c, 0x13, 17, 0);
        }
        if block1.a_dev_type == 8 {
            walk(rep, 17, 0x0c, 0x6e, 0, 0);
            walk(rep, 21, 0x02, 0x6c, 1, 0);
            walk(rep, 23, 0x0c, 0x6e, 1, 0);
            walk(rep, 27, 0x02, 0x6c, 17, 0);
            walk(rep, 29, 0x0c, 0x6e, 17, 0);
        }
    }

    let mut off = block1.block2.pl_offset;
    if at(b, off) == 0x2F {
        off += 1;
    }
    if at(b, off) == 0x2F {
        off += 1;
    }

    while off < usize::from(block1.l) && off < out.length {
        let dif = at(b, off);
        let mut dif_sn = (dif & 0x40) >> 6;
        let mut dife_array = [0u8; 10];
        let mut dife_cnt = 0usize;

        while at(b, off) & 0x80 != 0 {
            off += 1;
            dife_array[dife_cnt] = at(b, off);
            dife_cnt += 1;
            if dife_cnt >= 10 {
                return;
            }
        }
        dif_sn = ((dife_array[0] & 0x0F) << 1) | dif_sn;
        let dif_su = (dife_array[0] & 0x40) >> 6;
        off += 1;
        let dif_coding = dif & 0x0F;
        let dif_ff = (dif & 0x30) >> 4;

        let vif = at(b, off);
        let mut vife_array = [0u8; 10];
        let mut vife_cnt = 0usize;
        while at(b, off) & 0x80 != 0 {
            off += 1;
            vife_array[vife_cnt] = at(b, off) & 0x7F;
            vife_cnt += 1;
            if vife_cnt >= 10 {
                return;
            }
        }
        off += 1;

        let (vif_linear, vif_uam, vif_combinable) = if vif == 0xFB {
            (0x7B, vife_array[0], 0)
        } else if vif == 0xFD {
            (0x7D, vife_array[0], 0)
        } else if vif == 0xFF {
            (0x7F, vife_array[0], 0)
        } else {
            (0, vif & 0x7F, vife_array[0])
        };

        let consumed = mb_decode_records(
            rep,
            &b[off..],
            dif_coding,
            vif_linear,
            vif_uam,
            vif_combinable,
            dif_sn,
            dif_ff,
            dif_su,
        );
        if consumed == -1 {
            return;
        }
        off += consumed as usize;
    }
}

/// `m_bus_ell_len`.
fn mb_ell_len(ci: u8) -> i32 {
    match ci {
        0x8C => 2,
        0x8D => 8,
        0x8E => 10,
        0x8F => 16,
        _ => -1,
    }
}

/// `m_bus_parse_ci`.
fn mb_parse_ci(b: &[u8], remaining: usize, pl_base: usize, b2: &mut MbBlock2) {
    if remaining < 1 {
        return;
    }
    b2.ci = at(b, 0);

    let ell_len = mb_ell_len(b2.ci);
    if ell_len >= 0 {
        if remaining < 1 + ell_len as usize {
            return;
        }
        b2.ell_ci = at(b, 0);
        b2.ell_cc = at(b, 1);
        b2.ell_acc = at(b, 2);

        let has_sn = b2.ci == 0x8D || b2.ci == 0x8F;
        if has_sn {
            let sn_off = if b2.ci == 0x8F { 11 } else { 3 };
            let sn = u32::from(at(b, sn_off))
                | u32::from(at(b, sn_off + 1)) << 8
                | u32::from(at(b, sn_off + 2)) << 16
                | u32::from(at(b, sn_off + 3)) << 24;
            b2.ell_sec_mode = ((sn >> 29) & 0x7) as u8;
        } else {
            b2.ell_sec_mode = 0;
        }

        if b2.ell_sec_mode != 0 {
            return;
        }

        let skip = 1 + ell_len as usize;
        mb_parse_ci(&b[skip..], remaining - skip, pl_base + skip, b2);
        return;
    }

    if b2.ci == 0x90 {
        if remaining < 2 {
            return;
        }
        let afl_len = usize::from(at(b, 1));
        if remaining < 2 + afl_len {
            return;
        }
        let skip = 2 + afl_len;
        mb_parse_ci(&b[skip..], remaining - skip, pl_base + skip, b2);
        return;
    }

    if b2.ci == 0x7A {
        b2.ac = at(b, 1);
        b2.st = at(b, 2);
        b2.cw = u16::from(at(b, 3)) | u16::from(at(b, 4)) << 8;
        b2.pl_offset = pl_base + 5;
    } else if b2.ci == 0x72 {
        b2.ac = at(b, 9);
        b2.st = at(b, 10);
        b2.cw = u16::from(at(b, 11)) | u16::from(at(b, 12)) << 8;
        b2.pl_offset = pl_base + 13;
    } else if b2.ci == 0x78 {
        b2.pl_offset = pl_base + 1;
    }

    if b2.ci == 0x78 && at(b, 1) == 0x0d && at(b, 2) == 0xff && at(b, 3) == 0x5f && at(b, 4) == 0x35
    {
        b2.ac = at(b, 7);
        b2.st = at(b, 5);
        b2.cw = u16::from(at(b, 8)) | u16::from(at(b, 9)) << 8;
        b2.pl_offset = pl_base + 1;
        b2.qds_walk_by = true;
    }
}

/// `parse_block2`.
fn mb_parse_block2(input: &MbData, block1: &mut MbBlock1, block1_size: usize, pl_base: usize) {
    let b = &input.data[block1_size..];
    if block1.knx_mode {
        block1.block2.knx_ctrl = at(b, 0);
        block1.block2.src = u16::from(at(b, 1)) << 8 | u16::from(at(b, 2));
        block1.block2.dst = u16::from(at(b, 3)) << 8 | u16::from(at(b, 4));
        block1.block2.l_npci = at(b, 5);
        block1.block2.tpci = at(b, 6);
        block1.block2.apci = at(b, 7);
    } else {
        let remaining = input.length.saturating_sub(block1_size);
        mb_parse_ci(b, remaining, pl_base, &mut block1.block2);
    }
}

/// `m_bus_decode_format_a`.
fn mb_decode_format_a(input: &MbData, out: &mut MbData, block1: &mut MbBlock1) -> bool {
    block1.l = at(&input.data, 0);
    block1.c = at(&input.data, 1);

    if at(&input.data, 2) == 0xFF && at(&input.data, 3) == 0x03 {
        block1.knx_mode = true;
        for (n, slot) in block1.knx_sn.iter_mut().enumerate() {
            *slot = at(&input.data, 4 + n);
        }
    } else {
        block1.m_str =
            mb_manuf_decode((u16::from(at(&input.data, 3)) << 8) | u16::from(at(&input.data, 2)));
        block1.a_id = mb_bcd2int(at(&input.data, 7)) * 1_000_000
            + mb_bcd2int(at(&input.data, 6)) * 10_000
            + mb_bcd2int(at(&input.data, 5)) * 100
            + mb_bcd2int(at(&input.data, 4));
        block1.a_version = at(&input.data, 8);
        block1.a_dev_type = at(&input.data, 9);
    }

    if block1.l < 9 {
        return false;
    }
    out.length = usize::from(block1.l - 9) + BLOCK1A_SIZE - 2;

    if !mb_crc_valid(&input.data, 10) {
        return false;
    }

    let payload_bytes = usize::from(block1.l - 9);
    let num_data_blocks = (payload_bytes + 15) / 16;
    if payload_bytes + num_data_blocks * 2 > input.length.saturating_sub(BLOCK1A_SIZE) {
        return false;
    }

    out.data[..BLOCK1A_SIZE - 2].copy_from_slice(&input.data[..BLOCK1A_SIZE - 2]);
    for n in 0..num_data_blocks {
        let in_ptr = BLOCK1A_SIZE + n * 18;
        let out_ptr = n * 16 + BLOCK1A_SIZE - 2;
        let block_size = (payload_bytes.saturating_sub(n * 16)).min(16) + 2;

        if !mb_crc_valid(&input.data[in_ptr..], block_size - 2) {
            return false;
        }
        let n_copy = block_size.min(out.data.len() - out_ptr);
        out.data[out_ptr..out_ptr + n_copy].copy_from_slice(&input.data[in_ptr..in_ptr + n_copy]);
    }

    mb_parse_block2(input, block1, BLOCK1A_SIZE, BLOCK1A_SIZE - 2);
    true
}

/// `m_bus_decode_format_b`.
fn mb_decode_format_b(input: &MbData, out: &mut MbData, block1: &mut MbBlock1) -> bool {
    block1.l = at(&input.data, 0);
    block1.c = at(&input.data, 1);
    block1.m_str =
        mb_manuf_decode((u16::from(at(&input.data, 3)) << 8) | u16::from(at(&input.data, 2)));
    block1.a_id = mb_bcd2int(at(&input.data, 7)) * 1_000_000
        + mb_bcd2int(at(&input.data, 6)) * 10_000
        + mb_bcd2int(at(&input.data, 5)) * 100
        + mb_bcd2int(at(&input.data, 4));
    block1.a_version = at(&input.data, 8);
    block1.a_dev_type = at(&input.data, 9);

    if block1.l < 12 || usize::from(block1.l) + 1 > input.length {
        return false;
    }
    out.length = usize::from(block1.l) - (9 + 2) + BLOCK1B_SIZE - 2;

    let crc_len = (usize::from(block1.l) - 1).min((BLOCK1B_SIZE + BLOCK2B_SIZE) - 2);
    if !mb_crc_valid(&input.data, crc_len) {
        return false;
    }

    let copy_len = (usize::from(block1.l) - 11).min(BLOCK2B_SIZE - 2) + BLOCK1B_SIZE;
    out.data[..copy_len].copy_from_slice(&input.data[..copy_len]);

    let l_offset = BLOCK1B_SIZE + BLOCK2B_SIZE - 1;
    if usize::from(block1.l) > l_offset + 2 {
        let extra = usize::from(block1.l) - l_offset - 2;
        if !mb_crc_valid(&input.data[BLOCK1B_SIZE + BLOCK2B_SIZE..], extra) {
            return false;
        }
        let dst = BLOCK2B_SIZE - 2;
        let n_copy = extra.min(out.data.len() - dst);
        out.data[dst..dst + n_copy]
            .copy_from_slice(&input.data[BLOCK2B_SIZE..BLOCK2B_SIZE + n_copy]);
        out.length -= 2;
    }
    out.length += 2;

    mb_parse_block2(input, block1, BLOCK1B_SIZE, BLOCK1B_SIZE);
    true
}

/// `m_bus_output_data`.
fn mb_output_data(block1: &MbBlock1, out: &MbData, mode: &str) -> Decoded {
    let mut rep = Report::default();

    if block1.knx_mode {
        let sn: String = block1.knx_sn.iter().map(|b| format!("{b:02x}")).collect();
        rep.extra("sn", sn);
        rep.extra("knx_ctrl", format!("0x{:02X}", block1.block2.knx_ctrl));
        rep.extra("src", format!("0x{:04X}", block1.block2.src));
        rep.extra("dst", format!("0x{:04X}", block1.block2.dst));
        rep.extra("l_npci", format!("0x{:02X}", block1.block2.l_npci));
        rep.extra("tpci", format!("0x{:02X}", block1.block2.tpci));
        rep.extra("apci", format!("0x{:02X}", block1.block2.apci));
    } else {
        rep.extra("mode", mode);
        rep.extra("M", block1.m_str.clone());
        rep.extra("id", block1.a_id.to_string());
        rep.extra("version", block1.a_version.to_string());
        rep.extra("type", format!("0x{:02X}", block1.a_dev_type));
        rep.extra("type_string", mb_device_type_str(block1.a_dev_type));
        rep.extra("C", format!("0x{:02X}", block1.c));
    }

    let data_len = out.length.min(out.data.len());
    rep.extra("data", super::super::hex(&out.data[..data_len]));

    if block1.block2.ell_ci != 0 {
        rep.extra("ell_ci", format!("0x{:02X}", block1.block2.ell_ci));
        rep.extra("ell_cc", format!("0x{:02X}", block1.block2.ell_cc));
        rep.extra("ell_acc", format!("0x{:02X}", block1.block2.ell_acc));
    }
    if block1.block2.ci != 0 && block1.block2.ci != block1.block2.ell_ci {
        rep.extra("CI", format!("0x{:02X}", block1.block2.ci));
        if block1.block2.pl_offset != 0 {
            rep.extra("AC", format!("0x{:02X}", block1.block2.ac));
            rep.extra("ST", format!("0x{:02X}", block1.block2.st));
            rep.extra("CW", format!("0x{:04X}", block1.block2.cw));
        }
    }

    if !block1.knx_mode && block1.block2.pl_offset == 0 {
        if block1.block2.ell_ci != 0 && block1.block2.ell_sec_mode != 0 {
            rep.extra("payload_encrypted", "1");
        }
    } else if block1.block2.cw & 0x0500 != 0 {
        rep.extra("payload_encrypted", "1");
    } else {
        mb_parse_payload(&mut rep, block1, out);
    }

    rep.extra("mic", "CRC");
    let model = if block1.knx_mode {
        "KNX-RF"
    } else {
        "Wireless-MBus"
    };
    rep.into_decoded(model, &out.data[..data_len])
}

/// Wireless M-Bus, Mode C&T (100 kbps) and Mode T downlink (32.768 kbps).
pub fn m_bus_mode_c_t(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE_T: [u8; 2] = [0x54, 0x3D];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    if !(32 + 13 * 8..=64 + 256 * 12).contains(&row_bits) {
        return Vec::new();
    }

    let Some(mut bit_offset) = find_pattern_from(row, &PREAMBLE_T, 16, 0) else {
        return Vec::new();
    };
    if bit_offset + 13 * 8 >= row_bits {
        return Vec::new();
    }
    bit_offset += 16;

    let mut next_byte = get_byte(row, bit_offset);
    bit_offset += 8;

    let (input, mode, format_a) = if next_byte == 0x54 {
        next_byte = get_byte(row, bit_offset);
        bit_offset += 8;
        if next_byte == 0xCD {
            let len = (row_bits - bit_offset) / 8;
            (
                MbData::from_bytes(&get_bytes(row, bit_offset, len), len),
                "C",
                true,
            )
        } else if next_byte == 0x3D {
            let len = (row_bits - bit_offset) / 8;
            (
                MbData::from_bytes(&get_bytes(row, bit_offset, len), len),
                "C",
                false,
            )
        } else {
            return Vec::new();
        }
    } else {
        bit_offset -= 8;
        let len = (row_bits - bit_offset) / 12;
        let decoded = mb_decode_3of6_buffer(row, bit_offset, len);
        (MbData::from_bytes(&decoded, len), "T", true)
    };

    let mut out = MbData::new();
    let mut block1 = MbBlock1::default();
    let ok = if format_a {
        mb_decode_format_a(&input, &mut out, &mut block1)
    } else {
        mb_decode_format_b(&input, &mut out, &mut block1)
    };
    if !ok {
        return Vec::new();
    }

    vec![mb_output_data(&block1, &out, mode)]
}

/// Mode T downlink reuses the Mode C&T callback upstream.
pub fn m_bus_mode_c_t_downlink(bb: &BitBuffer) -> Vec<Decoded> {
    m_bus_mode_c_t(bb)
}

/// Wireless M-Bus, Mode S.
pub fn m_bus_mode_s(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE_S: [u8; 3] = [0x54, 0x76, 0x96];
    const PREAMBLE_T_DN: [u8; 3] = [0xaa, 0xab, 0x32];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    if !(32 + 13 * 8..=64 + 256 * 8).contains(&row_bits) {
        return Vec::new();
    }

    // A Mode T downlink frame is not handled: upstream inverts the buffer and
    // aborts, producing no output.
    if let Some(offset) = find_pattern_from(row, &PREAMBLE_T_DN, 24, 0) {
        if offset + 24 < row_bits {
            return Vec::new();
        }
    }

    let Some(mut bit_offset) = find_pattern_from(row, &PREAMBLE_S, 24, 0) else {
        return Vec::new();
    };
    bit_offset += 24;
    if bit_offset >= row_bits {
        return Vec::new();
    }

    let packet_bits = manchester_decode_strict(row, bit_offset, 800);
    let decoded_bytes = get_bytes(&packet_bits, 0, row_bits.div_ceil(8).min(512));
    let input = MbData::from_bytes(&decoded_bytes, row_bits);

    let mut out = MbData::new();
    let mut block1 = MbBlock1::default();
    if !mb_decode_format_a(&input, &mut out, &mut block1) {
        return Vec::new();
    }

    vec![mb_output_data(&block1, &out, "S")]
}

/// Wireless M-Bus, Mode R (untested upstream stub, format A only).
pub fn m_bus_mode_r(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE_RA: [u8; 4] = [0x55, 0x54, 0x76, 0x96];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    if !(32 + 13 * 8..=64 + 256 * 8).contains(&row_bits) {
        return Vec::new();
    }

    let Some(mut bit_offset) = find_pattern_from(row, &PREAMBLE_RA, 32, 0) else {
        return Vec::new();
    };
    if bit_offset + 13 * 8 >= row_bits {
        return Vec::new();
    }
    bit_offset += 32;

    let len = (row_bits - bit_offset) / 8;
    let input = MbData::from_bytes(&get_bytes(row, bit_offset, len), len);

    let mut out = MbData::new();
    let mut block1 = MbBlock1::default();
    if !mb_decode_format_a(&input, &mut out, &mut block1) {
        return Vec::new();
    }

    vec![mb_output_data(&block1, &out, "R")]
}

/// Wireless M-Bus, Mode F (untested upstream stub: formats are recognised but
/// not implemented, so it never emits a report).
pub fn m_bus_mode_f(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE_F: [u8; 2] = [0x55, 0xF6];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    if !(32 + 13 * 8..=64 + 256 * 8).contains(&row_bits) {
        return Vec::new();
    }

    let Some(mut bit_offset) = find_pattern_from(row, &PREAMBLE_F, 16, 0) else {
        return Vec::new();
    };
    if bit_offset + 13 * 8 >= row_bits {
        return Vec::new();
    }
    bit_offset += 16;

    let next_byte = get_byte(row, bit_offset);
    if next_byte == 0x8D || next_byte == 0x72 {
        // Upstream logs "Not implemented" and returns success with no data.
        return Vec::new();
    }

    Vec::new()
}

/// `extract_bytes_uart_8n2`: skip idle ones, then 8N2 frames.
fn uart_8n2(row: &BitRow, offset_bits: usize, num_bits: usize, dst: &mut [u8]) -> usize {
    let mut ret = 0usize;
    let mut offset = offset_bits;
    let mut left = num_bits;

    while left > 11 {
        if row.get_bit(offset) == 0 {
            break;
        }
        offset += 1;
        left -= 1;
    }
    while left >= 11 && ret < dst.len() {
        let start = row.get_bit(offset);
        offset += 1;
        let data = get_byte(row, offset);
        offset += 8;
        let stop1 = row.get_bit(offset);
        offset += 1;
        let stop2 = row.get_bit(offset);
        offset += 1;
        if start != 0 || stop1 != 1 || stop2 != 1 {
            break;
        }
        dst[ret] = reverse8(data);
        ret += 1;
        left -= 11;
    }
    ret
}

/// `radian_control_string`.
fn radian_control_string(control: u8) -> &'static str {
    match control {
        0x06 => "ack",
        0x10 => "request",
        0x11 => "response",
        _ => "unknown",
    }
}

fn radian_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `radian_find_wmbus_frame`: locate the embedded wired M-Bus telegram.
fn radian_find_wmbus_frame(body: &[u8], out_len: &mut usize) -> Option<usize> {
    if body.len() < 4 {
        return None;
    }
    for i in 0..=body.len() - 4 {
        if body[i] != 0x68 || body[i + 3] != 0x68 || body[i + 1] != body[i + 2] {
            continue;
        }
        let wlen = usize::from(body[i + 1]);
        if i + 4 + wlen + 2 > body.len() {
            continue;
        }
        let c_frame = &body[i + 4..];
        let checksum: u8 = c_frame[..wlen].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        if checksum != c_frame[wlen] || c_frame[wlen + 1] != 0x16 {
            continue;
        }
        *out_len = wlen;
        return Some(i + 4);
    }
    None
}

/// RADIAN / RADIAN0 meter: UART 8N2 frame wrapping a wired M-Bus telegram.
pub fn radian(bb: &BitBuffer) -> Vec<Decoded> {
    const SYNC_TAIL: [u8; 5] = [0x0f, 0xff, 0xff, 0xff, 0xf0];
    const MAX_FRAME_BYTES: usize = 256;
    const MIN_FRAME_BYTES: usize = 6;

    let mut out = Vec::new();
    for row in &bb.rows {
        if row.bits < 36 + MIN_FRAME_BYTES * 11 {
            continue;
        }
        let Some(pos) = find_pattern_from(row, &SYNC_TAIL, 36, 0) else {
            continue;
        };
        let pos = pos + 36;
        if pos >= row.bits {
            continue;
        }

        let avail_bits = row.bits - pos;
        let max_bits = avail_bits.min(MAX_FRAME_BYTES * 11);
        let mut frame = vec![0u8; MAX_FRAME_BYTES];
        let frame_len = uart_8n2(row, pos, max_bits, &mut frame);
        if frame_len < MIN_FRAME_BYTES {
            continue;
        }

        let declared_len = usize::from(frame[0]);
        if !(MIN_FRAME_BYTES..=MAX_FRAME_BYTES).contains(&declared_len) {
            continue;
        }
        if frame_len < declared_len {
            continue;
        }

        let crc_rx = u16::from(frame[declared_len - 2]) | u16::from(frame[declared_len - 1]) << 8;
        let crc_calc = crc16le(0x8408, 0x0000, &frame[..declared_len - 2]);
        if crc_calc != crc_rx {
            continue;
        }

        let control = frame[1];
        let mut addr_off = 2usize;
        let mut body_off = 12usize;
        let mut spaced_hdr = false;
        if declared_len >= 18 && frame[2] == 0x00 && frame[8] == 0x00 && frame[14] == 0x00 {
            addr_off = 3;
            body_off = 15;
            spaced_hdr = true;
        }
        if body_off + 2 > declared_len {
            continue;
        }
        let body_len = declared_len - body_off - 2;

        let receiver = radian_hex(&frame[addr_off..addr_off + 5]);
        let sender = radian_hex(&frame[addr_off + 5 + usize::from(spaced_hdr)..][..5]);
        let body = radian_hex(&frame[body_off..body_off + body_len]);

        let mut rep = Report::default();
        rep.extra("len", declared_len.to_string());
        rep.extra("control", format!("0x{control:02x}"));
        rep.extra("control_string", radian_control_string(control));
        rep.extra(
            "header_variant",
            if spaced_hdr { "spaced" } else { "compact" },
        );
        rep.extra("receiver_id", receiver);
        rep.extra("sender_id", sender);
        rep.extra("body_len", body_len.to_string());
        rep.extra("body", body);
        rep.extra("crc", format!("0x{crc_rx:04x}"));
        rep.extra("data", radian_hex(&frame[..declared_len]));

        let mut wmbus_len = 0usize;
        if let Some(wmbus) =
            radian_find_wmbus_frame(&frame[body_off..body_off + body_len], &mut wmbus_len)
        {
            let wmbus_bytes = &frame[body_off + wmbus..body_off + wmbus + wmbus_len];
            let wmbus_data = MbData::from_bytes(wmbus_bytes, wmbus_len.min(512));
            let mut block1 = MbBlock1::default();
            block1.l = wmbus_len as u8;

            let remaining = wmbus_data.length.saturating_sub(2);
            mb_parse_ci(&wmbus_data.data[2..], remaining, 2, &mut block1.block2);
            if block1.block2.ci == 0x72 || block1.block2.ci == 0x7A {
                mb_parse_payload(&mut rep, &block1, &wmbus_data);
            }
        }

        rep.extra("mic", "CRC");
        out.push(rep.into_decoded("RADIAN", &frame[..declared_len]));
    }
    out
}

// ===========================================================================
// secplus_v1.c — Security+ 1.0 keyfob (stateless frame decode)
// ===========================================================================

/// `secplus_v1_decode_v1_half`: binary chip runs to trinary digits. Returns
/// the first trinary digit (the half/part id) and the decoded digits.
fn secplus_v1_decode_half(bits: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut result = Vec::new();
    let mut x = 0u8;

    for &byte in bits.iter().take(11) {
        for j in 0..8 {
            if (byte << j) & 0x80 != 0 {
                x += 1;
            } else {
                match x {
                    0 => continue,
                    1 => result.push(0),
                    2 => result.push(1),
                    3 => result.push(2),
                    _ => return None,
                }
                x = 0;
            }
        }
    }

    let first = result.first().copied().unwrap_or(0);
    Some((first, result))
}

/// `find_next`: locate the next 0001/0111 run start.
fn secplus_v1_find_next(row: &BitRow, cur_index: usize) -> usize {
    if cur_index == 0 {
        let b0 = get_byte(row, 0);
        if (b0 & 0xf0) == 0x10 || (b0 & 0xf0) == 0x70 {
            return 0;
        }
        if (b0 & 0xE0) == 0xe0 || (b0 & 0xc0) == 0x80 {
            return 0;
        }
    }

    let s1 = find_pattern_from(row, &[0x02], 8, cur_index)
        .map(|p| p + 3)
        .unwrap_or(row.bits + 3);
    let s2 = find_pattern_from(row, &[0x07], 8, cur_index)
        .map(|p| p + 3)
        .unwrap_or(row.bits + 3);
    s1.min(s2)
}

pub fn secplus_v1(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    let row_bits = row.bits;
    // The max of 130 is a guess in the upstream decoder.
    if !(84..=130).contains(&row_bits) {
        return Vec::new();
    }

    let mut result_1 = [0u8; 24];
    let mut result_2 = [0u8; 24];
    let mut status = 0u8;
    let mut search_index = 0usize;

    while search_index < row_bits && status != 3 {
        search_index = secplus_v1_find_next(row, search_index);
        if search_index + 84 > row_bits {
            break;
        }

        let mut buffi = get_bytes(row, search_index, 11);
        // 84 bits leave the low nibble of the last byte empty.
        buffi[10] &= 0xF0;

        let Some((first, decoded)) = secplus_v1_decode_half(&buffi) else {
            search_index += 4;
            continue;
        };

        if first == 1 {
            search_index += 4;
        } else if first == 0 {
            if status & 0x01 == 0 {
                result_1[..22.min(decoded.len())]
                    .copy_from_slice(&decoded[..22.min(decoded.len())]);
                status |= 0x01;
            }
            search_index += 88;
        } else if first == 2 {
            if status & 0x02 == 0 {
                result_2[..22.min(decoded.len())]
                    .copy_from_slice(&decoded[..22.min(decoded.len())]);
                status |= 0x02;
            }
            search_index += 88;
        }

        if status == 3 {
            break;
        }
    }

    // Stateless: both halves must be present in this burst. Upstream caches a
    // lone half for up to 800 ms; that runtime state is intentionally omitted.
    if status != 3 {
        return Vec::new();
    }

    let mut rolling_temp: u32 = 0;
    let mut fixed: u32 = 0;

    for result in [&result_1, &result_2] {
        let res = &result[1..];
        let mut acc: u32 = 0;
        for i in (0..20).step_by(2) {
            let digit = u32::from(res[i]);
            rolling_temp = rolling_temp.wrapping_mul(3).wrapping_add(digit);
            acc = acc.wrapping_add(digit);

            let digit = (60 + u32::from(res[i + 1]).wrapping_sub(acc)) % 3;
            fixed = fixed.wrapping_mul(3).wrapping_add(digit);
            acc = acc.wrapping_add(digit);
        }
    }

    let rolling = reverse32(rolling_temp);

    let switch_id = fixed % 3;
    let id0 = (fixed / 3) % 3;
    let id1 = (fixed / 9) % 3;
    let mut pad_id = 0u32;
    let mut pin = 0u32;
    let mut pin_s = String::new();
    let mut remote_id = 0u32;
    let mut button = "";

    let id;
    if id1 == 0 {
        pad_id = (fixed / 27) % 2187;
        id = pad_id;
        pin = (fixed / 59049) % 19683;

        if pin <= 9999 {
            pin_s = format!("{pin:04}");
        } else if (10000..=11029).contains(&pin) {
            pin_s.push_str("enter");
        }

        let pin_suffix = (fixed / 1_162_261_467) % 3;
        if pin_suffix == 1 {
            pin_s.push('#');
        } else if pin_suffix == 2 {
            pin_s.push('*');
        }
    } else {
        remote_id = fixed / 27;
        id = remote_id;
        button = match switch_id {
            1 => "left",
            0 => "middle",
            _ => "right",
        };
    }

    let mut rep = Report::default();
    rep.extra("id", id.to_string());
    rep.extra("id0", id0.to_string());
    rep.extra("id1", id1.to_string());
    rep.extra("switch_id", switch_id.to_string());
    if pad_id != 0 {
        rep.extra("pad_id", pad_id.to_string());
    }
    if pin != 0 {
        rep.extra("pin", pin_s);
    }
    if remote_id != 0 {
        rep.extra("remote_id", remote_id.to_string());
        rep.extra("button_id", button);
    }
    rep.extra("fixed", fixed.to_string());
    rep.extra("rolling", rolling.to_string());

    vec![rep.into_decoded("Secplus-v1", &get_bytes(row, 0, row_bits.div_ceil(8)))]
}

// ===========================================================================
// secplus_v2.c — Security+ 2.0 keyfob (stateless frame decode)
// ===========================================================================

/// `secplus_v2_decode_v2_half`: de-interleave, un-invert and reorder one half.
/// Returns `(part_id, roll_array, fixed 20-bit bytes)`.
fn secplus_v2_decode_half(bits: &BitRow) -> Option<(u8, [u8; 9], [u8; 3])> {
    let part_id = get_byte(bits, 0) >> 6;

    let order = get_bits(bits, 4, 4) as u8;
    let invert = get_bits(bits, 8, 4) as u8;

    let dat = get_bytes(bits, 12, 4);
    let mut x = ((u32::from(dat[0]) << 24)
        | (u32::from(dat[1]) << 16)
        | (u32::from(dat[2]) << 8)
        | u32::from(dat[3]))
        >> 2;

    let mut p0: u16 = 0;
    let mut p1: u16 = 0;
    let mut p2: u16 = 0;
    for i in 0..10 {
        p2 ^= ((x & 1) as u16) << i;
        x >>= 1;
        p1 ^= ((x & 1) as u16) << i;
        x >>= 1;
        p0 ^= ((x & 1) as u16) << i;
        x >>= 1;
    }

    match invert {
        0x00 => {
            p0 = !p0 & 0x03FF;
            p1 = !p1 & 0x03FF;
        }
        0x01 => p1 = !p1 & 0x03FF,
        0x02 => p2 = !p2 & 0x03FF,
        0x04 => {
            p0 = !p0 & 0x03FF;
            p1 = !p1 & 0x03FF;
            p2 = !p2 & 0x03FF;
        }
        0x05 | 0x0a => {
            p0 = !p0 & 0x03FF;
            p2 = !p2 & 0x03FF;
        }
        0x06 => {
            p1 = !p1 & 0x03FF;
            p2 = !p2 & 0x03FF;
        }
        0x08 => p0 = !p0 & 0x03FF,
        0x09 => {}
        _ => return None,
    }

    let a = p0;
    let b = p1;
    let c = p2;
    match order {
        0x06 | 0x09 => {
            p2 = a;
            p1 = b;
            p0 = c;
        }
        0x08 | 0x04 => {
            p1 = a;
            p2 = b;
            p0 = c;
        }
        0x01 => {
            p2 = a;
            p0 = b;
            p1 = c;
        }
        0x00 => {
            p0 = a;
            p2 = b;
            p1 = c;
        }
        0x05 => {
            p1 = a;
            p0 = b;
            p2 = c;
        }
        0x02 | 0x0A => {
            p0 = a;
            p1 = b;
            p2 = c;
        }
        _ => return None,
    }

    let x = get_byte(bits, 4);
    let mut roll_array = [0u8; 9];
    let mut k = 0usize;
    for i in (0..=6).rev().step_by(2) {
        roll_array[k] = (x >> i) & 0x03;
        k += 1;
    }
    let x = u32::from(p2);
    for i in (0..=8).rev().step_by(2) {
        roll_array[k] = ((x >> i) & 0x03) as u8;
        k += 1;
    }

    if roll_array.iter().any(|&v| v == 3) {
        return None;
    }

    let mut fixed = [0u8; 3];
    fixed[0] = ((p0 >> 2) & 0xFF) as u8;
    fixed[1] = (((p0 & 0x03) << 6) | ((p1 >> 4) & 0x3F)) as u8;
    fixed[2] = (((p1 & 0x0F) << 4) & 0xFF) as u8;

    Some((part_id, roll_array, fixed))
}

pub fn secplus_v2(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x95, 0x60];
    const PREAMBLE_LEN: usize = 28;

    let mut fixed_1 = [0u8; 3];
    let mut fixed_2 = [0u8; 3];
    let mut rolling_1 = [0u8; 9];
    let mut rolling_2 = [0u8; 9];
    let mut have_1 = false;
    let mut have_2 = false;

    for row in &bb.rows {
        if row.bits < 110 {
            continue;
        }
        let Some(search_index) = find_pattern_from(row, &PREAMBLE, PREAMBLE_LEN, 0) else {
            break;
        };

        let bits = manchester_decode_strict(row, search_index + 26, 80);
        if bits.bits < 42 {
            continue;
        }
        if get_byte(&bits, 0) & 0xB0 != 0 {
            continue;
        }

        let Some((_part_id, roll, fixed)) = secplus_v2_decode_half(&bits) else {
            continue;
        };
        // The top two decoded bits select the half (upstream calls this the
        // part id; the low bit is what distinguishes Set 1 from Set 2).
        if get_byte(&bits, 0) & 0xC0 != 0 {
            rolling_2 = roll;
            fixed_2 = fixed;
            have_2 = true;
        } else {
            rolling_1 = roll;
            fixed_1 = fixed;
            have_1 = true;
        }

        if have_1 && have_2 {
            break;
        }
    }

    // Stateless: both halves must be present in this burst. Upstream caches a
    // lone half for up to 800 ms; that runtime state is intentionally omitted.
    if !have_1 || !have_2 {
        return Vec::new();
    }

    let mut rolling_digits = [0u8; 24];
    let mut r = 0usize;
    rolling_digits[r] = rolling_2[8];
    r += 1;
    rolling_digits[r] = rolling_1[8];
    r += 1;
    for i in 4..8 {
        rolling_digits[r] = rolling_2[i];
        r += 1;
    }
    for i in 4..8 {
        rolling_digits[r] = rolling_1[i];
        r += 1;
    }
    for i in 0..4 {
        rolling_digits[r] = rolling_2[i];
        r += 1;
    }
    for i in 0..4 {
        rolling_digits[r] = rolling_1[i];
        r += 1;
    }

    let mut rolling_temp: u32 = 0;
    for &digit in rolling_digits.iter().take(18) {
        rolling_temp = rolling_temp * 3 + u32::from(digit);
    }
    if rolling_temp >= 0x1000_0000 {
        return Vec::new();
    }
    let rolling_total = reverse32(rolling_temp) >> 4;

    let mut fixed_total: u64 = 0;
    fixed_total ^= u64::from(fixed_1[0]) << 32;
    fixed_total ^= u64::from(fixed_1[1]) << 24;
    fixed_total ^= u64::from(fixed_1[2]) << 16;
    fixed_total ^= u64::from(fixed_2[0]) << 12;
    fixed_total ^= u64::from(fixed_2[1]) << 4;
    fixed_total ^= u64::from(fixed_2[2] >> 4) & 0x0f;

    let mut rep = Report::default();
    rep.extra("id", (fixed_total & 0xffff_ffff).to_string());
    rep.extra("button_id", (fixed_total >> 32).to_string());
    rep.extra("remote_id", (fixed_total & 0xffff_ffff).to_string());
    rep.extra("fixed", fixed_total.to_string());
    rep.extra("rolling", rolling_total.to_string());

    let raw: Vec<u8> = bb
        .rows
        .first()
        .map(|row| get_bytes(row, 0, row.bits.div_ceil(8)))
        .unwrap_or_default();
    vec![rep.into_decoded("Secplus-v2", &raw)]
}

// ===========================================================================
// kidde_smoke.c — Kidde RF-SM-DC smoke alarm (differential Manchester)
// ===========================================================================

/// `bitbuffer_differential_manchester_decode`: returns the decoded bits and
/// the input bit position where the decode stopped.
fn dmc_decode(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let mut len = row.bits;
    if max_bits != 0 && len > start + max_bits * 2 {
        len = start + max_bits * 2;
    }

    let mut ipos = start;
    let mut bit2 = 0u8;

    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        bit2 = row.get_bit(ipos);
        ipos += 1;
        let bit3 = row.get_bit(ipos);

        if bit1 != bit2 {
            if bit2 != bit3 {
                out.push_bit(0);
            } else {
                bit2 = bit1;
                ipos -= 1;
                break;
            }
        } else {
            bit2 = 1 - bit1;
            ipos -= 2;
            break;
        }
    }

    while ipos < len {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break;
        }
        bit2 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            out.push_bit(1);
        } else {
            out.push_bit(0);
        }
    }

    (out, ipos)
}

pub fn kidde_smoke(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    if row.bits < 25 * 2 {
        return Vec::new();
    }

    let row_len = row.bits;
    let mut start = 0usize;

    while start < row_len {
        let (decoded, next) = dmc_decode(row, start, 0);
        let len = decoded.bits;
        start = if next > start { next } else { start + 1 };

        if len < 25 {
            continue;
        }

        let mut search_start = 9usize;
        while search_start + 16 <= len {
            let Some(pos) = find_pattern_from(&decoded, &[0x7f], 8, search_start) else {
                break;
            };
            if pos + 16 > len {
                break;
            }
            search_start = pos + 1;
            if pos < 9 {
                continue;
            }

            if decoded.get_bit(pos - 9) != 0 {
                continue;
            }

            let mut id_refl = 0u8;
            for i in 0..8 {
                id_refl = (id_refl << 1) | decoded.get_bit(pos - 8 + i);
            }
            let mut id2_refl = 0u8;
            for i in 0..8 {
                id2_refl = (id2_refl << 1) | decoded.get_bit(pos + 8 + i);
            }
            if id2_refl != (id_refl ^ 0x80) {
                continue;
            }

            let id = reverse8(id_refl);
            let mut rep = Report::default();
            rep.extra("id", format!("{id:02x}"));
            return vec![rep.into_decoded("Kidde-Smoke", &get_bytes(&decoded, 0, len.div_ceil(8)))];
        }
    }

    Vec::new()
}

// ===========================================================================
// Registry entries
// ===========================================================================
pub fn entries() -> Vec<Protocol> {
    vec![
        // m_bus.c: Mode C&T, 100 kbps (FSK_PULSE_PCM, 10 us)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(10.0, 0.0, 500.0)
            },
            m_bus_mode_c_t,
        ),
        // m_bus.c: Mode T downlink, 32.768 kbps (FSK_PULSE_PCM, ~31 us)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(30.517578125, 0.0, 274.658203125)
            },
            m_bus_mode_c_t_downlink,
        ),
        // m_bus.c: Mode S, 32.768 kbps (FSK_PULSE_PCM, ~31 us)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(30.517578125, 0.0, 274.658203125)
            },
            m_bus_mode_s,
        ),
        // m_bus.c: Mode R, 4.8 kbps (FSK_PULSE_MANCHESTER_ZEROBIT)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::manchester(104.166664, 312.5)
            },
            m_bus_mode_r,
        ),
        // m_bus.c: Mode F, 2.4 kbps (FSK_PULSE_PCM, ~417 us)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(416.666656, 0.0, 5000.0)
            },
            m_bus_mode_f,
        ),
        // m_bus.c: RADIAN/RADIAN0 meter, 2400 baud UART 8N2 (FSK_PULSE_PCM)
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(416.0, 0.0, 20000.0)
            },
            radian,
        ),
        // secplus_v1.c: OOK_PULSE_PCM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 20.0,
                ..OokSpec::pcm(500.0, 15000.0, 80000.0)
            },
            secplus_v1,
        ),
        // secplus_v2.c: OOK_PULSE_PCM
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 50.0,
                ..OokSpec::pcm(250.0, 1500.0, 9000.0)
            },
            secplus_v2,
        ),
        // kidde_smoke.c: OOK_PULSE_PCM (differential Manchester on the row)
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::pcm(400.0, 0.0, 3000.0)
            },
            kidde_smoke,
        ),
    ]
}
