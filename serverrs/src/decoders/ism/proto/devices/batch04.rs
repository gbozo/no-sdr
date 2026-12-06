//! Batch 4 of the native rtl_433 device port.
//!
//! These are the OOK weather, BBQ and rain-sensor decoders from the middle of
//! the upstream device list. Each function follows the corresponding
//! `src/devices/*.c` callback closely; the comments name the upstream file.
//!
//! All twelve upstream files use OOK pulse-width, pulse-position or PCM
//! slicing, so every entry here is a plain `Protocol::ook` row.

use crate::decoders::ism::bitbuffer::{BitBuffer, BitRow, OokSpec};
use crate::decoders::ism::types::{IsmProtocol, IsmQuantity};

use super::super::{Decoded, Protocol};
use super::support::*;

const RTL433: IsmProtocol = IsmProtocol::Rtl433;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// rtl_433's `crc4` (`bit_util.c`): the four-bit remainder of a bitwise
/// division, kept in the high nibble of an eight-bit register.
fn crc4(message: &[u8], polynomial: u8, init: u8) -> u8 {
    let poly = u32::from(polynomial) << 4;
    let mut remainder = u32::from(init) << 4;
    for &byte in message {
        remainder ^= u32::from(byte);
        for _ in 0..8 {
            remainder = if remainder & 0x80 != 0 {
                (remainder << 1) ^ poly
            } else {
                remainder << 1
            };
            // Only the low byte participates: bits above bit 7 are never
            // tested and shifting them out cannot change bit 7.
            remainder &= 0xFF;
        }
    }
    ((remainder >> 4) & 0x0F) as u8
}

/// rtl_433's `add_nibbles` (`bit_util.c`).
fn add_nibbles(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .map(|b| u32::from(b >> 4) + u32::from(b & 0x0F))
        .sum()
}

/// `bitbuffer_invert` applied to one row, leaving unused trailing bits zeroed
/// exactly like the upstream helper.
fn inverted_row(row: &BitRow) -> BitRow {
    let mut inv = row.clone();
    inv.invert();
    inv
}

/// rtl_433's `bitbuffer_find_repeated_prefix`.
fn repeated_prefix(bb: &BitBuffer, min_repeats: usize, min_bits: usize) -> Option<&BitRow> {
    bb.rows.iter().find(|row| {
        row.bits >= min_bits
            && bb
                .rows
                .iter()
                .filter(|other| prefix_matches(row, other, min_bits))
                .count()
                >= min_repeats
    })
}

/// `bitbuffer_compare_rows` with a non-zero `max_bits`: a prefix comparison,
/// or a full comparison when either row is shorter than the prefix.
fn prefix_matches(a: &BitRow, b: &BitRow, max_bits: usize) -> bool {
    if a.bits < max_bits || b.bits < max_bits {
        return a.bits == b.bits && a.bytes == b.bytes;
    }
    a.extract(0, max_bits) == b.extract(0, max_bits)
}

/// Convert a Fahrenheit reading to the report's Celsius unit.
fn f_to_c(temp_f: f64) -> f64 {
    (temp_f - 32.0) / 1.8
}

// ---------------------------------------------------------------------------
// infactory.c — inFactory / nor-tec NC-3982-913 temperature humidity sensor
// ---------------------------------------------------------------------------
pub fn infactory(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = bb.rows.first() else {
        return Vec::new();
    };
    // Some NC-3982-675 variants slice as 42-bit rows with two trailing bits.
    if row.bits != 40 && row.bits != 41 && row.bits != 42 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);

    let channel = b[4] & 0x03;
    if channel == 0 {
        return Vec::new();
    }

    // The channel bits sit at the CRC position for the checksum computation.
    let mut msg = b.clone();
    let msg_crc = msg[1] >> 4;
    msg[1] = (msg[1] & 0x0F) | ((msg[4] & 0x0F) << 4);
    let crc = crc4(&msg[..4], 0x13, 0x00) ^ (msg[4] >> 4);
    if crc != msg_crc {
        return Vec::new();
    }

    let id = b[0];
    let button = (b[1] >> 3) & 1;
    let battery_low = (b[1] >> 2) & 1;
    let temp_raw = (u16::from(b[2]) << 4) | u16::from(b[3] >> 4);
    let hum_hi = b[3] & 0x0F;
    let hum_lo = b[4] >> 4;
    let humidity = u16::from(hum_hi) * 10 + u16::from(hum_lo); // BCD, 'A0' = 100
    let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;

    if hum_lo > 9 || humidity < 10 || humidity > 100 {
        return Vec::new();
    }
    if !(-40.0..=158.0).contains(&temp_f) {
        return Vec::new();
    }

    vec![make("inFactory-TH")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temp_f))
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("channel", format!("{channel}"))
        .extra("button", format!("{button}"))
        .extra("battery", if battery_low != 0 { "low" } else { "ok" })
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// kedsum.c — Kedsum / Pearl NC-7415 temperature and humidity sensor
// ---------------------------------------------------------------------------
pub fn kedsum(bb: &BitBuffer) -> Vec<Decoded> {
    // The signal starts with 15 sync pulses, sliced as empty rows.
    if bb.rows.len() < 5 || bb.rows[..5].iter().any(|r| r.bits != 0) {
        return Vec::new();
    }
    let Some(row) = repeated_row(bb, 4, 42) else {
        return Vec::new();
    };
    if row.bits != 42 {
        return Vec::new();
    }

    // Remove the two leading 0-bits and align the data.
    let b = get_bytes(row, 2, 5);

    let crc = crc4(&b[..4], 0x03, 0x00) ^ (b[4] >> 4);
    if crc != (b[4] & 0x0F) {
        return Vec::new();
    }

    let id = b[0];
    let battery = b[1] >> 6; // level 0-2
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[2] & 0x0F) << 8)
        | u16::from(b[2] & 0xF0)
        | u16::from(b[1] & 0x0F);
    let humidity = ((b[3] & 0x0F) << 4) | ((b[3] & 0xF0) >> 4);
    let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;
    let flags = (b[1] & 0xC0) | (b[4] >> 4);

    // level 0,1,2 -> 0,10,100 -> 0.00,0.10,1.00
    let battery_ok = if battery == 2 {
        1.0
    } else {
        f64::from(battery) * 0.1
    };

    vec![make("Kedsum-TH")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temp_f))
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("channel", format!("{channel}"))
        .extra("battery_ok", format!("{battery_ok:.2}"))
        .extra("flags", format!("{flags}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// lacrosse.c — LaCrosse TX temperature / humidity sensor, TX5U rain gauge
// ---------------------------------------------------------------------------
pub fn lacrossetx(bb: &BitBuffer) -> Vec<Decoded> {
    let mut out = Vec::new();

    for row in &bb.rows {
        // 44 bits, 11 four-bit nybbles.
        if row.bits != 44 {
            continue;
        }
        if get_byte(row, 0) != 0x0A {
            continue;
        }

        let mut ny = [0u8; 11];
        let mut parity = 0u8;
        for i in 0..44 {
            let bit = row.get_bit(i);
            ny[i / 4] |= bit << (3 - (i % 4));
            // Parity covers the three value nybbles only.
            if i / 4 > 4 && i / 4 < 8 {
                parity += bit;
            }
        }
        let parity_bit = ny[4] & 0x01;
        parity += parity_bit;

        let mut checksum = 0u8;
        for nibble in &ny[..10] {
            checksum = (checksum + nibble) & 0x0F;
        }
        if checksum != ny[10] || parity % 2 != 0 {
            continue;
        }

        let msg_type = ny[2];
        let sensor_id = (u16::from(ny[3]) << 3) + u16::from(ny[4] >> 1);
        let msg_value_raw =
            (u16::from(ny[5]) << 8) | (u16::from(ny[6]) << 4) | u16::from(ny[7]);
        let msg_value = f64::from(ny[5]) * 10.0 + f64::from(ny[6]) + f64::from(ny[7]) * 0.1;

        // The repeated value nybbles are an extra integrity check.
        if ny[5] != ny[8] || ny[6] != ny[9] {
            continue;
        }

        let raw = row_bytes(row, 6);
        match msg_type {
            0x00 => out.push(
                make("LaCrosse-TX")
                    .device(sensor_id.to_string())
                    .reading(IsmQuantity::TempC, msg_value - 50.0)
                    .extra("mic", "PARITY")
                    .raw(&raw),
            ),
            0x0E => {
                if msg_value_raw != 0xFF {
                    out.push(
                        make("LaCrosse-TX")
                            .device(sensor_id.to_string())
                            .reading(IsmQuantity::HumidityPct, msg_value)
                            .extra("mic", "PARITY")
                            .raw(&raw),
                    );
                }
            }
            0x0A => out.push(
                make("LaCrosse-TX5U")
                    .device(sensor_id.to_string())
                    .reading(IsmQuantity::RainMm, f64::from(msg_value_raw) * 0.0105 * 25.4)
                    .extra("rain_raw", format!("{msg_value_raw}"))
                    .extra("mic", "PARITY")
                    .raw(&raw),
            ),
            _ => {}
        }
    }

    out
}

// ---------------------------------------------------------------------------
// maverick_et73.c — Maverick ET-73 dual-probe thermometer
// ---------------------------------------------------------------------------
pub fn maverick_et73(bb: &BitBuffer) -> Vec<Decoded> {
    // The device transmits many rows; require three matching ones.
    let Some(row) = repeated_row(bb, 3, 48) else {
        return Vec::new();
    };
    let b = row_bytes(row, 6);
    if (b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0)
        || (b[0] == 0xFF && b[1] == 0xFF && b[2] == 0xFF && b[3] == 0xFF)
    {
        return Vec::new();
    }
    if row.bits != 48 {
        return Vec::new();
    }

    let device = b[0];

    // Repack the nibbles into 12-bit two's-complement temperatures, then
    // shift right by four to sign-extend before scaling.
    let temp1_raw = ((u16::from(b[1]) << 8) | u16::from(b[2] & 0xF0)) as i16;
    let temp1_c = f64::from(temp1_raw >> 4) * 0.1;
    let temp2_raw = ((u16::from(b[2] & 0x0F) << 12) | (u16::from(b[3]) << 4)) as i16;
    let temp2_c = f64::from(temp2_raw >> 4) * 0.1;

    vec![make("Maverick-ET73")
        .device(device.to_string())
        .reading(IsmQuantity::TempC, temp1_c)
        .reading(IsmQuantity::TempC, temp2_c)
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// missil_ml0757.c — Missil ML0757 weather station
// ---------------------------------------------------------------------------
pub fn missil_ml0757(bb: &BitBuffer) -> Vec<Decoded> {
    const FLAG_RWP: u8 = 0x04; // rain + wind packet
    const FLAG_BAT: u8 = 0x80; // battery low

    let Some(row) = repeated_row(bb, 5, 40) else {
        return Vec::new();
    };
    // The first row must be the empty sync row.
    if bb.rows.first().is_some_and(|r| r.bits > 0) {
        return Vec::new();
    }
    if row.bits > 40 {
        return Vec::new();
    }

    let b = row_bytes(row, 5);
    if (b[4] & 0x0F) != 0x0F {
        return Vec::new(); // tail bits not 1111
    }

    let id = b[0];
    let flags = b[1];
    let f12bit = ((u16::from(b[2]) << 4) | u16::from(b[3] >> 4)) & 0x0FFF;
    let f8bit = (((b[3] & 0x0F) << 4) | (b[4] >> 4)) & 0xFF;

    let flag_bat = flags & FLAG_BAT != 0;
    let flag_rwp = flags & FLAG_RWP != 0;

    let temp_c = if f12bit & 0x800 != 0 {
        (0x1000_u16 - f12bit) as f64 * -0.1
    } else {
        f64::from(f12bit) * 0.1
    };
    let rainfall_mm = f64::from(f12bit) * 0.45;
    let wind_kph = match f8bit {
        0x00 => 0.0,
        0x80 => 1.4,
        0xC0 => 2.8,
        other => f64::from(u16::from(other) + 2) * 1.4,
    };

    let base = make("Missil-ML0757")
        .device(id.to_string())
        .extra("battery", if flag_bat { "low" } else { "ok" });

    if flag_rwp {
        vec![base
            .reading(IsmQuantity::RainMm, rainfall_mm)
            .reading(IsmQuantity::WindAvgMs, wind_kph / 3.6)
            .raw(&b)]
    } else {
        vec![base.reading(IsmQuantity::TempC, temp_c).raw(&b)]
    }
}

// ---------------------------------------------------------------------------
// oregon_scientific_sl109h.c — Oregon Scientific SL109H thermo-hygro sensor
// ---------------------------------------------------------------------------
pub fn oregon_scientific_sl109h(bb: &BitBuffer) -> Vec<Decoded> {
    // A lone row that passes the weak four-bit checksum is a likely false
    // positive; require it to repeat identically at least once.
    let Some(row) = repeated_row(bb, 2, 38) else {
        return Vec::new();
    };
    if row.bits != 38 {
        return Vec::new();
    }
    let msg = row_bytes(row, 5);

    if msg[0] == 0 && msg[1] == 0 && msg[2] == 0 && msg[3] == 0 {
        return Vec::new();
    }

    let chk = msg[0] >> 4;

    // Align the channel "half nibble".
    let mut b = get_bytes(row, 2, 5);
    b[0] &= 0x3F;

    if chk == 0 && b[0] == 0 && b[1] == 0 && b[2] == 0 {
        return Vec::new();
    }

    let sum = (add_nibbles(&b) & 0x0F) as u8;
    if sum != chk {
        return Vec::new();
    }

    let channel_code = b[0] >> 4;
    if channel_code == 3 {
        return Vec::new();
    }
    let channel = if channel_code != 0 { channel_code } else { 3 };

    // BCD humidity: reject invalid digits instead of reporting e.g. 150%.
    let hum_tens = b[0] & 0x0F;
    let hum_ones = b[1] >> 4;
    if hum_tens > 9 || hum_ones > 9 {
        return Vec::new();
    }
    let humidity = u16::from(hum_tens) * 10 + u16::from(hum_ones);

    let temp_raw = ((u16::from(b[1] & 0x0F) << 12) | (u16::from(b[2]) << 4)) as i16;
    let temp_c = f64::from(temp_raw >> 4) * 0.1;

    if !(-20.0..=60.0).contains(&temp_c) {
        return Vec::new();
    }

    let status = b[3] >> 4;
    let id = ((b[3] & 0x0F) << 4) | (b[4] >> 4);

    vec![make("Oregon-SL109H")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("channel", format!("{channel}"))
        .extra("status", format!("{status}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// rubicson_48659.c — Rubicson 48659 meat thermometer
// ---------------------------------------------------------------------------
pub fn rubicson_48659(bb: &BitBuffer) -> Vec<Decoded> {
    // Compare rows of 32 or 33 bits; more than 25 repeats are not uncommon.
    let Some(row) = repeated_row(bb, 10, 32) else {
        return Vec::new();
    };
    if row.bits > 33 {
        return Vec::new();
    }
    let b = row_bytes(row, 4);

    // The upstream assignment truncates to a byte: `uint8_t checksum =
    // add_bytes(b, 3) - b[3];`, so the subtraction wraps mod 256.
    let checksum = add_bytes(&b[..3]).wrapping_sub(u32::from(b[3])) as u8;
    if checksum != 0xA6 {
        return Vec::new();
    }

    let id = b[0];
    // One sign bit and the ten-bit value, exactly as upstream folds it.
    let temp_f = if b[1] & 0x04 != 0 {
        -1.0
    } else {
        f64::from((u16::from(b[1] & 0x03) << 8) | u16::from(b[2]))
    };

    vec![make("Rubicson-48659")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temp_f))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// rubicson_pool_48942.c — Rubicson 48942 pool thermometer
// ---------------------------------------------------------------------------
pub fn rubicson_pool_48942(bb: &BitBuffer) -> Vec<Decoded> {
    let Some(row) = repeated_row(bb, 2, 41) else {
        return Vec::new();
    };
    if row.bits != 41 {
        return Vec::new();
    }

    let inv = inverted_row(row);
    let b = row_bytes(&inv, 6);

    // Validate some static bits.
    if b[3] & 0x0F != 0 || b[5] != 0 {
        return Vec::new();
    }
    // Reduce false positives.
    if b[0] == 0 && b[2] == 0 && b[4] == 0 {
        return Vec::new();
    }
    if crc8(0x31, 0x00, &b[..4]) != b[4] {
        return Vec::new();
    }

    let channel = (b[0] >> 4) + 1;
    let random_id = (u16::from(b[0] & 0x0F) << 6) | u16::from((b[1] & 0xFC) >> 2);
    let battery_low = b[2] >> 7;
    let temp_c =
        (f64::from((u16::from(b[2] & 0x7F) << 4) | u16::from(b[3] >> 4)) - 1024.0) * 0.1;

    vec![make("Rubicson-48942")
        .device(random_id.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .extra("channel", format!("{channel}"))
        .extra("battery", if battery_low != 0 { "low" } else { "ok" })
        .extra("mic", "CRC")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// s3318p.c — Conrad S3318P / FreeTec NC-5849-913 temperature humidity sensor
// ---------------------------------------------------------------------------
pub fn s3318p(bb: &BitBuffer) -> Vec<Decoded> {
    // Ignore the two leading sync pulses of an Esperanza EWS.
    if bb.rows.len() >= 2 && bb.rows[0].bits == 0 && bb.rows[1].bits == 0 {
        return Vec::new();
    }

    let Some(row) = repeated_row(bb, 4, 42) else {
        return Vec::new();
    };
    if row.bits != 42 {
        return Vec::new();
    }

    // Remove the two leading 0-bits and align the data.
    let b = get_bytes(row, 2, 5);

    if b[0] == 0 && b[1] == 0 && b[2] == 0 && b[3] == 0 {
        return Vec::new();
    }

    let crc = crc4(&b[..4], 0x03, 0x00) ^ (b[4] >> 4);
    if crc != (b[4] & 0x0F) {
        return Vec::new();
    }

    let id = b[0];
    let channel = ((b[1] & 0x30) >> 4) + 1;
    let temp_raw = (u16::from(b[2] & 0x0F) << 8)
        | u16::from(b[2] & 0xF0)
        | u16::from(b[1] & 0x0F);
    let temp_f = (f64::from(temp_raw) - 900.0) * 0.1;
    let humidity = ((b[3] & 0x0F) << 4) | ((b[3] & 0xF0) >> 4);
    let button = b[4] >> 7;
    let battery_low = (b[4] & 0x40) >> 6;

    let mut d = make("Conrad-S3318P")
        .device(id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temp_f))
        .extra("channel", format!("{channel}"))
        .extra("battery", if battery_low != 0 { "low" } else { "ok" })
        .extra("button", format!("{button}"))
        .extra("mic", "CRC");
    if humidity != 0 {
        d = d.reading(IsmQuantity::HumidityPct, f64::from(humidity));
    }
    vec![d.raw(&b)]
}

// ---------------------------------------------------------------------------
// schou_72543_rain.c — Schou 72543 Day rain gauge
// ---------------------------------------------------------------------------
pub fn schou_72543_rain(bb: &BitBuffer) -> Vec<Decoded> {
    // Full data is three rows, two are required for data validation.
    if bb.rows.len() < 2 {
        return Vec::new();
    }
    let Some(row) = repeated_prefix(bb, 2, 64) else {
        return Vec::new();
    };
    let b = row_bytes(row, 8);

    let chk = b[7];
    let sum = add_bytes(&b[..7]);

    // Reduce false positives.
    if sum == 0 {
        return Vec::new();
    }
    if u32::from(chk) != (sum & 0xFF) {
        return Vec::new();
    }

    let device_id = (u16::from(b[0]) << 8) | u16::from(b[1]);
    let battery_low = b[2] & 0x80 != 0;
    let message_repeat = b[2] & 0x40 != 0;
    let message_counter = (b[2] & 0x0E) >> 1;
    let rain_mm = f64::from((u32::from(b[4]) << 8) | u32::from(b[3])) * 0.1;
    let temperature_f = (f64::from((u32::from(b[6]) << 8) | u32::from(b[5])) - 900.0) * 0.1;

    vec![make("Schou-72543")
        .device(device_id.to_string())
        .reading(IsmQuantity::TempC, f_to_c(temperature_f))
        .reading(IsmQuantity::RainMm, rain_mm)
        .extra("battery", if battery_low { "low" } else { "ok" })
        .extra("msg_counter", format!("{message_counter}"))
        .extra("msg_repeat", format!("{}", u8::from(message_repeat)))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// springfield.c — Springfield temperature and soil moisture station
// ---------------------------------------------------------------------------
pub fn springfield(bb: &BitBuffer) -> Vec<Decoded> {
    // Real transmissions repeat several times; this also weeds out one-off
    // noise glitches.
    let Some(row) = repeated_row(bb, 3, 36) else {
        return Vec::new();
    };
    if row.bits != 36 && row.bits != 37 {
        return Vec::new();
    }
    let b = row_bytes(row, 5);

    let tmp_data = (u32::from(b[0]) << 24)
        | (u32::from(b[1]) << 16)
        | (u32::from(b[2]) << 8)
        | u32::from(b[3]);
    if tmp_data == 0xFFFF_FFFF || tmp_data == 0 {
        return Vec::new();
    }

    let chk = xor_bytes(&b[..4]);
    let chk = (chk >> 4) ^ (chk & 0x0F);
    if chk != 0 {
        return Vec::new();
    }

    let sid = b[0];
    let battery = (b[1] >> 7) & 1;
    let button = (b[1] >> 6) & 1;
    let channel = ((b[1] >> 4) & 0x03) + 1;
    let temp = ((u16::from(b[1] & 0x0F) << 12) | (u16::from(b[2]) << 4)) as i16;
    let temp_c = f64::from(temp >> 4) * 0.1;
    let moisture = (b[3] >> 4) * 10; // moisture level is 0-10

    if !(-30.0..=70.0).contains(&temp_c) {
        return Vec::new();
    }
    if moisture > 100 {
        return Vec::new();
    }

    vec![make("Springfield-Soil")
        .device(sid.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::SoilMoisturePct, f64::from(moisture))
        .extra("channel", format!("{channel}"))
        .extra("battery", if battery != 0 { "low" } else { "ok" })
        .extra("transmit", if button != 0 { "MANUAL" } else { "AUTO" })
        .extra("button", format!("{button}"))
        .extra("mic", "CHECKSUM")
        .raw(&b)]
}

// ---------------------------------------------------------------------------
// tfa_30_3221.c — TFA Dostmann 30.3221.02 / 30.3249.02 T/H sensor
// ---------------------------------------------------------------------------
pub fn tfa_30_3221(bb: &BitBuffer) -> Vec<Decoded> {
    // The device sends four rows; check for two repeats (four if present).
    let min_repeats = if bb.rows.len() > 4 { 4 } else { 2 };
    let Some(row) = repeated_row(bb, min_repeats, 40) else {
        return Vec::new();
    };
    if row.bits > 41 {
        return Vec::new();
    }

    let inv = inverted_row(row);
    let b = row_bytes(&inv, 5);

    let device = b[0];
    if device == 0 {
        return Vec::new();
    }

    if b[4] != lfsr_digest8_reflect(&b[..4], 0x31, 0xF4) {
        return Vec::new();
    }

    let temp_raw = (u16::from(b[1] & 0x0F) << 8) | u16::from(b[2]);
    let temp_c = (f64::from(temp_raw) - 500.0) * 0.1;
    let humidity = b[3];
    let battery_low = b[1] >> 7;
    let channel = ((b[1] >> 4) & 0x03) + 1;
    let sendmode = (b[1] >> 6) & 1;

    vec![make("TFA-303221")
        .device(device.to_string())
        .reading(IsmQuantity::TempC, temp_c)
        .reading(IsmQuantity::HumidityPct, f64::from(humidity))
        .extra("channel", format!("{channel}"))
        .extra("battery", if battery_low != 0 { "low" } else { "ok" })
        .extra("sendmode", format!("{sendmode}"))
        .extra("mic", "CRC")
        .raw(&b)]
}

pub fn entries() -> Vec<Protocol> {
    vec![
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 750.0,
                sync_us: 500.0,
                ..OokSpec::ppm(2000.0, 4000.0, 0.0, 5000.0)
            },
            infactory,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 4400.0, 9400.0)
            },
            kedsum,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 350.0,
                ..OokSpec::pwm(550.0, 1400.0, 3000.0, 8000.0)
            },
            lacrossetx,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 512.5,
                ..OokSpec::ppm(1050.0, 2050.0, 2200.0, 4400.0)
            },
            maverick_et73,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 100.0,
                ..OokSpec::ppm(975.0, 1950.0, 2500.0, 4500.0)
            },
            missil_ml0757,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 5000.0, 10000.0)
            },
            oregon_scientific_sl109h,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 475.0,
                ..OokSpec::ppm(940.0, 1900.0, 2000.0, 4000.0)
            },
            rubicson_48659,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                sync_us: 730.0,
                ..OokSpec::pwm(280.0, 480.0, 5000.0, 6000.0)
            },
            rubicson_pool_48942,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 950.0,
                ..OokSpec::ppm(1900.0, 3800.0, 4400.0, 9400.0)
            },
            s3318p,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 670.0,
                sync_us: 7328.0,
                ..OokSpec::pwm(972.0, 2680.0, 0.0, 2712.0)
            },
            schou_72543_rain,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 1000.0,
                ..OokSpec::ppm(2000.0, 4000.0, 5000.0, 9200.0)
            },
            springfield,
        ),
        Protocol::ook(
            RTL433,
            OokSpec {
                tolerance_us: 120.0,
                sync_us: 836.0,
                ..OokSpec::pwm(235.0, 480.0, 0.0, 850.0)
            },
            tfa_30_3221,
        ),
    ]
}
