//! Batch 31 of the native rtl_433 device port: rain gauge, ELV energy meter,
//! Fine Offset WS85 and RfxMeter.
//!
//! `SKIPPED: elv_ws2000` (nibble/stopbit stream with a large type table;
//! can be added separately).

use crate::decoders::ism::bitbuffer::{BitBuffer, OokSpec};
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

/// Acurite 896 rain gauge (OOK_PULSE_PPM).
pub fn acurite_rain_896(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if row.bits < 24 {
        return Vec::new();
    }
    let repeats = bb
        .rows
        .iter()
        .filter(|r| r.bits == row.bits && row_bytes(r, 3) == row_bytes(row, 3))
        .count();
    if repeats < 10 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);
    if b[0] == 0 || b[1] == 0 || b[2] == 0 || b[3] != 0 || b[4] != 0 {
        return Vec::new();
    }
    let id = b[0];
    let total = f64::from((u16::from(b[1] & 0x0F) << 8) | u16::from(b[2])) * 0.5;
    vec![make("Acurite-Rain")
        .device(id.to_string())
        .reading(IsmQuantity::RainMm, total)
        .raw(&b)]
}

/// ELV EM 1000 energy meter (OOK_PULSE_PPM, 3 repetitions).
pub fn elv_em1000(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() < 3 {
        return Vec::new();
    }
    let mut merged = [0u8; 14];
    for i in 0..14 {
        let a = get_byte(&bb.rows[0], i * 8);
        let b = get_byte(&bb.rows[1], i * 8);
        let c = get_byte(&bb.rows[2], i * 8);
        merged[i] = if a == b || a == c {
            a
        } else if b == c {
            b
        } else {
            return Vec::new();
        };
    }
    let row = crate::decoders::ism::bitbuffer::BitRow {
        bytes: merged.to_vec(),
        bits: 14 * 8,
    };
    let mut dec = [0u8; 9];
    let mut bit = 18usize;
    let mut checksum = 0u8;
    for value in &mut dec {
        *value = get_bits(&row, bit, 8) as u8;
        bit += 8;
        if row.get_bit(bit) == 0 {
            return Vec::new();
        }
        bit += 1;
        checksum ^= *value;
    }
    if get_bits(&row, bit, 8) as u8 != checksum {
        return Vec::new();
    }
    let code = dec[1];
    let seq = dec[2];
    let total = u16::from(dec[3]) | (u16::from(dec[4]) << 8);
    let current = u16::from(dec[5]) | (u16::from(dec[6]) << 8);
    let peak = u16::from(dec[7]) | (u16::from(dec[8]) << 8);
    vec![make("ELV-EM1000")
        .device(code.to_string())
        .extra("seq", seq.to_string())
        .extra("total", total.to_string())
        .extra("current", current.to_string())
        .extra("peak", peak.to_string())
        .raw(&dec)]
}

/// Fine Offset WS85 weather station (FSK_PULSE_PCM).
pub fn fineoffset_ws85(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if !(168..=500).contains(&row.bits) {
        return Vec::new();
    }
    let Some(pos) = row.find_pattern(&[0xAA, 0xAA, 0x2D, 0xD4], 32) else {
        return Vec::new();
    };
    let at = pos + 32;
    if at + 32 * 8 > row.bits {
        return Vec::new();
    }
    let b = get_bytes(row, at, 32);
    if b[0] != 0x85 {
        return Vec::new();
    }
    if crc8(0x31, 0, &b[..26]) != b[26] || add_bytes(&b[..27]) as u8 != b[27] {
        return Vec::new();
    }
    let id = (u32::from(b[1]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let battery_mv = u32::from(b[4]) * 20;
    let flags = b[5];
    let wind_avg = ((u16::from(b[5] & 0x10)) << 4) | u16::from(b[7]);
    let wind_dir = ((u16::from(b[5] & 0x20)) << 3) | u16::from(b[8]);
    let wind_max = ((u16::from(b[5] & 0x40)) << 2) | u16::from(b[9]);
    let rain_start = (b[12] & 0x10) >> 4;
    let rain_raw = (u16::from(b[15]) << 8) | u16::from(b[16]);
    let supercap = b[17] & 0x3F;
    let firmware = b[25];
    let battery_ok = battery_mv > 2400;
    let mut battery_lvl = if battery_mv < 1400 {
        0
    } else {
        (battery_mv - 1400) / 16
    };
    if battery_lvl > 100 {
        battery_lvl = 100;
    }
    let extra = format!(
        "{:02x}{:02x}---{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}---{:02x}",
        b[13], b[14], b[18], b[19], b[20], b[21], b[22], b[23], b[24], b[28]
    );
    let mut d = make("Fineoffset-WS85")
        .device(format!("{id:06x}"))
        .extra("battery_ok", bool_int(battery_ok))
        .reading(IsmQuantity::BatteryPct, f64::from(battery_lvl))
        .reading(IsmQuantity::BatteryVolts, f64::from(battery_mv) / 1000.0)
        .extra("flags", format!("{flags:02x}"))
        .extra("rain_start", rain_start.to_string())
        .reading(IsmQuantity::RainMm, f64::from(rain_raw) * 0.1)
        .extra("firmware", firmware.to_string())
        .extra("data", extra)
        .extra("mic", "CRC")
        .raw(&b);
    if wind_dir != 0x1FF {
        d = d.reading(IsmQuantity::WindDirDeg, f64::from(wind_dir));
    }
    if wind_avg != 0x1FF {
        d = d.reading(IsmQuantity::WindAvgMs, f64::from(wind_avg) * 0.1);
    }
    if wind_max != 0x1FF {
        d = d.reading(IsmQuantity::WindGustMs, f64::from(wind_max) * 0.1);
    }
    if supercap != 0xFF {
        d = d.extra("supercap_V", format!("{:.1}", f64::from(supercap) * 0.1));
    }
    vec![d]
}

/// RfxMeter / RFXPwr (OOK_PULSE_PPM).
pub fn rfxmeter(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.is_empty() || bb.rows.len() > 2 {
        return Vec::new();
    }
    let row = &bb.rows[bb.rows.len() - 1];
    if row.bits != 48 {
        return Vec::new();
    }
    let b = row_bytes(row, 6);
    if b[0] ^ 0xF0 != b[1] {
        return Vec::new();
    }
    let chk = add_nibbles(&b);
    if (chk & 0x0F) != 0x0F {
        return Vec::new();
    }
    let address = b[0];
    let msg_value = (u32::from(b[4]) << 16) | (u32::from(b[2]) << 8) | u32::from(b[3]);
    let msg_type = b[5] >> 4;
    vec![make("RfxMeter")
        .device(address.to_string())
        .extra("msg_type", msg_type.to_string())
        .extra("msg_value", msg_value.to_string())
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(1000.0, 2000.0, 3500.0, 5000.0)
            },
            acurite_rain_896,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 125.0,
                ..OokSpec::ppm(500.0, 1000.0, 7250.0, 30000.0)
            },
            elv_em1000,
        ),
        Protocol::fsk_pulse(
            RTL433,
            OokSpec {
                tolerance_us: 15.0,
                ..OokSpec::pcm(58.0, 0.0, 3000.0)
            },
            fineoffset_ws85,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 250.0,
                ..OokSpec::ppm(500.0, 1500.0, 2500.0, 5000.0)
            },
            rfxmeter,
        ),
    ]
}
