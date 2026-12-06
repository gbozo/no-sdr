//! Batch 16 of the native rtl_433 device port: PCM remotes, Celsia thermostat,
//! EnOcean ERP1, Acurite grill thermometer and DSC contacts.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

const CHAMB_SYM_0: u8 = 0x7;
const CHAMB_SYM_1: u8 = 0x3;
const CHAMB_SYM_STOP: u8 = 0x1;

/// Chamberlain / LiftMaster DIP switch remotes (OOK_PULSE_PCM).
pub fn chamberlain_code(bb: &BitBuffer) -> Vec<Decoded> {
    for row in &bb.rows {
        let mut len = row.bits;
        while len > 0 && row.get_bit(len - 1) == 0 {
            len -= 1;
        }
        if len != 1 + 36 && len != 1 + 40 {
            continue;
        }
        let b = row_bytes(row, 6);
        if b[0] & 0x80 == 0 {
            continue;
        }
        let count = (len - 1) / 4;
        let mut sym = [0u8; 10];
        for (i, s) in sym.iter_mut().take(count).enumerate() {
            *s = get_bits(row, 1 + 4 * i, 4) as u8;
        }
        let bits = if count == 9 && sym[5] == CHAMB_SYM_STOP && sym[8] == CHAMB_SYM_STOP {
            8
        } else if count == 10
            && sym[6] == CHAMB_SYM_STOP
            && sym[7] == CHAMB_SYM_STOP
            && sym[9] == CHAMB_SYM_STOP
        {
            7
        } else if count == 10 && sym[9] == CHAMB_SYM_STOP {
            9
        } else {
            continue;
        };
        let mut code = 0u32;
        let mut nbits = 0usize;
        let mut valid = true;
        for i in 0..count.saturating_sub(1) {
            if (bits == 8 && i == 5) || (bits == 7 && (i == 6 || i == 7)) {
                continue;
            }
            if sym[i] == CHAMB_SYM_1 {
                code = (code << 1) | 1;
            } else if sym[i] == CHAMB_SYM_0 {
                code <<= 1;
            } else {
                valid = false;
                break;
            }
            nbits += 1;
            if bits == 8 && nbits == 5 {
                code <<= 1;
            }
        }
        if !valid {
            continue;
        }
        let dip = match bits {
            9 => {
                let order = [8, 7, 6, 5, 4, 3, 0, 1, 2];
                order
                    .iter()
                    .map(|&s| if (code >> s) & 1 != 0 { '1' } else { '0' })
                    .collect::<String>()
            }
            8 => {
                let order = [7, 6, 5, 4, 3, -1, 0, 1];
                order
                    .iter()
                    .map(|&s| {
                        if s < 0 {
                            'x'
                        } else if (code >> s) & 1 != 0 {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect::<String>()
            }
            _ => (0..7)
                .map(|i| {
                    if (code >> (6 - i)) & 1 != 0 {
                        '1'
                    } else {
                        '0'
                    }
                })
                .collect::<String>(),
        };
        return vec![make("Chamberlain-Code")
            .extra("bits", bits.to_string())
            .extra("id", format!("{code:03x}"))
            .extra("dip", dip)
            .raw(&b)];
    }
    Vec::new()
}

/// Celsia CZC1 thermostat (OOK_PULSE_PCM, paired nibbles).
pub fn celsia_czc1(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() > 1 || bb.rows.first().is_none_or(|r| r.bits < 144) {
        return Vec::new();
    }
    let row = &bb.rows[0];
    const PREAMBLE: [u8; 8] = [0xCC, 0xCC, 0xCC, 0xCC, 0x55, 0x55, 0x55, 0x55];
    let Some(pos) = row.find_pattern(&PREAMBLE, 64) else {
        return Vec::new();
    };
    let preamble_end = pos + 64;
    if preamble_end >= row.bits || preamble_end + 132 > row.bits {
        return Vec::new();
    }
    let first_byte = preamble_end >> 3;
    let n_bytes = row.bits >> 3;
    let mut decoded = BitRow::new();
    for ipos in first_byte..n_bytes {
        let byte = get_byte(row, ipos * 8);
        if byte == 0xF0 {
            break;
        }
        match byte {
            0x55 => {
                decoded.push_bit(0);
                decoded.push_bit(0);
            }
            0x5A => {
                decoded.push_bit(0);
                decoded.push_bit(1);
            }
            0xA5 => {
                decoded.push_bit(1);
                decoded.push_bit(0);
            }
            0xAA => {
                decoded.push_bit(1);
                decoded.push_bit(1);
            }
            _ => {}
        }
    }
    let b = row_bytes(&decoded, 8);
    if crc8(0x31, 0xD7, &b) != 0 {
        return Vec::new();
    }
    if b[2] != 0x00 && b[2] != 0xF0 {
        return Vec::new();
    }
    let id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let heat_ok = b[2] == 0xF0;
    let mut d = make("Celsia-CZC1")
        .device(id.to_string())
        .extra("mic", "CRC")
        .raw(&b);
    if heat_ok {
        d = d.extra("heat", reverse8(b[3]).to_string());
    }
    vec![d]
}

const DISH_BUTTONS: [&str; 64] = [
    "Undefined",
    "Undefined",
    "Swap",
    "Undefined",
    "Position",
    "PIP",
    "DVR",
    "Undefined",
    "Skip Forward",
    "Skip Backward",
    "Undefined",
    "Dish Button",
    "Undefined",
    "Forward",
    "Backward",
    "TV Power",
    "Reset",
    "Undefined",
    "Undefined",
    "Undefined",
    "Undefined",
    "Undefined",
    "SAT",
    "Mute/Volume Up/Volume Down",
    "Undefined",
    "#/Search",
    "*/Format",
    "Undefined",
    "Undefined",
    "Undefined",
    "Stop",
    "Pause",
    "Record",
    "Channel Down",
    "Undefined",
    "Left",
    "Recall",
    "Channel Up",
    "Undefined",
    "Right",
    "TV/Video",
    "View/Live TV",
    "Undefined",
    "Guide",
    "Undefined",
    "Cancel",
    "Digit 0",
    "Select",
    "Page Up",
    "Digit 9",
    "Digit 8",
    "Digit 7",
    "Menu",
    "Digit 6",
    "Digit 5",
    "Digit 4",
    "Page Down",
    "Digit 3",
    "Digit 2",
    "Digit 1",
    "Play",
    "Dish Power",
    "Undefined",
    "Info",
];

/// Dish remote 6.3 (OOK_PULSE_PPM).
pub fn dish_remote_6_3(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 3, 16) else {
        return Vec::new();
    };
    if row.bits > 16 {
        return Vec::new();
    }
    let b = row_bytes(row, 2);
    if b[0] & 0x03 != 0x02 || b[1] & 0xE8 != 0xA8 {
        return Vec::new();
    }
    let button = b[0] >> 2;
    vec![make("Dish-RC63")
        .extra("button", DISH_BUTTONS[button as usize])
        .raw(&b)]
}

/// Decode one EnOcean 8-of-12 symbol; returns the two `more` bits.
fn enocean_8of12(row: &BitRow, pos: usize, end: usize, out: &mut BitRow) -> Option<u8> {
    if pos + 12 > end {
        return None;
    }
    out.push_bit(row.get_bit(pos));
    out.push_bit(row.get_bit(pos + 1));
    let b2 = row.get_bit(pos + 2);
    out.push_bit(b2);
    if b2 != (1 - row.get_bit(pos + 3)) {
        return None;
    }
    out.push_bit(row.get_bit(pos + 4));
    out.push_bit(row.get_bit(pos + 5));
    let b6 = row.get_bit(pos + 6);
    out.push_bit(b6);
    if b6 != (1 - row.get_bit(pos + 7)) {
        return None;
    }
    out.push_bit(row.get_bit(pos + 8));
    out.push_bit(row.get_bit(pos + 9));
    Some((row.get_bit(pos + 10) << 1) | row.get_bit(pos + 11))
}

/// EnOcean ERP1 (OOK_PULSE_PCM).
pub fn enocean_erp1(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 {
        return Vec::new();
    }
    let mut row = bb.rows[0].clone();
    row.invert();
    let Some(start) = row.find_pattern(&[0x55, 0x20], 11) else {
        return Vec::new();
    };
    let end = row.bits;
    let mut pos = start + 11;
    let mut bytes = BitRow::new();
    loop {
        let Some(more) = enocean_8of12(&row, pos, end, &mut bytes) else {
            break;
        };
        pos += 12;
        if pos >= end || more != 0x01 {
            break;
        }
    }
    if bytes.bits < 16 {
        return Vec::new();
    }
    let n = (bytes.bits - 1) / 8;
    let last = get_byte(&bytes, bytes.bits - 8);
    if crc8(0x07, 0, &row_bytes(&bytes, n)) != last {
        return Vec::new();
    }
    vec![make("EnOcean-ERP1")
        .extra("telegram", crate::decoders::ism::proto::hex(&bytes.bytes))
        .extra("mic", "CRC")
        .raw(&bytes.bytes)]
}

/// Acurite 01185M grill/meat thermometer (OOK_PULSE_PWM).
pub fn acurite_01185m(bb: &BitBuffer) -> Vec<Decoded> {
    for source in &bb.rows {
        if source.bits != 56 {
            continue;
        }
        let mut row = source.clone();
        row.invert();
        let mut b = row_bytes(&row, 7);
        reflect_bytes(&mut b);
        let sum = add_bytes(&b[..6]);
        if (sum & 0xFF) as u8 != b[6] {
            continue;
        }
        if sum == 0 {
            continue;
        }
        let id = b[0];
        let batt_low = b[1] >> 7;
        let channel = b[1] & 0x0F;
        let temp1_raw = (u16::from(b[2]) << 8) | u16::from(b[3]);
        let temp2_raw = (u16::from(b[4]) << 8) | u16::from(b[5]);
        let temp1_ok = temp1_raw > 200 && temp1_raw < 7000;
        let temp2_ok = temp2_raw > 200 && temp2_raw < 7000;
        let mut d = make("Acurite-01185M")
            .device(id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(batt_low == 0))
            .extra("mic", "CHECKSUM")
            .raw(&b);
        if temp1_ok {
            d = d.extra(
                "temperature_1_F",
                format!("{:.1}", (f64::from(temp1_raw) - 900.0) * 0.1),
            );
        }
        if temp2_ok {
            d = d.extra(
                "temperature_2_F",
                format!("{:.1}", (f64::from(temp2_raw) - 900.0) * 0.1),
            );
        }
        return vec![d];
    }
    Vec::new()
}

/// DSC security contact (OOK_PULSE_RZ).
pub fn dsc_security(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();
    for row in &bb.rows {
        if !(48..=70).contains(&row.bits) {
            continue;
        }
        let b = row_bytes(row, 6);
        if (b[0] & 0xF0) == 0
            || (b[1] & 0x08) == 0
            || (b[2] & 0x04) == 0
            || (b[3] & 0x02) == 0
            || (b[4] & 0x01) == 0
        {
            continue;
        }
        let bytes = [
            ((b[0] & 0x0F) << 4) | ((b[1] & 0xF0) >> 4),
            ((b[1] & 0x07) << 5) | ((b[2] & 0xF8) >> 3),
            ((b[2] & 0x03) << 6) | ((b[3] & 0xFC) >> 2),
            ((b[3] & 0x01) << 7) | ((b[4] & 0xFE) >> 1),
            b[5],
        ];
        if bytes[0] == 0xFF && bytes[1] == 0xFF && bytes[2] == 0xFF && bytes[3] == 0xFF {
            continue;
        }
        if crc8le(0xF5, 0x3D, &bytes) != 0 {
            continue;
        }
        let status = bytes[0];
        let esn = (u32::from(bytes[1]) << 16)
            | (u32::from(bytes[2]) << 8)
            | u32::from(bytes[3]);
        let closed = status & 0x02 == 0x02;
        let event = status & 0x40 != 0x40;
        let battery_low = status & 0x08 == 0x08;
        let tamper = (status & 0x01) != 0x01 || (status & 0x10) == 0x10;
        let xactivity = status & 0x20 == 0x20;
        let xtamper1 = (status & 0x01) != 0x01;
        let xtamper2 = status & 0x10 == 0x10;
        let exception = (status & 0x80) != 0x80 || (status & 0x04) == 0x04;
        out.push(
            make("DSC-Security")
                .device(esn.to_string())
                .extra("closed", bool_int(closed))
                .extra("event", bool_int(event))
                .extra("tamper", bool_int(tamper))
                .extra("battery_ok", bool_int(!battery_low))
                .extra("xactivity", bool_int(xactivity))
                .extra("xtamper1", bool_int(xtamper1))
                .extra("xtamper2", bool_int(xtamper2))
                .extra("exception", bool_int(exception))
                .extra("status", format!("{status:02x}"))
                .extra("mic", "CRC")
                .raw(&bytes),
        );
    }
    out
}

/// Acurite 00275rm/00276rm temperature/humidity with optional probe
/// (OOK_PULSE_PWM, inverted).
pub fn acurite_00275rm(bb: &BitBuffer) -> Vec<Decoded> {
    let mut inverted = bb.rows.clone();
    for row in &mut inverted {
        row.invert();
    }
    let rows: Vec<&BitRow> = inverted.iter().filter(|r| r.bits == 88).collect();
    if rows.len() == 3 {
        let mut merged = BitRow::new();
        for bit in 0..88 {
            let a = rows[0].get_bit(bit);
            let b = rows[1].get_bit(bit);
            let c = rows[2].get_bit(bit);
            merged.push_bit((a & b) | (b & c) | (c & a));
        }
        // Try the majority row first, then the individual rows.
        let mut candidates = vec![merged];
        candidates.extend(rows.into_iter().cloned());
        for row in &candidates {
            if let Some(d) = acurite_00275rm_one(row) {
                return vec![d];
            }
        }
        return Vec::new();
    }
    rows.into_iter().filter_map(acurite_00275rm_one).collect()
}

fn acurite_00275rm_one(row: &BitRow) -> Option<Decoded> {
    if row.bits != 88 {
        return None;
    }
    let b = row_bytes(row, 11);
    if crc16le(0x00B2, 0x00D0, &b) != 0 {
        return None;
    }
    let id = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[3]);
    let battery_low = b[2] & 0x40 == 0;
    let model_flag = b[2] & 1;
    let temp_raw = (u16::from(b[4]) << 4) | u16::from(b[5] >> 4);
    let temp_c = (f64::from(temp_raw) - 1000.0) * 0.1;
    let probe = b[5] & 3;
    let humidity = ((u16::from(b[6] & 0x1F)) << 2) | u16::from(b[7] >> 6);
    let water = (b[7] & 0x0F) == 15;
    let ptemp_raw = (u16::from(b[7] & 0x0F) << 8) | u16::from(b[8]);
    let ptemp_c = (f64::from(ptemp_raw) - 1000.0) * 0.1;
    let phumidity = b[9] & 0x7F;
    let mut d = make(if model_flag != 0 {
        "Acurite-00275rm"
    } else {
        "Acurite-00276rm"
    })
    .device(id.to_string())
    .extra("subtype", probe.to_string())
    .extra("battery_ok", bool_int(!battery_low))
    .reading(IsmQuantity::TempC, temp_c)
    .reading(IsmQuantity::HumidityPct, f64::from(humidity))
    .extra("mic", "CRC")
    .raw(&b);
    match probe {
        1 => d = d.extra("water", bool_int(water)),
        2 => d = d.extra("temperature_1_C", format!("{ptemp_c:.1}")),
        3 => {
            d = d
                .extra("temperature_1_C", format!("{ptemp_c:.1}"))
                .extra("humidity_1", phumidity.to_string())
        }
        _ => {}
    }
    Some(d)
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::pcm(1000.0, 0.0, 5000.0)
            },
            chamberlain_code,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 244.0,
                ..OokSpec::pcm(1220.0, 0.0, 4880.0)
            },
            celsia_czc1,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 280.0,
                ..OokSpec::ppm(1692.0, 2812.0, 4500.0, 9000.0)
            },
            dish_remote_6_3,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1.0,
                ..OokSpec::pcm(8.0, 0.0, 800.0)
            },
            enocean_erp1,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 6600.0,
                tolerance_us: 300.0,
                ..OokSpec::pwm(840.0, 2070.0, 3000.0, 6000.0)
            },
            acurite_01185m,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 62.0,
                ..OokSpec::rzi(250.0, 500.0, 5000.0)
            },
            dsc_security,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 134.0,
                ..OokSpec::rzi(536.0, 1072.0, 9000.0)
            },
            dsc_security,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                sync_us: 632.0,
                tolerance_us: 100.0,
                ..OokSpec::pwm(232.0, 420.0, 520.0, 708.0)
            },
            acurite_00275rm,
        ),
    ]
}
