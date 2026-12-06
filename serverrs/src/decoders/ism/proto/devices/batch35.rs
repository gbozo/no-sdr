#![allow(dead_code, unused_assignments, unused_variables)]

//! Batch 35 of the native rtl_433 device port.
//!
//! This group covers the Acurite TXR family, Oregon Scientific v2.1/v3, the
//! Security+ 1.0 and 2.0 keyfobs, the Kidde smoke alarm, the ELV WS 2000, the
//! Proove/Nexa switches and FS20/FHT. Each function follows the corresponding
//! `src/devices/*.c` callback closely; the section comments name the upstream
//! file.
//!
//! Two families need a note:
//!
//! * `secplus_v1.c` and `secplus_v2.c` are stateful upstream: the two message
//!   halves are collected in a static 800 ms cache across callback invocations.
//!   This port is stateless. It combines a first and second half only when both
//!   are present in the same [`BitBuffer`] (one call), and reports nothing when
//!   only one half was seen. The cache and its wall-clock expiry are therefore
//!   omitted.
//! * The `Rtl433` device model carries no `syncs_before_row`, so Proove's
//!   "exactly one sync" check has no direct equivalent. The local PPM slicer
//!   starts a new row at a sync gap, so a row handed to the callback is already
//!   synced; the 64-bit length check is kept.
//!
//! Disabled-upstream devices (`elv_ws2000`, `fs20`, `kidde_smoke`) are ported
//! because the registry does not model the `disabled` flag.
//!
//! `SKIPPED: none`.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// The C decoders report boolean fields as `DATA_INT` 0/1.
fn bool_int(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

/// A lowercase hex string with no separators (`sprintf("%02x")` in a loop).
fn hex_compact(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `bitbuffer_search` starting at an arbitrary bit offset.
fn find_pattern_from(row: &BitRow, pattern: &[u8], bits: usize, from: usize) -> Option<usize> {
    if bits == 0 || row.bits < bits || from > row.bits - bits {
        return None;
    }
    (from..=row.bits - bits).find(|&at| row.pattern_at(pattern, bits, at))
}

/// rtl_433's `reflect4`: reverse the bits inside each nibble of a byte.
fn reflect4(x: u8) -> u8 {
    let mut x = (x & 0xCC) >> 2 | (x & 0x33) << 2;
    x = (x & 0xAA) >> 1 | (x & 0x55) << 1;
    x
}

/// rtl_433's `reflect_nibbles`: `reflect4` every byte.
fn reflect_nibbles(bytes: &mut [u8]) {
    for b in bytes {
        *b = reflect4(*b);
    }
}

/// rtl_433's `bitbuffer_manchester_decode`: `1`/`0` transition pairs carry the
/// data, and a pair of equal chips ends the frame.
fn manchester_strict(row: &BitRow, start: usize, max_bits: usize) -> BitRow {
    let mut out = BitRow::new();
    let mut end = row.bits;
    if max_bits != 0 && end > start + max_bits * 2 {
        end = start + max_bits * 2;
    }
    let mut ipos = start;
    while ipos < end {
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

/// rtl_433's `bitbuffer_differential_manchester_decode`, returning the next
/// source bit position as well as the decoded row.
fn differential_manchester(row: &BitRow, start: usize, max_bits: usize) -> (BitRow, usize) {
    let mut out = BitRow::new();
    let end = if max_bits != 0 && row.bits > start + max_bits * 2 {
        start + max_bits * 2
    } else {
        row.bits
    };
    let mut ipos = start;
    let mut bit2 = 0u8;

    // The first long pulse determines the clock; skip a short pulse if needed.
    while ipos < end {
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

    while ipos < end {
        let bit1 = row.get_bit(ipos);
        ipos += 1;
        if bit1 == bit2 {
            break; // clock missing, abort
        }
        bit2 = row.get_bit(ipos);
        ipos += 1;
        out.push_bit(u8::from(bit1 == bit2));
    }

    (out, ipos)
}

// ===========================================================================
// acurite.c — Acurite TXR family (592TXR, 5n1, 3n1, Atlas, 515, 6045M,
// 899 rain, 1190/1192 leak)
// ===========================================================================

/// The high two bits of byte zero are the channel (bits 7,6).
fn acurite_channel(byte: u8) -> &'static str {
    // 'E' stands for error / invalid.
    ["C", "E", "B", "A"][usize::from((byte & 0xC0) >> 6)]
}

const ACURITE_5N1_WINDDIRECTIONS: [u8; 16] = [
    14, 11, 13, 12, 15, 10, 0, 9, 3, 6, 4, 5, 2, 7, 1, 8,
];

/// `acurite_txr_check`: length, 8 bit checksum, even parity on bytes 2..n-1
/// and (optionally) the channel sanity check.
fn acurite_txr_check(bb: &[u8], browlen: usize, explen: usize, check_chan: bool) -> bool {
    if browlen < 6 || browlen < explen || bb.len() < explen {
        return false;
    }
    if (add_bytes(&bb[..explen - 1]) & 0xff) != u32::from(bb[explen - 1]) {
        return false;
    }
    if parity_bytes(&bb[2..explen - 1]) != 0 {
        return false;
    }
    if check_chan && acurite_channel(bb[0]) == "E" {
        return false;
    }
    true
}

fn acurite_tower(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
    let battery_low = (b[2] & 0x40) == 0;

    let humidity = b[3] & 0x7f;
    if humidity > 100 && humidity != 127 {
        return None;
    }

    let temp_raw = (u16::from(b[4] & 0x7f) << 7) | u16::from(b[5] & 0x7f);
    let tempc = (f64::from(temp_raw) - 1000.0) * 0.1;
    if !(-40.0..=70.0).contains(&tempc) {
        return None;
    }

    let exception = u32::from((temp_raw & 0x3800) != 0);
    let mut d = make("Acurite-Tower")
        .device(sensor_id.to_string())
        .extra("channel", channel)
        .extra("battery_ok", bool_int(!battery_low))
        .reading(IsmQuantity::TempC, tempc);
    if humidity != 127 {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    if exception != 0 {
        d = d
            .extra("exception", exception.to_string())
            .extra("raw_msg", hex_compact(&b[..b.len().min(7)]));
    }
    Some(d.extra("mic", "CHECKSUM").raw(&b[..b.len().min(7)]))
}

fn acurite_1190(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
    let battery_low = (b[2] & 0x40) == 0;
    let is_wet = (b[3] & 0x10) >> 4;

    Some(
        make("Acurite-Leak")
            .device(sensor_id.to_string())
            .extra("channel", channel)
            .extra("battery_ok", bool_int(!battery_low))
            .extra("leak_detected", is_wet.to_string())
            .extra("mic", "CHECKSUM")
            .raw(&b[..b.len().min(7)]),
    )
}

fn acurite_6045(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
    let battery_low = (b[2] & 0x40) == 0;

    let humidity = b[3] & 0x7f;
    if humidity > 100 {
        return None;
    }

    let active = (b[4] & 0x40) == 0x40;
    let temp_raw = (u16::from(b[4] & 0x1f) << 7) | u16::from(b[5] & 0x7f);
    let tempf = (f64::from(temp_raw) - 1480.0) * 0.1;
    if !(-40.0..=158.0).contains(&tempf) {
        return None;
    }

    let mut exception = u32::from((temp_raw & 0x3000) != 0);
    let strike_count = ((u16::from(b[6] & 0x7f)) << 1) | u16::from((b[7] & 0x40) >> 6);
    let strike_distance = b[7] & 0x1f;
    let rfi_detect = (b[7] & 0x20) == 0x20;
    if (b[4] & 0x20) != 0 {
        exception += 1;
    }

    let raw = hex_compact(&b[..b.len().min(15)]);
    Some(
        make("Acurite-6045M")
            .device(sensor_id.to_string())
            .extra("channel", channel)
            .extra("battery_ok", bool_int(!battery_low))
            .extra("temperature_F", format!("{tempf:.1}"))
            .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .reading(IsmQuantity::StrikeCount, f64::from(strike_count))
            .extra("storm_dist", strike_distance.to_string())
            .extra("active", u8::from(active).to_string())
            .extra("rfi", u8::from(rfi_detect).to_string())
            .extra("exception", exception.to_string())
            .extra("raw_msg", raw)
            .raw(&b[..b.len().min(9)]),
    )
}

fn acurite_515(b: &[u8]) -> Option<Decoded> {
    let message_type = b[2] & 0x3f;
    let channel = acurite_channel(b[0]);
    let channel_type = match message_type {
        0x08 => format!("{channel}R"),
        0x09 => format!("{channel}F"),
        _ => return None,
    };
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);

    let temp_raw = (u16::from(b[3] & 0x7f) << 7) | u16::from(b[4] & 0x7f);
    let tempf = (f64::from(temp_raw) - 1480.0) * 0.1;
    if !(-40.0..=158.0).contains(&tempf) {
        return None;
    }

    let exception = u32::from((temp_raw & 0x3000) != 0);
    let battery_low = (b[2] & 0x40) == 0;

    let mut d = make("Acurite-515")
        .device(sensor_id.to_string())
        .extra("channel", channel_type)
        .extra("battery_ok", bool_int(!battery_low))
        .extra("temperature_F", format!("{tempf:.1}"))
        .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8);
    if exception != 0 {
        d = d
            .extra("exception", exception.to_string())
            .extra("raw_msg", hex_compact(&b[..b.len().min(6)]));
    }
    Some(d.extra("mic", "CHECKSUM").raw(&b[..b.len().min(6)]))
}

fn acurite_5n1(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x0f) << 8) | u16::from(b[1]);
    let sequence_num = (b[0] & 0x30) >> 4;
    let battery_low = (b[2] & 0x40) == 0;
    let message_type = b[2] & 0x3f;

    let wind_speed_raw = (u16::from(b[3] & 0x1f) << 3) | u16::from((b[4] & 0x70) >> 4);
    let wind_speed_kph = if wind_speed_raw > 0 {
        f64::from(wind_speed_raw) * 0.8278 + 1.0
    } else {
        0.0
    };

    let mut d = make("Acurite-5n1")
        .device(sensor_id.to_string())
        .extra("message_type", message_type.to_string())
        .extra("channel", channel)
        .extra("sequence_num", sequence_num.to_string())
        .extra("battery_ok", bool_int(!battery_low))
        .extra("wind_avg_km_h", format!("{wind_speed_kph:.1}"))
        .reading(IsmQuantity::WindAvgMs, wind_speed_kph / 3.6);

    if message_type == 0x31 {
        let wind_dir = f64::from(ACURITE_5N1_WINDDIRECTIONS[usize::from(b[4] & 0x0f)]) * 22.5;
        let raincounter = (u16::from(b[5] & 0x7f) << 7) | u16::from(b[6] & 0x7f);
        let rain_in = f64::from(raincounter) * 0.01;
        d = d
            .reading(IsmQuantity::WindDirDeg, wind_dir)
            .extra("rain_in", format!("{rain_in:.2}"))
            .reading(IsmQuantity::RainMm, rain_in * 25.4);
    } else if message_type == 0x38 {
        let temp_raw = (u16::from(b[4] & 0x0f) << 7) | u16::from(b[5] & 0x7f);
        let tempf = (f64::from(temp_raw) - 400.0) * 0.1;
        if !(-40.0..=158.0).contains(&tempf) {
            return None;
        }
        let humidity = b[6] & 0x7f;
        if humidity > 100 {
            return None;
        }
        d = d
            .extra("temperature_F", format!("{tempf:.1}"))
            .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity));
    } else {
        return None;
    }

    Some(d.extra("mic", "CHECKSUM").raw(&b[..b.len().min(8)]))
}

fn acurite_optimus(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x0f) << 8) | u16::from(b[1]);
    let sequence_num = (b[0] & 0x30) >> 4;
    let battery_low = (b[2] & 0x40) == 0;
    let message_type = b[2] & 0x3f;

    let wind_speed_mph = f64::from(((b[3] & 0x7f) << 1) | ((b[4] & 0x40) >> 6));
    if wind_speed_mph > 200.0 {
        return None;
    }
    let wind_speed_kmh = wind_speed_mph * 1.609344;

    let mut d = make("Acurite-Optimus")
        .device(sensor_id.to_string())
        .extra("channel", channel)
        .extra("sequence_num", sequence_num.to_string())
        .extra("battery_ok", bool_int(!battery_low))
        .extra("wind_avg_mi_h", format!("{wind_speed_mph:.1}"))
        .extra("wind_avg_km_h", format!("{wind_speed_kmh:.1}"))
        .reading(IsmQuantity::WindAvgMs, wind_speed_mph * 0.44704);

    if message_type == 0x3b {
        let temp_raw = (u16::from(b[4] & 0x0f) << 7) | u16::from(b[5] & 0x7f);
        let tempf = (f64::from(temp_raw) - 400.0) * 0.1;
        if !(-40.0..=158.0).contains(&tempf) {
            return None;
        }
        let humidity = b[6] & 0x7f;
        if humidity > 100 {
            return None;
        }
        d = d
            .extra("temperature_F", format!("{tempf:.1}"))
            .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity));
    } else if message_type == 0x3a {
        let wind_dir = f64::from(ACURITE_5N1_WINDDIRECTIONS[usize::from(b[4] & 0x0f)]) * 22.5;
        let raincounter = (u16::from(b[5] & 0x03) << 7) | u16::from(b[6] & 0x7f);
        let rain_in = f64::from(raincounter) * 0.01;
        d = d
            .reading(IsmQuantity::WindDirDeg, wind_dir)
            .extra("rain_in", format!("{rain_in:.2}"))
            .reading(IsmQuantity::RainMm, rain_in * 25.4);
    }

    Some(
        d.extra("raw_msg", hex_compact(&b[..b.len().min(10)]))
            .raw(&b[..b.len().min(10)]),
    )
}

fn acurite_3n1(b: &[u8]) -> Option<Decoded> {
    let channel = acurite_channel(b[0]);
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
    let message_type = b[2] & 0x3f;
    if channel == "E" {
        return None;
    }

    let sequence_num = (b[0] & 0x30) >> 4;
    let battery_low = (b[2] & 0x40) == 0;
    let humidity = b[3] & 0x7f;
    if humidity > 100 {
        return None;
    }

    let temp_raw = (u16::from(b[4] & 0x1f) << 7) | u16::from(b[5] & 0x7f);
    let tempf = (f64::from(temp_raw) - 1480.0) * 0.1;
    if !(-40.0..=158.0).contains(&tempf) {
        return None;
    }

    let wind_speed_mph = f64::from(b[6] & 0x7f);
    Some(
        make("Acurite-3n1")
            .device(sensor_id.to_string())
            .extra("message_type", message_type.to_string())
            .extra("channel", channel)
            .extra("sequence_num", sequence_num.to_string())
            .extra("battery_ok", bool_int(!battery_low))
            .extra("wind_avg_mi_h", format!("{wind_speed_mph:.1}"))
            .reading(IsmQuantity::WindAvgMs, wind_speed_mph * 0.44704)
            .extra("temperature_F", format!("{tempf:.1}"))
            .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity))
            .extra("mic", "CHECKSUM")
            .raw(&b[..b.len().min(8)]),
    )
}

fn acurite_899(b: &[u8]) -> Option<Decoded> {
    let sensor_id = (u16::from(b[0] & 0x3f) << 8) | u16::from(b[1]);
    let battery_low = (b[2] & 0x40) == 0;
    let channel = b[0] >> 6;
    let raincounter = (u16::from(b[5] & 0x7f) << 7) | u16::from(b[6] & 0x7f);

    Some(
        make("Acurite-Rain899")
            .device(sensor_id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(!battery_low))
            .reading(IsmQuantity::RainMm, f64::from(raincounter) * 0.254)
            .extra("mic", "CHECKSUM")
            .raw(&b[..b.len().min(8)]),
    )
}

fn acurite_atlas(b: &[u8]) -> Option<Decoded> {
    let message_type = b[2] & 0x3f;
    let sensor_id = (u16::from(b[0] & 0x03) << 8) | u16::from(b[1]);
    let channel = acurite_channel(b[0]);
    let sequence_num = (b[0] & 0x0c) >> 2;
    let battery_low = (b[2] & 0x40) == 0;

    let wind_speed_mph = f64::from(((b[3] & 0x7f) << 1) | ((b[4] & 0x40) >> 6));
    if wind_speed_mph > 200.0 {
        return None;
    }

    let mut exception = 0u32;
    let mut d = make("Acurite-Atlas")
        .device(sensor_id.to_string())
        .extra("channel", channel)
        .extra("sequence_num", sequence_num.to_string())
        .extra("battery_ok", bool_int(!battery_low))
        .extra("message_type", message_type.to_string())
        .extra("wind_avg_mi_h", format!("{wind_speed_mph:.1}"))
        .reading(IsmQuantity::WindAvgMs, wind_speed_mph * 0.44704);

    match message_type {
        0x05 | 0x25 => {
            let temp_raw = (u16::from(b[4] & 0x0f) << 7) | u16::from(b[5] & 0x7f);
            if (b[4] & 0x30) != 0 {
                exception += 1;
            }
            let tempf = (f64::from(temp_raw) - 400.0) * 0.1;
            if !(-40.0..=158.0).contains(&tempf) {
                return None;
            }
            let humidity = b[6] & 0x7f;
            if humidity > 100 {
                return None;
            }
            if humidity == 0 {
                exception += 1;
            }
            d = d
                .extra("temperature_F", format!("{tempf:.1}"))
                .reading(IsmQuantity::TempC, (tempf - 32.0) / 1.8)
                .reading(IsmQuantity::HumidityPct, f64::from(humidity));
        }
        0x06 | 0x26 => {
            let wind_dir = f64::from(((b[4] & 0x1f) << 5) | ((b[5] & 0x7c) >> 2));
            if (b[4] & 0x30) != 0 {
                exception += 1;
            }
            if wind_dir > 360.0 {
                return None;
            }
            let raincounter = (u16::from(b[5] & 0x03) << 7) | u16::from(b[6] & 0x7f);
            let rain_in = f64::from(raincounter) * 0.01;
            d = d
                .reading(IsmQuantity::WindDirDeg, wind_dir)
                .extra("rain_in", format!("{rain_in:.2}"))
                .reading(IsmQuantity::RainMm, rain_in * 25.4);
        }
        0x07 | 0x27 => {
            let uv = f64::from(b[4] & 0x0f);
            let lux = (u32::from(b[5] & 0x7f) << 7) | u32::from(b[6] & 0x7f);
            if lux > 12000 {
                return None;
            }
            d = d
                .reading(IsmQuantity::UvIndex, uv)
                .reading(IsmQuantity::LuxLx, f64::from(lux) * 10.0);
        }
        _ => return None,
    }

    if matches!(message_type, 0x25 | 0x26 | 0x27) {
        let strike_count = (u16::from(b[7] & 0x7f) << 2) | u16::from((b[8] & 0x60) >> 5);
        let strike_distance = b[8] & 0x1f;
        d = d
            .reading(IsmQuantity::StrikeCount, f64::from(strike_count))
            .extra("strike_distance", strike_distance.to_string());
    }

    Some(
        d.extra("exception", exception.to_string())
            .extra("raw_msg", hex_compact(&b[..b.len().min(15)]))
            .raw(&b[..b.len().min(15)]),
    )
}

/// Acurite 592TXR / 5n1 / 3n1 / Atlas / 515 / 6045M / 899 / 1190 family.
pub fn acurite_txr(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();

    for row in &bb.rows {
        let row_bits = row.bits;
        let browlen = row_bits / 8;

        // Known messages in this family are between 6 and 10 bytes.
        if !(6..=10).contains(&browlen) {
            continue;
        }

        // Upstream inverts the whole bit buffer before parsing.
        let mut inverted = row.clone();
        inverted.invert();
        let b = get_bytes(&inverted, 0, browlen);

        // Quietly ignore rows of zeros (ID, msg type, checksum).
        if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[browlen - 1] == 0 {
            continue;
        }

        // Format: PBMMMMMM — parity, battery, 6 bit message type.
        let message_type = b[2] & 0x3f;
        let decoded = match message_type {
            0x01 => {
                if acurite_txr_check(&b, browlen, 7, true) {
                    acurite_1190(&b[..7])
                } else {
                    None
                }
            }
            0x04 => {
                if acurite_txr_check(&b, browlen, 7, true) {
                    acurite_tower(&b[..7])
                } else {
                    None
                }
            }
            0x2f => {
                if acurite_txr_check(&b, browlen, 9, true) {
                    acurite_6045(&b[..9])
                } else {
                    None
                }
            }
            0x08 | 0x09 => {
                if acurite_txr_check(&b, browlen, 6, true) {
                    acurite_515(&b[..6])
                } else {
                    None
                }
            }
            0x31 | 0x38 => {
                if acurite_txr_check(&b, browlen, 8, true) {
                    acurite_5n1(&b[..8])
                } else {
                    None
                }
            }
            0x3a | 0x3b => {
                if acurite_txr_check(&b, browlen, 10, true) {
                    acurite_optimus(&b[..10])
                } else {
                    None
                }
            }
            0x20 => {
                // The 3n1 path checks the length and checksum itself and does
                // not run the shared parity check.
                if browlen < 8 {
                    None
                } else if (add_bytes(&b[..7]) & 0xff) != u32::from(b[7]) {
                    None
                } else {
                    acurite_3n1(&b[..8])
                }
            }
            0x30 => {
                if acurite_txr_check(&b, browlen, 8, false) {
                    acurite_899(&b[..8])
                } else {
                    None
                }
            }
            0x05 | 0x06 | 0x07 => {
                if acurite_txr_check(&b, browlen, 8, true) {
                    acurite_atlas(&b[..8])
                } else {
                    None
                }
            }
            0x25 | 0x26 | 0x27 => {
                if acurite_txr_check(&b, browlen, 10, true) {
                    acurite_atlas(&b[..10])
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some(d) = decoded {
            out.push(d);
        }
    }

    out
}

// ===========================================================================
// oregon_scientific.c — Oregon Scientific v2.1 and v3
// ===========================================================================

fn get_os_temperature(message: &[u8]) -> f64 {
    let mut temp_c = (f64::from(message[5] >> 4) * 100.0
        + f64::from(message[4] & 0x0f) * 10.0
        + f64::from((message[4] >> 4) & 0x0f))
        / 10.0;
    // The AWR129 BBQ thermometer has another digit for high temperatures.
    temp_c += f64::from(message[5] & 0x07) * 100.0;
    if message[5] & 0x08 != 0 {
        temp_c = -temp_c;
    }
    temp_c
}

fn get_os_rain_rate(message: &[u8]) -> f64 {
    (f64::from(message[5] & 0x0f) * 1000.0
        + f64::from(message[5] >> 4) * 100.0
        + f64::from(message[4] & 0x0f) * 10.0
        + f64::from(message[4] >> 4))
        / 100.0
}

fn get_os_total_rain(message: &[u8]) -> f64 {
    f64::from(message[8] & 0x0f) * 100.0
        + f64::from((message[8] >> 4) & 0x0f) * 10.0
        + f64::from(message[7] & 0x0f)
        + f64::from((message[7] >> 4) & 0x0f) / 10.0
        + f64::from(message[6] & 0x0f) / 100.0
        + f64::from((message[6] >> 4) & 0x0f) / 1000.0
}

fn get_os_humidity(message: &[u8]) -> u32 {
    u32::from(message[6] & 0x0f) * 10 + u32::from(message[6] >> 4)
}

fn get_os_uv(message: &[u8]) -> u32 {
    u32::from(message[4] & 0x0f) * 10 + u32::from(message[4] >> 4)
}

fn swap_nibbles(byte: u8) -> u8 {
    (byte & 0x0f) << 4 | byte >> 4
}

fn cm180i_power(msg: &[u8], offset: usize) -> u32 {
    let val = (u32::from(msg[4 + offset * 2]) << 8) | u32::from(msg[3 + offset * 2] & 0xf0);
    (f64::from(val) * 1.00625) as u32
}

fn cm180i_total(msg: &[u8]) -> u64 {
    if (msg[1] & 0x0f) == 0 {
        (u64::from(msg[14]) << 40)
            | (u64::from(msg[13]) << 32)
            | (u64::from(msg[12]) << 24)
            | (u64::from(msg[11]) << 16)
            | (u64::from(msg[10]) << 8)
            | u64::from(msg[9])
    } else {
        0
    }
}

fn cm180_power(msg: &[u8]) -> u32 {
    let val = (u32::from(msg[4]) << 8) | u32::from(msg[3] & 0xf0);
    (f64::from(val) * 1.00625) as u32
}

fn cm180_total(msg: &[u8]) -> u64 {
    if (msg[1] & 0x0f) == 0 {
        (u64::from(msg[10]) << 40)
            | (u64::from(msg[9]) << 32)
            | (u64::from(msg[8]) << 24)
            | (u64::from(msg[7]) << 16)
            | (u64::from(msg[6]) << 8)
            | u64::from(msg[5])
    } else {
        0
    }
}

/// `validate_os_checksum`: the v2.1/v3 nibble sum with the checksum byte's two
/// nibbles swapped.
fn validate_os_checksum(msg: &[u8], checksum_nibble_idx: usize) -> bool {
    let mut sum_of_nibbles = 0u32;
    let mut i = 0usize;
    while i + 1 < checksum_nibble_idx {
        let val = msg[i >> 1];
        sum_of_nibbles += u32::from(val >> 4) + u32::from(val & 0x0f);
        i += 2;
    }

    let checksum;
    if checksum_nibble_idx & 1 != 0 {
        sum_of_nibbles += u32::from(msg[checksum_nibble_idx >> 1] >> 4);
        checksum = u32::from(msg[checksum_nibble_idx >> 1] & 0x0f)
            | (u32::from(msg[(checksum_nibble_idx + 1) >> 1]) & 0xf0);
    } else {
        checksum = u32::from(msg[checksum_nibble_idx >> 1] >> 4)
            | ((u32::from(msg[checksum_nibble_idx >> 1]) & 0x0f) << 4);
    }

    (sum_of_nibbles & 0xff) == checksum
}

fn validate_os_v2_message(
    msg: &[u8],
    bits_expected: usize,
    msg_bits: usize,
    nibbles_in_checksum: usize,
) -> bool {
    bits_expected == msg_bits && validate_os_checksum(msg, nibbles_in_checksum)
}

/// Copy a decoded row into a zero padded message buffer.
fn message_buffer(row: &BitRow, nbytes: usize) -> Vec<u8> {
    let mut out = vec![0u8; nbytes];
    let n = row.bits.div_ceil(8).min(nbytes);
    out[..n].copy_from_slice(&row.extract(0, n * 8));
    out
}

fn oregon_v2_1(row: &BitRow) -> Option<Decoded> {
    let b1 = get_byte(row, 8);
    let b2 = get_byte(row, 16);
    if !((b1 == 0x55 && b2 == 0x55) || (b1 == 0xAA && b2 == 0xAA)) {
        return None;
    }

    let sync_test_val = (u32::from(get_byte(row, 24)) << 24)
        | (u32::from(get_byte(row, 32)) << 16)
        | (u32::from(get_byte(row, 40)) << 8)
        | u32::from(get_byte(row, 48));

    let mut databits = BitRow::new();
    for pattern_index in 0..8usize {
        let mask = 0xffff_0000u32 >> pattern_index;
        let pattern = 0x5599_0000u32 >> pattern_index;
        let pattern2 = 0xaa99_0000u32 >> pattern_index;
        if (sync_test_val & mask) != pattern && (sync_test_val & mask) != pattern2 {
            continue;
        }
        databits = manchester_strict(row, pattern_index + 40, 173);
        // The v2.1 payload is transmitted nibble-reflected.
        reflect_nibbles(&mut databits.bytes);
        break;
    }

    let msg_bits = databits.bits;
    let msg = message_buffer(&databits, 44);

    let sensor_id = (u16::from(msg[0]) << 8) | u16::from(msg[1]);
    let channel = (msg[2] >> 4) & 0x0f;
    let device_id = (msg[2] & 0x0f) | (msg[3] & 0xf0);
    let battery_low = (msg[3] >> 2) & 0x01;

    let raw_len = msg_bits.div_ceil(8).min(msg.len());
    let finish = |d: Decoded| d.extra("mic", "CHECKSUM").raw(&msg[..raw_len]);

    if sensor_id == 0x1d20 || sensor_id == 0x1d30 {
        if !validate_os_v2_message(&msg, 68, msg_bits, 15)
            && !validate_os_v2_message(&msg, 76, msg_bits, 15)
        {
            return None;
        }
        let model = if sensor_id == 0x1d30 {
            "Oregon-THGR968"
        } else if msg_bits == 68 {
            "Oregon-THGR228N"
        } else {
            "Oregon-THGR122N"
        };
        return Some(finish(
            make(model)
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg))),
        ));
    }

    if sensor_id == 0x3d00 {
        if !validate_os_v2_message(&msg, 94, msg_bits, 17) {
            return None;
        }
        let quadrant = f64::from(msg[4] & 0x0f) * 10.0
            + f64::from((msg[4] >> 4) & 0x0f)
            + f64::from((msg[5] >> 4) & 0x0f) * 100.0;
        let avg_windspeed = f64::from((msg[7] >> 4) & 0x0f) / 10.0
            + f64::from(msg[7] & 0x0f)
            + f64::from((msg[8] >> 4) & 0x0f) / 10.0;
        let gust_windspeed = f64::from(msg[5] & 0x0f) / 10.0
            + f64::from((msg[6] >> 4) & 0x0f)
            + f64::from(msg[6] & 0x0f) / 10.0;
        return Some(finish(
            make("Oregon-WGR968")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::WindGustMs, gust_windspeed)
                .reading(IsmQuantity::WindAvgMs, avg_windspeed)
                .reading(IsmQuantity::WindDirDeg, quadrant),
        ));
    }

    if sensor_id == 0x5d60 {
        if !validate_os_v2_message(&msg, 92, msg_bits, 19) {
            return None;
        }
        let temp_c = get_os_temperature(&msg);
        let pressure = f64::from((msg[7] & 0x0f) | (msg[8] & 0xf0)) + 856.0;
        return Some(finish(
            make("Oregon-BHTR968")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .reading(IsmQuantity::PressureHpa, pressure),
        ));
    }

    if sensor_id == 0x5d50 {
        if !validate_os_v2_message(&msg, 84, msg_bits, 19) {
            return None;
        }
        let temp_c = get_os_temperature(&msg);
        let pressure = f64::from((msg[7] & 0x0f) | (msg[8] & 0xf0)) + 795.0;
        return Some(finish(
            make("Oregon-BTHR918")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .reading(IsmQuantity::PressureHpa, pressure),
        ));
    }

    if sensor_id == 0x2d10 {
        if !validate_os_v2_message(&msg, 80, msg_bits, 16) {
            return None;
        }
        let rain_rate = (f64::from(msg[4] & 0x0f) * 100.0
            + f64::from(msg[4] >> 4) * 10.0
            + f64::from((msg[5] >> 4) & 0x0f))
            / 10.0;
        let total_rain = (f64::from(msg[7] & 0x0f) * 10000.0
            + f64::from(msg[7] >> 4) * 1000.0
            + f64::from(msg[6] & 0x0f) * 100.0
            + f64::from(msg[6] >> 4) * 10.0
            + f64::from(msg[5] & 0x0f))
            / 10.0;
        return Some(finish(
            make("Oregon-RGR968")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .extra("rain_rate_mm_h", format!("{rain_rate:.2}"))
                .reading(IsmQuantity::RainMm, total_rain),
        ));
    }

    if (sensor_id == 0xec40 || sensor_id == 0xec41) && msg_bits == 76 {
        if !validate_os_v2_message(&msg, 76, msg_bits, 12) {
            return None;
        }
        let model = if sensor_id == 0xec40 {
            "Oregon-THR228N"
        } else {
            "Oregon-AWR129"
        };
        return Some(finish(
            make(model)
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg)),
        ));
    }

    if sensor_id == 0xec40 && msg_bits == 64 {
        if !validate_os_v2_message(&msg, 64, msg_bits, 12) {
            return None;
        }
        if ((msg[5] >> 4) & 0x0f) > 9 || (msg[4] & 0x0f) > 9 || ((msg[4] >> 4) & 0x0f) > 9 {
            return None;
        }
        let temp_c = get_os_temperature(&msg);
        if temp_c > 70.0 || temp_c < -50.0 {
            return None;
        }
        return Some(finish(
            make("Oregon-THN132N")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c),
        ));
    }

    if (sensor_id & 0x0fff) == 0x0cc3 && msg_bits == 80 {
        if !validate_os_v2_message(&msg, 80, msg_bits, 15) {
            return None;
        }
        return Some(finish(
            make("Oregon-RTGN129")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg))),
        ));
    }

    if matches!(sensor_id, 0xdcc3 | 0xccc3 | 0xbcc3 | 0xacc3 | 0x9cc3) && msg_bits == 173 {
        if !validate_os_v2_message(&msg, 173, msg_bits, 15) {
            return None;
        }
        return Some(finish(
            make("Oregon-RTGR328N")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg))),
        ));
    }

    if matches!(sensor_id, 0x8ce3 | 0x8ae3) {
        if !validate_os_v2_message(&msg, 100, msg_bits, 21) {
            return None;
        }
        let year = ((msg[9] & 0x0f) as u32 * 10) + u32::from((msg[9] & 0xf0) >> 4) + 2000;
        let month = (msg[8] & 0xf0) >> 4;
        let day = ((msg[7] & 0x0f) as u32 * 10) + u32::from((msg[7] & 0xf0) >> 4);
        let hours = ((msg[6] & 0x0f) as u32 * 10) + u32::from((msg[6] & 0xf0) >> 4);
        let minutes = ((msg[5] & 0x0f) as u32 * 10) + u32::from((msg[5] & 0xf0) >> 4);
        let seconds = ((msg[4] & 0x0f) as u32 * 10) + u32::from((msg[4] & 0xf0) >> 4);
        let clock = format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}");
        return Some(finish(
            make("Oregon-RTGR328N")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .extra("radio_clock", clock),
        ));
    }

    if (sensor_id & 0x0fff) == 0x0cc3 {
        if msg_bits == 76 && validate_os_v2_message(&msg, 76, msg_bits, 15) {
            return Some(finish(
                make("Oregon-RTGN318")
                    .device(device_id.to_string())
                    .extra("channel", channel.to_string())
                    .extra("battery_ok", bool_int(battery_low == 0))
                    .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                    .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg))),
            ));
        }
        if msg_bits == 100 && validate_os_v2_message(&msg, 100, msg_bits, 21) {
            // RF clock message; upstream reports nothing.
            return None;
        }
    }

    if sensor_id == 0xcc43 || (sensor_id & 0x0fff) == 0x0cd3 {
        if validate_os_v2_message(&msg, 68, msg_bits, 12) {
            let model = if sensor_id == 0xcc43 {
                "Oregon-THN129"
            } else {
                "Oregon-RTHN129"
            };
            return Some(finish(
                make(model)
                    .device(device_id.to_string())
                    .extra("channel", channel.to_string())
                    .extra("battery_ok", bool_int(battery_low == 0))
                    .reading(IsmQuantity::TempC, get_os_temperature(&msg)),
            ));
        }
        if msg_bits == 104 && validate_os_v2_message(&msg, 104, msg_bits, 18) {
            // RF clock message; upstream reports nothing.
            return None;
        }
    }

    if sensor_id == 0x5d53 {
        if !validate_os_v2_message(&msg, 92, msg_bits, 19) {
            return None;
        }
        let temp_c = get_os_temperature(&msg);
        let pressure =
            f64::from((msg[7] & 0x0f) | (msg[8] & 0xf0)) * 2.0 + f64::from(msg[8] & 0x01) + 600.0;
        return Some(finish(
            make("Oregon-BTHGN129")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, temp_c)
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg)))
                .reading(IsmQuantity::PressureHpa, pressure),
        ));
    }

    if sensor_id == 0xec70 && msg_bits == 148 {
        if !validate_os_v2_message(&msg, 148, msg_bits, 12) {
            return None;
        }
        if ((msg[4] >> 4) & 0x0f) > 9 || (msg[4] & 0x0f) > 9 {
            return None;
        }
        let uvidx = get_os_uv(&msg);
        if uvidx > 25 {
            return None;
        }
        return Some(finish(
            make("Oregon-UVR128")
                .device(device_id.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::UvIndex, f64::from(uvidx)),
        ));
    }

    if sensor_id == 0xcc23 {
        if !validate_os_v2_message(&msg, 173, msg_bits, 15) {
            return None;
        }
        return Some(finish(
            make("Oregon-THGR328N")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg))
                .reading(IsmQuantity::HumidityPct, f64::from(get_os_humidity(&msg))),
        ));
    }

    None
}

fn oregon_v3(row: &BitRow) -> Option<Decoded> {
    let b0 = get_byte(row, 0);
    let b1 = get_byte(row, 8);
    let b2 = get_byte(row, 16);
    let preamble = ((b0 & 0x0f) == 0x0f && b1 == 0xff && (b2 & 0xc0) == 0xc0)
        || ((b0 & 0x0f) == 0x00 && b1 == 0x00 && (b2 & 0xc0) == 0x00);
    if !preamble {
        return None;
    }

    let search = |pattern: &[u8], bits: usize| -> i64 {
        match row.find_pattern(pattern, bits) {
            Some(p) => p as i64,
            None => row.bits as i64,
        }
    };

    let os_pos = search(&[0x00, 0x05], 16) + 16;
    let cm180_pos = search(&[0x00, 0x46], 16) + 8;
    let cm180i_pos = search(&[0x00, 0x4a], 16) + 8;
    let cm130_pos = search(&[0x00, 0x00, 0x00, 0x60], 32) + 24;
    let alt_pos = search(&[0xff, 0xf5], 16) + 16;

    let bits = row.bits as i64;
    let mut msg_pos = 0i64;
    let mut msg_len = 0i64;

    if bits - os_pos >= 7 * 8 {
        msg_pos = os_pos;
        msg_len = bits - os_pos;
    } else if bits - cm180_pos >= 52 {
        msg_pos = cm180_pos;
        msg_len = bits - cm180_pos;
    } else if bits - cm180i_pos >= 84 {
        msg_pos = cm180i_pos;
        msg_len = bits - cm180i_pos;
    } else if bits - cm130_pos >= 96 {
        msg_pos = cm130_pos;
        msg_len = bits - cm130_pos;
    } else if bits - alt_pos >= 7 * 8 {
        msg_pos = alt_pos;
        msg_len = bits - alt_pos;
    }

    if msg_len <= 0 || msg_len > 44 * 8 {
        return None;
    }

    let msg_pos = msg_pos as usize;
    let msg_len = msg_len as usize;
    let mut msg = row.extract(msg_pos, msg_len);
    msg.resize(44, 0);
    reflect_nibbles(&mut msg[..msg_len.div_ceil(8)]);

    let sensor_id = (u16::from(msg[0]) << 8) | u16::from(msg[1]);
    let channel = (msg[2] >> 4) & 0x0f;
    let device_id = (msg[2] & 0x0f) | (msg[3] & 0xf0);
    let battery_low = (msg[3] >> 2) & 0x01;
    let raw = msg[..msg_len.div_ceil(8).min(msg.len())].to_vec();
    let finish = |d: Decoded| d.extra("mic", "CHECKSUM").raw(&raw);

    if (sensor_id & 0xf0ff) == 0xf024 || sensor_id == 0xf8b4 {
        if !validate_os_checksum(&msg, 15) {
            return None;
        }
        if ((msg[5] >> 4) & 0x0f) > 9
            || (msg[4] & 0x0f) > 9
            || ((msg[4] >> 4) & 0x0f) > 9
            || (msg[6] & 0x0f) > 9
            || ((msg[6] >> 4) & 0x0f) > 9
        {
            return None;
        }
        let temp_c = get_os_temperature(&msg);
        let humidity = get_os_humidity(&msg);
        if temp_c > 70.0 || temp_c < -50.0 {
            return None;
        }
        let tx_button = msg[0] & 1;
        let mut d = make("Oregon-THGR810")
            .device(device_id.to_string())
            .extra("channel", channel.to_string())
            .extra("battery_ok", bool_int(battery_low == 0))
            .reading(IsmQuantity::TempC, temp_c)
            .reading(IsmQuantity::HumidityPct, f64::from(humidity));
        if tx_button != 0 {
            d = d.extra("button", tx_button.to_string());
        }
        return Some(finish(d));
    }

    if sensor_id == 0xc844 {
        if !validate_os_checksum(&msg, 12) {
            return None;
        }
        return Some(finish(
            make("Oregon-THN802")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::TempC, get_os_temperature(&msg)),
        ));
    }

    if sensor_id == 0xd874 {
        if !validate_os_checksum(&msg, 13) {
            return None;
        }
        return Some(finish(
            make("Oregon-UV800")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::UvIndex, f64::from(get_os_uv(&msg))),
        ));
    }

    if sensor_id == 0x2914 || sensor_id == 0x2d14 {
        if !validate_os_checksum(&msg, 18) {
            return None;
        }
        if sensor_id == 0x2914 {
            let bad = [
                (msg[8] & 0x0f) > 9,
                ((msg[8] >> 4) & 0x0f) > 9,
                (msg[7] & 0x0f) > 9,
                ((msg[7] >> 4) & 0x0f) > 9,
                (msg[6] & 0x0f) > 9,
                ((msg[6] >> 4) & 0x0f) > 9,
                (msg[5] & 0x0f) > 9,
                ((msg[5] >> 4) & 0x0f) > 9,
                (msg[4] & 0x0f) > 9,
                ((msg[4] >> 4) & 0x0f) > 9,
            ];
            if bad.iter().any(|b| *b) {
                return None;
            }
        }
        let rain_rate = get_os_rain_rate(&msg);
        let total_rain = get_os_total_rain(&msg);
        let model = if sensor_id == 0x2914 {
            "Oregon-PCR800"
        } else {
            "Oregon-PCR800a"
        };
        return Some(finish(
            make(model)
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .extra("rain_rate_in_h", format!("{rain_rate:.1}"))
                .extra("rain_in", format!("{total_rain:.3}"))
                .reading(IsmQuantity::RainMm, total_rain * 25.4),
        ));
    }

    if sensor_id == 0x1984 || sensor_id == 0x1994 {
        if !validate_os_checksum(&msg, 17) {
            return None;
        }
        let bad = [
            (msg[5] & 0x0f) > 9,
            ((msg[6] >> 4) & 0x0f) > 9,
            (msg[6] & 0x0f) > 9,
            ((msg[7] >> 4) & 0x0f) > 9,
            (msg[7] & 0x0f) > 9,
            ((msg[8] >> 4) & 0x0f) > 9,
        ];
        if bad.iter().any(|b| *b) {
            return None;
        }
        let gust = f64::from(msg[5] & 0x0f) / 10.0
            + f64::from((msg[6] >> 4) & 0x0f)
            + f64::from(msg[6] & 0x0f) * 10.0;
        let avg = f64::from((msg[7] >> 4) & 0x0f) / 10.0
            + f64::from(msg[7] & 0x0f)
            + f64::from((msg[8] >> 4) & 0x0f) * 10.0;
        let quadrant = f64::from((msg[4] >> 4) & 0x0f) * 22.5;
        if !(0.0..=56.0).contains(&gust) || !(0.0..=56.0).contains(&avg) {
            return None;
        }
        return Some(finish(
            make("Oregon-WGR800")
                .device(device_id.to_string())
                .extra("channel", channel.to_string())
                .extra("battery_ok", bool_int(battery_low == 0))
                .reading(IsmQuantity::WindGustMs, gust)
                .reading(IsmQuantity::WindAvgMs, avg)
                .reading(IsmQuantity::WindDirDeg, quadrant),
        ));
    }

    if (0x20..=0x24).contains(&msg[0]) {
        msg[0] &= 0x0f;
        let current_amps = u32::from(swap_nibbles(msg[3])) | (u32::from(msg[4] >> 4) << 8);
        let current_watts = f64::from(current_amps) * 0.07 * 230.0;
        let total_amps = (u64::from(swap_nibbles(msg[10])) << 36)
            | (u64::from(swap_nibbles(msg[9])) << 28)
            | (u64::from(swap_nibbles(msg[8])) << 20)
            | (u64::from(swap_nibbles(msg[7])) << 12)
            | (u64::from(swap_nibbles(msg[6])) << 4)
            | u64::from(msg[5] & 0x0f);
        let total_kwh = total_amps as f64 * 230.0 / 3600.0 / 1000.0 * 1.12;

        if !validate_os_checksum(&msg, 22) {
            return None;
        }
        let id = msg[1] & 0x0f;
        return Some(finish(
            make("Oregon-CM160")
                .device(id.to_string())
                .reading(IsmQuantity::PowerW, current_watts)
                .reading(IsmQuantity::EnergyKwh, total_kwh),
        ));
    }

    if msg[0] == 0x26 {
        msg[0] &= 0x0f;
        if !validate_os_checksum(&msg, 23) {
            return None;
        }
        for k in 0..44 {
            msg[k] = swap_nibbles(msg[k]);
        }
        let sequence = msg[1] & 0x0f;
        let id = (u16::from(msg[2]) << 8) | u16::from(msg[1] & 0xf0);
        let batt_low = msg[3] & 0x1;
        let ipower = cm180_power(&msg);
        let itotal = cm180_total(&msg);
        let total_energy = itotal as f64 / 3600.0 / 1000.0;

        let mut d = make("Oregon-CM180")
            .device(id.to_string())
            .extra("battery_ok", bool_int(batt_low == 0))
            .extra("power_W", ipower.to_string())
            .reading(IsmQuantity::PowerW, f64::from(ipower))
            .extra("sequence", sequence.to_string());
        if itotal != 0 {
            d = d.reading(IsmQuantity::EnergyKwh, total_energy);
        }
        return Some(finish(d));
    }

    if msg[0] == 0x25 {
        // Upstream deliberately does not validate the CM180i checksum.
        msg[0] &= 0x0f;
        for k in 0..44 {
            msg[k] = swap_nibbles(msg[k]);
        }
        let sequence = msg[1] & 0x0f;
        let id = (u16::from(msg[2]) << 8) | u16::from(msg[1] & 0xf0);
        let batt_low = (msg[3] & 0x40) != 0;
        let ipower1 = cm180i_power(&msg, 0);
        let ipower2 = cm180i_power(&msg, 1);
        let ipower3 = cm180i_power(&msg, 2);
        let itotal = if msg_len >= 140 {
            cm180i_total(&msg)
        } else {
            0
        };
        let total_energy = itotal as f64 / 3600.0 / 1000.0;

        let mut d = make("Oregon-CM180i")
            .device(id.to_string())
            .extra("battery_ok", bool_int(!batt_low))
            .extra("power1_W", ipower1.to_string())
            .extra("power2_W", ipower2.to_string())
            .extra("power3_W", ipower3.to_string())
            .reading(IsmQuantity::PowerW, f64::from(ipower1))
            .reading(IsmQuantity::PowerW, f64::from(ipower2))
            .reading(IsmQuantity::PowerW, f64::from(ipower3))
            .extra("sequence", sequence.to_string());
        if itotal != 0 {
            d = d.reading(IsmQuantity::EnergyKwh, total_energy);
        }
        return Some(d.raw(&raw));
    }

    if msg[0] == 0x60 {
        if crc8(0x07, 0x00, &msg[1..11]) != swap_nibbles(msg[11]) {
            return None;
        }
        for k in 0..12 {
            msg[k] = swap_nibbles(msg[k]);
        }
        let id = msg[2];
        let power_w = (((u32::from(msg[4]) << 8) | u32::from(msg[3])) * 16) as u32;
        let energy_cnt = u32::from(msg[6])
            | (u32::from(msg[7]) << 8)
            | (u32::from(msg[8]) << 16)
            | (u32::from(msg[9]) << 24);
        let energy_kwh = f64::from(energy_cnt) / 8192.0;

        return Some(
            make("Oregon-CM130")
                .device(id.to_string())
                .reading(IsmQuantity::PowerW, f64::from(power_w))
                .reading(IsmQuantity::EnergyKwh, energy_kwh)
                .extra("mic", "CRC")
                .raw(&raw),
        );
    }

    None
}

/// Oregon Scientific weather sensors (v2.1 and v3).
pub fn oregon_scientific(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    if let Some(d) = oregon_v2_1(row) {
        return vec![d];
    }
    if let Some(d) = oregon_v3(row) {
        return vec![d];
    }
    Vec::new()
}

// ===========================================================================
// secplus_v1.c — Security+ 1.0 rolling code
// ===========================================================================

/// Decode the trinary value of up to 22 nibbles from an 11 byte half.
fn secplus_v1_half(bits: &[u8]) -> (i32, Vec<u8>) {
    let mut result = Vec::new();
    let mut x = 0u32;
    for &byte in bits.iter().take(11) {
        for j in 0..8 {
            let k = (byte << j) & 0x80;
            if k != 0 {
                x += 1;
            } else if x == 0 {
                continue;
            } else if x <= 3 {
                result.push((x - 1) as u8);
                x = 0;
            } else {
                return (-1, result);
            }
        }
    }
    (i32::from(result.first().copied().unwrap_or(0)), result)
}

fn secplus_v1_find_next(row: &BitRow, cur_index: usize) -> usize {
    if cur_index == 0 {
        let b0 = get_byte(row, 0);
        if (b0 & 0xf0) == 0x10 || (b0 & 0xf0) == 0x70 {
            return 0;
        }
        if (b0 & 0xe0) == 0xe0 || (b0 & 0xc0) == 0x80 {
            return 0;
        }
    }

    let search_1 = find_pattern_from(row, &[0x02], 8, cur_index)
        .map_or(row.bits + 3, |p| p + 3);
    let search_2 = find_pattern_from(row, &[0x07], 8, cur_index)
        .map_or(row.bits + 3, |p| p + 3);
    search_1.min(search_2)
}

/// Security+ 1.0 keyfob.
///
/// Upstream caches the first half for up to 800 ms across callbacks. This port
/// is stateless: both halves must be present in the same [`BitBuffer`], and a
/// lone half is not reported.
pub fn secplus_v1(bb: &BitBuffer) -> Vec<Decoded> {
    let mut result_1: Option<Vec<u8>> = None;
    let mut result_2: Option<Vec<u8>> = None;

    for row in &bb.rows {
        if !(84..=130).contains(&row.bits) {
            continue;
        }
        let row_bits = row.bits;
        let mut status = 0u8;
        let mut search_index = 0usize;

        while search_index < row_bits && status == 0 {
            search_index = secplus_v1_find_next(row, search_index);
            if search_index + 84 > row_bits {
                break;
            }

            let buffi = get_bytes(row, search_index, 11);
            let (dr, buffy) = secplus_v1_half(&buffi);

            if dr < 0 || dr == 1 {
                search_index += 4;
                continue;
            } else if dr == 0 {
                result_1 = Some(buffy);
                status |= 0x01;
                search_index += 88;
            } else if dr == 2 {
                result_2 = Some(buffy);
                status |= 0x02;
                search_index += 88;
            }

            if status == 3 {
                break;
            }
        }

        if result_1.is_some() && result_2.is_some() {
            break;
        }
    }

    let (Some(r1), Some(r2)) = (result_1, result_2) else {
        return Vec::new();
    };

    let r1 = {
        let mut v = r1;
        v.resize(24, 0);
        v
    };
    let r2 = {
        let mut v = r2;
        v.resize(24, 0);
        v
    };

    let mut rolling_temp = 0u32;
    let mut fixed = 0u32;
    for res in [&r1, &r2] {
        let mut acc = 0u32;
        for i in (0..20).step_by(2) {
            let digit = u32::from(res[1 + i]);
            rolling_temp = rolling_temp * 3 + digit;
            acc += digit;
            let digit = (60 + u32::from(res[1 + i + 1]) - acc) % 3;
            fixed = fixed * 3 + digit;
            acc += digit;
        }
    }
    let rolling = rolling_temp.reverse_bits();

    let switch_id = (fixed % 3) as i32;
    let id0 = ((fixed / 3) % 3) as i32;
    let id1 = ((fixed / 9) % 3) as i32;

    let mut d = make("Secplus-v1")
        .extra("id0", id0.to_string())
        .extra("id1", id1.to_string())
        .extra("switch_id", switch_id.to_string());

    let id;
    if id1 == 0 {
        let pad_id = ((fixed / 27) % 2187) as i32;
        let pin = ((fixed / 59049) % 19683) as i32;
        let mut pin_s = String::new();
        if (0..=9999).contains(&pin) {
            pin_s = format!("{pin:04}");
        } else if (10000..=11029).contains(&pin) {
            pin_s.push_str("enter");
        }
        let pin_suffix = ((u64::from(fixed) / 1162261467) % 3) as u32;
        if pin_suffix == 1 {
            pin_s.push('#');
        } else if pin_suffix == 2 {
            pin_s.push('*');
        }
        id = pad_id;
        if pad_id != 0 {
            d = d.extra("pad_id", pad_id.to_string());
        }
        if pin != 0 {
            d = d.extra("pin", pin_s);
        }
    } else {
        let remote_id = (fixed / 27) as i32;
        id = remote_id;
        let button = match switch_id {
            1 => "left",
            0 => "middle",
            2 => "right",
            _ => "",
        };
        d = d
            .extra("remote_id", remote_id.to_string())
            .extra("button_id", button);
    }

    vec![d
        .device(id.to_string())
        .extra("fixed", fixed.to_string())
        .extra("rolling", rolling.to_string())]
}

// ===========================================================================
// secplus_v2.c — Security+ 2.0 rolling code
// ===========================================================================

/// Decode one 40 bit half into its 9 rolling trits and 20 fixed bits.
fn secplus_v2_half(bits: &BitRow, rolling: &mut [u8; 16], fixed: &mut u32) -> i32 {
    let order_invert = get_byte(bits, 4);
    let order = order_invert >> 4;
    let invert = order_invert & 0x0f;

    let mut x = get_bits(bits, 12, 30) as u32;

    let mut p0 = 0u16;
    let mut p1 = 0u16;
    let mut p2 = 0u16;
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
            p0 = !p0 & 0x03ff;
            p1 = !p1 & 0x03ff;
        }
        0x01 => p1 = !p1 & 0x03ff,
        0x02 => p2 = !p2 & 0x03ff,
        0x04 => {
            p0 = !p0 & 0x03ff;
            p1 = !p1 & 0x03ff;
            p2 = !p2 & 0x03ff;
        }
        0x05 | 0x0a => {
            p0 = !p0 & 0x03ff;
            p2 = !p2 & 0x03ff;
        }
        0x06 => {
            p1 = !p1 & 0x03ff;
            p2 = !p2 & 0x03ff;
        }
        0x08 => p0 = !p0 & 0x03ff,
        0x09 => {}
        _ => return 1,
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
        0x02 | 0x0a => {
            p0 = a;
            p1 = b;
            p2 = c;
        }
        _ => return 2,
    }

    let x = u32::from(get_byte(bits, 4));
    let mut k = 0usize;
    for i in [6, 4, 2, 0] {
        rolling[k] = ((x >> i) & 0x03) as u8;
        k += 1;
    }
    let x = u32::from(p2);
    for i in [8, 6, 4, 2, 0] {
        rolling[k] = ((x >> i) & 0x03) as u8;
        k += 1;
    }

    if rolling[..9].iter().any(|v| *v == 3) {
        return 1;
    }

    *fixed = (u32::from(p0) << 10) | u32::from(p1);
    0
}

/// Security+ 2.0 keyfob.
///
/// Upstream caches a lone half for up to 800 ms across callbacks. This port is
/// stateless: both halves must be present in the same [`BitBuffer`].
pub fn secplus_v2(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 4] = [0xaa, 0xaa, 0x95, 0x60];

    let mut fixed_1: Option<u32> = None;
    let mut rolling_1 = [0u8; 16];
    let mut fixed_2: Option<u32> = None;
    let mut rolling_2 = [0u8; 16];

    for row in &bb.rows {
        if row.bits < 110 {
            continue;
        }
        let Some(search_index) = row.find_pattern(&PREAMBLE, 28) else {
            break;
        };

        let bits = manchester_strict(row, search_index + 26, 80);
        if bits.bits < 42 {
            continue;
        }
        if get_byte(&bits, 0) & 0xb0 != 0 {
            continue;
        }

        let mut fixed = 0u32;
        if get_byte(&bits, 0) & 0xc0 != 0 {
            if secplus_v2_half(&bits, &mut rolling_2, &mut fixed) == 0 {
                fixed_2 = Some(fixed);
            }
        } else if secplus_v2_half(&bits, &mut rolling_1, &mut fixed) == 0 {
            fixed_1 = Some(fixed);
        }

        if fixed_1.is_some() && fixed_2.is_some() {
            break;
        }
    }

    let (Some(fixed_1), Some(fixed_2)) = (fixed_1, fixed_2) else {
        return Vec::new();
    };

    let mut rolling_digits = [0u8; 18];
    rolling_digits[0] = rolling_2[8];
    rolling_digits[1] = rolling_1[8];
    rolling_digits[2..6].copy_from_slice(&rolling_2[4..8]);
    rolling_digits[6..10].copy_from_slice(&rolling_1[4..8]);
    rolling_digits[10..14].copy_from_slice(&rolling_2[0..4]);
    rolling_digits[14..18].copy_from_slice(&rolling_1[0..4]);

    let mut rolling_temp = 0u32;
    for digit in rolling_digits {
        rolling_temp = rolling_temp * 3 + u32::from(digit);
    }
    if rolling_temp >= 0x1000_0000 {
        return Vec::new();
    }
    let rolling_total = rolling_temp.reverse_bits() >> 4;

    let fixed_total = (u64::from(fixed_1) << 20) | u64::from(fixed_2);
    let id = (fixed_total & 0xffff_ffff) as u32;
    let button_id = (fixed_total >> 32) as u32;

    vec![make("Secplus-v2")
        .device(id.to_string())
        .extra("button_id", button_id.to_string())
        .extra("remote_id", id.to_string())
        .extra("fixed", fixed_total.to_string())
        .extra("rolling", rolling_total.to_string())]
}

// ===========================================================================
// kidde_smoke.c — Kidde RF-SM-DC wireless-interconnect smoke alarm
// ===========================================================================

/// Kidde RF-SM-DC smoke alarm (OOK PCM, differential Manchester payload).
pub fn kidde_smoke(bb: &BitBuffer) -> Vec<Decoded> {
    if bb.rows.len() != 1 || bb.rows[0].bits < 25 * 2 {
        return Vec::new();
    }
    let row = &bb.rows[0];
    let row_len = row.bits;

    // Retry the DMC decode past the de-sync preamble.
    let mut start = 0usize;
    while start < row_len {
        let (decoded, next) = differential_manchester(row, start, 0);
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

            // The fixed start bit right before the ID must be 0.
            if decoded.get_bit(pos - 9) != 0 {
                continue;
            }

            let mut id_refl = 0u32;
            for i in 0..8 {
                id_refl = (id_refl << 1) | u32::from(decoded.get_bit(pos - 8 + i));
            }
            let mut id2_refl = 0u32;
            for i in 0..8 {
                id2_refl = (id2_refl << 1) | u32::from(decoded.get_bit(pos + 8 + i));
            }
            if id2_refl != (id_refl ^ 0x80) {
                continue;
            }

            let id = reverse8(id_refl as u8);
            return vec![make("Kidde-Smoke")
                .device(format!("{id:02x}"))
                .raw(&decoded.bytes)];
        }
    }

    Vec::new()
}

// ===========================================================================
// elv.c — ELV WS 2000 / KS200 / KS300
// ===========================================================================

/// rtl_433's `AD_POP`: extract `bits` starting at `bit`, LSB first.
fn ad_pop(row: &BitRow, bits: u32, bit: u32) -> u16 {
    let mut val = 0u16;
    for i in 0..bits {
        let at = (bit + i) as usize;
        let byte_no = at / 8;
        let bit_no = 7 - (at % 8);
        let byte = row.bytes.get(byte_no).copied().unwrap_or(0);
        if byte & (1 << bit_no) != 0 {
            val |= 1 << i;
        }
    }
    val
}

/// ELV WS 2000 weather station (also the KS200/KS300 combo sensor).
pub fn elv_ws2000(bb: &BitBuffer) -> Vec<Decoded> {
    const TYPES: [&str; 8] = [
        "!AS3",
        "AS2000/ASH2000/S2000/S2001A/S2001IA/ASH2200/S300IA",
        "!S2000R",
        "!S2000W",
        "S2001I/S2001ID",
        "!S2500H",
        "!Pyrano",
        "KS200/KS300",
    ];
    const LENGTH: [usize; 16] = [5, 8, 5, 8, 12, 9, 8, 14, 8, 0, 0, 0, 0, 0, 0, 0];

    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };

    let mut dec = [0u8; 16];
    let mut bit = 11u32; // preamble

    dec[0] = ad_pop(row, 4, bit) as u8;
    bit += 4;
    let stopbit = ad_pop(row, 1, bit);
    bit += 1;
    if stopbit == 0 {
        return Vec::new();
    }
    let mut check_calculated = dec[0];
    let mut sum_calculated = u16::from(dec[0]);

    let nibbles = LENGTH[usize::from(dec[0])];
    for i in 1..=nibbles {
        dec[i] = ad_pop(row, 4, bit) as u8;
        bit += 4;
        let stopbit = ad_pop(row, 1, bit);
        bit += 1;
        if stopbit == 0 {
            return Vec::new();
        }
        check_calculated ^= dec[i];
        sum_calculated += u16::from(dec[i]);
    }

    if check_calculated != 0 {
        return Vec::new();
    }

    let sum_received = ad_pop(row, 4, bit) as u8;
    sum_calculated = (sum_calculated + 5) & 0x0f;
    if u16::from(sum_received) != sum_calculated {
        return Vec::new();
    }

    let subtype = if dec[0] <= 7 {
        TYPES[usize::from(dec[0])]
    } else {
        "?"
    };
    let code = dec[1] & 7;
    let sign = if dec[1] & 8 != 0 { -1.0 } else { 1.0 };
    let temp = sign * (f64::from(dec[4]) * 10.0 + f64::from(dec[3]) + f64::from(dec[2]) * 0.1);
    let mut humidity = f64::from(dec[7]) * 10.0 + f64::from(dec[6]) + f64::from(dec[5]) * 0.1;
    let mut pressure = 0u32;

    let mut is_ksx00 = false;
    let mut it_rains = false;
    let mut wind = 0.0f64;
    let mut rainsum = 0u32;
    let mut unknown = 0u8;

    if dec[0] == 4 {
        pressure = 200 + u32::from(dec[10]) * 100 + u32::from(dec[9]) * 10 + u32::from(dec[8]);
    }
    if dec[0] == 7 {
        is_ksx00 = true;
        it_rains = (dec[1] & 2) != 0;
        humidity = f64::from(dec[6]) * 10.0 + f64::from(dec[5]);
        wind = f64::from(dec[9]) * 10.0 + f64::from(dec[8]) + f64::from(dec[7]) * 0.1;
        rainsum = (u32::from(dec[12]) << 8) + (u32::from(dec[11]) << 4) + u32::from(dec[10]);
        unknown = dec[13];
    }

    let mut d = make("ELV-WS2000")
        .device(code.to_string())
        .extra("subtype", subtype)
        .reading(IsmQuantity::TempC, temp)
        .reading(IsmQuantity::HumidityPct, humidity);
    if pressure != 0 {
        d = d.reading(IsmQuantity::PressureHpa, f64::from(pressure));
    }
    if is_ksx00 {
        d = d
            .extra("wind_avg_km_h", format!("{wind:.1}"))
            .reading(IsmQuantity::WindAvgMs, wind / 3.6)
            .extra("rain_count", rainsum.to_string())
            .reading(IsmQuantity::RainMm, f64::from(rainsum) * 0.295)
            .extra("is_raining", u8::from(it_rains).to_string())
            .extra("unknown", unknown.to_string());
    }

    vec![d.raw(&row.extract(0, row.bits))]
}

// ===========================================================================
// proove.c — Proove / Nexa / KlikAanKlikUit switches
// ===========================================================================

/// Proove / Nexa / Kaku wireless switch.
pub fn proove(bb: &BitBuffer) -> Vec<Decoded> {
    // Upstream requires exactly one sync before row 0. The local PPM slicer
    // starts a row at the sync gap, so the row is already synced; only the
    // length and Manchester checks remain.
    for row in &bb.rows {
        if row.bits != 64 {
            continue;
        }

        let mut databits = manchester_strict(row, 0, 80);
        if databits.bits < 32 {
            continue;
        }
        databits.invert();

        let b = get_bytes(&databits, 0, 4);
        let id = (u32::from(b[0]) << 18)
            | (u32::from(b[1]) << 10)
            | (u32::from(b[2]) << 2)
            | u32::from(b[3] >> 6);
        let group_cmd = (b[3] >> 5) & 1;
        let on_bit = (b[3] >> 4) & 1;
        let channel = ((b[3] >> 2) & 0x03) ^ 0x03;
        let unit = (b[3] & 0x03) ^ 0x03;

        return vec![make("Proove-Security")
            .device(id.to_string())
            .extra("channel", channel.to_string())
            .extra("state", if on_bit != 0 { "ON" } else { "OFF" })
            .extra("unit", unit.to_string())
            .extra("group", group_cmd.to_string())
            .raw(&b)];
    }

    Vec::new()
}

// ===========================================================================
// fs20.c — FS20 / FHT
// ===========================================================================

/// One 8 bit data byte plus its even parity bit from the inverted bit stream.
fn fs20_byte(row: &BitRow, pos: usize) -> (u8, bool) {
    let hi = u16::from(get_byte(row, pos & !7));
    let lo = u16::from(get_byte(row, (pos & !7) + 8));
    let mut word = (hi << 8) | lo;
    word <<= pos & 7;
    let data = (word >> 8) as u8;
    // parity8 returns odd parity; bit 9 is even parity.
    let err = parity8(data) != (((word >> 7) & 1) as u8);
    (data, err)
}

const FS20_CMD_TAB: [&str; 32] = [
    "off",
    "on, 6.25%",
    "on, 12.5%",
    "on, 18.75%",
    "on, 25%",
    "on, 31.25%",
    "on, 37.5%",
    "on, 43.75%",
    "on, 50%",
    "on, 56.25%",
    "on, 62.5%",
    "on, 68.75%",
    "on, 75%",
    "on, 81.25%",
    "on, 87.5%",
    "on, 93.75%",
    "on, 100%",
    "on, last value",
    "toggle on/off",
    "dim up",
    "dim down",
    "dim up/down",
    "set timer",
    "status request",
    "off, timer",
    "on, timer",
    "last value, timer",
    "reset to default",
    "unused",
    "unused",
    "unused",
    "unused",
];

const FS20_FLAGS_TAB: [&str; 8] = [
    "(none)",
    "Extended",
    "BiDir",
    "Extended | BiDir",
    "Response",
    "Response | Extended",
    "Response | BiDir",
    "Response | Extended | BiDir",
];

const FHT_CMD_TAB: [&str; 16] = [
    "end-of-sync",
    "valve open",
    "valve close",
    "? (0x3)",
    "? (0x4)",
    "? (0x5)",
    "valve open <ext>%",
    "? (0x7)",
    "offset adjust",
    "? (0x9)",
    "valve de-scale",
    "? (0x11)",
    "sync countdown",
    "? (0x13)",
    "beep",
    "pairing?",
];

const FHT_FLAGS_TAB: [&str; 8] = [
    "(none)",
    "Extended",
    "BS?",
    "Extended | BS?",
    "Repeat",
    "Repeat | Extended",
    "Repeat | BS?",
    "Repeat | Extended | BS?",
];

/// FS20 / FHT remote and radiator valve.
pub fn fs20(bb: &BitBuffer) -> Vec<Decoded> {
    const PREAMBLE: [u8; 2] = [0x00, 0x10]; // 12 bits
    const PREAMBLE_BITS: usize = 12;
    const BASE_FRAME_BITS: usize = 45;
    const EXT_FRAME_BITS: usize = 54;
    const EXT_FLAG: u8 = 0x20;

    for row in &bb.rows {
        let mut row = row.clone();
        row.invert();

        let mut search = 0usize;
        loop {
            let Some(found) = find_pattern_from(&row, &PREAMBLE, PREAMBLE_BITS, search) else {
                break;
            };
            let data_pos = found + PREAMBLE_BITS;
            search = data_pos;

            if data_pos + BASE_FRAME_BITS > row.bits {
                break;
            }

            let (hc_hi, err) = fs20_byte(&row, data_pos);
            if err {
                continue;
            }
            let (hc_lo, err) = fs20_byte(&row, data_pos + 9);
            if err {
                continue;
            }
            let (address, err) = fs20_byte(&row, data_pos + 18);
            if err {
                continue;
            }
            let (cmd, err) = fs20_byte(&row, data_pos + 27);
            if err {
                continue;
            }

            let mut ext = 0u8;
            let (mut last, err) = fs20_byte(&row, data_pos + 36);
            if err {
                continue;
            }
            if cmd & EXT_FLAG != 0 {
                ext = last;
                if data_pos + EXT_FRAME_BITS > row.bits {
                    break;
                }
                let (value, err) = fs20_byte(&row, data_pos + 45);
                if err {
                    continue;
                }
                last = value;
            }
            let mut sum = last;

            let hc = (u16::from(hc_hi) << 8) | u16::from(hc_lo);
            sum = sum.wrapping_sub(hc_hi);
            sum = sum.wrapping_sub(hc_lo);
            sum = sum.wrapping_sub(address);
            sum = sum.wrapping_sub(cmd);
            sum = sum.wrapping_sub(ext);

            let is_fs20 = (6..=8).contains(&sum);
            let is_fht = (0x0c..=0x0e).contains(&sum);
            if !is_fs20 && !is_fht {
                continue;
            }

            // FHT command 0 without an extension is malformed.
            if is_fht && (cmd & 0x0f) == 0 && cmd & EXT_FLAG == 0 {
                continue;
            }
            // FS20 0x1c-0x1f are reserved and never sent by real devices.
            if is_fs20 && (cmd & 0x1f) >= 0x1c {
                continue;
            }
            // Reject the degenerate all-zero housecode/address pattern.
            if hc == 0 && address == 0 {
                continue;
            }

            let mut ad = u32::from(address);
            let mut ad_b4 = 0u32;
            for i in 0..4 {
                ad_b4 += (ad % 4 + 1) << (i * 4);
                ad /= 4;
            }

            let mut hcv = u32::from(hc);
            let mut hc_b4 = 0u32;
            for i in 0..8 {
                hc_b4 += (hcv % 4 + 1) << (i * 4);
                hcv /= 4;
            }

            let model = if is_fs20 { "FS20" } else { "FHT" };
            let command = if is_fs20 {
                FS20_CMD_TAB[usize::from(cmd & 0x1f)]
            } else {
                FHT_CMD_TAB[usize::from(cmd & 0x0f)]
            };
            let flags = if is_fs20 {
                FS20_FLAGS_TAB[usize::from(cmd >> 5)]
            } else {
                FHT_FLAGS_TAB[usize::from(cmd >> 5)]
            };

            let raw_len = if cmd & EXT_FLAG != 0 { 6 } else { 5 };
            let raw = get_bytes(&row, data_pos, raw_len);

            return vec![make(model)
                .extra("housecode", format!("{hc_b4:x}"))
                .extra("address", format!("{ad_b4:x}"))
                .extra("command", command)
                .extra("flags", flags)
                .extra("ext", format!("{ext:x}"))
                .extra("mic", "PARITY")
                .raw(&raw)];
        }
    }

    Vec::new()
}

// ===========================================================================
// Registry
// ===========================================================================

pub fn entries() -> Vec<Protocol> {
    vec![
        // acurite.c: OOK_PULSE_PWM, short 220 / long 408 / sync 620,
        // gap 500, reset 4000.
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                sync_us: 620.0,
                ..OokSpec::pwm(220.0, 408.0, 500.0, 4000.0)
            },
            acurite_txr,
        ),
        // oregon_scientific.c: OOK_PULSE_MANCHESTER_ZEROBIT 440 us, reset 2400.
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 0.0,
                ..OokSpec::manchester(440.0, 2400.0)
            },
            oregon_scientific,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parser_survives_empty_and_short_input() {
        let empty = BitBuffer::default();
        let parsers: [fn(&BitBuffer) -> Vec<Decoded>; 8] = [
            acurite_txr,
            oregon_scientific,
            secplus_v1,
            secplus_v2,
            kidde_smoke,
            elv_ws2000,
            proove,
            fs20,
        ];
        for parser in parsers {
            assert!(parser(&empty).is_empty());
        }

        for bits in [1usize, 8, 16, 24, 40, 64, 100, 168] {
            let row = BitRow {
                bytes: vec![0xa5; bits.div_ceil(8)],
                bits,
            };
            let bb = BitBuffer { rows: vec![row] };
            for parser in parsers {
                let _ = parser(&bb);
            }
        }
    }

    fn push_lsb(row: &mut BitRow, value: u32, bits: usize) {
        for i in 0..bits {
            row.push_bit(((value >> i) & 1) as u8);
        }
    }

    #[test]
    fn acurite_tower_decodes_after_inversion() {
        let id: u16 = 0x234;
        let humidity = 0x36u8;
        let temp_raw: u16 = 1200; // 20.0 C
        let mut b = [
            0xC0 | ((id >> 8) as u8 & 0x3f),
            (id & 0xff) as u8,
            0x44, // battery ok + message type 0x04
            humidity,
            ((temp_raw >> 7) & 0x7f) as u8,
            (temp_raw & 0x7f) as u8,
            0,
        ];
        b[6] = (add_bytes(&b[..6]) & 0xff) as u8;
        for byte in &mut b {
            *byte = !*byte;
        }

        let row = BitRow {
            bytes: b.to_vec(),
            bits: 56,
        };
        let out = acurite_txr(&BitBuffer { rows: vec![row] });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Acurite-Tower"));
        assert_eq!(out[0].device, id.to_string());
        assert!((out[0].readings[0].value - 20.0).abs() < 1e-9);
        assert_eq!(out[0].readings[1].quantity, IsmQuantity::HumidityPct);
        assert_eq!(out[0].readings[1].value, f64::from(humidity));
    }

    #[test]
    fn fs20_checks_parity_and_checksum_band() {
        let hc: u16 = 0x1234;
        let address = 0x12u8;
        let cmd = 0x02u8; // "on, 12.5%"
        let sum = ((hc >> 8) as u32 + (hc & 0xff) as u32 + u32::from(address) + u32::from(cmd) + 6)
            & 0xff;
        let bytes = [(hc >> 8) as u8, (hc & 0xff) as u8, address, cmd, sum as u8];

        let mut frame = BitRow::new();
        frame.push_bits(0x001, 12);
        for byte in bytes {
            frame.push_bits(u32::from(byte), 8);
            frame.push_bit(parity8(byte));
        }
        frame.invert(); // the decoder inverts first

        let out = fs20(&BitBuffer { rows: vec![frame] });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("FS20"));
        assert!(out[0]
            .extra
            .iter()
            .any(|(k, v)| k == "command" && v == "on, 12.5%"));
        assert!(out[0].extra.iter().any(|(k, v)| k == "mic" && v == "PARITY"));

        // A wrong parity bit must be rejected.
        let mut bad = BitRow::new();
        bad.push_bits(0x001, 12);
        for (n, byte) in bytes.iter().enumerate() {
            bad.push_bits(u32::from(*byte), 8);
            bad.push_bit(if n == 0 {
                1 - parity8(*byte)
            } else {
                parity8(*byte)
            });
        }
        bad.invert();
        assert!(fs20(&BitBuffer { rows: vec![bad] }).is_empty());
    }

    #[test]
    fn oregon_v3_thgr810_checks_nibble_sum() {
        // Desired bytes after reflect_nibbles.
        let mut msg = [0u8; 9];
        msg[0] = 0xf0;
        msg[1] = 0x24; // THGR810 rolling id
        msg[2] = 0x10; // channel 1, device id low nibble 0
        msg[3] = 0x00; // battery ok
        msg[4] = 0x23;
        msg[5] = 0x00; // 3.2 C
        msg[6] = 0x45; // 54 %
        msg[7] = 0x00;

        let mut sum = 0u32;
        for i in (0..14).step_by(2) {
            sum += u32::from(msg[i / 2] >> 4) + u32::from(msg[i / 2] & 0x0f);
        }
        let checksum = sum & 0xff;
        msg[7] |= (checksum & 0x0f) as u8;
        msg[8] = (checksum & 0xf0) as u8;

        let mut row = BitRow::new();
        row.push_bits(0x0000_0005, 32); // preamble, sync at bit 16
        for byte in msg {
            row.push_bits(u32::from(reflect4(byte)), 8);
        }

        let out = oregon_scientific(&BitBuffer { rows: vec![row] });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Oregon-THGR810"));
        assert!((out[0].readings[0].value - 3.2).abs() < 1e-9);
        assert!((out[0].readings[1].value - 54.0).abs() < 1e-9);
    }

    #[test]
    fn proove_manchester_decodes_and_inverts() {
        let b = [0x12u8, 0x34, 0x56, 0b1011_1111];
        let id = (u32::from(b[0]) << 18)
            | (u32::from(b[1]) << 10)
            | (u32::from(b[2]) << 2)
            | u32::from(b[3] >> 6);

        // Pre-invert payload, then Manchester coded as 10 -> 0 and 01 -> 1.
        let mut row = BitRow::new();
        for byte in b {
            let raw = !byte;
            for i in (0..8).rev() {
                let bit = (raw >> i) & 1;
                row.push_bit(1 - bit);
                row.push_bit(bit);
            }
        }
        assert_eq!(row.bits, 64);

        let out = proove(&BitBuffer { rows: vec![row] });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Proove-Security"));
        assert_eq!(out[0].device, id.to_string());
        assert!(out[0]
            .extra
            .iter()
            .any(|(k, v)| k == "state" && v == "ON"));
    }

    fn secplus_v2_half_row(set2: bool, p0: u16, p1: u16, p2: u16) -> BitRow {
        let mut x = 0u32;
        for i in 0..10 {
            x |= u32::from((p2 >> i) & 1) << (3 * i);
            x |= u32::from((p1 >> i) & 1) << (3 * i + 1);
            x |= u32::from((p0 >> i) & 1) << (3 * i + 2);
        }

        // AA BB OOOO in byte 0, IIII in the next nibble, then 30 data bits.
        let mut half = BitRow::new();
        half.push_bits(if set2 { 0x42 } else { 0x02 }, 8);
        half.push_bits(0x9, 4); // invert 9 (none) / order 2 (identity)
        half.push_bits(x, 30);
        assert_eq!(half.bits, 42);

        // Preamble; the decoder starts Manchester at bit 26, so the last
        // preamble pair '10' supplies half bit 0 and the rest follows.
        let mut row = BitRow::new();
        row.push_bits(0x0aaa_a956, 28);
        for i in 1..42 {
            let bit = half.get_bit(i);
            row.push_bit(1 - bit);
            row.push_bit(bit);
        }
        assert_eq!(row.bits, 110);
        row
    }

    #[test]
    fn secplus_v2_combines_both_halves_without_a_cache() {
        let p0 = 0x155u16;
        let p1 = 0x0aau16;
        let p2 = 0x000u16;
        let bb = BitBuffer {
            rows: vec![
                secplus_v2_half_row(false, p0, p1, p2),
                secplus_v2_half_row(true, p0, p1, p2),
            ],
        };

        let fixed1 = (u32::from(p0) << 10) | u32::from(p1);
        let fixed_total = (u64::from(fixed1) << 20) | u64::from(fixed1);
        let id = (fixed_total & 0xffff_ffff) as u32;

        // The two 9 trit halves are interleaved as the decoder assembles the
        // 28 bit rolling value: [r2[8], r1[8], r2[4..8], r1[4..8],
        // r2[0..4], r1[0..4]].
        let mut rolling_temp = 0u32;
        for digit in [
            0u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 1, 0, 2, 2, 1,
        ] {
            rolling_temp = rolling_temp * 3 + digit;
        }
        let rolling = rolling_temp.reverse_bits() >> 4;

        let out = secplus_v2(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Secplus-v2"));
        assert_eq!(out[0].device, id.to_string());
        assert!(out[0]
            .extra
            .iter()
            .any(|(k, v)| k == "rolling" && *v == rolling.to_string()));
    }

    fn secplus_v1_half_row(first: u8, payload: &[u8; 20]) -> BitRow {
        let mut digits = Vec::new();
        digits.push(first);
        digits.extend_from_slice(payload);
        digits.push(0);

        let mut row = BitRow::new();
        for digit in digits {
            for _ in 0..=digit {
                row.push_bit(1);
            }
            row.push_bit(0);
        }
        while row.bits < 84 {
            row.push_bit(0);
        }
        assert_eq!(row.bits, 84);
        row
    }

    #[test]
    fn secplus_v1_combines_both_halves_without_a_cache() {
        let payload = [1u8; 20];
        let bb = BitBuffer {
            rows: vec![
                secplus_v1_half_row(0, &payload),
                secplus_v1_half_row(2, &payload),
            ],
        };

        let mut rolling_temp = 0u32;
        let mut fixed = 0u32;
        for _ in 0..2 {
            let mut acc = 0u32;
            for i in (0..20).step_by(2) {
                let digit = u32::from(payload[i]);
                rolling_temp = rolling_temp * 3 + digit;
                acc += digit;
                let digit = (60 + u32::from(payload[i + 1]) - acc) % 3;
                fixed = fixed * 3 + digit;
                acc += digit;
            }
        }
        let rolling = rolling_temp.reverse_bits();
        let id1 = (fixed / 9) % 3;
        let id = if id1 == 0 {
            (fixed / 27) % 2187
        } else {
            fixed / 27
        };

        let out = secplus_v1(&bb);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model.as_deref(), Some("Secplus-v1"));
        assert_eq!(out[0].device, id.to_string());
        assert!(out[0]
            .extra
            .iter()
            .any(|(k, v)| k == "rolling" && *v == rolling.to_string()));
    }
}
